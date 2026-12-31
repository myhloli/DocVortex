"""在固定版标题、空间分配和原版式表格测试中采集直接调用，包括只由记录渲染器发起的真实绘制。"""
from dataclasses import asdict
from functools import wraps
from pathlib import Path
from hashlib import sha256
import json,sys,os,tempfile
from loguru import logger
from docvortex.render._internal.pdf.original import OriginalPdfRenderer
from docvortex.render._internal.pdf import diagnostics
from docvortex.document.pdf.layout import LAYOUT_EXTENSION
import pytest

sys.path.insert(0,str(Path(__file__).resolve().parent))
from verify_upstream import identity, results, ROOT, BASE
import binary_reference as ref
OUT=ROOT/'output/exports/layout-cases'


def trace_recorders():
    """测试内的子类只额外记录几何。保留其实际字节，按等价的公开选项重放。"""
    original=OriginalPdfRenderer.render
    @wraps(original)
    def record(renderer):
        """记录原始页尺寸、标题和完整中间协议，保留诊断的真实顺序。"""
        if type(renderer) is OriginalPdfRenderer:
            return original(renderer)
        assert renderer.asset_resolver is None
        model=renderer.middle_json
        geo=model.extensions[LAYOUT_EXTENSION]['pages']
        assert renderer.page_sizes=={p['page_idx']:(p['width_pt'],p['height_pt'])for p in geo}
        state=diagnostics._diagnostics.get()
        start=len(state or [])
        with diagnostics.collect_pdf_diagnostics() if state is None else ref.context(state) as diags:
            data=original(renderer)
            source=dict(params=dict(middle_json=model,document_title=renderer.document_title,layout='original'),
                        suffix='pdf',resolver=False,calls=[])
            suite=os.environ['PYTEST_CURRENT_TEST'].rsplit(' (',1)[0]
            raw=json.dumps(source,default=ref.encode_arg,ensure_ascii=False)
            key=sha256((raw+suite).encode()).hexdigest()
            ref.cases[key]=dict(id=key,suite=suite,**json.loads(raw),sha256=ref.store('pdf',data),
                                diagnostics=[asdict(d)for d in diags[start:]])
            return data
    OriginalPdfRenderer.render=record


def main():
    """分离原先的直接导出金标，新增样本仅写入独立目录。"""
    identity()
    logger.remove()
    os.chdir(BASE)
    ref.dest=OUT
    for name in ('pdf','assets'):(OUT/name).mkdir(exist_ok=True,parents=True)
    trace_recorders()
    ref.record(ref.pdf,'pdf')
    names='title_space title_font_plan structured_tables table_cache table_round2'.split()
    junit=OUT/'suite.xml'
    code=pytest.main(['-q','-p','no:cacheprovider','--basetemp',tempfile.mkdtemp(dir=OUT),
                      '--junitxml',str(junit),*['tests/unittest/test_pdf_'+n+'.py'for n in names]])
    rows=sorted(ref.cases.values(),key=lambda r:(r['suite'],r['id']))
    (OUT/'cases.json').write_text(json.dumps(rows,ensure_ascii=False))
    report=results(junit)
    report.update(code=code,tests=len({row['suite']for row in rows}),calls=len(rows))
    (OUT/'capture.json').write_text(json.dumps(report,ensure_ascii=False,indent=1))
    print(report['totals'],report['tests'],report['calls'],len(ref.typed))
    assert not code and not ref.typed


if __name__=='__main__':
    main()
