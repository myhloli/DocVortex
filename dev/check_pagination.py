"""独立回读长图 PDF，对比资源、内容矩阵、逐像素/编码流、渲染及逆拼接，不使用 Rust 读端。"""
from collections import Counter
from hashlib import sha256
from io import BytesIO
import json
from pathlib import Path
import sys
import zlib
from PIL import Image,ImageDraw
from pypdf import PdfReader
import pypdfium2 as pdfium
from docvortex.document.pdf import initialize_pdfium_runtime

ROOT=Path(__file__).resolve().parents[1]
P=ROOT/'output/native/pagination'


def read(p):
    """输入均为冻结记录和独立运行的结果。"""
    return json.loads(p.read_bytes())


def digest(data):
    """对原始字节、解码像素等进行全量校验。"""
    return sha256(data).hexdigest()


def page_spec(page):
    """独立提取页面几何、内容、色彩声明和实际图像流。"""
    xs=page['/Resources']['/XObject']
    assert len(xs)==1
    name=next(iter(xs))
    x=xs[name]
    assert x['/Subtype']=='/Image' and x['/BitsPerComponent']==8
    f=x['/Filter']
    color=x['/ColorSpace']
    icc=None
    if isinstance(color,list):
        assert color[0]=='/ICCBased'
        stream=color[1].get_object()
        assert stream['/N']==3 and stream['/Alternate']=='/DeviceRGB'
        icc=digest(stream.get_data())
    else:assert color=='/DeviceRGB'
    spec=dict(size=(x['/Width'],x['/Height']),box=list(page.mediabox),crop=list(page.cropbox),
              command=page.get_contents().get_data().split(),fold=page.get('/DocVortexFoldPanel'),
              icc=icc,intent=x.get('/Intent'),name=name,filter=f)
    assert f in ('/FlateDecode','/DCTDecode')
    data=zlib.decompress(x._data) if f=='/FlateDecode' else x._data
    return spec,data


def render(page):
    """用独立 PDFium 渲染整页，限制预览外接矩形，另用原分辨率流做像素核验。"""
    bitmap=page.render(scale=min(1.,512/max(page.get_size())))
    try:return bitmap.to_pil().convert("RGB").copy()
    finally:bitmap.close()


def card(group,i,j,pair):
    """留存少数代表页的左右对照以供肉眼核验。"""
    out=Image.new('RGB',(1050,544),'#dddddd')
    draw=ImageDraw.Draw(out)
    for side,im in enumerate(pair):
        draw.text((side*525+12,4),f"{group} {i} page {j+1}  "+['v0.11.2','Rust'][side],fill='black')
        out.paste(im,(side*525+(525-im.width)//2,23+(512-im.height)//2))
    out.save(P/'views'/f'{group}-{i}-{j}.png')


def compare(group,i,row,ids,stats):
    """逐张回读两侧 PDF 并复核无损切片可无缝恢复源 RGB。"""
    plan=row['plan']
    files=[(P/folder/key).read_bytes()for key,folder in zip(ids,['blobs','rust/blobs'],strict=True)]
    assert list(map(digest,files))==list(ids)
    readers=[PdfReader(BytesIO(v),strict=True)for v in files]
    rects=row['rects']
    axis=plan.get('axis','y')
    encoding=plan['pixel_encoding']
    panels=[]
    whole=sha256()
    with pdfium.PdfDocument(files[0])as old,pdfium.PdfDocument(files[1])as new:
        assert len(old)==len(new)==len(rects)
        for j,(x0,y0,x1,y1) in enumerate(rects):
            spec,a=page_spec(readers[0].pages[j])
            other,b=page_spec(readers[1].pages[j])
            assert spec==other,(group,i,j,spec,other)
            assert spec['size']==(x1-x0,y1-y0)
            assert bool(spec['fold'])==(axis=='x') and spec['icc']==plan.get('normalized_icc_sha256')
            assert a==b,(group,i,j,encoding,len(a),len(b),digest(a),digest(b))
            if encoding=='flate_rgb':
                assert len(b)==3*(x1-x0)*(y1-y0)
                if axis=='x':panels.append((3*(x1-x0),b))
                else:whole.update(b)
            if encoding=='passthrough_jpeg':assert digest(b)==plan['source_sha256']
            left,right=old[j],new[j]
            assert left.get_size()==right.get_size() and left.get_rotation()==right.get_rotation()
            pair=list(map(render,(left,right)))
            left.close()
            right.close()
            assert pair[0].size==pair[1].size and pair[0].tobytes()==pair[1].tobytes(),(group,i,j)
            stats[encoding]+=1
            stats['page_pixels']+=(x1-x0)*(y1-y0)
            if (group=='real'and (axis=='x' or (j in (0,len(rects)//2,len(rects)-1)and (i==0 or len(rects)>50)))) or (group=='tests' and j==0 and i in (3,15,167,202)):
                card(group,i,j,pair)
    if panels:
        for y in range(plan['height_px']):
            for stride,pixels in panels:whole.update(pixels[y*stride:(y+1)*stride])
    if encoding=='flate_rgb':
        assert whole.hexdigest()==plan['normalized_sha256'],(group,i)
        stats['lossless_reconstructed']+=1


def main():
    """重复输出按双方文件哈希去重，所有调用仍逐项核验身份和错误。"""
    initialize_pdfium_runtime()
    (P/'views').mkdir(exist_ok=True)
    for group in sys.argv[1:]or ('tests','real'):
        rows=read(P/(group+'.json'))
        report=read(P/(group+'-report.json'))
        seen=set()
        stats=Counter()
        assert report['calls']==len(rows) and not report['failures']
        for i,r in enumerate(rows):
            row=r.get('out')
            rust=read(P/'rust'/group/f"{i}.json").get("out")
            if not row or not row.get('plan'):
                assert row==rust
                continue
            ids=(row['pdf'],rust['pdf'])
            assert row['canonical']==rust['canonical']and row['sha']==rust['sha']
            stats['plans']+=1
            stats['pages']+=len(row['rects'])
            if ids not in seen:
                seen.add(ids)
                compare(group,i,row,ids,stats)
        summary=dict(group=group,calls=len(rows),unique_outputs=len(seen),**stats)
        print(summary,flush=True)
        (P/(group+'-pdf.json')).write_text(json.dumps(dict(summary=summary,pairs=sorted(seen)),indent=2))


if __name__=="__main__":main()
