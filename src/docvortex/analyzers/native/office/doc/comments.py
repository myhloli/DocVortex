"""按 MS-DOC 的注释引用表、文字范围及可选回复表读取批注。"""

from __future__ import annotations

import struct
from collections.abc import Callable

from ..legacy.binary import bounded_slice, get_u16
from ..word_comments import WordComment
from .fib import FCLCB_COMMENT_AUTHORS, FCLCB_COMMENT_EXTRA, FCLCB_COMMENT_REF, FCLCB_COMMENT_TEXT, FileInformationBlock
from .records import DocBudget, parse_plc


def _authors(data: bytes, budget: DocBudget) -> list[str]:
    """解析 GrpXstAtnOwners 的 UTF-16 字符串序列，截断时保留已经读取的作者。"""
    names = []
    offset = 0
    while offset < len(data) and len(names) < 0x7FFF:
        count = get_u16(data, offset)
        if count is None or count >= 56 or offset + 2 + count * 2 > len(data):
            break
        budget.charge()
        end = offset + 2 + count * 2
        names.append(data[offset + 2 : end].decode("utf-16-le", errors="replace").strip())
        offset = end
    return names


def read_comments(
    table_stream: bytes,
    fib: FileInformationBlock,
    budget: DocBudget,
    read_text: Callable[[int, int, int], str],
) -> dict[int, WordComment]:
    """以正文引用 CP 为键，按同一序号关联 ATRDPre10、批注 story 和 ATRDPost10。"""
    if not fib.ccp_annotation:
        return {}

    def payload(index: int) -> bytes:
        """仅从 FIB 指定的有效 Table 范围读取可选批注数据。"""
        pair = fib.pair(index)
        return bounded_slice(table_stream, pair.fc, pair.lcb) or b""

    references, records = parse_plc(payload(FCLCB_COMMENT_REF), item_size=30, budget=budget)
    positions, _ = parse_plc(payload(FCLCB_COMMENT_TEXT), item_size=0, budget=budget)
    # PlcfandTxt 末尾多一个未定义 CP，不属于最后一条批注。
    if not records or len(positions) != len(records) + 2:
        return {}
    owners = _authors(payload(FCLCB_COMMENT_AUTHORS), budget)
    extra = payload(FCLCB_COMMENT_EXTRA)
    base = fib.story_bases["annotation"]
    messages = {}
    previous_end = 0
    for index, record in enumerate(records):
        cp = references[index]
        start, end = positions[index : index + 2]
        if cp >= fib.ccp_text or cp in messages or not previous_end <= start < end <= fib.ccp_annotation:
            continue
        previous_end = end
        owner = get_u16(record, 20)
        author = owners[owner] if owner is not None and owner < len(owners) else ""
        parent = None
        if len(extra) == len(records) * 18:
            depth, delta = struct.unpack_from("<Ii", extra, index * 18 + 6)
            # 记录按树的前序排列，父记录位于当前记录之前。
            if depth and 0 <= index + delta < index:
                parent = references[index + delta]
        messages[cp] = WordComment(author, read_text(cp, base + start, base + end), parent)
    return messages
