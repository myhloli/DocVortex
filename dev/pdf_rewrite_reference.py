"""以公开 SDK 重读抽页结果，保留页号、字符数量和每页像素；另存矩形运算的边界样本。"""
from pathlib import Path
from hashlib import sha256
import sys,itertools
from loguru import logger
import docvortex
from docvortex.document.pdf import PDFDocument,Bbox
from docvortex.document.pdf.pdfium import safe_rewrite_pdf_bytes_with_pdfium_result
sys.path.insert(0,str(Path(__file__).resolve().parent))
from pdf_native_reference import P,read,encode

def box_cases():
    """正向、零面积、逆序和负坐标交叉覆盖几何契约。"""
    boxes=[[0.,0.,0.,0.],[2.,3.,4.,17.],[1.,2.,4.,18.],[-1.2,2.3,11.3,7.8],[99.,21.,101.,62.],[5.,3.,2.,7.],[2.,12.,7.,1.]]
    for a,b,expand in itertools.product(boxes,boxes,[False,True]):
        x,y=Bbox(a.copy(),expand),Bbox(b.copy())
        out=[x.copy(),x.size,x.center,x.width,x.height,x.area,x.x_start,x.x_end,x.y_start,x.y_end,x.overlap_x(y),x.overlap_y(y),x.intersection_area(y),x.intersection_pct(y),x.merge(y),x.copy().merge_inplace(y),[x.rotate(100,80,r)for r in [0,90,180,270]]]
        yield [a,b,expand,out]

def page(doc,n):
    """每个保留页用独立渲染入口回读，忽略写入器的时间和随机文件标识。"""
    frame=doc.render_page(n,scale=.5)
    with frame.pil_image as img:
        return [doc.page_size(n),doc.page_rotation(n),doc.page_char_count(n),img.size,sha256(img.tobytes()).hexdigest()]

def capture(path,src,kwargs):
    """回退原件核对全部字节，成功则核验实际保留页面。"""
    out=safe_rewrite_pdf_bytes_with_pdfium_result(src,**kwargs)
    if out.used_original:
        assert src==out.pdf_bytes
        pages=None
    else:
        with PDFDocument(out.pdf_bytes)as doc:pages=[page(doc,n)for n in range(doc.page_count)]
    return dict(path=path,sha=sha256(src).hexdigest(),request=kwargs,result=[out.retained_page_indices,out.broken_page_indices,out.used_original,pages])

def main():
    """固定、长页、字体恢复及带表单的样本，包含重复、越界、空选区及损坏源。"""
    assert docvortex.__version__=='0.11.2'
    logger.remove()
    (P/'bbox.json').write_bytes(encode(list(box_cases())))
    records=[]
    for group in ['fixed','long','tests','scene']:
        for i,row in enumerate(read(P/group/'index.json')):
            if group!='fixed'and i%9!=0:continue
            count=row['page_count']
            src=Path(row['path']).read_bytes()
            requests=[dict(page_indices=[count-1,0,0,1,100000,-2])]
            if i==0 or count>=3:
                requests.extend([dict(start_page_id=-2,end_page_id=2),dict(page_indices=[]),dict(start_page_id=count,end_page_id=-1)])
            if i==0:requests.append({})
            for args in requests:records.append(capture(row['path'],src,args))
    for req in [{},dict(page_indices=[]),dict(page_indices=[1])]:
        records.append(capture(None,b'%PDF-1.7\n%%EOF',req))
    (P/'rewrite.json').write_bytes(encode(records))
    print(len(records),'rewrites',sum(len(r['result'][-1]or[])for r in records),'pages')
if __name__=='__main__':main()
