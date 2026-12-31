"""采集固定版表格网格、重排、Word 坐标和错误，包括压力输入、嵌套与人工边界。"""
from pathlib import Path
import json
from collections import Counter
from docvortex.render._internal.common.html_table import parse_html_tables as paper
from docvortex.render._internal.docx.table import parse_html_tables as word

base=Path(__file__).resolve().parents[1]
out=base/"output/exports/grid.jsonl"


def sources():
    """包含每份实际文档所有不重复的表格候选，外加原版重排单测的关键尺寸。"""
    for path in sorted((base/"output/oracle/reference").glob("*/bundle/middle.json")):
        for page in json.loads(path.read_bytes())["pages"]:
            for block in page.get("blocks",[]):
                if block["type"] not in ("image","table","chart"):
                    continue
                for child in block["content"]:
                    text=child.get("content")
                    if isinstance(text,str) and (block["type"]=="table" or "<table" in text.lower()):
                        yield path.parents[1].name,text
    heads="".join(f'<th colspan="4">M{i}</th>' for i in range(12))
    values="".join(f"<td>{i}</td>" for i in range(48))
    yield "groups",f'<table><tr><th rowspan="2">ID</th>{heads}</tr><tr>{values}</tr></table>'
    for height,width in [(600,1),(1,600),(105,98),(2,24),(2,25),(501,25),(500,99)]:
        yield f"grid-{height}x{width}","<table>"+"".join("<tr>"+"".join(f"<td>{y},{x}</td>" for x in range(width))+"</tr>" for y in range(height))+"</table>"
    for attr in ("rowspan","colspan"):
        for value in ("","+2","01","0","2.0"," 2 ","abc","-1","１００","1","24","101","10001"):
            yield attr,f'<table><tr><td {attr}="{value}">a</td></tr></table>'
    for inner in [
        "","<tr></tr>","<tr><td>a</td><td>b</td></tr><tr><td>c</td></tr>",
        '<tr><td rowspan="500" colspan="101">X</td></tr>'+"<tr></tr>"*499,
        '<tr><td rowspan="501">X</td></tr>'+"<tr></tr>"*500,
        '<tr><td>a</td><td rowspan="2">b</td></tr><tr><td colspan="2">c</td></tr>',
        "<thead><tr><td>测试</td></tr></thead><tr><th>A</th></tr>",
        "<tr><td><table><tr><td>nested</td></tr></table></td></tr>",
        "<tr><td>one</td></tr></table><table><tr><td>two</td></tr>",
    ]:
        yield "edge",f"<table>{inner}</table>"


def shape(markup,mode):
    """保留单元格起点、跨度、标题身份和正文，单独检查跨行占位与表头。"""
    try:
        grids=word(markup) if mode=="word" else paper(markup,split_large=mode=="reflow")
    except ValueError as error:
        return str(error)
    return [[g.row_count,g.column_count,g.header_rows,[[c.row,c.column,c.rowspan,c.colspan,c.is_header,c.tag.get_text()] for c in g.cells]] for g in grids]


def main():
    """按完整源文去重，对三种策略分别求值，不因原版拒绝而丢弃输入。"""
    out.parent.mkdir(parents=True,exist_ok=True)
    seen=set()
    totals=Counter()
    with out.open("w") as file:
        for name,markup in sources():
            if markup in seen:
                continue
            seen.add(markup)
            records={}
            for mode in ["strict","reflow","word"]:
                records[mode]=shape(markup,mode)
                totals[mode]+=1
                if isinstance(records[mode],str):
                    totals[mode+"-error"]+=1
            file.write(json.dumps([name,markup,records],ensure_ascii=False,separators=(",",":"))+"\n")
    print(totals)


if __name__=="__main__":
    main()
