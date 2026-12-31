"""逐次核对原版实际传入的 PDF 渲染选项，包含非法后端、NaN 和无穷值。"""
from collections import Counter
from functools import wraps
from hashlib import sha256
from inspect import signature
from pathlib import Path
import json, os, struct, subprocess, sys, tempfile
import pytest
from docvortex.document.pdf import images, raster

sys.path.insert(0, str(Path(__file__).resolve().parent))
from verify_upstream import BASE, ROOT, identity, results

OUT = ROOT/'output/native/pdf/raster-options'
BINARY = ROOT/'target/release/examples/check_raster_options'
SUITES = {
    'unittest/test_pdf_adaptive_raster.py': ('geometric_scale','bitmap_cap','render_environment'),
    'test_pdf_render_session.py': ('default_auto_render_backend_and_explicit_modes','unknown_render_backend_is_not_silently_ignored'),
}
ENV = ('RENDER_BACKEND','RENDER_DPI','AUTO_UPSCALE','MAX_UPSCALE_DPI')
ROWS = []


def capture(original):
    """完整保留参照执行行为，所有预期值在原版测试结束后才与 Rust 比对。"""
    @wraps(original)
    def wrapped(*args, **kwargs):
        """只对有限的基础值接口采样，按当前实参和环境绑定，不模拟读取器。"""
        params = signature(original).bind(*args, **kwargs)
        params.apply_defaults()
        request = dict(op=original.__name__, **params.arguments)
        if request.get('bitmap_only_max_dpi') is not None:
            request['bitmap_only_max_dpi'] = str(request['bitmap_only_max_dpi'])
        env = {k: os.environ[k] for k in ('DOCVORTEX_PDF_'+s for s in ENV) if k in os.environ}
        test = os.environ['PYTEST_CURRENT_TEST'].rsplit(' (',1)[0]
        row = dict(suite=test, env=env, request=request)
        try:
            value = original(*args, **kwargs)
        except ValueError as exc:
            assert original is BACKEND
            row['result'] = dict(code='invalid_data',message=str(exc))
            ROWS.append(row)
            raise
        row['result'] = struct.unpack('>Q',struct.pack('>d',value))[0] if request['op']=='compute_render_scale' else value
        ROWS.append(row)
        return value
    return wrapped


BACKEND = images.get_pdf_render_backend


def main():
    """在原始测试内采集，独立进程清空继承的配置运行 Rust，只登记完整通过的回放。"""
    identity()
    OUT.mkdir(exist_ok=True,parents=True)
    folder = Path(tempfile.mkdtemp(dir=OUT))
    for name in ('compute_render_scale','estimate_page_image_bytes','get_pdf_auto_upscale',
                 'get_default_pdf_render_dpi','get_pdf_max_upscale_dpi'):
        setattr(raster,name,capture(getattr(raster,name)))
    images.get_pdf_render_backend = capture(BACKEND)
    tests = [f'tests/{suite}::test_{name}' for suite, names in SUITES.items() for name in names]
    os.chdir(BASE)
    code = pytest.main(['-q','--tb=short','-p','no:cacheprovider','--junitxml',str(folder/'tests.xml'),
                        '--basetemp',str(folder/'tmp'),*tests])
    report = results(folder/'tests.xml')
    (folder/'index.json').write_text(json.dumps(ROWS,ensure_ascii=False,allow_nan=False,indent=1))
    if code:
        raise SystemExit(code)
    observed = {}
    for row in ROWS:
        payload = json.dumps(row['request'],allow_nan=False).encode()
        key = (payload, tuple(row['env'].items()))
        if key not in observed:
            raw = subprocess.check_output([BINARY], input=payload, env=dict(PATH='/nonexistent',**row['env']),cwd=folder)
            observed[key] = json.loads(raw)
        row['actual'] = observed[key]
    data = json.dumps(ROWS,ensure_ascii=False,indent=1).encode()
    (folder/'index.json').write_bytes(data)
    differences = [i for i,row in enumerate(ROWS) if row['result'] != row['actual']]
    report.update(code=code,observed=len({row['suite'] for row in ROWS}),inputs=len(observed),
                  calls=Counter(row['request']['op'] for row in ROWS),
                  differences=differences,sha256=sha256(data).hexdigest())
    (folder/'report.json').write_text(json.dumps(report,indent=1))
    print(folder, report['totals'],report['calls'],report['observed'],len(observed),'differences',differences[:5])
    identity()
    assert report['totals']==dict(passed=32) and report['observed']==32 and not differences
    for name in ('index.json','report.json'):
        (OUT/name).write_bytes((folder/name).read_bytes())


if __name__ == '__main__':
    main()
