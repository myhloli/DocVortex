"""独立回读长页 PDF。全量核验逐页文字、几何、矢量资源和两档实际渲染。"""
from collections import Counter
from contextlib import closing
from io import BytesIO
import json
import math
from pathlib import Path
import sys
from pypdf import PdfReader
from pypdf.generic import NullObject
import numpy as np
import pypdfium2 as pdfium
sys.path.insert(0,str(Path(__file__).resolve().parent))
from check_pagination import P,read,digest,card,initialize_pdfium_runtime


def observe(page):
    """使用 PDFium 读取真实可见文本，保留每个字符的原始定位。"""
    with closing(page.get_textpage()) as text:
        chars=text.get_text_bounded()
        origins=[]
        for i in range(text.count_chars()):
            try:origins.append(text.get_charbox(i))
            except pdfium.PdfiumError:origins.append([0]*4)
    return chars,np.asarray(origins),page.get_size(),page.get_rotation()


def render(page,scale):
    """包含注释的 RGB 全图每个像素均参与比较。"""
    with closing(page.render(scale=scale,draw_annots=True))as bm:return bm.to_pil().convert('RGB').copy()


def resources(page):
    """比较资源名、字体种类、图片尺寸、表单类型和图层，不依赖内部编号。"""
    res=page.get('/Resources',{})
    res=res.get_object()if res else {}
    out={}
    for category in ('/Font','/XObject','/Pattern','/ExtGState','/Properties'):
        table=res.get(category)
        if table is None or isinstance(table.get_object(),NullObject):continue
        for name,obj in table.get_object().items():
            item=obj.get_object()
            if not isinstance(item,dict):
                out[category+name]=[type(item).__name__,str(item)]
                continue
            out[category+name]=[str(item.get(k,''))for k in ('/Subtype','/BaseFont','/Width','/Height','/PatternType')]
    return out


def main():
    """回读所有成功派生文件，原件透传与身份字段由同次 Rust 回放严格检查。"""
    initialize_pdfium_runtime()
    rows=read(P/'long.json')
    report=read(P/'long-report.json')
    assert report['count']==len(rows)and not report['failures']
    stats=Counter()
    changes=[]
    (P/'views').mkdir(exist_ok=True)
    for i,row in enumerate(rows):
        v=row.get('out')or{}
        if v.get('status')!='prepared':continue
        actual=read(P/f'rust/long/{i}.json')
        files=[(P/'blobs'/v['pdf']).read_bytes(),(P/'rust/blobs'/actual['pdf']).read_bytes()]
        assert [digest(f) for f in files]==[v['pdf'],actual['pdf']]
        stats['outputs']+=1
        docs=[PdfReader(BytesIO(f))for f in files]
        for key in ('/Title','/Author','/Subject','/Keywords','/Creator'):
            assert len({str((d.metadata or {}).get(key,''))for d in docs})==1,(i,key)
        with pdfium.PdfDocument(files[0])as old,pdfium.PdfDocument(files[1])as new:
            assert len(old)==len(new)==len(v['page_mappings'])
            for j in range(len(old)):
                stats['pages']+=1
                stats[v['page_mappings'][j]['strategy']]+=1
                pages=[d.pages[j]for d in docs]
                specs=[resources(p) for p in pages]
                for k in ('/MediaBox','/CropBox'):
                    boxes=[list(map(float,p.get(k,p.mediabox)))for p in pages]
                    if not np.allclose(*boxes,atol=0.0001,rtol=0):changes.append([i,j,k,boxes])
                if specs[0]!=specs[1]:changes.append([i,j,'resources',list(set(specs[0])^set(specs[1]))])
                with closing(old[j])as a,closing(new[j])as b:
                    x,y=observe(a),observe(b)
                    if x[0]!=y[0]:changes.append([i,j,'text',len(x[0]),len(y[0])])
                    if x[1].shape!=y[1].shape or not np.allclose(x[1],y[1],atol=0.001,rtol=0):changes.append([i,j,'chars',len(x[1]),len(y[1])])
                    if x[2:]!=y[2:]:changes.append([i,j,'geometry',x[2:],y[2:]])
                    stats['chars']+=len(x[1])
                    for scale in (min(1.,512/max(x[2])),min(2.,1536/max(x[2]))):
                        pair=tuple(render(p,scale)for p in (a,b))
                        stats['pixels']+=math.prod(pair[0].size)
                        if pair[0].tobytes()!=pair[1].tobytes()or pair[0].size!=pair[1].size:
                            changes.append([i,j,'pixels',scale,pair[0].size,pair[1].size])
                            for im in pair:im.thumbnail((512,512))
                            card('long-diff',i,j,pair)
                        elif max(pair[0].size)<=512 and i in (34,107,116,122,154,173,197) and j in (0,len(old)//2):
                            card('long',i,j,pair)
        if i%10==0:print(i,len(changes),flush=True)
    print(stats,len(changes),changes[:5])
    (P/'long-pdf.json').write_text(json.dumps(dict(summary=stats,differences=changes),indent=1))
    assert stats['outputs']==report['outputs']and not changes


if __name__=='__main__':main()
