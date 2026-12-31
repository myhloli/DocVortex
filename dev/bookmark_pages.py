"""额外书签与跨页列表实际 PDF 的逐页对照，独立留存两边的链接目标、文本和 RGB 证据。"""
from collections import defaultdict
from pathlib import Path
from contextlib import closing
import pypdfium2 as pdf,pypdfium2.raw as raw
import json,sys

sys.path.insert(0,str(Path(__file__).resolve().parent))
import pdf_readback as reader
import pdf_review as review
from semantic_assertions import OUT,digest

CJK = '--cjk' in sys.argv
if CJK:
    OUT = review.ROOT/'output/cjk'
LEDGER = review.ROOT/'migration'/('cjk-macos-arm64.json' if CJK else 'bookmarks-macos-arm64.json')


def outline(obj,scale):
    """把矢量轮廓投回字号坐标，去掉写入器在每个轮廓起点重复的零长度直线。"""
    from ctypes import c_float, byref
    matrix=obj.get_matrix()
    assert not matrix.b and not matrix.c
    points=[]
    for i in range(raw.FPDFPath_CountSegments(obj.raw)):
        seg=raw.FPDFPath_GetPathSegment(obj.raw,i)
        x,y=c_float(),c_float()
        assert raw.FPDFPathSegment_GetPoint(seg,byref(x),byref(y))
        kind=raw.FPDFPathSegment_GetType(seg)
        pt=x.value*matrix.a/scale,y.value*matrix.d/scale
        if kind==raw.FPDF_SEGMENT_LINETO and points and pt==points[-1][1:]:
            continue
        points.append((kind,*pt))
    left=min(x for _,x,_ in points)
    bottom=min(y for _,_,y in points)
    return [(t,x-left,y-bottom) for t,x,y in points]


def formula_geometry(item,docs):
    """按原式 80 个带下标项和 79 个加号，验证全部路径、独立换行、页面边界和链接热区。"""
    reflow=item['suite'].endswith('[reflow]')
    glyphs=[]
    for side in ('reference','rust'):
        file=OUT/'artifacts'/item['key']/(side+'.pdf')
        with closing(pdf.PdfDocument(file)) as doc,closing(doc[0]) as page:
            paths=list(page.get_objects(filter=[raw.FPDF_PAGEOBJ_PATH]))
            # 最后一条路径是链接下划线。
            assert len(paths)==240
            rects=[p.get_bounds() for p in paths[:-1]]
            outside=sum(x0<0 or y0<0 or x1>page.get_width() or y1>page.get_height() for x0,y0,x1,y1 in rects)
            if side=='reference':
                assert outside==(167 if reflow else 151)
                scale=abs(paths[0].get_matrix().a)
            else:
                assert outside==0
                scale=1.
            glyphs.append([outline(p,scale) for p in paths[:-1]])
            margin=page.get_width()-62.69291 if reflow else 160
    # 路径坐标以千分之一点序列化，两套写入器的闭合方式不同。
    for idx,(before,after) in enumerate(zip(*glyphs,strict=True)):
        assert len(before)==len(after),(idx,len(before),len(after))
        for (t,x,y),(u,a,b) in zip(before,after,strict=True):
            assert t==u and max(abs(x-a),abs(y-b))<.003,(idx,t,x,y,u,a,b)
    original,current=[d['pages'][0] for d in docs]
    coords=current['coords']
    assert len(coords)==8
    shift=48 if reflow else 240
    for i,((x,y),(a,b)) in enumerate(zip(original['coords'],coords,strict=True)):
        assert abs(x-a)<.001 and abs(y-b-(shift if i>=4 else 0))<.001
    [(url,(left,bottom,right,top))]=current['links']
    assert url=='https://example.com'
    for x,y in coords[4:]:
        assert left-.001<=x and x+10.5<=right+.001 and bottom<y<top
    lines=[]
    for idx,rect in enumerate(rects):
        x,y,a,b=rect
        assert coords[0][0]-.001<=x<a<=margin+.001 and top<y<b<coords[0][1]-2
        if not lines or x<lines[-1][-1][0]:
            # 不能把下标或单独的加号留在上一行末尾。
            assert idx==0 or idx%3==2
            lines.append([])
        else:
            assert x>lines[-1][-1][2]
        lines[-1].append(rect)
    assert len(lines)==(4 if reflow else 16)
    for upper,lower in zip(lines,lines[1:]):
        assert min(r[1] for r in upper)>max(r[3] for r in lower)
    return dict(paths=len(rects),lines=len(lines),restored=167 if reflow else 151)


def audit():
    """打印逐项差异供核实。仅在人工复核后另行登记被接受的页面指纹。"""
    review.DEST=OUT/'pages'
    review.DEST.mkdir(exist_ok=True)
    records={}
    views=defaultdict(list)
    for item in json.loads((OUT/'index.json').read_bytes()):
        if item['op']!='pdf':continue
        key=item['key']
        assert key not in records
        for side in ('reference','rust'):
            path=OUT/'artifacts'/key/(side+'.pdf')
            assert digest(path.read_bytes())==item[side]
            reader.capture((path,item[side]))
        report=reader.compare((item['reference'],item['rust']))
        assert report['counts']==[item['pages']]*2
        assert report['metadata'] and not report['reading'] and not report['content']
        docs=[json.loads((reader.CACHE/h/'record.json').read_bytes())for h in report['sha']]
        label=item['suite'].split('::')[-1]
        for page in report['pages']:
            i=page['index']
            rgb=tuple(d['pages'][i]['rgb'] for d in docs)
            assert not any(k+'_diff' in page for k in ('visible','size','rotation','pixels'))
            assert page['links'][0]==page['links'][1]
            for x,y in zip(*(d['pages'][i]['links']for d in docs),strict=True):
                if isinstance(x[0],str):assert x[0]==y[0]
                else:assert x[0][:2]==y[0][:2]
            if CJK and label.startswith('test_public_render_preserves_vectors_links_and_input['):
                assert i==0 and review.reasons(page)==['position','links','paint']
                page['formula']=formula_geometry(item,docs)
            elif '--inspect' not in sys.argv:
                assert not review.reasons(page),(key,i,review.reasons(page))
            if rgb[0]!=rgb[1] or review.reasons(page):
                views[rgb].append(dict(page=i,sha=report['sha'],label=label,reasons=review.reasons(page)))
        records[key]=dict(suite=item['suite'],**report)
    assert len(records)==(5 if CJK else 11)
    sheets=review.cards(views)
    (OUT/'pages/report.json').write_text(json.dumps(dict(records=records,views=sheets),indent=1))
    pages=[p for r in records.values() for p in r['pages']]
    print(len(pages),'pages',sum(p['links'][0]for p in pages),'links',sum(p['rgb']for p in pages),'same RGB',len(views),'pairs')
    print([(p['index'],p.get('coords'),p.get('visual'),review.reasons(p)) for p in pages if not p['rgb']][:16])
    evidence={k:[v['sha'],v['counts']] for k,v in records.items()}
    actual=dict(documents=evidence,views=[s['rgb']for s in sheets])
    (OUT/'pages/fingerprints.json').write_text(json.dumps(actual,indent=1))
    if '--inspect' not in sys.argv:
        ledger=json.loads(LEDGER.read_bytes())
        assert ledger['evidence']==actual
        assert len(ledger['notes'])==len(sheets) and all(ledger['notes'])


if __name__=='__main__':
    audit()
