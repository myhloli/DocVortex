"""按原件和真实 PDFDocument 句柄验证高层 SDK 的选页、原生分析、分类拒绝和元数据错误。"""
from collections import Counter
from pathlib import Path
from io import BytesIO
import sys,os,json
sys.path.insert(0,str(Path(__file__).resolve().parent))
import native_reference as ref
from docvortex.document.pdf import PDFDocument
from pypdf import PdfWriter
from pypdfium2 import PdfiumError
from loguru import logger

P=ref.OUT/'pdf'
OUT=ref.OUT/'pdf-sdk'


def run(source,metadata=False,**options):
    """正常异常也写入语料，借入句柄在失败或成功之后都应继续可用。"""
    count=len(source)if isinstance(source,PDFDocument)else None
    try:
        (ref.api.extract_metadata if metadata else ref.api.analyze)(source,**options)
    except (ValueError,PdfiumError):
        pass
    if count is not None:
        assert len(source)==count
        if count:assert source[0].size[0]>0


def inputs(key):
    """校验已经由 PDF 原生取证或标签树取证的文件摘要。"""
    for row in json.loads((P/key/'index.json').read_bytes()):
        data=(ref.ROOT/row['path']).read_bytes()
        assert ref.digest(data)==row.get('sha',row['key'].split('-')[0])
        yield row,data


def limits():
    """区分打不开的源、诉求无效、越界选页、显式 OCR 以及误导类型提示的处理顺序。"""
    w=PdfWriter()
    empty=BytesIO()
    w.write(empty)
    w.add_blank_page(100,100)
    w.encrypt('locked')
    stream=BytesIO()
    w.write(stream)
    # 零页文件取得 PDFium 线程最近一次状态。首次打开、损坏输入后、加密失败后都按原序调用。
    for i,data in enumerate([empty.getvalue(),b'',b'%PDF-1.3\nbroken',empty.getvalue(),stream.getvalue(),empty.getvalue()]):
        os.environ['NATIVE_FIXTURE']='invalid-'+str(i)
        run(data,True,file_suffix='pdf')
        run(data,file_suffix='pdf')
        run(data,file_suffix='pdf',parse_mode='ocr')
        run(data,file_suffix='pdf',parse_mode='auto',page_range='0')
    for name in ('sample','clean','mixed'):
        path=P/'predict'/f'{name}.pdf'
        os.environ['NATIVE_FIXTURE']='predict-'+name
        run(path,True)
        run(path)
        data=path.read_bytes()
        run(data)
        with PDFDocument(data)as doc:
            run(doc,True,file_suffix='xlsx')
            run(doc,file_suffix='html')
            run(doc,parse_mode='txt',pdf_structure='off')
            run(doc,parse_mode='ocr')
            for options in [dict(page_range='r1,1,1'),dict(page_range='r1'),dict(page_range='1-1'),
                            dict(page_range='0'),dict(page_range='99'),dict(page_range='1~2'),
                            dict(parse_mode='typo'),dict(pdf_structure='raw'),dict(page_range='bogus',parse_mode='ocr')]:
                run(doc,**options)


def main():
    """按来源分批记录 SDK 全量字段、Postprocess 结果及所有素材摘要，覆盖原版实际可读文档。"""
    assert ref.dv.__version__=='0.11.2' and Path(ref.dv.__file__).is_relative_to(Path(sys.prefix))
    logger.remove()
    ref.SOURCES.mkdir(exist_ok=True,parents=True)
    OUT.mkdir(exist_ok=True,parents=True)
    for op in ('analyze','extract_metadata'):ref.observe(ref.api,op)
    limits()
    ref.save(OUT)
    for i,(row,data)in enumerate(inputs('tagged')):
        os.environ['NATIVE_FIXTURE']='tagged-'+str(i)
        with PDFDocument(data)as doc:
            page_range=','.join(str(n+1)for n in row['ids']or [])
            run(doc,parse_mode='txt',page_range=page_range)
            run(doc,page_range=page_range)
            if page_range:run(doc,page_range=page_range,parse_mode='txt',pdf_structure='off')
    ref.save(OUT)
    for i,(row,data)in enumerate(inputs('evidence')):
        os.environ['NATIVE_FIXTURE']=row['key']
        run(data,True,file_suffix='pdf')
        run(data,file_suffix='pdf',parse_mode='txt')
        run(data,file_suffix='pdf')
        if i%40==0:print(i,row['key'],len(ref.CASES),flush=True)
    ref.save(OUT)
    print(Counter(x['error']['kind']+'/'+str(x['error']['code'])for b,_ in ref.CASES.values()
                  if 'error' in (x:=json.loads(b))))


if __name__=='__main__':main()
