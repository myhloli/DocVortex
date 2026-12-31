"""对照旧版公开文本、图文位置及原始/语义两套行内操作。"""
import json
from pathlib import Path
from random import Random
from docvortex import geometry as g
from docvortex.content import inline as i, spans as s, text as t
from docvortex.schema import parse_inline_spans

OUT = Path(__file__).resolve().parents[1] / "output/content-reference.json"


def views(spans):
    """保留全部字段，包括文本默认的空样式列表。"""
    return [span.model_dump(mode="json") for span in spans]


def inline_cases(rng):
    """组合中文、增补字符、不同样式、公式、代码、链接和空白接缝。"""
    values=["abc "," next","Inter-","state-of-"," the","self-","GLGE-","abc‐","   ","𝜋中文","😀A","é","２％","（","）","𝚊","é", "test.com","www.", "http://bo", "중국", "\t", "。","1-","4"]
    def leaf():
        """生成严格合法的单个文本、代码或公式节点。"""
        v = rng.choice(values)
        kind=rng.choice(["text","text","text","code_inline","equation_inline"])
        if kind=="text":
            return dict(type="text",content=v,styles=rng.choice([[],[],["bold"],["underline","italic"]]))
        return dict(type=kind,content=v if v.strip() else " x ")
    def node():
        """用相同和不同的目标地址覆盖链接合并逻辑。"""
        if rng.randrange(4):
            return leaf()
        return dict(type="hyperlink",url=rng.choice(["#a","a","a"]),content=[leaf() for _ in range(rng.randint(1,3))])
    for _ in range(600):
        groups=[[node() for _ in range(rng.randint(0,5))] for _ in range(rng.randint(1,4))]
        a,b=rng.randint(-3,17),rng.choice([None,rng.randint(-1,24)])
        raw=groups[0]
        parsed=parse_inline_spans(raw)
        expected=[views(i.normalize_inline_spans(parsed)), i.inline_plain_text(parsed),
                  views(i.strip_inline_spans(parsed)),views(i.slice_inline_spans(parsed,a,b)),
                  views(i.join_inline_spans(parse_inline_spans(group) for group in groups)),
                  views(i.map_text_span_content(parsed,lambda v:v.replace("a","").strip())),
                  views(i.replace_inline_text(parsed,"简单")),
                  s.inline_span_plain_text(raw),s.normalize_span_dicts(raw),s.strip_span_dicts(raw),s.slice_span_dicts(raw,a,b)]
        yield [groups,a,b,expected]


def text_cases(rng):
    """分隔符、样式、长链接和跨页断词保留完整正文结果。"""
    values=["",".", "  ","abc","ABC-","Test-", "non-", "x-of-", "ef‐", "ef⁃","Go\u00ad", "学","中", "（", "ａＢ１：Ｓ", "한국", "い", "あ","«","»","％","4-","1–","22","2","²", "Ａー", "𠮷","𝚋","\u0301","é","𠮷<b>","<b>A</b>","<sub>2</sub>", "ftp://a", "http://x.", "https://z", "example.com/a", "www.", "www.test.com/", "中https://", "http", "s://z", "(23)", "﹙ ４ ﹚", r"\[ a \]", "😀", "_", "\u200b"]
    for _ in range(1300):
        lines=rng.choices(values,k=4)
        a,b=lines[:2]
        yield [lines,[t.is_hyphen_at_line_end(a),t.resolve_text_line_boundary(a,next_content=b),
                      t.full_to_half(a),t.full_to_half_exclude_marks(a),t.clean_isolated_formula(a),
                      t.normalize_formula_content_for_tag(a),t.normalize_formula_tag_content(b),
                      t.build_tagged_formula_content(a,b),t.merge_text_line_contents(lines)]]


def boxes(rng):
    """单位空间、PDF 点、像素、裁剪、四方向旋转及边缘相交。"""
    spaces=["unit","point","pixel"]
    for _ in range(1250):
        a,b=[[rng.uniform(-15,140) for _ in range(4)] for _ in range(2)]
        if rng.randrange(2):
            a = [min(a[0],a[2]),min(a[1],a[3]),max(a[0],a[2]),max(a[1],a[3])]
            b = [min(b[0],b[2]),min(b[1],b[3]),max(b[0],b[2]),max(b[1],b[3])]
        src,dst=rng.choices(spaces,k=2)
        clip=bool(rng.randrange(2))
        scale=rng.choice([0.75,1.12,2.3,4.])
        angle=rng.choice([-90.,0.,90.5,180.,270.,360.])
        d=g.normalize_quarter_turn_angle(angle)
        yield [[a,b,src,dst,clip,scale,angle],[
            g.bbox_center(a),g.bbox_to_quad(a).tolist(),g.normalize_bbox(a),g.normalize_to_int_bbox(a,(100,120)),
            g.normalize_to_int_bbox([a[:2],a[2:],b[:2],b[2:]]),d,g.rotate_bbox(a,120,100,d),
            g.convert_bbox(a,source_space=src,target_space=dst,page_size=(120,100),render_scale=scale,clip=clip),
            g.bbox_relative_pos(a,b),g.calculate_overlap_area_2_minbox_area_ratio(a,b),
            g.calculate_overlap_area_in_bbox1_area_ratio(a,b),g.bbox_distance(a,b),g.bbox_center_distance(a,b)
        ]]


def main():
    """保存每种操作的输入、完整预期和固定种子。"""
    rng=Random(215)
    result={"text":list(text_cases(rng)),"spans":list(inline_cases(rng)),"geometry":list(boxes(rng))}
    OUT.write_text(json.dumps(result,ensure_ascii=False))
    print({k:len(v) for k,v in result.items()})


if __name__=="__main__":
    main()
