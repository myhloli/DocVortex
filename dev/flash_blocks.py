"""同时对表区物化及字符投影降级取证，原生页面和模拟行一律保留字形身份。"""
from functools import wraps
from unittest.mock import Mock
from docvortex.analyzers.native.pdf import table_materialization as tm
from flash_scene import record
from flash_calls import replace,save,direct
from flash_regions import region_cases


def capture(f):
    """记录表格物化开始前的候选和输出，不使用最终表格反推输入证据。"""
    @wraps(f)
    def run(source,candidates,**kw):
        """原版按对象地址保存题名，统一用输入候选的列表位置跨进程传递。"""
        opt=kw.get('caption_owners')or{}
        q=dict(source=record(source),candidates=record(candidates),
            owners={str(i):record(opt[id(c)])for i,c in enumerate(candidates)if id(c)in opt},
            tight=record(kw.get('tight_bboxes')or{}),origins=record(kw.get('origins')or{}),
            calibrated=record(kw.get('calibrated_char_bboxes')or{}),independent=record(kw.get('independent_grid_bboxes')))
        if isinstance(tm.project_pdf_table_text,Mock):
            q['mock_projection']=tm.project_pdf_table_text.return_value
        if isinstance(tm._recover_native_table_html,Mock):
            q['mock_html']=tm._recover_native_table_html.return_value[0]
        tables,ann,claimed=f(source,candidates,**kw)
        save('table_blocks',q,dict(tables=record(tables),annotations=record(ann),claimed=sorted(claimed),independent=record(kw.get('independent_grid_bboxes'))))
        return tables,ann,claimed
    return run


def blocks():
    """覆盖真实 PDF、强制替换 HTML 的原版测试及合成标注。"""
    from flash_public import configured
    import os
    os.environ.update(configured())
    replace(tm,'_materialize_table_blocks',capture)
    direct(tm,'project_numbered_algorithm','numbered')
    return region_cases(['flash_perfect_tables','native_pdf_table_baige','native_pdf_table_pipeline','native_pdf_table_projection','flash_numbered_algorithm_projection'])
