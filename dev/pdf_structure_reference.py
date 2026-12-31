"""按原始文档记录结构树、逻辑页归属、标记栈和字符对象归属，特意保留无标签页。"""
from pathlib import Path
from hashlib import sha256
from collections import Counter
from loguru import logger
import sys,json
import docvortex
from docvortex.document.pdf import PDFDocument
from docvortex.document.pdf.structure import read_pdf_structure,ContentReference
from docvortex.document.pdf.marked_content import read_marked_page
from docvortex.document.pdf.layout import extract_layout_geometry
sys.path.insert(0,str(Path(__file__).resolve().parent))
from pdf_native_reference import P,ROOT,read,save,encode,project

def sources():
    """去重不依赖文件扩展名，也不根据预期成功结果取舍。"""
    seen=set()
    for group in ('tagged','fixed','tests','scene','classification','long'):
        if group in ('classification','tagged'):
            paths=[P/'inputs'/k for k in read(P/f'{group}-inputs.json')]
        else:
            paths=[ROOT/x['path']for x in read(P/group/'index.json')]
        for path in paths:
            data=path.read_bytes()
            sha=sha256(data).hexdigest()
            if sha in seen:continue
            seen.add(sha)
            yield group,path,sha,data

def page_output(doc,k,refs):
    """字符几何已在页面层逐字段验证，此处另验索引序列、归属和交叉引用。"""
    try:
        page=read_marked_page(doc,k)
    except Exception as e:
        return dict(error=str(e))
    values=project(page)
    del values['geometry']
    values['objects']=[dict(project(o),chars=[c['char_idx']for c in o.chars])for o in page.objects]
    values['resolved']=[[o.index for o in page.resolve(r)]for r in refs if r.page_index==k]
    return values

def main():
    """先对全部页面记录尺寸，再对带标签或有相关标记的文档核对内容树。"""
    assert docvortex.__version__=='0.11.2'
    logger.remove()
    base=P/'structure'
    base.mkdir(exist_ok=True)
    out=[]
    for i,(group,path,key,data)in enumerate(sources()):
        row=dict(key=key,path=str(path.relative_to(ROOT)),group=group)
        target=base/(key+'.json')
        if target.is_file()and '--resume'in sys.argv:
            out.append(read(target))
            continue
        with PDFDocument(data)as doc:
            tree=read_pdf_structure(doc)
            row['layout']=extract_layout_geometry(doc,None)
            row['remap']=extract_layout_geometry(doc,[99+n*2 for n in range(doc.page_count)])
            row['nodes']=sum(1 for _ in tree.nodes()) if tree else None
            row['tree']=save(base,key,dict(tree=tree,membership=tree.page_membership()if tree else None))
            row['pages']=[]
            if tree or group in ('tagged','scene','fixed','tests'):
                refs=[r for n in tree.nodes() for r in n.children if isinstance(r,ContentReference)]if tree else []
                for k in range(doc.page_count):
                    result=page_output(doc,k,refs)
                    digest=save(base,f'{key}-{k}',result)
                    row['pages'].append(dict(objects=len(result.get('objects',[])),error=result.get('error'),digest=digest))
        out.append(row)
        target.write_bytes(encode(row))
        if i%50==0:print(i,group,flush=True)
    (base/'index.json').write_bytes(encode(out))
    pages=[v for x in out for v in x['pages']]
    print(len(out),'documents',sum(x['nodes']is not None for x in out),'trees',sum(x['nodes'] or 0 for x in out),'nodes',len(pages),'pages',sum(v['objects']for v in pages),'objects',sum(v['error']is not None for v in pages),'errors')
if __name__=='__main__':main()
