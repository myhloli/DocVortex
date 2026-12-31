"""从中间结果和历史单测提取表格，对照行列、表头和视觉区间契约。"""
from dataclasses import asdict
from pathlib import Path
import json
import random
from docvortex.content.table import (
    build_row_rendered_cell_segments, build_table_state_from_html, calculate_row_rendered_segments,
    can_merge_by_structure, detect_table_headers, expand_header_count_by_rowspan,
)

target = Path(__file__).resolve().parents[1] / 'output/postprocess'


def tables(data):
    """按页面与子块的真实顺序收集表格主体。"""
    if isinstance(data,dict):
        if data.get("type")=="table_body" and isinstance(data.get("content"),str):
            yield data["content"]
        else:
            for child in data.values():
                yield from tables(child)
    if isinstance(data,list):
        for child in data:
            yield from tables(child)


def generate(rng):
    """随机叠加跨行、跨列、全角字和非文本对象，包含不等宽行。"""
    rows=[]
    for i in range(rng.randrange(1,11)):
        cells=[]
        for j in range(rng.randrange(1,6)):
            r=rng.choice([1,1,1,1,2,3])
            c=rng.choice([1,1,1,2,3,4])
            label=rng.choice(["","  Ａ ０ ","<b>行</b>","&lt;&amp;",'<img src="a">',f'{i}-{j}'])
            cells.append(f'<td colspan="{c}" rowspan="{r}">{label}</td>')
        rows.append("<tr>"+''.join(cells)+"</tr>")
    return "<table>"+''.join(rows)+"</table>"


def main():
    """冻结所有实际表格状态，使用确定性配对检验宽度阈值和表头展开。"""
    keys=json.loads((target/'models.json').read_bytes())
    docs=[target/(key+".json") for key,_ in keys]+[target/'operations.json']
    inputs=dict.fromkeys(s for doc in docs for s in tables(json.loads(doc.read_bytes())))
    rng=random.Random(9326)
    inputs.update(dict.fromkeys(generate(rng) for _ in range(180)))
    states={}
    rows=[]
    for html in inputs:
        state=build_table_state_from_html(html)
        if state is None:
            rows.append([html,None])
            continue
        states[len(rows)]=state
        indices=sorted({-len(state.rows)-1,-1,0,1,len(state.rows), *range(min(5,len(state.rows)))})
        initial={0:{0,1},1:{0,1}}
        details=[]
        for i in indices:
            segments=build_row_rendered_cell_segments(state.rows,i)
            occupied=build_row_rendered_cell_segments(state.rows,i,initial)
            details.append([i,calculate_row_rendered_segments(state.rows,i),[asdict(v) for v in segments],
                            [asdict(v) for v in occupied],expand_header_count_by_rowspan(state.rows,i)])
        rows.append([html,[state.total_cols,state.row_effective_cols,details]])
    pairs=[]
    for a,s in states.items():
        for b in (a,rng.choice(list(states))):
            t=states[b]
            pairs.append([a,b,detect_table_headers(s,t),[can_merge_by_structure(s,t,None,None)]+
                          [can_merge_by_structure(s,t,[0,.1,w,.8],[0,.05,.5,.97]) for w in [.45,.546,.55,.556,1.25]]])
    (target/'tables.json').write_text(json.dumps([rows,pairs],ensure_ascii=False))
    print(len(rows),len(states),len(pairs),sum(len(v[1][2]) for v in rows if v[1]))


if __name__=='__main__':
    main()
