"""独立二进制容器验收，使用固定 Python SDK 回读两侧输出。"""
from dataclasses import asdict
import base64
from hashlib import sha256
from io import BytesIO
import json
from pathlib import Path
import re
import sys
import docvortex as dv
from PIL import Image

ROOT=Path(__file__).resolve().parents[1]
OUTPUT=ROOT/'output/exports'
DIRECT=OUTPUT/'direct'


def pairs(ext,variant='default'):
    """只枚举真正成功的原版写入，并验证其身份和字节。"""
    assert dv.__version__=='0.11.2' and Path(dv.__file__).is_relative_to(Path(sys.prefix))
    name=variant+'.'+ext
    manifests=sorted((OUTPUT/'reference').glob('*/manifest.json'))
    assert len(manifests)==104
    for path in manifests:
        key=path.parent.name
        record=json.loads(path.read_text())[name]
        if 'error' in record:
            continue
        base=path.parent/name
        assert sha256(base.read_bytes()).hexdigest()==record['sha256']
        yield key,base,OUTPUT/'rust'/key/name,{}
    if variant=='default':
        for case in json.loads((DIRECT/'cases.json').read_text()):
            if case['suffix']==ext and 'error' not in case:
                base=DIRECT/ext/case['sha256']
                assert sha256(base.read_bytes()).hexdigest()==case['sha256']
                yield 'case-'+case['id'][:10],base,DIRECT/'rust'/ext/case['id'],case


def digest(data):
    """采集字节摘要以便在报告中定位具体产物。"""
    return sha256(data).hexdigest()


def image_key(data):
    """仅允许 PNG 无损重新编码，保留所有像素和分辨率，其他资源严格一致。"""
    if not data.startswith(b'\x89PNG\r\n\x1a\n'):
        return digest(data)
    with Image.open(BytesIO(data)) as img:
        assert img.n_frames==1
        return digest(str(img.size).encode()+img.convert('RGBA').tobytes())


def replace_png(match):
    """将回读模型内的内联 PNG 按尺寸和像素校验。"""
    return 'data:image/png;decoded,'+image_key(base64.b64decode(match.group(1),validate=True))


def read(path,ext,modified=None):
    """比较旧版本回读的完整语义、原始模型、诊断与所有素材。"""
    try:
        r=dv.parse(path.read_bytes(),file_suffix=ext,keep_model_json=True)
    except ValueError as e:
        return json.dumps(dict(error=type(e).__name__,message=str(e)),ensure_ascii=False)
    model=r.model_json.to_dict(skip_defaults=False)
    middle=r.middle_json.to_dict(skip_defaults=False)
    if modified is not None:
        for view in (model,middle):
            document=view['metadata']['document']
            if document and document.get('modified_at') is not None:
                assert document['modified_at']==modified,(document['modified_at'],modified)
                document['modified_at']='verified'
    raw=json.dumps(dict(model=model,middle=middle,diagnostics=[asdict(d) for d in r.diagnostics],assets={k:image_key(b) for k,b in r.assets.items()}),ensure_ascii=False,sort_keys=True)
    return re.sub(r'data:image/png;base64,([A-Za-z0-9+/=]+)',replace_png,raw)


def diff(a,b):
    """指示严格比较的首个差异和双方完整摘要，避免记录完整语料。"""
    if a==b:
        return None
    i=next((i for i,(l,r) in enumerate(zip(a,b)) if l!=r),min(len(a),len(b)))
    return dict(offset=i,left=a[max(0,i-52):i+123],right=b[max(0,i-52):i+123],sha=[digest(v.encode()) for v in [a,b]])
