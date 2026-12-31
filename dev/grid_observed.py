"""补充真实 Word 占位表格、重排分片的输入索引，与原有人工边界和整本文档集分别保存。"""
from collections import defaultdict
from functools import wraps
from hashlib import sha256
from pathlib import Path
import json
import os
import sys
import tempfile

import pytest
from docvortex.render._internal.common import html_table
from docvortex.render._internal.docx import table

sys.path.insert(0, str(Path(__file__).resolve().parent))
from verify_upstream import BASE, ROOT, identity, results
from grid_reference import shape

OUT = ROOT/'output/exports'
INPUTS = defaultdict(set)


def capture(fn):
    """保留原始调用中的 HTML 或由解析器持有的当前表格节点。"""
    @wraps(fn)
    def record(source,*args,**kwargs):
        """参数不合法的样本同样保留，错误消息是网格契约的一部分。"""
        INPUTS[str(source)].add(os.environ['PYTEST_CURRENT_TEST'].rsplit(' (',1)[0])
        return fn(source,*args,**kwargs)
    return record


def main():
    """测试执行后撤销观察，再用固定版独立求取三种策略的坐标、表头、内容和错误。"""
    identity()
    os.chdir(BASE)
    with tempfile.TemporaryDirectory() as tmp, pytest.MonkeyPatch.context() as patch:
        junit = Path(tmp)/'tests.xml'
        for mod,key in [(html_table,'parse_html_tables'), (table,'parse_html_tables'), (table,'parse_html_table')]:
            patch.setattr(mod,key,capture(getattr(mod,key)))
        status = pytest.main(['-q','-p','no:cacheprovider','--junitxml',str(junit),
                             'tests/unittest/test_docx_table.py','tests/unittest/test_render_table_reflow.py'])
        assert status == 0 and results(junit)['totals'] == dict(passed=24)
    index = []
    with (OUT/'grid-observed.jsonl').open('w') as f:
        for source,tests in INPUTS.items():
            key = sha256(source.encode()).hexdigest()
            expected = {mode:shape(source,mode) for mode in ('strict','reflow','word')}
            f.write(json.dumps([key,source,expected],ensure_ascii=False,separators=(',',':'))+'\n')
            index.append(dict(key=key,tests=sorted(tests)))
    docs = set().union(*INPUTS.values())
    assert len(docs) == 24
    (OUT/'grid-observed.json').write_text(json.dumps(index,ensure_ascii=False,indent=1))
    print('observed tables', len(INPUTS), 'tests',len(docs))
    identity()


if __name__ == '__main__':
    main()
