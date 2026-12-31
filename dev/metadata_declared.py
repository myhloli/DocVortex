"""复验年、月、周历、整日边界、时区精度及 OOXML 声明计数，保留原属性和全部警告。"""

from pathlib import Path
import html
import io
import itertools
import os
import sys
import tempfile
import zipfile

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from verify_upstream import identity
import native_reference as ref


def date_case(value):
    """通过标准 Dublin Core 声明把日期交给固定版和 Rust 的公开入口。"""
    page = f'<html><head><meta name="dcterms.created" content="{html.escape(value)}"></head><body>Doc</body></html>'
    ref.api.extract_metadata(page.encode(), file_suffix="html")


def pytest_runtest_call(item):
    """复用每条原版日期用例的实际参数和构造器，继续执行原有断言。"""
    global DOCX
    if DOCX is None:
        DOCX = item.module.ooxml_payload("docx")
    date_case(item.callspec.params["value"])


DOCX = None


def dates():
    """生成真实常用的日期、旧文件时间，以及省略项和非法值。"""
    # 八个原用例已从各自的 pytest 调用取得，这里只列扩展输入。
    yield from (
        "D:202402+02",
        "2024-03-04T12:00:00+00:00",
        "2024-W35",
        "2024W01",
        "2024-W52-5",
        "2024W145",
        "2024-W53-7",
        "2025-W01-1",
        "2024-W0",
        "0000",
        "0000-11-04",
        "-0001-01-01",
        "2024-10-3",
        "２０２４",
        "2024-０３",
        "2024-11",
        "D:20240304Z",
        "D:20240304050607+02'30'",
        "D:20240",
        "D:2024022900+23'59'",
        "2024- 2",
        "2024-+2",
        "2024-０１-０１",
        "2024-12-31 23:59:59",
        "2024-02-31",
        "20240305",
        "202412",
        "2024W53",
        "2025-W52",
        "2024-01-01T20:01:00+09:30",
        "2024-01-01T20:01:00+09:30:30.1",
    )
    for day, clock in itertools.product(
        ("2024-01-01", "20240229", "20241230", "2024-W01-3", "2024-W01", "2024W01", "2024-W52-3"),
        (
            "12",
            "12:34",
            "1234",
            "12:34:56",
            "12:34.25",
            "1234.20",
            "12.25",
            "12:34:56.001",
            "12:34:56.123456789",
            "123456,003",
            "12:34:56+08:00",
            "123456Z",
        ),
    ):
        yield day + "T" + clock
    for clock in (
        "12:3",
        "1:02",
        "24:00",
        "00:61",
        "1:2:3",
        "10:00:60",
        "12:34:56Z",
        "235960",
        "236060",
        "123",
        "12345",
        "12..1",
        "12.",
        "12.3.4",
        "10:30:00.",
        "10:30:00,",
        "10:30:00,01",
        "10:30:00.00",
        "012",
        "12:0300",
        "1230:00",
        "12:30,0",
        "12:30.00",
        "12:3:45",
        "12:34:1",
        "12:00:00 z",
        "12:34:56+08:",
        "12:00:00z",
        "12:00:00.0900",
    ):
        yield "2024-02-29T" + clock
    for offset in (
        "+00",
        "+0000",
        "-00:00",
        "+23:59:59",
        "-05:30",
        "+08:00:30.001",
        "+080015",
        "+01.5",
        "+08:30.0",
        "+05:30:",
        "+23:70",
        "-24:00",
        "+00:60",
        "+24",
        "+2360",
        "+:01",
        "+::08",
        "+08:",
        "+001:5",
        "-0015:00",
        "+01:2:3",
        "+01:23:60",
        "+000000.1",
        "+0000:00",
        "+01.25",
        "+01.",
        "+02:00:00,5",
    ):
        yield "2023-07-31T23:59:59" + offset
    for d in ("20230229", "2024022905", "202401011234", "20101219090909", "20241031000000", "20241231235959"):
        for offset in (
            "Z",
            "-04'",
            "-09'30'",
            "+02",
            "+05'30",
            "+04'70'",
            "+2360",
            "-00'",
            "+0730",
            "-08:00",
        ):
            yield "D:" + d + offset

    for suffix in (
        "24",
        "24:00",
        "240000",
        "24:00:00.0000001",
        "24:00:00.000001",
        "24:00:01",
        "24:01",
        "24:00Z",
        "24:00+02:00",
        "24:00:00-24",
    ):
        for day in ("2024-02-29", "2024-12-31", "9999-12-31"):
            yield day + "T" + suffix
    yield from (
        "2024-W01-0",
        "2024-W09-7",
        "2024-W10-1",
        "2020-W53",
        "D:２０２４０６",
        "D:２０２４０６０１",
        "D:20240304050607+０８",
        "0001-W01",
        "0000-W01",
        "2024W01-2",
        "2024-W011",
        "2024-W1-1",
    )


def variants():
    """仅替换 app.xml 的页数文本，固定压缩包结构以便追溯。"""
    assert DOCX
    with zipfile.ZipFile(io.BytesIO(DOCX)) as sample:
        for count in (
            "7",
            "0",
            "-1",
            "-0",
            "-000",
            "+000",
            "+1",
            "1.0",
            "NaN",
            "1_234",
            "12__345",
            "7_",
            "_67",
            "000_0",
            "１２",
            "٣٢",
            "８_1",
            "一",
            "⑧",
            "¾",
            "  10\n",
            "\u30001\u3000",
            "１２３．０",
            "1e4",
            "1 23",
            "-0_0",
            "+１２",
            "1_+2",
            "000000001",
            "00.5",
            "",
            "   ",
        ):
            stream = io.BytesIO()
            with zipfile.ZipFile(stream, "w") as out:
                for name in sample.namelist():
                    data = sample.read(name)
                    if name == "docProps/app.xml":
                        data = data.replace(
                            b"<Pages>7</Pages>", f"<Pages>{html.escape(count)}</Pages>".encode()
                        )
                    out.writestr(zipfile.ZipInfo(name), data)
            yield stream.getvalue()


def main():
    """按输入哈希去重，原测试和扩展样例共享相同的属性及诊断差分。"""
    identity()
    ref.SOURCES.mkdir(parents=True, exist_ok=True)
    ref.observe(ref.api, "extract_metadata")
    os.chdir(ref.ORIGINAL)
    with tempfile.TemporaryDirectory(dir=ref.OUT) as tmp:
        result = pytest.main(
            [
                "-q",
                "-p",
                "no:cacheprovider",
                "--basetemp",
                tmp,
                "tests/test_document_metadata.py::test_dates_never_invent_missing_parts",
            ],
            plugins=[sys.modules[__name__]],
        )
    assert not result and DOCX and len(ref.CASES) == 8
    os.chdir(ref.ROOT)
    for i, value in enumerate(dates()):
        os.environ["NATIVE_FIXTURE"] = f"precision/{i}"
        date_case(value)
    for i, data in enumerate(variants()):
        os.environ["NATIVE_FIXTURE"] = f"pages/{i}"
        ref.api.extract_metadata(data, file_suffix="docx")
    folder = ref.OUT / "metadata-declared"
    folder.mkdir(exist_ok=True)
    assert len(ref.CASES) == 312
    ref.save(folder)
    identity()


if __name__ == "__main__":
    main()
