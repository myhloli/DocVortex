"""独立采集布局标注和重开后 PDF 页面。对照实际绘制像素、原件文字、链接、表单与页面字典。"""
from pathlib import Path
import sys,os,json
from hashlib import sha256
import docvortex.visualization as view
from docvortex.schema import PageInfo
import pytest
import pypdfium2 as pdfium
from pypdf import PdfReader
import numpy as np
sys.path.insert(0,str(Path(__file__).resolve().parent))
from pdf_native_reference import P,ORACLE,ROOT,read,encode
dest=P/'overlay'

def capture():
    """捕获原版公开 API 的实际调用，保留负坐标、页框偏移和错误输入。"""
    base=ORACLE/'source'
    dest.mkdir(exist_ok=True)
    original=view.render_layout_pdf
    cases=[]
    def record(data,pages,*,page_indices=None):
        """跳过只有 Python 动态类型才能表达的模拟输入，另在 Rust 测试核对类型边界。"""
        try:result=original(data,pages,page_indices=page_indices)
        except (ValueError,TypeError) as e:
            if 'unique'not in str(e)and 'length'not in str(e):raise
            result=None
            message=str(e)
        key=f'{len(cases):03d}'
        item=dict(key=key,source=os.environ.get('PYTEST_CURRENT_TEST','fixed').split(' (call)')[0],indices=page_indices,pages=[p.model_dump(mode="json",exclude_none=True)for p in pages])
        (dest/(key+'-source.pdf')).write_bytes(data)
        if result is None:
            item['error']=message
            cases.append(item)
            raise ValueError(message)
        item['regions']=view.collect_layout_regions(pages)
        (dest/(key+'-reference.pdf')).write_bytes(result)
        cases.append(item)
        return result
    view.render_layout_pdf=record
    os.chdir(base)
    code=pytest.main(['-q','-p','no:cacheprovider','tests/unittest/test_pdf_visualization.py'])
    if code:sys.exit(code)
    for row in read(P/'fixed/index.json'):
        src=ROOT/row['path']
        reference=ORACLE/'reference'/src.stem/'record.json'
        if not reference.is_file():continue
        v=read(reference)
        if not v.get('middle'):continue
        from docvortex import load_bundle
        pages=load_bundle(reference.parent/'bundle').middle_json.pages
        record(src.read_bytes(),pages)
    (dest/'index.json').write_bytes(encode(cases))
    print(len(cases),'calls',sum('error'in row for row in cases),'errors',sum(len(row.get('regions',[]))for row in cases),'regions',sum(row['source']=='fixed'for row in cases),'fixed')

def content(path):
    """由另一实现解析页面字典和原始交互对象，忽略被重新分配的内部资源号。"""
    reader=PdfReader(path)
    fields=reader.get_fields()or{}
    result=[sorted(reader.root_object.keys()),sorted((k,str(v.get('/V')))for k,v in fields.items())]
    for page in reader.pages:
        ann=[]
        for obj in (page.get('/Annots')or[]):
            a=obj.get_object()
            action=a.get('/A')
            uri=action.get_object().get('/URI') if action else None
            ann.append([a.get('/Subtype'),str(uri),tuple(a.get('/Rect')or[])])
        result.append([list(page.mediabox),list(page.cropbox),page.rotation,page.get('/UserUnit',1),ann])
    return result

def pixels(doc,k,scale):
    """用固定 PDFium 实际绘制含表单外观的页面并回读字符。"""
    page=doc[k]
    text=page.get_textpage()
    bitmap=page.render(scale=scale)
    try:
        image=bitmap.to_pil().convert("RGB")
        return text.get_text_bounded(),np.asarray(image)
    finally:
        bitmap.close()
        text.close()
        page.close()

def check():
    """任何文本、目录、标注或像素差异都单独记录。"""
    cases=read(dest/'index.json')
    report=dict(invalid_preserved=0,pages=0,pixels=0,chars=0,links=0,forms=0,differences=[])
    for row in cases:
        if 'error'in row:continue
        key=row['key']
        paths=[dest/(key+'-'+v+'.pdf')for v in ('reference','rust')]
        try:
            old,new=map(content,paths)
            if old!=new:report['differences'].append([key,'catalog',str(old)[:210],str(new)[:210]])
            report['forms']+=len(old[1])
            report['links']+=sum(len(v[-1])for v in old[2:])
        except Exception as error:
            report['differences'].append([key,'error',str(error)])
        if 'invalid_visible_box' in row['source'] or 'unmarked_pages' in row['source']:
            data=[PdfReader(p).pages[0].get_contents().get_data()for p in [dest/(key+'-source.pdf'),*paths]]
            assert data[0]==data[1]==data[2],key
            if 'invalid_visible_box' in row['source']:
                report['invalid_preserved']+=1
                continue
        if 'unreadable_info' in row['source']:
            assert '/Info'not in PdfReader(paths[1]).trailer
        with pdfium.PdfDocument(paths[0])as left,pdfium.PdfDocument(paths[1])as right:
            left.init_forms()
            right.init_forms()
            assert len(left)==len(right)
            for i in range(len(left)):
                scale=.85 if row['source']=='fixed' else 2.
                (a,x),(b,y)=[pixels(doc,i,scale)for doc in (left,right)]
                report['pages']+=1
                report['pixels']+=int(x.shape[0]*x.shape[1])
                report['chars']+=len(a)
                if a!=b:report['differences'].append([key,i,'text',len(a),len(b)])
                if x.shape!=y.shape:
                    report['differences'].append([key,i,'shape',x.shape,y.shape])
                elif not np.array_equal(x,y):
                    delta=np.abs(x.astype(np.int16)-y).max(axis=2)
                    report['differences'].append([key,i,'rgb',int(np.count_nonzero(delta)),int(delta.max())])
        if int(key)%20==0:print(key,len(report['differences']),flush=True)
    (dest/'report.json').write_bytes(encode(report))
    diffs=report.pop('differences')
    print(report,'diffs',len(diffs),diffs[:4])
    if diffs:sys.exit(1)
if __name__=='__main__':
    if '--capture'in sys.argv:capture()
    else:check()
