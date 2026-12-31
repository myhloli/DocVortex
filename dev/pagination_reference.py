"""采集原始图片、流式 PNG、折页及单图 PDF 的计划、异常和独立 PDF 字节。"""
from collections import Counter
from dataclasses import asdict
from functools import wraps
from hashlib import sha256
from inspect import signature
from pathlib import Path
from PIL import Image
from threading import Lock
import os
import json
import tempfile
import sys
import pytest
from loguru import logger

import docvortex as dv
from docvortex.document import image_pagination as ip, _single_image_pdf as spdf, _streaming_png as stream

ROOT=Path(__file__).resolve().parents[1]
BASE=ROOT/'output/oracle/source'
OUT=ROOT/'output/native/pagination'
BLOBS=OUT/'blobs'
LOCK=Lock()
ROWS={}
CATEGORY='tests'


def digest(data):
    """对一次性字节缓冲计算完整身份。"""
    return sha256(data).hexdigest()


def blob(data):
    """并发录制时相同输入也按内容只保存一份。"""
    key=digest(data)
    path=BLOBS/key
    with LOCK:
        if not path.exists():path.write_bytes(data)
    return key


def limits():
    """保存测试阶段实际的资源限额，公开默认值与注入值分开。"""
    return dict(memory=ip._MAX_MONOLITHIC_PIXELS,single=spdf._MAX_MONOLITHIC_PIXELS,
                threshold=ip._STREAMING_THRESHOLD_PIXELS,batch=stream._BATCH_BYTES,
                chunk=stream._INPUT_CHUNK,forced=stream._band_geometry.__name__=='<lambda>',
                warning_pixels=Image.MAX_IMAGE_PIXELS)


def snapshot(value):
    """原生结果及 PDF 本体分开保存，不把 PDF 容器随机字段当成内容。"""
    if value is None:return None
    if isinstance(value,Image.Image):
        return dict(mode=value.mode,size=value.size,rgb=digest(value.tobytes()))
    v=dict(pdf=blob(value.pdf_bytes),plan=value.plan.to_dict() if value.plan else None,
           canonical=value.plan.to_json() if value.plan else None,sha=value.plan.sha256 if value.plan else None,
           rects=value.plan.source_rects if value.plan else None)
    if isinstance(value,ip.PreparedSingleImagePdf):
        v.update(status=value.status,source_pdf_sha256=value.source_pdf_sha256,reason=value.reason,
                 source_image_sha256=value.source_image_sha256,source_matrix=value.source_matrix,
                 source=blob(value.source_image_bytes) if value.source_image_bytes is not None else None)
    return v


def observe(name):
    """调用公开函数时记录字节、配置、异常和实际计划。"""
    original=getattr(ip,name)
    sig=signature(original)

    @wraps(original)
    def record(*args,**kw):
        """调用前固定参数，输出经过独立快照，不改变原版生命周期。"""
        bound=sig.bind(*args,**kw)
        bound.apply_defaults()
        params=dict(bound.arguments)
        data=params.pop(next(iter(params)))
        if not isinstance(data,bytes):return original(*args,**kw)
        if 'pagination'in params and params['pagination']is not None:
            if not isinstance(params['pagination'],ip.ImagePaginationOptions):return original(*args,**kw)
            params['pagination']=asdict(params['pagination'])
        if 'plan'in params:
            if not isinstance(params['plan'],ip.ImagePaginationPlan):return original(*args,**kw)
            params['plan']=params['plan'].to_dict()
        test=os.environ.get('PYTEST_CURRENT_TEST',CATEGORY).split(' (call)')[0]
        row=dict(op=name,params=params,limits=limits(),input=blob(data))
        try:
            value=original(*args,**kw)
        except Exception as exc:
            row['error']=dict(kind=type(exc).__name__,message=str(exc))
            raise
        else:
            row['out']=snapshot(value)
            return value
        finally:
            if 'out'in row or 'error'in row:
                raw=json.dumps(row,ensure_ascii=False,allow_nan=False)
                with LOCK:
                    cases=ROWS.setdefault(raw,[])
                    if test not in cases:cases.append(test)

    setattr(ip,name,record)


def corpus():
    """对原项目留存的全量长图做计划、输出和重放，不沿用实验分支结论。"""
    global CATEGORY
    folder=ROOT.parent/'docvortex/.baseline/long-image-pagination'
    sources=[]
    for line in (folder/'corpus/manifest.jsonl').read_text().splitlines():
        item=json.loads(line)
        f=folder/item['input_path']
        assert digest(f.read_bytes())==item['input_sha256']
        sources.append((f,item['sample_id'],item['category'] if item['capture_complete']else 'incomplete'))
    extra=Path.home()/'Downloads/09七国语言折页说明书0817qu-02.jpg'
    if extra.exists():sources.append((extra,'wide-manual','wide'))
    for i,(src,key,group) in enumerate(sources):
        CATEGORY=f'corpus/{group}/{key}'
        data=src.read_bytes()
        print(i,CATEGORY,len(data),flush=True)
        try:
            result=ip.prepare_image_pdf(data,pagination=ip.ImagePaginationOptions())
        except (ValueError,OSError)as e:
            print('rejection',type(e).__name__,e,flush=True)
            continue
        assert result.plan.source_sha256==digest(data)
        plan=ip.ImagePaginationPlan.from_dict(result.plan.to_dict())
        replay=ip.replay_image_pdf(data,plan=plan)
        assert replay.plan.sha256==result.plan.sha256
        print(plan.status,plan.axis,plan.page_count,plan.pixel_encoding,len(result.pdf_bytes),flush=True)
        del data,result,replay


def main():
    """原测试及真实语料使用相同协议，在不同进程独立生产清单。"""
    assert dv.__version__=='0.11.2' and Path(dv.__file__).is_relative_to(Path(sys.prefix))
    logger.remove()
    BLOBS.mkdir(parents=True,exist_ok=True)
    for name in ['prepare_image_pdf','replay_image_pdf','read_single_image_rgb','prepare_single_image_pdf']:observe(name)
    os.chdir(BASE)
    suffix='tests'
    if sys.argv[1:]==['--corpus']:
        suffix='real'
        corpus()
    else:
        suites='test_image_pagination test_image_pagination_contracts test_streaming_png_pagination test_single_image_pdf_pagination test_wide_folds'.split()
        code=pytest.main(['-q','-p','no:cacheprovider','--basetemp',tempfile.mkdtemp(prefix='pytest-',dir=OUT),*[f'tests/{s}.py' for s in suites]])
        if code:sys.exit(code)
        # 独立调用单图恢复入口，验证同一容器的保守拒绝与实际 RGB。
        for raw in list(ROWS):
            row=json.loads(raw)
            if row['op']=='prepare_single_image_pdf':
                data=(BLOBS/row['input']).read_bytes()
                try:ip.read_single_image_rgb(data,min_width=1,max_pixels=80_000_000)
                except (ValueError,OSError):pass
    cases=[dict(**json.loads(raw),tests=tests)for raw,tests in ROWS.items()]
    print(len(cases),Counter((r['op'],r.get('error',{}).get('kind'))for r in cases))
    (OUT/f'{suffix}.json').write_text(json.dumps(cases,ensure_ascii=False,allow_nan=False))


if __name__=='__main__':
    main()
