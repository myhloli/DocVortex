"""RTF 批量组扫描的冻结差分、错误优先序和公开入口回归。"""

from __future__ import annotations

from pathlib import Path
import random

import pytest

from _native_nonpdf_golden import case_key, nonpdf_golden, public_evidence
from docvortex import parse
from docvortex._compute_backend import get_native
from docvortex.analyzers.native.office.errors import LegacyOfficeMalformedError, LegacyOfficeResourceLimitError
from docvortex.analyzers.native.office.rtf import lexer, parser

ROOT = Path(__file__).resolve().parents[1]


def _expected(data: bytes, direct: bool, budget: int, depth: int) -> tuple:
    """按原字节、选择模式和预算读取旧词法结果，保留异常类型和消息。"""
    spans, error = nonpdf_golden()["rtf"][case_key(data.hex(), direct, budget, depth)]
    return [tuple(pair) for pair in spans], tuple(error) if error else None


@pytest.mark.parametrize("direct", [False, True])
@pytest.mark.parametrize(
    "data",
    [
        b"",
        b"}}}{{a{b}}{c}}{second}",
        b"{{unclosed",
        rb"{\rtf1\bin5 }}{\x {after}}",
        rb"{\RTF1\BIN0 {after}}",
        rb"{\bin-0{after}}",
        rb"{\bin-1 x}",
        rb"{\bin- x}",
        rb"{\bin x}",
        rb"{\bin10 x}",
        rb"{\foo2147483647\bar-2147483648{ok}}",
        rb"{\foo2147483648}",
        rb"{\foo-2147483649}",
        rb"{\foo00000000000}",
        rb"{\bin99999999999 x}",
        b"{\\\r\n{a}\\\n{b}\\\r{c}\\}",
        b"{\\'f {a}\\'+f{b}\\'-f{c}\\'  {d}\\'\xfff{e}}",
        b"{\\'\\{not-escaped}}",
        b"{\\'f",
        b"\\",
        b"{" * 257 + b"}" * 257,
        rb"{\rtf1\bin4 }{\x{\foo2147483648}}",
    ],
)
def test_native_group_scan_directed(data: bytes, direct: bool) -> None:
    """定向覆盖二进制、参数、转义、不完整输入和错误优先级，并逐一比较预算边界。"""
    for budget in [0, 1, 3, 20, 16_000_000]:
        for depth in [0, 1, 256]:
            assert get_native().rtf_group_spans(data, direct, budget, depth) == _expected(data, direct, budget, depth)


@pytest.mark.parametrize("seed", range(128))
def test_native_group_scan_generated(seed: int) -> None:
    """固定种子组合原始字节和控制流，独立比较两种组选择及多档预算下的结果。"""
    rng = random.Random(seed)
    parts = [
        b"{",
        b"}",
        b"text\r\n",
        b"\\",
        b"\\\r\n",
        b"\\\xff",
        b"\\'",
        rb"\bin0 ",
        rb"\bin-0 ",
        rb"\bin4 }{\x",
        rb"\bin-1 ",
        rb"\BiN9 ",
        rb"\rtf1",
        rb"\foo-",
        rb"\foo+1",
        rb"\u-2147483648",
        rb"\foo2147483648",
        rb"\foo00000000000",
        rb"\foo9999999999",
        rb"\foo0000000000",
        rb"\'ff",
    ]
    source = b"{\\rtf1" + b"".join(
        rng.choice(parts) if rng.randrange(3) else rng.randbytes(rng.randrange(12)) for _ in range(90)
    )
    for direct in [False, True]:
        for budget, depth in [(0, 0), (5, 3), (5000, 256)]:
            assert get_native().rtf_group_spans(source, direct, budget, depth) == _expected(source, direct, budget, depth)


def test_native_group_scan_all_two_byte_hex_candidates() -> None:
    """穷举全部两个字节的十六进制候选，用恰好一个 token 的预算暴露消费范围差异。"""
    native = get_native()
    for first in range(256):
        for second in range(256):
            source = b"\\'" + bytes([first, second])
            # 十六进制接受范围由原始 ASCII 解码契约直接给出。
            try:
                value = int(source[2:].decode("ascii"), 16)
            except (UnicodeDecodeError, ValueError):
                assert native.rtf_group_spans(source, False, 1, 256) == ([], (True, "RTF token count exceeds max_tokens=1")), (
                    source
                )
            else:
                assert list(lexer.RtfLexer(source)) == [lexer.RtfHexByte(value, 0, 4)]
                assert native.rtf_group_spans(source, False, 1, 256) == ([], None), source


@pytest.mark.parametrize("budget,depth", [(0, 256), (3, 256), (100, 1), (100, 0)])
def test_python_adapter_preserves_changed_resource_limits(monkeypatch: pytest.MonkeyPatch, budget: int, depth: int) -> None:
    """动态词法预算直接传入原生扫描，异常类型与错误消息仍与冻结生成器相同。"""
    source = b"{{a}{b}}"
    monkeypatch.setattr(lexer, "MAX_RECORDS", budget)
    monkeypatch.setattr(lexer, "MAX_RTF_GROUP_DEPTH", depth)
    expected = _expected(source, False, budget, depth)
    assert expected[1] is not None
    with pytest.raises(LegacyOfficeResourceLimitError) as caught:
        parser._group_spans(source)
    assert str(caught.value) == expected[1][1]


@pytest.mark.parametrize("relative", ["demo/ms_office_docs/rtf_01.rtf", "tests/fixtures/rtf/semantic.rtf"])
def test_public_rtf_entry_uses_native_and_matches_frozen_lexer(relative: str) -> None:
    """真实和完整语义 RTF 通过公开入口命中原生扫描，并与冻结组扫描的完整结果一致。"""
    source = (ROOT / relative).read_bytes()
    native = get_native()
    before = native.rtf_group_stats()
    actual = parse(source, file_suffix="rtf", keep_model_json=True)
    after = native.rtf_group_stats()
    assert after[0] > before[0]
    assert after[1] > before[1]
    assert after[3] == before[3]

    assert public_evidence(actual) == nonpdf_golden()["public"][relative]


def test_token_batch_keeps_positions_and_failure_order() -> None:
    """控制词、转义字节和二进制载荷跨越批次后，仍先交付已完成的词再报告截断。"""
    prefix = b"{}" * 127 + rb"\b-12 \'af\bin4 }{\x"
    stream = iter(lexer.RtfLexer(prefix + rb"\bin3 xx"))
    tokens = [next(stream) for _ in range(257)]
    assert tokens[-3:] == [
        lexer.RtfControlWord("b", -12, 254, 260),
        lexer.RtfHexByte(175, 260, 264),
        lexer.RtfBinary(rb"}{\x", 264, len(prefix)),
    ]
    with pytest.raises(LegacyOfficeMalformedError, match="declared=3, available=2"):
        next(stream)
