"""OFD 源场景和导出 PDF 分别逐页复核。输入页数与重排后页数互不假定。"""
import sys
import io
import re
import base64
import json
import argparse
from collections import Counter,defaultdict
from functools import lru_cache
from pathlib import Path

from PIL import Image,ImageDraw,ImageFont
from pypdf import PdfReader
sys.path.insert(0,str(Path(__file__).resolve().parent))
from check_pdf import ROOT,digest,fingerprint
from pdf_lines import verify_segments
from corpus_pdf import read
import pdf_review as view

BASE=ROOT/'output/M6-ofd-corpus'
RAW=ROOT/'output/native/ofd-scenes'
DEST=BASE/'review'
LEDGER=ROOT/'migration/ofd-visual-macos-arm64.json'


def fractions(page,original):
    """逐条读取 Tj 字宽，小数残差仅在两种字体或位置指令之间改变后续字形的横坐标。"""
    for args,op in page.get_contents().operations:
        if op in (b'Tm',b'T*'):x=0.
        if op==b'Tf':
            font=page['/Resources']['/Font'][args[0]]
            size=float(args[1])
        if op!=b'Tj':continue
        data=args[0].original_bytes
        if not original:
            yield len(data)//(2 if '/DescendantFonts' in font else 1)
            continue
        for n in data:
            yield x
            if '/Widths'in font:
                x+=float(font['/Widths'][n])%1*size*.001


def glyph_stream(page):
    """按原始绘制顺序比较 ToUnicode，防止 PDFium 按文本块执行双向排序造成假差异。"""
    maps={}
    for key,f in page['/Resources']['/Font'].items():
        if '/ToUnicode' in f:
            data=f['/ToUnicode'].get_data()
            assert b'beginbfchar'in data and b'beginbfrange'not in data
            maps[key]={bytes.fromhex(a.decode()):bytes.fromhex(b.decode()).decode('utf-16-be')for a,b in re.findall(rb'<([0-9A-Fa-f]+)>\s+<([0-9A-Fa-f]+)>',data.split(b'beginbfchar')[1])}
    for args,op in page.get_contents().operations:
        if op==b'Tf':
            key=args[0]
            font=page['/Resources']['/Font'][key]
            step=2 if '/DescendantFonts'in font else 1
        if op==b'Tj':
            raw=args[0].original_bytes
            for i in range(0,len(raw),step):
                glyph=raw[i:i+step]
                yield maps[key][glyph] if key in maps else glyph.decode('cp1252')


def widths(paths,docs):
    """按 Rust 文字指令分段重算累积舍入，验证每一处横向变化及竖向不变性。"""
    maximum=residual=0.
    readers=[PdfReader(path)for path in paths]
    for i,(old,new)in enumerate(zip(*(p.pages for p in readers),strict=True)):
        assert list(glyph_stream(old))==list(glyph_stream(new))
        digits=iter(fractions(old,True))
        dx=[]
        for size in fractions(new,False):
            dx.extend([next(digits)]*size)
            for _ in range(size-1):next(digits)
        assert next(digits,None)is None
        for (x,y),(u,v),e in zip(*(d['pages'][i]['coords'] for d in docs),dx,strict=True):
            maximum=max(maximum,abs(u-x))
            residual=max(residual,abs(u-x-e),abs(y-v))
    return round(maximum,6),round(residual,6)


@lru_cache(maxsize=128)
def font(size,cjk):
    """使用固定的随包字体在原始字形基线上描字，此图只用来检查场景几何。"""
    return ImageFont.truetype(str(ROOT/('output/runtime/resources/fonts/DroidSansFallbackFull.ttf' if cjk else 'resources/pdf/DejaVuSans.ttf')),size,layout_engine=ImageFont.Layout.BASIC)


