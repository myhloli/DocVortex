"""隔离表格证据来源。重建 v0.11.2 的原始输入，在常规优先级之外独立比较每个候选。"""
from pathlib import Path
import sys
import json
import zlib
import os
from collections import Counter
sys.path.insert(0,str(Path(__file__).resolve().parent))
from flash_calls import DEST,engine as e,INDEX,SKIPS,save,encode,logger,docvortex
from docvortex.analyzers.native.pdf._table_recovery.contracts import NativeTableInput,NativeTableRule,NativeTableRectangle


def table(q):
    """还原只读图元和无效方向标记，不能使用参考结果中的已分行文字。"""
    args=q['table_input'].copy()
    for k in ['page_size','table_bbox']:args[k]=tuple(args[k])
    for k,cls in [('drawing_lines',NativeTableRule),('rectangles',NativeTableRectangle)]:
        args[k]=tuple(cls(**(v|{'bbox':tuple(v['bbox'])}))for v in args[k])
    for i in q.get('nonfinite_angles',[]):args['chars'][i]['writing_angle']=float('nan')
    for ch in args['chars']:ch['bbox']=tuple(ch['bbox'])
    args['chars']=tuple(args['chars'])
    return NativeTableInput(**args)


def main():
    """分别覆盖常规路径、保守路径和被更高优先级候选跳过的路径。"""
    assert docvortex.__version__=='0.11.2' and Path(docvortex.__file__).is_relative_to(Path(sys.prefix))
    logger.remove()
    group=sys.argv[1] if len(sys.argv)>1 else 'table'
    name='variants' if group=='table' else 'variants-'+group
    ix=json.loads((DEST/(group+'.json')).read_bytes())
    for i,row in enumerate(ix):
        if row['op']!='evaluate':continue
        os.environ['PYTEST_CURRENT_TEST']=row['tests'][0]+' (call)'
        q=json.loads(zlib.decompress((DEST/(row['key']+'.zlib')).read_bytes()))['request']
        if q.get("selection_fault"):continue
        r=table(q)
        save('diagnose',dict(table_input=r),e.diagnose_native_pdf_table(r))
        t=e._evaluate_native_pdf_table(r)
        if not t.text:continue
        text=e.build_native_table_text(r)
        for op,f in [('text_grid',e.build_text_candidates),('hybrid',e.build_sparse_hybrid_candidates),
                       ('multi',e.build_sparse_multiline_candidates),('rule_band',e.build_rule_band_candidates),
                       ('interleaved',e.build_ruled_interleaved_band_candidate),('banded_numeric',e.build_banded_numeric_candidate)]:
            d={} if op in ('interleaved','banded_numeric') else []
            save(op,dict(table_input=r),dict(candidates=f(r,text,d),attempts=d))
        nested=e.find_nested_table_evidence(r,text)
        save('nested',dict(table_input=r),dict(nested=nested,candidate=e.build_hierarchical_candidate(r,text,nested)))
        aligned=e.regroup_numeric_text(text)
        save('aligned',dict(table_input=r),dict(text=aligned,candidate=e.build_aligned_numeric_candidate(r,aligned)))
        save('rowspan',dict(table_input=r),e.build_banded_rowspan_candidate(r,text,aligned))
        for op,f in [('column_group',e.build_column_group_candidate),('row_group',e.build_row_group_candidate),
                       ('body',e.build_body_track_candidate),('centered',e.build_centered_value_candidate)]:
            save(op,dict(table_input=r),f(r,text))
        if i%100==0:print(i,len(INDEX),flush=True)
    rows=list(INDEX.values())
    print(Counter(v['op']for v in rows),'unserializable',len(SKIPS),SKIPS[:3],flush=True)
    (DEST/(name+'.json')).write_bytes(encode(rows))
    assert not SKIPS


if __name__=='__main__':main()
