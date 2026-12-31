"""页范围语法与边界由 Rust SDK 处理。"""

from collections.abc import Iterable

from .._bridge import invoke

PAGE_RANGE_DESCRIPTION = (
    "PDF page selection: 1-based inclusive ranges, e.g. '1-5,8,r3-r1'; "
    "'r1' is the last page and 'all' selects every page. Blank means unspecified. "
    "Selections are sorted and deduplicated; out-of-bounds pages are omitted. "
    "Reversed ranges, '~' and negative page numbers are invalid."
)


def get_end_page_id(end_page_id: int | None, pdf_page_num: int) -> int:
    """归一化旧 CLI 的 0-based 结束页，越界时钳制到最后一页。"""
    return invoke("get_end_page_id", end_page_id, pdf_page_num)


def normalize_page_range_input(raw: str | None) -> str:
    """校验未绑定文档的输入，清理空白并保留 all/rN；空值统一为未指定。"""
    return invoke("normalize_page_range_input", raw or "")


def parse_page_range(raw: str, page_count: int) -> list[int]:
    """把 1-based 表达式转换为去重升序的 0-based 页索引，空值选择全部。"""
    return invoke("parse_page_range", raw or "", page_count)


def expand_page_range(raw: str | None, page_count: int) -> str:
    """将含 all/rN 的表达式展开为实际文档的正整数规范范围。"""
    return invoke("expand_page_range", raw or "", page_count)


def normalize_result_page_range(raw: str) -> str:
    """将已求值的新旧结果范围规范化为连字符格式，不修改持久化记录或文件名。"""
    return invoke("normalize_result_page_range", raw or "")


def parse_page_range_set(raw: str) -> set[int]:
    """把已求值的范围转换为 1-based 页码集合，供缓存覆盖与内容过滤使用。"""
    return invoke("parse_page_range_set", raw or "")


def count_pages_in_range(raw: str) -> int:
    """统计已求值范围的唯一页数，不为统计分配逐页集合。"""
    return invoke("count_pages_in_range", raw or "")


def format_page_range(page_numbers: Iterable[int]) -> str:
    """将 1-based 页码集合格式化为去重升序的连续范围；空集合输出空字符串。"""
    return invoke("format_page_range", list(page_numbers))