def scene(raw):
    """用相同投影分别重建两侧的页面证据，保留图像、表格轴线、任意旋转文字和模板。"""
    (x,y,w,h),_,lines,axes,images,_=raw
    scale=950/max(w-x,h-y)
    im=Image.new('RGB',(round((w-x)*scale),round((h-y)*scale)),'white')
    draw=ImageDraw.Draw(im)

    def point(a,b):
        """把相对于物理页原点的毫米值转换为检查图坐标。"""
        return round((a-x)*scale),round((b-y)*scale)

    items=[(l[4],'line',l)for l in lines]+[(a[-1],'axis',a)for a in axes]+[(p[1],'image',p)for p in images]
    for _,kind,item in sorted(items,key=lambda row:row[0]):
        if kind=='line':
            text,box,angle,size,_,_,template,*_=item
            n=max(3,min(128,round(size*scale)))
            for c,(a,b)in zip(text,item[-1],strict=True):
                f=font(n,ord(c)>0x2fff)
                rgb='#452685' if template is not None else '#142337'
                i,j=point(a,b)
                if angle==0:
                    draw.text((i,j),c,font=f,anchor='ls',fill=rgb)
                else:
                    tile=Image.new('RGBA',(4*n,4*n))
                    ImageDraw.Draw(tile).text((2*n,2*n),c,font=f,anchor='ls',fill=rgb)
                    tile=tile.rotate(-angle,resample=Image.Resampling.BICUBIC)
                    im.paste(tile,(i-2*n,j-2*n),tile)
        else:
            a,b,c,d=item[0]
            l,t=point(a,b)
            r,u=point(c,d)
            if kind=='axis':
                draw.rectangle((l,t,r,u),fill='#25778c')
            elif item[-1]:
                with Image.open(io.BytesIO(base64.b64decode(item[-1].split(',',1)[1])))as picture:
                    layer=picture.convert('RGBA').resize((max(1,r-l),max(1,u-t)),Image.Resampling.LANCZOS)
                    im.paste(layer,(l,t),layer)
    return im


