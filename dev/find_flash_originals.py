"""在用于测试的本地 PDF 语料按指定页内锚点定位缺少文件名的原件。仅保留命中的回归对象。"""
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path
from hashlib import sha256
import sys,logging
import pypdfium2 as pdfium
from collections import Counter
logging.disable(logging.CRITICAL)
DST=Path(__file__).resolve().parents[1]/'output/native/pdf/public'


def page_text(doc,n):
    """读取匹配目标所必要的一页，处理后立刻释放文本页和原始页面。"""
    p=doc[n]
    try:
        text=p.get_textpage()
        try:return ''.join(text.get_text_bounded().lower().split())
        finally:text.close()
    finally:p.close()


def find(path):
    """只按用户指定的已有真实测试所需的强特征检索，不输出不匹配的名称或正文。"""
    try:
        doc=pdfium.PdfDocument(path)
        try:
            n=len(doc)
            candidate=None
            if n==21:
                data=page_text(doc,4)
                if ('getparent(' in data or data.count('algorithm')>=3) and 'planning'in page_text(doc,8):candidate='rrt'
            if 0<n<=16:
                data=page_text(doc,0)
                if 'bikemaplegend'in data or ('sandag'in data and 'viewlargermap'in data):candidate='sandag'
            if candidate:
                raw=path.read_bytes()
                dst=DST/(candidate+'-'+sha256(raw).hexdigest()+'.pdf')
                if not dst.exists():dst.write_bytes(raw)
                print('found',dst.name,n,flush=True)
            return 'checked'
        finally:doc.close()
    except Exception:return 'unreadable'


if __name__=='__main__':
    paths=[p for folder in sys.argv[1:]for p in Path(folder).rglob('*')if p.suffix.lower()=='.pdf'and not p.is_symlink()and p.is_file()]
    with ProcessPoolExecutor(3)as pool:print(Counter(pool.map(find,paths,chunksize=32)),flush=True)
