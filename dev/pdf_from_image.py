"""核对图片工厂的默认预览、指定比例、方向标签及自动分页，实际渲染每页。"""
from pathlib import Path
import sys,io
from hashlib import sha256
from loguru import logger
from PIL import Image
from docvortex.document.pdf import PDFDocument
from docvortex.document.image_pagination import ImagePaginationOptions
sys.path.insert(0,str(Path(__file__).resolve().parent))
from pdf_native_reference import P,LONG,read,encode

def cases():
    """包含不同 JPEG 采样、方向、透明度、颜色模式与纵向大图。"""
    seen=set()
    for row in read(LONG/'tests.json'):
        key=row['input']
        if key in seen:continue
        seen.add(key)
        data=(LONG/'blobs'/key).read_bytes()
        try:
            with Image.open(io.BytesIO(data))as image:
                kind=image.format,image.mode,image.getexif().get(274,1),image.height>3*image.width
                if image.width*image.height>9_000_000 or kind in seen:continue
                image.load()
                seen.add(kind)
                yield key,data,kind
        except (ValueError,OSError,Image.DecompressionBombError):continue

def main():
    """抽取实际页面尺寸和预览图哈希，显式分页时改变预览参数不应改变页面尺寸。"""
    logger.remove()
    result=[]
    for key,data,kind in cases():
        for scale,bound,pag in [(200/72,3500,None),(1.375,480,None),(1.75,620,dict(mode="auto",dpi=120,max_page_height_px=1200))]:
            options=ImagePaginationOptions(**pag)if pag else None
            pages=[]
            with PDFDocument.from_image(data,render_scale=scale,render_max_edge=bound,pagination=options)as doc:
                for i in range(doc.page_count):
                    page=doc.render_page(i)
                    with page.pil_image as pix:
                        pages.append([doc.page_size(i),page.scale,pix.size,sha256(pix.tobytes()).hexdigest()])
            result.append(dict(key=key,kind=kind,scale=scale,edge=bound,options=pag,pages=pages))
    (P/'from-image.json').write_bytes(encode(result))
    print(len(result),'calls',sum(len(r['pages'])for r in result),'pages',flush=True)
if __name__=='__main__':main()
