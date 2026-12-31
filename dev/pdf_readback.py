"""按字节指纹去重回读 PDF，记录逐页对象、可见字符位置、链接和实际 RGB 渲染。"""
from concurrent.futures import ProcessPoolExecutor
import ctypes
from hashlib import sha256
from pathlib import Path
import json
import os
import sys
import numpy as np
from PIL import Image,ImageChops
from pypdf import PdfReader
import pypdfium2 as pdfium
import pypdfium2.raw as raw
from docvortex.document.pdf import initialize_pdfium_runtime

sys.path.insert(0,str(Path(__file__).resolve().parent))
from binary_checks import OUTPUT,DIRECT,digest,diff

CACHE=OUTPUT/'pdf-readback'
CACHE.mkdir(exist_ok=True)
VERSION=1


def documents():
    """验证基线指纹，未生成及被拒绝的产物与成功导出分开登记。"""
    reports={v['case']+'.'+v['name']:v for v in json.loads((OUTPUT/'rust/default.pdf_reflow.pdf_original.pdf.json').read_text())}
    for path in sorted((OUTPUT/'reference').glob('*/manifest.json')):
        key=path.parent.name
        manifest=json.loads(path.read_text())
        for variant in ('default','reflow','original'):
            name=variant+'.pdf'
            new=reports[key+'.'+name]
            if name not in manifest:
                yield key,variant,None,None,'pending'
                continue
            expected=manifest[name]
            yield key,variant,(path.parent/name,expected),(OUTPUT/'rust'/key/name,new),'sdk'
    direct={v['id']:v for v in json.loads((DIRECT/'rust/pdf.json').read_text())}
    for case in json.loads((DIRECT/'cases.json').read_text()):
        if case['suffix']!='pdf':
            continue
        key=case['id']
        yield 'case-'+key[:10],'default',(DIRECT/'pdf'/case.get('sha256','none'),case),(DIRECT/'rust/pdf'/key,direct[key]),'direct'


def links(page,ids):
    """保留链接类型、实际目标页和点击区域，排除写入器分配的内部对象号。"""
    result=[]
    for ref in page.get('/Annots',[]):
        a=ref.get_object()
        assert a['/Subtype']=='/Link'
        target=a.get('/Dest') or a.get('/A',{}).get('/D')
        dest=([ids[target[0].idnum],str(target[1])]+[None if v is None or type(v).__name__=='NullObject' else float(v) for v in target[2:]]) if target else a['/A']['/URI']
        result.append([dest,[float(v) for v in a['/Rect']]])
    return result


def page_info(page,folder,i):
    """分别读取对象流与阅读器文本，标记提取器补入的空白和所有可见字形位置。"""
    tp=page.get_textpage()
    direct=[]
    images=[]
    paths=0
    for obj in page.get_objects(textpage=tp):
        if obj.type==raw.FPDF_PAGEOBJ_TEXT:
            direct.append(obj.extract())
        elif obj.type==raw.FPDF_PAGEOBJ_IMAGE:
            bmp=obj.get_bitmap()
            img=bmp.to_pil().convert('RGBA')
            images.append([list(obj.get_px_size()),digest(img.tobytes()),list(obj.get_bounds())])
            bmp.close()
        elif obj.type==raw.FPDF_PAGEOBJ_PATH:
            paths+=1
    text=[]
    coords=[]
    x=ctypes.c_double()
    y=ctypes.c_double()
    for j in range(tp.count_chars()):
        c=chr(raw.FPDFText_GetUnicode(tp,j))
        if c.isspace() or raw.FPDFText_IsGenerated(tp,j):
            continue
        if not raw.FPDFText_GetCharOrigin(tp,j,x,y):
            raise ValueError((i,j))
        text.append(c)
        coords.append([round(x.value,4),round(y.value,4)])
    visible=''.join(text)
    full=tp.get_text_range()
    tp.close()
    scale=min(1.25,2200/max(page.get_size()))
    bm=page.render(scale=scale)
    image=bm.to_pil().convert('RGB')
    image.save(folder/f'{i}.png',compress_level=2)
    bm.close()
    return dict(size=page.get_size(),rotation=page.get_rotation(),paths=paths,images=images,objects=''.join(direct),
                visible=visible,text=full,coords=coords,rgb=digest(image.tobytes()),pixels=image.size)


