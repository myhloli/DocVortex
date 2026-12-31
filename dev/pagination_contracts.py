"""在原始分页测试中直接解码 Rust 写出的像素和 PDF，独立核对输入计划、选项、摘要和失败行为。"""
from collections import Counter
from contextlib import closing, contextmanager
from dataclasses import asdict
from hashlib import sha256
from io import BytesIO
from pathlib import Path
import json, math, os, subprocess, sys, tempfile

from PIL import Image
from pypdf import PdfReader
import pytest
import docvortex.document.image_pagination as ip

sys.path.insert(0,str(Path(__file__).resolve().parent))
from verify_upstream import BASE, ROOT, identity, results

OUT=ROOT/'output/native/pagination/contracts'
BINARY=ROOT/'target/release/examples/check_contracts'
ROWS=[]
IMAGES={}


def call(op, **values):
    """输入输出独立保存。测试源码与预期答案均不发给 Rust。"""
    data=json.dumps(dict(op=op,**values),ensure_ascii=False,allow_nan=False,sort_keys=True).encode()
    key=sha256(data).hexdigest()
    folder=OUT/'artifacts'/key
    folder.mkdir(parents=True,exist_ok=True)
    (folder/'input.json').write_bytes(data)
    with tempfile.TemporaryDirectory() as work:
        raw=subprocess.check_output([BINARY],input=data,cwd=work,env=dict(PATH='/nonexistent'))
    (folder/'actual.json').write_bytes(raw)
    result=json.loads(raw)
    ROWS.append(dict(key=key,suite=os.environ['PYTEST_CURRENT_TEST'].rsplit(' (',1)[0],op=op,
                     digest=sha256(raw).hexdigest(),error=result.get('error')))
    return result


def rejection(result, exc):
    """分页限额与普通参数错误必须保持类别及完整消息。"""
    expected=dict(error=dict(kind=type(exc).__name__,message=str(exc)))
    assert result==expected,(ROWS[-1]['key'],result,expected)


@contextmanager
def normalized(data, max_pixels):
    """源图用 Rust 无损模式封装，逐字节比较后把 PDF 内的像素交给原来的尺寸、方向与颜色断言。"""
    actual=call('normalize',source=data.hex(),max=max_pixels)
    try:
        with ip._normalized_image(data,max_pixels) as (image,mode,orientation):
            expected=image.tobytes()
            size=image.size
    except ValueError as exc:
        rejection(actual,exc)
        raise
    out=actual['out']
    plan=out['plan']
    page,=PdfReader(BytesIO(bytes.fromhex(out['pdf'])),strict=True).pages
    obj,=page['/Resources']['/XObject'].values()
    obj=obj.get_object()
    assert obj['/Filter']=='/FlateDecode' and (obj['/Width'],obj['/Height'])==size
    rgb=obj.get_data()
    assert rgb==expected and sha256(rgb).hexdigest()==plan['normalized_sha256']
    assert (plan['source_mode'],plan['source_orientation'])==(mode,orientation)
    assert plan['source_sha256']==sha256(data).hexdigest()
    IMAGES[plan['source_sha256']]=data
    with closing(Image.frombytes('RGB',size,rgb)) as restored:
        yield restored,plan['source_mode'],plan['source_orientation']


def encode(rgb, plan):
    """给定人工不等高切点，从源字节用公开接口重放，交由上游 PDFium 和 PyPDF 原样逐页检查。"""
    assert sha256(rgb).hexdigest()==plan.normalized_sha256
    out=call('replay',source=IMAGES[plan.source_sha256].hex(),plan=plan.to_dict())['out']
    assert out['plan']==plan.to_dict()
    return bytes.fromhex(out['pdf'])


def options(**values):
    """标准 JSON 无 NaN，使用显式标记让 Rust 构造同一个浮点值再检查。"""
    nan=math.isnan(values.get('dpi',0))
    if nan:assert len(values)==1
    answer=call('options',options={} if nan else values,nan=nan)
    try:
        expected=ip.ImagePaginationOptions(**values)
    except ValueError as exc:
        rejection(answer,exc)
        raise
    assert answer['out']==asdict(expected)
    return expected


def pytest_collection_modifyitems(items):
    """在单个独立上游测试进程中替换校验入口，保留所有原断言和期望值。"""
    module,={item.module for item in items}
    make=module._plan
    restore=module.ImagePaginationPlan.from_dict

    def plan(source,image,cuts):
        """提供同一源图和相同字段，逐项检查整数类型、覆盖、切点单调性和计划身份。"""
        try:
            expected=make(source,image,cuts)
        except ValueError as exc:
            base=make(source,image,(0,image.height)).to_dict()
            base.update(cuts=list(cuts),status='partitioned' if len(cuts)>2 else 'not_needed')
            rejection(call('plan',plan=base),exc)
            raise
        out=call('plan',plan=expected.to_dict())['out']
        assert out['sha']==expected.sha256
        return restore(out['plan'])

    def read_plan(cls,payload):
        """同时检查旧版本缺省选项、错误标量以及严格拒绝未知字段。"""
        answer=call('plan',plan=payload)
        try:
            expected=restore(payload)
        except TypeError:
            assert payload.get('future_unknown') is True and 'future_unknown' in answer['error']['message']
            raise
        except ValueError as exc:
            rejection(answer,exc)
            raise
        assert answer['out']==dict(sha=expected.sha256,plan=expected.to_dict())
        return restore(answer['out']['plan'])

    module._plan=plan
    module._normalized_image=normalized
    module._encode_pdf=encode
    module.ImagePaginationOptions=options
    module.ImagePaginationPlan.from_dict=classmethod(read_plan)


def main():
    """必须完整运行同一文件，额外核对每类直接交给 Rust 的调用数量和拒绝。"""
    identity()
    OUT.mkdir(exist_ok=True,parents=True)
    run=Path(tempfile.mkdtemp(dir=OUT))
    os.chdir(BASE)
    code=pytest.main(['-q','--tb=short','-p','no:cacheprovider','--junitxml',str(run/'tests.xml'),
                      '--basetemp',str(run/'tmp'),'tests/test_image_pagination_contracts.py',*sys.argv[1:]],
                     plugins=[sys.modules[__name__]])
    report=results(run/'tests.xml')
    report.update(program=sha256(BINARY.read_bytes()).hexdigest(),code=code,
                  calls=Counter(r['op']for r in ROWS),tests=len({r['suite'] for r in ROWS}),
                  rejections=sum(bool(r['error'])for r in ROWS))
    (run/'report.json').write_text(json.dumps(report,ensure_ascii=False,indent=1))
    (run/'index.json').write_text(json.dumps(ROWS,ensure_ascii=False,indent=1))
    print(run,report['totals'],report['calls'],report['tests'],report['rejections'])
    identity()
    if code:raise SystemExit(code)
    if not sys.argv[1:]:
        assert report['totals']==dict(passed=68) and report['calls']['replay']==1
        assert report['tests']>=35 and report['rejections']>=25
        for name in ('report.json','index.json'):(OUT/name).write_bytes((run/name).read_bytes())


if __name__=='__main__':
    main()
