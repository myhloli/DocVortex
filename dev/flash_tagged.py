"""补充对照标签树在页面子集、版面成员诊断和整页输出时的投影。"""
from pathlib import Path
from array import array
from copy import deepcopy
from collections import Counter
from hashlib import sha256
import sys
sys.path.insert(0,str(Path(__file__).resolve().parent))
from pdf_marked_reference import state,tagged,logger,docvortex,PDFDocument,P,ROOT,read,save,encode


def ranges(obj):
    """将原生机器字节序的 unsigned int 半开区间转换为可移植的数字对。"""
    if isinstance(obj,bytes):
        a=array('I',obj)
        assert len(a)%2==0
        return list(zip(a[::2],a[1::2]))
    if isinstance(obj,dict):return {k:ranges(v)for k,v in obj.items()}
    if isinstance(obj,(list,tuple)):return [ranges(v)for v in obj]
    return obj


def main():
    """按原件页号准备分析，每个切片都重新走结构归属与实际输出决策。"""
    logger.remove()
    assert docvortex.__version__=='0.11.2' and Path(docvortex.__file__).is_relative_to(Path(sys.prefix))
    dest=P/'tagged'
    dest.mkdir(exist_ok=True)
    rows=[]
    original=tagged._ordered_merge
    fallback=[]
    def capture(trusted,rest,size):
        """记录独立布局阶段的输出，用于先验证结构与普通分析结果的交错。"""
        fallback.append(deepcopy(rest))
        return original(trusted,rest,size)
    tagged._ordered_merge=capture
    for row in read(P/'marked/index.json'):
        data=(ROOT/row['path']).read_bytes()
        assert sha256(data).hexdigest()==row['key']
        with PDFDocument(data)as doc:
            # 普通路径也保存独立的残余布局输入，校验与原件绘制阶段的历史输出完全一致。
            ordinary=tagged.prepare_tagged_analysis(doc)
            if ordinary:
                fallback.clear()
                expected=dict(pages=ordinary.predict(),extension=ordinary.extension(),diagnostics=ordinary.diagnostics)
                assert sha256(encode(expected)).hexdigest()==row['output']
                save(P/'marked',row['key']+'-fallback',ranges(fallback))
            selections=[None]
            if doc.page_count>1:
                selections.extend([[0],[doc.page_count-1]])
                if doc.page_count>=3:selections.append([0,doc.page_count-1])
            for j,ids in enumerate(selections):
                key=f"{row['key']}-{j}"
                doc._structure_page_indices=ids
                result=tagged.prepare_tagged_analysis(doc,collect_layout_diagnostics=True)
                record=state(result)
                if result:
                    record.update(layout_body_glyphs=result.layout_body_glyphs,suppressed_layout_glyphs=result.suppressed_layout_glyphs)
                test=dict(key=key,path=row['path'],ids=ids,complete=result.complete if result else None)
                test['state']=save(dest,key+'-state',ranges(record))
                if result:
                    test['extension']=save(dest,key+'-extension',result.extension())
                    fallback.clear()
                    pages=result.predict()
                    test['fallback']=save(dest,key+'-fallback',ranges(fallback))
                    test['residual']=sum(map(len,fallback))
                    output=dict(pages=pages,extension=result.extension(),diagnostics=result.diagnostics)
                    test['output']=save(dest,key+'-output',ranges(output))
                    test['layout']=save(dest,key+'-layout',result.layout_diagnostics)
                rows.append(test)
                if len(rows)%30==0:print(len(rows),flush=True)
    (dest/'index.json').write_bytes(encode(rows))
    print(len(rows),Counter((v['ids']is None,v['complete'])for v in rows))


if __name__=='__main__':main()
