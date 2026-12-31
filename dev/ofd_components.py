"""记录原始组行、局部重排、字形与表格推理调用。用数组索引取代仅在进程内有效的身份。"""
from collections import Counter, defaultdict
from functools import wraps
import json
import math
import os
from pathlib import Path
import sys
import tempfile

sys.path.insert(0,str(Path(__file__).resolve().parent))
from ofd_reference import ref,SUITES,logger
from docvortex._compute_backend import get_native
from docvortex.analyzers.native.ofd import assembly as a, reading_order as ro

ROOT=ref.OUT/'ofd-components'
ROWS={}
CASES=defaultdict(set)
COUNTS=Counter()


def line(l):
    """序列化画序、来源、字形基线及样式片段，空字形继承行框。"""
    return dict(text=l.text,bbox=l.bbox,origins=[g.origin for g in l.glyphs],first=l.glyphs[0].bbox if l.glyphs else l.bbox,
                last=l.glyphs[-1].bbox if l.glyphs else l.bbox,angle=l.angle,size=l.font_size,order=l.paint_order,
                layer=l.layer_type,template=l.template_id,runs=a.line_runs(l),source=l.source_bbox,interval=l.source_order,
                dy=bool(l.has_nonzero_delta_y))


def observe(module,k):
    """保留每个旧版函数的原始返回值，按数值输入及结果共同去重。"""
    original=getattr(module,k)

    @wraps(original)
    def record(*args,**kw):
        """测量过程不干预原始测试的替身、统计量和预算断言。"""
        got=original(*args,**kw)
        if k.startswith('ofd_'):
            data=args
            assert not kw,kw.keys()
        elif k=='project_page':
            owner,s=args
            if len(owner.scenes)!=1 or ro.recover_tables.__name__!='recover_tables' or ro._restore_inline_order.__name__=='_keep_original_order' or ro.source_parallel_row_groups.__name__=='_no_parallel_groups':return got
            data=dict(physical=s.physical_box,content=s.content_box,index=s.page_idx,lines=list(map(line,s.text_lines)),
                      images=[[p.bbox,p.paint_order,p.image_base64]for p in s.images],
                      axes=[[l.bbox,l.orientation=='horizontal',l.width,l.paint_order]for l in s.axis_lines])
        else:
            lines=args[0]
            ids={id(l):i for i,l in enumerate(lines)}
            exclude=kw.get('excluded_line_ids',())
            data=[list(map(line,lines)),[id(l)in exclude for l in lines],kw.get('barriers')or []]
            got_ids=[[ids[x]for x in g]for g in got]if k.endswith('_groups')else list(map(line,got))
        expected=got if k.startswith('ofd_')or k=='project_page'else got_ids
        try:
            raw=json.dumps([k,data,expected],allow_nan=False,ensure_ascii=False,separators=(',',':')).encode()
        except ValueError:
            assert k=='ofd_glyph_geometries'
            def portable(node):
                """非有限输入用字符串保留符号，避免 JSON 丢失与空值之间的区别。"""
                if isinstance(node,(tuple,list)):return list(map(portable,node))
                return str(node) if isinstance(node,float) and not math.isfinite(node) else node
            raw=json.dumps([k,portable(data),expected],allow_nan=False,separators=(',',':')).encode()
        key=ref.digest(raw)
        ROWS[key]=raw
        CASES[key].add(os.environ.get('PYTEST_CURRENT_TEST','').removesuffix(' (call)'))
        COUNTS[k]+=1
        return got

    setattr(module,k,record)
    if getattr(ro,k,None)is original:setattr(ro,k,record)


def fixtures():
    """向隔离检出目录的忽略路径复制原版可选样本，不触碰用户检出目录。"""
    name='tmp/ofd_samples/ofdrw_issues_20260828/ofd'
    folder=ref.ORIGINAL/name
    folder.mkdir(parents=True,exist_ok=True)
    for src in (ref.ROOT.parent/'docvortex'/name).glob('*.ofd'):
        dest=folder/src.name
        if not dest.is_file():dest.write_bytes(src.read_bytes())
        assert dest.read_bytes()==src.read_bytes()


def main():
    """所有直接用例依然由原版测试执行，只有成功完成后才写入独立验收材料。"""
    assert ref.dv.__version__=='0.11.2' and Path(ref.dv.__file__).is_relative_to(Path(sys.prefix))
    logger.remove()
    fixtures()
    ROOT.mkdir(exist_ok=True,parents=True)
    for k in ['merge_same_baseline_lines','merge_source_adjacent_lines','source_inline_order_groups','source_parallel_row_groups']:observe(a,k)
    for k in ['ofd_table_components','ofd_table_logical_cells','ofd_table_closed_frame','ofd_glyph_geometries']:observe(get_native(),k)
    observe(ro.OfdReadingOrderProjector,'project_page')
    os.chdir(ref.ORIGINAL)
    temp=tempfile.mkdtemp(prefix='pytest-',dir=ROOT)
    code=ref.pytest.main(['-q','-p','no:cacheprovider','--basetemp',temp,*map(str,SUITES)])
    print(COUNTS, len(ROWS))
    if code:sys.exit(code)
    path=ROOT/'calls.jsonl'
    if '--links' in sys.argv:
        # 补来源时沿用已验收行次序，内容和集合必须完全一致。
        keys=[ref.digest(row) for row in path.read_bytes().splitlines()]
        assert set(keys)==ROWS.keys() and len(keys)==len(ROWS)
    else:
        path.write_bytes(b'\n'.join(ROWS.values())+b'\n')
        keys=list(ROWS)
    (ROOT/'index.json').write_text(json.dumps([dict(key=k,tests=sorted(CASES[k])) for k in keys],ensure_ascii=False))


if __name__=='__main__':
    main()