def sheet(pairs,prefix):
    """把每个旧版与 Rust 页面紧邻放置，输出实际像素对照和缩略图索引。"""
    for i,(title,images)in enumerate(pairs):
        if i%12==0:canvas=Image.new('RGB',(1240,934),'#e6e9ee')
        x,y=4+310*(i%4),3+310*(i%12//4)
        ImageDraw.Draw(canvas).text((x,y),f'{i:02} {title}',fill='black')
        for side,im in enumerate(images):
            im=im.copy()
            im.thumbnail((150,286),Image.Resampling.LANCZOS)
            canvas.paste(im,(x+side*152,y+16))
        if i%12==11 or i==len(pairs)-1:canvas.save(DEST/f'{prefix}-{i//12}.png')


def audit_pdf(key,binary,stats,views,show):
    """逐页检查实际输出内容，所有变化均保留精确指纹。"""
    assert binary['metadata'] and binary['counts'][0]==binary['counts'][1]==len(binary['pages'])
    paths=[BASE/'products'/key/n for n in ('reference.pdf','pdf/out.pdf')]
    docs=[]
    for sha,path in zip(binary['sha'],paths,strict=True):
        assert digest(path.read_bytes())==sha
        docs.append(read(view.CACHE/sha/'record.json'))
    for i,(l,r,p)in enumerate(zip(*(doc['pages']for doc in docs),binary['pages'],strict=True)):
        assert p['index']==i
        stats['pdf_pages']+=1
        stats['characters']+=len(l['visible'])
        stats['same_pdf_rgb']+=l['rgb']==r['rgb']
        for field in ['size','rotation','pixels','paths']:
            assert l[field]==r[field],(key,i,field)
        if l['visible']!=r['visible']:
            src=json.dumps(read(BASE/'parse'/key/'bundle/middle.json')['pages'],ensure_ascii=False)
            for a,b in zip(l['visible'],r['visible'],strict=True):
                if a==b:continue
                assert a=='\0' and b=='￥' and b in src
                stats['recovered']+=1
        elif l['objects']!=r['objects']:
            assert key.startswith('ofd-bfb11cbcab') and Counter(l['objects'])==Counter(r['objects'])
            stats['rtl_groups']+=1
        for field in ['links','images']:
            for a,b in zip(l[field],r[field],strict=True):
                assert a[:-1]==b[:-1] and view.delta(a[-1],b[-1])<=.00013,(key,i,field,a,b)
                stats[field]+=1
        if any(p['paths']):
            lines,backgrounds,changed=verify_segments(paths,i)
            assert not changed
            stats['segments']+=lines
            stats['backgrounds']+=backgrounds
        why=view.reasons(p)
        if 'position'in why:
            assert key.startswith('ofd-bfb11cbcab')
        if why:views[l['rgb'],r['rgb']].append(dict(label=key,page=i,sha=binary['sha'],reasons=why))
        images=[]
        for sha,pair in zip(binary['sha'],(l,r),strict=True):
            with Image.open(view.CACHE/sha/f'{i}.png')as f:
                im=f.convert('RGB')
                assert digest(im.tobytes())==pair['rgb']
                im.thumbnail((151,287))
                images.append(im)
        show.append((f'{key[:15]} p{i+1}',images))
    if key.startswith('ofd-bfb11cbcab'):
        peak,err=widths(paths,docs)
        assert err<.0002,(peak,err)
        stats.update(max_dx=peak,rounding_residual=err)
    return fingerprint([binary,*docs])


def main():
    """初次生成对照图，后续只有逐页结果与人工复核签名一致才通过。"""
    parser=argparse.ArgumentParser()
    parser.add_argument('--review',action='store_true')
    args=parser.parse_args()
    if args.review:DEST.mkdir(exist_ok=True)
    rows=read(BASE/'chain.json')
    assert not any(rows[k] for k in ('errors','differences','failures'))
    assert len(rows['totals'])==7 and set(rows['totals'].values())=={36}
    cases={r['key']:r['formats']['pdf']['binary']for r in rows['records']}
    assert len(cases)==36
    views=defaultdict(list)
    source,pdfs=[],[]
    entries={}
    stats=Counter()
    for row in read(RAW.parent/'ofd-real/sources.json')['documents']:
        h,k=row['digest'],row['id']
        a,b=read(RAW/h),read(RAW/'rust'/h)
        if type(a[0])==str:
            assert k not in cases and a==b
            stats['source_errors']+=1
            entries[k]=dict(error=fingerprint([h,a]))
            continue
        photos=[]
        for i,(l,r)in enumerate(zip(a,b,strict=True)):
            images=[scene(p)for p in (l,r)]
            assert images[0].size==images[1].size and images[0].tobytes()==images[1].tobytes()
            stats['source_pages']+=1
            photos.append(digest(images[0].tobytes()))
            source.append((f'{k[:15]} p{i+1}',images))
        entries[k]=dict(source=fingerprint([h,a,b]),scene=photos,pdf=audit_pdf(k,cases[k],stats,views,pdfs))
    result=dict(digest=fingerprint(entries),counts=stats,entries=entries,focus=[dict(rgb=rgb,refs=refs) for rgb,refs in views.items()])
    (BASE/'pdf-audit.json').write_text(json.dumps(result,indent=1))
    print(stats,'focus',len(views),flush=True)
    if args.review:
        view.DEST=DEST
        view.cards(views)
        sheet(source,'source')
        sheet(pdfs,'pages')
    ledger=read(LEDGER)if LEDGER.exists()else {}
    if ledger.get('digest')!=result['digest']:sys.exit('需重新检查实页与变化区域')
    assert ledger['counts']==stats
    for (rgb,refs),entry in zip(views.items(),ledger['views'],strict=True):
        assert list(rgb)==entry['rgb'] and refs==entry['refs'] and entry['decision']
    print(len(entries),'OFD inputs reviewed')


if __name__=='__main__':
    main()
