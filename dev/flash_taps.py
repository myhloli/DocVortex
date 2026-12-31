"""只读观察锁定标签页面流水线。局部行事件不替换算法或改写函数，全部观测须与原先封存的输出兼容。"""
import sys,inspect
from docvortex.analyzers.native.pdf import pipeline as p

# 每个位置在本行执行前采集，固定到 f92089f 的文件行号和变量，避免把 Python 中间结果传回产品。
POINTS={
 1048:('early_index','early_index_blocks early_index_indices'),
 1049:('caption_graphics','caption_graphics caption_graphic_claims'),
 1058:('partitions','original_graphic_cores partition_graphics partition_claims'),
 1088:('protected','preserve_non_title_roles protected_line_indices'),
 1118:('strong_filtered','form_bboxes strong_graphic_bboxes'),
 1122:('rule_code','rule_code_blocks claimed_rule_code_line_indices'),
 1146:('proposals','candidates'),
 1163:('tables','materialized_tables table_annotation_blocks claimed_line_indices independent_grid_bboxes'),
 1192:('classified_tables','table_blocks strong_graphic_bboxes rule_code_blocks claimed_line_indices active_form_bboxes'),
 1199:('background_code','code_blocks claimed_code_line_indices'),
 1204:('form_images','form_image_blocks claimed_form_line_indices'),
 1223:('graphics','graphic_blocks claimed_graphic_line_indices deferred_filled_regions detached_groups'),
 1225:('detached','detached_equations equation_claims'),
 1261:('raster_plan','graphic_blocks form_image_blocks confirmed_raster_bboxes'),
 1291:('raster_blocks','raster_image_blocks claimed_raster_line_indices'),
 1333:('claims','vector_formula_blocks claimed_line_indices graphic_blocks form_image_blocks'),
 1381:('unclaimed','unclaimed_lines next_source_index'),
 1427:('reclaimed','remaining_lines image_containers'),
 1446:('derivations','derivation_blocks remaining_lines terminal_rows'),
 1484:('native_prose','remaining_lines'),
 1499:('footnotes','remaining_lines early_footnote_groups'),
 1519:('seams','remaining_lines formula_candidate_lines script_lines'),
 1567:('compact','prepared'),
 1868:('semantic','semantic_lines index_blocks formula_input'),
 1887:('formula_input','formula_input'),
 1897:('formulas','formula_blocks remaining_lines'),
 1915:('canonical','formula_blocks remaining_lines'),
 1932:('index','index_blocks semantic_lines remaining_lines'),
 1946:('sentences','remaining_lines'),
 1966:('explicit','remaining_lines'),
 1989:('titles','remaining_lines semantic_lines'),
 2026:('resolved','remaining_lines'),
 2053:('assembled_rows','remaining_lines semantic_lines'),
 2054:('text_blocks','text_blocks'),
 2090:('paragraphs','text_blocks'),
 2100:('absolute','absolute_blocks'),
 2111:('tight','absolute_blocks'),
 2116:('bound','absolute_blocks visual_annotation_regions'),
 2139:('ordered','sorted_blocks'),
}


def install(trace):
    """只在准备及组装的两个目标函数接收行事件，不触碰其它函数的局部变量。"""
    api=sys.monitoring
    tool=api.PROFILER_ID
    api.use_tool_id(tool,'locked Flash pipeline evidence')

    def at(code,line):
        """按页保存各组装阶段的快照，避免把临时对象内存地址写入协议。"""
        if line not in POINTS:return api.DISABLE
        loc=sys._getframe(1).f_locals
        key,attrs=POINTS[line]
        n=loc['page_index']
        if loc.get('_expanded_form_bboxes'):return
        if key in trace.paths[n]:return
        fields={k:loc[k] for k in attrs.split()}
        if key in ('early_index','protected','tables'):
            fields['roles']=[[l.source_index,l.semantic_type,l.explicit_section_title]for l in loc['source'].lines]
        if key=='proposals':
            fields['owners']={str(i):loc['caption_owners'][id(c)]for i,c in enumerate(loc['candidates'])if id(c) in loc['caption_owners']}
            fields['candidates']=[dict(candidate=c,score=float(c.score))for c in loc['candidates']]
        trace.put(n,key,fields)

    api.register_callback(tool,api.events.LINE,at)
    for f in (p._prepare_page_source,p._finalize_prepared_page):
        api.set_local_events(tool,inspect.unwrap(f).__code__,api.events.LINE)
    return at
