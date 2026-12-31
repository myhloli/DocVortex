"""固定版本的分隔文本差分输入。同时覆盖编码歧义、异常行号和合法多行内容。"""
import base64
import csv
from io import BytesIO, StringIO
import json
from pathlib import Path
from random import Random
import sys

import docvortex as dv
from docvortex.analyzers.native import CsvModel

OUTPUT = Path(__file__).resolve().parents[1] / "output/csv-check.json"


def cases():
    """组合测试中使用的输入、标准写入器生成的记录和有意破坏的引号。"""
    rng = Random(1249)
    for s, enc in [
        ("姓名,年龄\n张三,30\n", "utf-8-sig"),
        ("姓名;年龄\n张三;30\n", "utf-16"),
        ("\ufeff姓名;年龄\n张三;30\n", "utf-16be"),
        ("姓名|年龄\n张三|30\n", "gb18030"),
        ("name\tcity\nAndré\tZürich\n", "cp1252"),
        ("time\tzone\r\n12:30\tEST", "utf-8"),
        ("a,b\n1,2", "utf-32"),
    ]:
        yield s.encode(enc)
    for raw in [
        b"", b",", b"\r\n\n\r", b"1,2\n3,4", b'a,b\n1,"unterminated\n',
        b"a,b\n1,\x81\n", b"sep=;\r\nname;note\r\nAlice;\"1,2\"\r\n",
        b"sep=\t\na\t\"x\"y", b'name,note,code,markup\nAlice,"line 1\nline 2",001,"<script>alert(1)</script>"\nBob,"  say ""hi""  ",02\n',
        b"a"*131073,b"\""+b"a"*131072+b"\r\n\"",b"a,b\tc\nd,e\tf\n",
        b"group, cohort, status\tcount\ntrial, A, open\t12\ncontrol, B, closed\t34\n",
        b"name,age\nAlice,30\nBob,40\n",b"name,city\nAlice,London\nBob,Paris\n",
        b"only,one,row\n",b"value\none\n\ntwo\n",b"1,10\n2,20\n3,30\n",
        b"\xef\xbb\xbfabc\x80",b"\xff\xfe\x00",b"sep=,\n1,\"a\" y",
    ]:
        yield raw
    labels = ["name","姓名","id","foo","", "年龄","note", "Data", "ß", "SS","x"*65," a,b ","\r"]
    cells = labels + ["\0", "\x1b", "\x7f", "＊", "9.1%","12_021","1,000","2018-12-31","1","2", "12:10:33.1Z", "Yes","false"," <&>'\"","\n\n"," x \r\n abc", "😀", "true"]
    for _ in range(520):
        sep = rng.choice(",;\t|")
        stream = StringIO(newline="")
        if rng.random() < .2:
            stream.write("SEP="+sep+"\r\n")
        writer = csv.writer(stream, delimiter=sep, lineterminator=rng.choice(["\n","\r","\r\n"]))
        width = rng.randint(1,7)
        writer.writerow(rng.choices(labels,k=width))
        for _ in range(rng.randint(0,12)):
            writer.writerow(rng.choices(cells,k=rng.choice([width,width,width,width-1])))
        yield stream.getvalue().encode(rng.choice(["utf-8","utf-16","gb18030"]))
    for _ in range(1800):
        yield "".join(rng.choices('ab,""\t|; \r\n\0中',k=rng.randint(1,100))).encode()
    for _ in range(620):
        yield bytes(rng.choices(range(0x20,0x100),k=rng.randint(1,38)))


def main():
    """固定每个输入的两种分隔符偏好下的完整结果与异常消息。"""
    assert dv.__version__ == "0.11.2" and Path(dv.__file__).is_relative_to(sys.prefix)
    items = []
    for data in cases():
        row = [base64.b64encode(data).decode()]
        for tab in [False, True]:
            try:
                pages = CsvModel().predict(BytesIO(data), prefer_tab=tab)
                row.append({"pages": pages})
            except ValueError as exc:
                row.append({"error": str(exc)})
        items.append(row)
    OUTPUT.write_text(json.dumps(items, ensure_ascii=False))
    print(f"{2*len(items)} comparisons")


if __name__ == "__main__":
    main()
