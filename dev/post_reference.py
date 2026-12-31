"""在隔离环境中记录原版模型后处理和已有单测的中间调用。"""
from __future__ import annotations

from collections import Counter
import functools
import hashlib
import inspect
import json
import os
from pathlib import Path
import sys
import tempfile

import pytest
from docvortex.schema import ModelJson
from docvortex.postprocess import page_blocks, lists, pages, paragraphs, visual, pdf_structure, content, document
from docvortex.content import table
from docvortex.content.table import rules

root = Path(__file__).resolve().parents[1]
oracle = root / 'output/oracle'
target = root / 'output/postprocess'
target.mkdir(parents=True,exist_ok=True)
origin=target
if '--extra' in sys.argv:
    target=origin/'extra'
    target.mkdir(exist_ok=True)
elif '--links' in sys.argv:
    target=Path(tempfile.mkdtemp(dir=origin,prefix='source-'))
records = {}
exceptions = []


def encode(obj):
    """保留原版模型全字段视图，按可复用的 JSON 记录集合参数。"""
    if hasattr(obj,'model_dump'):
        return obj.model_dump(mode="json")
    if isinstance(obj, (set,frozenset)):
        return sorted(obj)
    raise TypeError(type(obj))


def snapshot(data):
    """冻结原地修改前的值，消除对象别名的影响。"""
    return json.loads(json.dumps(data, default=encode, ensure_ascii=False,allow_nan=False))


def record(module, name, mutating):
    """包装现有函数及已导入的别名，不改变参数和返回值。"""
    func = getattr(module,name)
    signature = inspect.signature(func)

    @functools.wraps(func)
    def wrapper(*args,**kwargs):
        """关联触发测试名称，对同一操作及其输入输出去重。"""
        bound = signature.bind(*args,**kwargs)
        bound.apply_defaults()
        inputs = snapshot(bound.arguments)
        node = os.environ.get('PYTEST_CURRENT_TEST','').rsplit(' (',1)[0]
        try:
            value = func(*args,**kwargs)
        except Exception as exc:
            exceptions.append([name,node,inputs,type(exc).__name__,str(exc)])
            raise
        result = snapshot(next(iter(bound.arguments.values())) if mutating else value)
        payload = dict(op=name,args=inputs,expected=result)
        key = hashlib.sha256(json.dumps(payload,sort_keys=True,ensure_ascii=False).encode()).hexdigest()
        entry = records.setdefault(key, dict(**payload,tests=[]))
        if node not in entry['tests']:
            entry['tests'].append(node)
        return value

    for mod in list(sys.modules.values()):
        if getattr(mod,'__name__','').startswith('docvortex') and getattr(mod,name,None) is func:
            setattr(mod,name,wrapper)


def main():
    """从外置资源后的 Model 重新计算 Middle，单独收集边界用例。"""
    entries = []
    paths=[] if '--extra' in sys.argv else sorted((oracle/'reference').glob('*/bundle/model.json'))
    for path in paths:
        key = path.parents[1].name
        model = ModelJson.from_json(path.read_bytes())
        expected = document.model_json_to_middle_json(model)
        (target/(key+'.json')).write_text(expected.to_json(skip_defaults=False,indent=None))
        entries.append([key,str(path.relative_to(root))])
    (target/'models.json').write_text(json.dumps(entries,indent=2))
    for mod, funcs in [
        (pages,'blocks_to_page_info model_json_to_pages'),
        (page_blocks,'process_page_blocks'),
        (paragraphs,'+merge_para_text_blocks can_auto_merge_text_blocks can_auto_merge_ref_text_blocks'),
        (visual,'_is_table_caption_prefix _is_table_unit_line _is_likely_footnote_text _bbox_for_calculation +fallback_inline_caption_fragments +fallback_leading_table_continuation_captions +fallback_no_bbox_caption_fragments regroup_visual_blocks find_best_visual_parent is_block_outside_visual_gap find_stacked_table_caption_cluster'),
        (lists,'fix_pdf_list_blocks fix_pdf_index_blocks fix_office_list_blocks +fix_office_paragraph_titles +fix_office_index_title_blocks'),
        (pdf_structure,'+finish_structure_pages process_structure_blocks'),
        (content,'code_content_clean clean_content'),
        (table,'+merge_table merge_table_content'),
        (rules,'is_table_continuation_text _matches_continuation_caption_prefix'),
    ]:
        for name in funcs.split():
            record(mod,name.lstrip('+'),name.startswith('+'))
    os.chdir(oracle/'source')
    tests = Path('tests/unittest')
    patterns = ['test_postprocess*.py','test_table_merge*.py','test_table_continuation*.py',
                'test_*caption*.py','test_office*list*.py','test_office*title*.py','test_pdf_structure*.py']
    suites = sorted({str(path) for pattern in patterns for path in tests.glob(pattern)})
    if '--extra' in sys.argv:
        # 此组还用到真实 Office、OFD 与 PDF 原件。单独记录以保留最初采集的金标。
        names=(
            'backend_block_object_regressions flash_epub flash_legacy_doc flash_manual_annotations '
            'flash_pages flash_pdf_samples flash_round3_annotations flash_spatial_evidence '
            'middle_json_block_models ofd_assembly ofd_inline_layout office_demo_exports office_demo_pages '
            'pdf_demo_links pdf_script_conflicts pdf_text_styles pdf_unicode_error_line_repair '
            'visual_annotation_anchor text_block_anchor render_table_reflow flash_pdf_short_tails'
        )
        suites=['tests/test_text_list_continuation.py','tests/test_document_envelope.py']
        suites.extend(str(tests/f'test_{name}.py') for name in names.split())
    code = pytest.main(['-q','-p','no:cacheprovider',*suites])
    (target/'operations.json').write_text(json.dumps(list(records.values()),ensure_ascii=False))
    (target/'exceptions.json').write_text(json.dumps(exceptions,ensure_ascii=False))
    print(len(entries),len(suites),len(records),len(exceptions),Counter(r['op'] for r in records.values()))
    if not code and '--links' in sys.argv and '--extra' not in sys.argv:
        raw=origin/'operations.json'
        new=target/'operations.json'
        a,b=[json.loads(f.read_bytes()) for f in (raw,new)]
        keys=('op','args','expected')
        assert len(a)==len(b)
        # 测试现场创建的 PDF 会携带当前时间。因此只允许为内容完全相同的旧行补全测试名。
        changed=0
        for x,y in zip(a,b):
            if x['tests']==y['tests']:continue
            assert all(x[k]==y[k] for k in keys)
            assert list(dict.fromkeys(t.split(' (')[0] for t in y['tests']))==x['tests']
            x['tests']=y['tests']
            changed+=1
        print(changed,'labels updated',target)
        (target/'original-labels.json').write_bytes(raw.read_bytes())
        temp=target/'corrected.json'
        temp.write_text(json.dumps(a,ensure_ascii=False))
        temp.replace(raw)
    sys.exit(code)


if __name__ == '__main__':
    main()
