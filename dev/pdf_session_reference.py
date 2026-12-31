"""使用固定版本分别抓取直读像素、隔离会话、旧后端和真实 WebP 裁图，不记录 PID。"""
from pathlib import Path
from hashlib import sha256
import json,sys,os,subprocess
from copy import deepcopy
import docvortex
from loguru import logger
from docvortex.document.pdf import PDFDocument
from docvortex.document.pdf.images import load_images_from_pdf_core,load_images_from_pdf_bytes_range,_get_render_process_plan,shutdown_pdf_render_executor
from docvortex.document.pdf.render_session import PDFRenderSession,shutdown_pdf_render_sessions
from docvortex.document.pdf.visuals import attach_visual_block_images,attach_visual_block_images_from_pdf
ROOT=Path(__file__).resolve().parents[1]
P=ROOT/'output/native/pdf'

def summary(images):
    """按物理顺序保存每张图的尺寸、缩放与实际字节摘要。"""
    result=[]
    for page in images:
        img=page.get('img_pil')
        if img is None:
            data=page['img_base64'].encode()
            size=None
        else:
            data=img.tobytes()
            size=img.size
            img.close()
        result.append([page['scale'],size,sha256(data).hexdigest()])
    return result

def assets(pages):
    """保留裁图数据 URI 的摘要和折叠后的索引。"""
    for page in pages:
        for block in page:
            if 'image_base64' in block:
                block['image_base64']=sha256(block['image_base64'].encode()).hexdigest()
    return pages

def capture():
    """取不同大小、旋转和页数的文件，确保大窗口确实使用多进程。"""
    ix=json.loads((P/'fixed/index.json').read_bytes())
    results=[]
    for backend in ('session','legacy'):
        os.environ['DOCVORTEX_PDF_RENDER_BACKEND']=backend
        for i in [0,2,4,5,17,24,29]:
            data=(ROOT/ix[i]['path']).read_bytes()
            n=ix[i]['page_count']
            calls=[]
            for start,end,dpi,image_type,up in [(0,n+1,19,'pil_img',False),(0,0,84,'base64_img',True),(n-1,n-1,65,'pil_img',False),(3,2,50,'pil_img',True)]:
                opts=dict(dpi=dpi,image_type=image_type,start_page_id=start,end_page_id=end,auto_upscale=up)
                core=summary(load_images_from_pdf_core(data,**opts))
                batch=summary(load_images_from_pdf_bytes_range(data,threads=3,**opts))
                assert core==batch,(backend,i,opts)
                calls.append(dict(opts=opts,result=core))
            results.append(dict(path=ix[i]['path'],backend=backend,calls=calls))
            print(backend,i,n,flush=True)
        shutdown_pdf_render_executor()
        shutdown_pdf_render_sessions()
    os.environ['DOCVORTEX_PDF_RENDER_BACKEND']='session'
    visuals=[]
    for i in [0,3,6,7,11,15,25,28]:
        data=(ROOT/ix[i]['path']).read_bytes()
        n=ix[i]['page_count']
        template=[
            dict(type='image_block',bbox=[.12,.15,.65,.85],angle=0),
            dict(type='text',bbox=[.2,.25,.27,.35]),
            dict(type='text',bbox=[.02,.03,.3,.32]),
            dict(type='equation',bbox=[.65,.4,.98,.76],angle=-90),
            dict(type='chart',bbox=[0,0,280,310],angle=180),
            dict(type='table',bbox=[.25,.53,.94,.99],angle=90),
            dict(type='image',_native_image_ready=True,image_base64='native'),
            dict(type='table',_pdf_structure={'image_ready':True},image_base64='embedded'),
        ]
        pages=[deepcopy(template) if k in {0,1,n-1} else [] for k in range(n)]
        batch=deepcopy(pages)
        with PDFDocument(data)as doc:
            attach_visual_block_images_from_pdf(doc,batch,window_size=2)
        inline=deepcopy(pages)
        for k,blocks in enumerate(inline):
            if not blocks:continue
            imgs=load_images_from_pdf_core(data,start_page_id=k,end_page_id=k)
            attach_visual_block_images([blocks],imgs,k)
            for item in imgs:item['img_pil'].close()
        assert assets(batch)==assets(inline),i
        visuals.append(dict(path=ix[i]['path'],pages=pages,result=batch))
        print('crops',i,n,flush=True)
    shutdown_pdf_render_sessions()
    plans=[[a,b,t,_get_render_process_plan(a,b,t)]for a in(0,2)for b in (3,29,30,31,59,61,89,91,178) for t in (1,2,3,4)]
    (P/'session.json').write_text(json.dumps(dict(calls=results,visuals=visuals,plans=plans)))

def check_cli():
    """在无外部命令的目录分类，输出只能为类别和换行。"""
    path=ROOT/'target'/('release' if '--release' in sys.argv else 'debug')/'docvortex-rs'
    rows=json.loads((P/'classification/index.json').read_bytes())
    count=0
    for row in rows:
        if row['group']!='fixed':continue
        proc=subprocess.run([path,'classify',ROOT/row['path']],env={'PATH':'/nonexistent','DOCVORTEX_RUNTIME_DIR':str(ROOT/'output/runtime')},capture_output=True)
        assert proc.returncode==0 and proc.stdout==(row['classification']+'\n').encode(),(row['path'],proc.stdout,proc.stderr[:200])
        count+=1
    print('CLI',count,'classification cases passed')
if __name__=='__main__':
    logger.remove()
    assert docvortex.__version__=='0.11.2'
    if '--cli' in sys.argv:check_cli()
    else:capture()