def capture(path_hash):
    """逐文档使用两套独立读端，内容相同的二进制共享完全相同的回读记录。"""
    path,key=path_hash
    folder=CACHE/key
    folder.mkdir(exist_ok=True)
    record=folder/'record.json'
    if record.exists() and json.loads(record.read_text())['version']==VERSION:
        return key
    initialize_pdfium_runtime()
    ref=PdfReader(path)
    mapping={page.indirect_reference.idnum:i for i,page in enumerate(ref.pages)}
    info=dict(version=VERSION,sha256=key,metadata={k:str(v) for k,v in ref.metadata.items()},pages=[])
    with pdfium.PdfDocument(path.read_bytes()) as doc:
        assert len(doc)==len(ref.pages)
        for i,page in enumerate(doc):
            data=page_info(page,folder,i)
            data['links']=links(ref.pages[i],mapping)
            info['pages'].append(data)
            page.close()
    tmp=record.with_suffix('.tmp')
    tmp.write_text(json.dumps(info,ensure_ascii=True))
    tmp.replace(record)
    return key


def compare(pair):
    """逐页采集所有实质差异，未裁决的记录不按阈值静默消除。"""
    left,right=pair
    a,b=[json.loads((CACHE/k/'record.json').read_text()) for k in pair]
    def metadata(data):
        """仅排除写入库名称，时间戳和标题仍须一致。"""
        return {k:v for k,v in data['metadata'].items() if k!='/Producer'}
    pages=[]
    for i,(l,r) in enumerate(zip(a['pages'],b['pages'])):
        v=dict(index=i,chars=[len(l['visible']),len(r['visible'])],images=[len(l['images']),len(r['images'])],paths=[l['paths'],r['paths']],links=[len(l['links']),len(r['links'])])
        for name in ('text','objects','visible'):
            if l[name]!=r[name]:
                v[name+'_diff']=diff(l[name],r[name])
        if l['visible']==r['visible'] and l['coords']:
            delta=np.abs(np.array(l['coords'])-np.array(r['coords'])).max(axis=1)
            v['coords']=[round(float(delta.max()),5),int((delta>0.01).sum()),int((delta>0.25).sum())]
        for key in ('size','rotation','pixels','links','images'):
            if l[key]!=r[key]:
                v[key+'_diff']=[l[key],r[key]]
        v['rgb']=l['rgb']==r['rgb']
        if not v['rgb'] and l['pixels']==r['pixels']:
            with Image.open(CACHE/left/f'{i}.png') as x,Image.open(CACHE/right/f'{i}.png') as y:
                d=np.asarray(ImageChops.difference(x,y)).max(axis=2)
                ink=np.asarray(ImageChops.darker(x,y)).min(axis=2)<245
                v['visual']=[int((d>0).sum()),int((d>32).sum()),int(ink.sum()),round(float(d.mean()),5)]
        pages.append(v)
    def full(data,key):
        """全篇字符顺序独立于分页差异记录，移除可单独检查的阅读器空白。"""
        return ''.join(c for p in data['pages'] for c in p[key] if not c.isspace())
    return dict(sha=list(pair),metadata=metadata(a)==metadata(b),counts=[len(d['pages']) for d in (a,b)],
                content=diff(full(a,'objects'),full(b,'objects')),reading=diff(full(a,'visible'),full(b,'visible')),pages=pages)


def main():
    """只处理身份相符的真实文件，未结束的基线工作始终保持待验。"""
    paths={}
    index={}
    skipped=[]
    for key,variant,base,rust,kind in documents():
        label=key+'.'+variant
        if kind=='pending' or 'error' in base[1] or 'error' in rust[1]:
            skipped.append([label,kind if kind=='pending' else 'error'])
            continue
        pair=[]
        large=key=='pressure-csv-10000x10'
        for path,row in (base,rust):
            key=digest(path.read_bytes())
            assert key==row['sha256'],path
            if not large:
                paths[key]=path
            pair.append(key)
        if large:
            skipped.append([label,"pressure"])
            continue
        index.setdefault(tuple(pair),[]).append(label)
    print('pairs',sum(map(len,index.values())),len(index),'files',len(paths),'skipped',len(skipped),flush=True)
    with ProcessPoolExecutor(max_workers=6) as pool:
        for i,_ in enumerate(pool.map(capture,zip(paths.values(),paths))):
            if i%50==0:print('read',i,flush=True)
        results=[dict(labels=names,**v) for names,v in zip(index.values(),pool.map(compare,index))]
    (OUTPUT/'pdf-pages.json').write_text(json.dumps(dict(skipped=skipped,results=results),indent=2))
    print('unique pairs',len(results),'pages',sum(len(v['pages']) for v in results),'content diffs',sum(v['content'] is not None for v in results),'count diffs',sum(v['counts'][0]!=v['counts'][1] for v in results))


if __name__=='__main__':
    main()
