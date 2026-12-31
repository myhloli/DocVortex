"""在独立的固定版本进程采集缩放、像素、编码和两套坐标裁图结果。"""
from pathlib import Path
from hashlib import sha256
import os,sys,json
from loguru import logger
import docvortex
from docvortex.document.pdf import PDFDocument,images,raster
sys.path.insert(0,str(Path(__file__).resolve().parent))
from pdf_native_reference import P,read,encode,save
OPTIONS=[{},dict(dpi=110,auto_upscale=False),dict(dpi=200,max_upscale_dpi=320),
         dict(dpi=72,auto_upscale=True,max_upscale_dpi=240),dict(dpi=260,max_width_or_height=980)]
RECT=(.125,.3,.717,.702)
def digest(data):
    """保存字节数与指纹，避免在磁盘存下大批无差异的位图。"""
    return [len(data),sha256(data).hexdigest()]
def pixels(image):
    """图片以红绿蓝通道顺序读取，保留宽高。"""
    with image:
        return [*image.size,*digest(image.tobytes())]
def capture(doc,n,detail):
    """对照自适应和固定比例，额外检查裁剪框、粘贴位置和网页编码。"""
    with doc._open_page(n)as page:
        size=page.get_size()
        info=dict(size=size,scales=[])
        for opts in OPTIONS:
            info['scales'].append([raster.compute_render_scale(size,**opts),raster.resolve_page_render_scale(page,**opts),
                raster.estimate_page_image_bytes(size,**{k:v for k,v in opts.items()if k!='max_width_or_height'})])
        image,scale=raster.page_to_image(page)
        assert scale==info['scales'][0][1]
        info['adaptive']=pixels(image)
        if detail:
            result=images.pdf_page_to_image(page,72,images.ImageType.BASE64,auto_upscale=False)
            info['base64']=[result['scale'],*digest(result['img_base64'].encode())]
    rendered=doc.render_page(n,scale=.625)
    with rendered.pil_image as im:
        info['explicit']=[rendered.scale,*pixels(im.copy())]
        if detail:
            info['crop']=[]
            for box in [(1.1,2.3,12.1,21.),(-1.2,-4.,7.,8.),(100.,100.,99.,101.),(0,3,1.,3.)]:
                arr=images.get_crop_np_img(box,im,1.25)
                info['crop'].append([pixels(images.get_crop_img(box,im,1.25)),[arr.shape[1],arr.shape[0],*digest(arr.tobytes())]])
            img,placement=images.crop_img(dict(bbox=[-1.25,3.2,21.75,42.1]),im,3,2)
            info['paste']=[pixels(img),placement]
    if detail:
        info['exports']=[]
        for fmt in ['jpeg','png','webp']:
            try:
                out=doc.render_image(n,bbox=RECT,image_format=fmt,scale=.625)
                info['exports'].append([fmt,out.width,out.height,*digest(out.data)])
            except ValueError as e:info['exports'].append([fmt,str(e)])
        info['jpeg']=digest(doc.crop_image(RECT,n))
    return info

def main(groups):
    """独立重建记录，每页完成即写出；中断时按页继续。"""
    logger.remove()
    assert docvortex.__version__=='0.11.2'
    for k in list(os.environ):
        if k.startswith('DOCVORTEX_PDF_'):del os.environ[k]
    for group in groups:
        base=P/group
        stats=[0,0,0]
        for i,row in enumerate(read(base/'index.json')):
            print('reading',row['key'],flush=True)
            src=Path(row['path']).read_bytes()
            assert sha256(src).hexdigest()==row['sha']
            with PDFDocument(src)as doc:
                for n in range(doc.page_count):
                    folder=base/row['key']/str(n)
                    file=folder/'raster.json.zlib'
                    if '--resume'in sys.argv and file.exists():
                        import zlib
                        info=json.loads(zlib.decompress(file.read_bytes()))
                    else:
                        info=capture(doc,n,n==0 and(group=='fixed'or i%7==0))
                        save(folder,'raster',info)
                    stats[0]+=1
                    stats[1]+=int('base64'in info)
                    stats[2]+=info['adaptive'][0]*info['adaptive'][1]
        print('done',group,stats,flush=True)
if __name__=='__main__':
    main([a for a in sys.argv[1:]if not a.startswith('--')]or['tests','fixed','long','scene'])
