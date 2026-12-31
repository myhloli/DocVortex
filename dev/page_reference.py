"""用固定版本逐项记录选页、历史范围及错误行为。"""
from pathlib import Path
from random import Random
import json
from docvortex.document import page_range as p
from docvortex.errors import DocumentError

OUT = Path(__file__).resolve().parents[1] / "output/page-ranges.json"


def call(operation, *args):
    """保留完整领域错误的代码、消息、参数以及成功结果。"""
    try:
        result = operation(*args)
    except DocumentError as error:
        return dict(code=error.code, message=error.message, param=error.param)
    return sorted(result) if isinstance(result, set) else result


def main():
    """构造绝对、倒数、混合、重叠、旧分隔符、越界及非法输入。"""
    rng = Random(7321)
    texts = ["", " all ", "all,1", "1~4", "1～4", "r8-r1", "1-3,4,9", "1 , 2-4", "1, 1", "-1",
             "7-3", "1-r1", "r12-3", " 1,  ", "0", "R1", "abc's", "a\t\n\"", "r0", "01", "r3-r4"]
    ops = [p.normalize_page_range_input,p.normalize_result_page_range,p.parse_page_range_set,p.count_pages_in_range]
    records = []
    for _ in range(750):
        endpoints = [rng.choice(["","r",""]) + str(rng.randint(1,65)) for _ in range(12)]
        texts.append(", ".join(a + rng.choice(["-"," ", "~", " - ","-"]) + b if rng.randrange(5) else a
                                 for a,b in zip(endpoints[::2],endpoints[1::2])))
    for raw in texts:
        expected = [call(op,raw) for op in ops]
        n = rng.randint(0,52)
        numbers = [rng.randint(1,54) for _ in range(rng.randint(0,42))]
        end = rng.choice([None,-3,0,1,15,67])
        expected.extend([call(p.parse_page_range,raw,n),call(p.expand_page_range,raw,n),
                         p.format_page_range(numbers),p.get_end_page_id(end,n)])
        records.append([raw,n,numbers,end,expected])
    OUT.write_text(json.dumps(records,ensure_ascii=False))
    print(len(records)*8)


if __name__ == "__main__":
    main()
