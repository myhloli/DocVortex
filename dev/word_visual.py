"""用独立的 LibreOffice 读端呈现 Word 两侧文件，逐页生成可复核的视觉证据。"""
from concurrent.futures import ThreadPoolExecutor
import tempfile
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
import os
from PIL import Image,ImageChops
sys.path.insert(0,str(Path(__file__).parent.resolve()))
from word_geometry import verify_pages
from binary_checks import OUTPUT,pairs,digest

DEST=OUTPUT/'word-cjk'
VIEW=OUTPUT.parent/'word-viewer/LibreOfficeDev.app/Contents'
SOFFICE=VIEW/'MacOS/soffice'


def prepare():
    """在隔离的验收目录中为阅读器装载与 SDK 相同的中文字体，不修改用户安装。"""
    if not SOFFICE.is_file():
        wrapper=Path(shutil.which('soffice')).resolve()
        default=wrapper.parent/'../../native/libreoffice-headless/libreoffice/LibreOfficeDev.app'
        source=Path(os.environ.get('DOCVORTEX_TEST_LO_APP',default))
        assert (source/'Contents/MacOS/soffice').is_file()
        shutil.copytree(source,VIEW.parent,symlinks=True)
    font=OUTPUT.parents[1]/'resources/fonts/DroidSansFallbackFull.ttf'
    target = VIEW/'Resources/fonts/truetype'/font.name
    if not target.is_file() or digest(target.read_bytes()) != digest(font.read_bytes()):
        shutil.copyfile(font,target)

MATCH={'real-ofd','real-odp','real-ods','real-odt','pdf-012','pressure-docx-20-tables','pressure-docx-1000-paragraphs'}


def pdf_info(path):
    """页面尺寸和页数来自实际 PDF 页面树。"""
    text=subprocess.check_output(['pdfinfo',path],text=True)
    return int(re.search(r'Pages:\s*(\d+)',text).group(1))


def convert(items):
    """按内容摘要缓存转换，使用独立只读输入副本和一次性 LibreOffice 配置。"""
    batch=[]
    for key,path in items:
        target=DEST/key
        target.mkdir(parents=True,exist_ok=True)
        doc=target/(path.name+'.docx')
        pdf=doc.with_suffix('.pdf')
        raw=path.read_bytes()
        cached=target/(path.name+'.sha')
        if pdf.exists() and cached.exists() and cached.read_text()==digest(raw):
            continue
        doc.write_bytes(raw)
        batch.append((doc,pdf,cached,digest(raw)))
    if not batch:
        return
    out=batch[0][0].parent
    with tempfile.TemporaryDirectory(dir=DEST) as folder:
        result=subprocess.run([SOFFICE,'-env:UserInstallation='+Path(folder).as_uri(),'--headless','--convert-to','pdf','--outdir',out,*[entry[0] for entry in batch]],capture_output=True,text=True,timeout=300)
    assert result.returncode==0,result.stderr
    for doc,pdf,cached,checksum in batch:
        assert pdf.is_file() and pdf.stat().st_mtime>=doc.stat().st_mtime,(doc,result.stdout,result.stderr)
        assert pdf_info(pdf)
        cached.write_text(checksum)


def raster(item):
    """全页渲染为 RGB 位图，并记录不可由 ZIP 重排造成的实际差异。"""
    key,files=item
    result=[]
    for folder,path in files:
        doc=DEST/folder/(path.name+'.pdf')
        pages=pdf_info(doc)
        prefix=doc.with_suffix('')
        flag=doc.with_suffix('.render')
        raw=digest(doc.read_bytes())
        if not flag.exists() or flag.read_text()!=raw:
            for png in doc.parent.glob(path.name+'-*.png'):
                png.unlink()
            subprocess.run(['pdftoppm','-r','100','-png',doc,prefix],check=True,timeout=300)
            flag.write_text(raw)
        paths=sorted(doc.parent.glob(path.name+'-*.png'))
        assert len(paths)==pages and pages>0
        result.append(paths)
    rows=[]
    for n,(l,r) in enumerate(zip(*result),1):
        a,b=[Image.open(p).convert('RGB') for p in (l,r)]
        row=dict(page=n,images=[str(p.relative_to(DEST)) for p in (l,r)],size=[a.size,b.size],hashes=[digest(i.tobytes()) for i in (a,b)])
        if a.size==b.size:
            diff=ImageChops.difference(a,b)
            row['bbox']=diff.getbbox()
            row['delta']=sum(i*(idx%256) for idx,i in enumerate(diff.histogram()))/(a.width*a.height*3*255)
        rows.append(row)
    return dict(key=key,pages=list(map(len,result)),rows=rows)


def compare(items, suite):
    """独立阅读器使用相同字体逐页呈现两端文件，文件和像素结果按输入名称分开保留。"""
    prepare()
    docs=[]
    for key,left,right in items:
        group=[]
        for folder,path in [('old',left),('rust',right)]:
            staging=DEST/'source'/folder
            staging.mkdir(parents=True,exist_ok=True)
            src=staging/key
            shutil.copyfile(path,src)
            group.append((folder,src))
        docs.append((key,group))
    with ThreadPoolExecutor(2) as pool:
        list(pool.map(convert,[[paths[i] for _,paths in docs] for i in range(2)]))
    with ThreadPoolExecutor(5) as pool:
        report=list(pool.map(raster,docs))
    (DEST/'pages.json').write_text(json.dumps(report,indent=2))
    summary = verify_pages(report,suite)
    print(suite,summary,flush=True)
    return summary


def matrix_pairs():
    """覆盖各类文档、真实 OFD 图片、嵌套表格、压力样本和直接接口用例。"""
    return [(key,left,right) for key,left,right,case in pairs("docx")
             if case or key.startswith('matrix-') or key in MATCH]


def main():
    """用同一批实际写出的文件生成逐页裁决证据。"""
    compare(matrix_pairs(),'matrix')


if __name__=='__main__':
    main()
