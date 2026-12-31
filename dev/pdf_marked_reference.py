"""捕获带标签页的可信块、合并候选、绘制成员和隔离图像，不用渲染结果推断被隐藏的对象。"""
from pathlib import Path
from copy import deepcopy
from hashlib import sha256
import json,sys,os
from loguru import logger
import docvortex
from docvortex.document.pdf import PDFDocument
from docvortex.analyzers.native.pdf import tagged
sys.path.insert(0,str(Path(__file__).resolve().parent))
from pdf_native_reference import P,ORACLE,ROOT,read,save,encode
BASE=ORACLE/'source'

def state(result):
    """只记录可脱离页面持有的结构规划结果，原始字符和绘制对象另行核实。"""
    if result is None:return None
    fields='blocks claimed diagnostics trusted_order orphan_caption_roles released_link_text released_flattened_text frame_parents raster_sibling_parents order_repairs'
    return {k:deepcopy(getattr(result,k)) for k in fields.split()}|dict(complete=result.complete)

def main():
    """在真实解析链上取得隔离绘制前后数据，并对每个结构规划单独记录。"""
    logger.remove()
    assert docvortex.__version__=='0.11.2'
    dest=P/'marked'
    dest.mkdir(exist_ok=True)
    render=tagged.render_marked_visuals
    calls=[]
    def capture(document,page_index,blocks,background_members=frozenset(),**kwargs):
        """原函数照常调用，对所有实际渲染页保留完整输入输出。"""
        before=deepcopy(blocks)
        render(document,page_index,blocks,background_members,**kwargs)
        if before!=blocks:
            calls.append(dict(index=page_index,before=before,after=deepcopy(blocks),background=background_members,
                    frame=kwargs.get('frame_parents'),parents=kwargs.get('raster_sibling_parents'),marked=kwargs.get('marked_page')is not None))
    tagged.render_marked_visuals=capture
    rows=[]
    ix=read(P/'structure/index.json')
    for i,item in enumerate(ix):
        if item['nodes']is None:continue
        key=item['key']
        calls.clear()
        with PDFDocument((ROOT/item['path']).read_bytes())as doc:
            result=tagged.prepare_tagged_analysis(doc)
            row=dict(i=i,key=key,path=item['path'],state=save(dest,key+'-state',state(result)),complete=result.complete if result else None)
            if result is not None:
                pages=result.predict()
                row['output']=save(dest,key+'-output',dict(pages=pages,extension=result.extension(),diagnostics=result.diagnostics))
        if calls:
            row['renders']=len(calls)
            row['images']=sum(bool(b.get('image_base64'))for c in calls for b in c['after'])
            save(dest,key+'-renders',calls)
        rows.append(row)
        if i%25==0:print(i,flush=True)
    (dest/'index.json').write_bytes(encode(rows))
    print('tagged',len(rows),sum(x['complete']is True for x in rows),'complete',sum(x.get('renders',0) for x in rows),'renders',sum(x.get('images',0)for x in rows),'images',flush=True)
    sys.path.insert(0,str(BASE/'tests/unittest'))
    from test_pdf_callout_projection import _draw_test_page
    underlays=[]
    for shift in (0,30,117):
        for opacity in ('opaque','hole','transparent'):
            data,box,note=_draw_test_page(shift,opacity)
            norm=[v/(450,320)[i%2]for i,v in enumerate(box)]
            with PDFDocument(data)as doc:
                image=doc._visible_callout_underlay(0,box,note,norm)
            file=P/'inputs'/sha256(data).hexdigest()
            file.write_bytes(data)
            underlays.append([str(file.relative_to(ROOT)),0,box,note,norm,image])
    guide=P/'public/thunderstormpreparedness.pdf'
    if guide.is_file():
        assert sha256(guide.read_bytes()).hexdigest()==read(BASE/'tests/fixtures/flash_r21_callout_underlay.json')['sha256']
        original=PDFDocument._visible_callout_underlay
        def callout(self,index,base,note,normalized):
            """记录整本解析器实际提出的候选和结论。"""
            value=original(self,index,base,note,normalized)
            underlays.append([str(guide.relative_to(ROOT)),index,base,note,normalized,value])
            return value
        PDFDocument._visible_callout_underlay=callout
        docvortex.analyze(guide,parse_mode='txt')
    (dest/'callouts.json').write_bytes(encode(underlays))
    print(len(underlays),'callouts',sum(bool(x[-1])for x in underlays),'images')
if __name__=='__main__':main()
