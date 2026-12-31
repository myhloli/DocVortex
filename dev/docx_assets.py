"""记录 v0.11.2 Word 图片入口的实参、回调、原始图片及异常。测试母本只能首次创建，后续只比较。"""
from base64 import b64encode
from functools import wraps
from hashlib import sha256
from inspect import signature
from io import BytesIO
from pathlib import Path
import json
import os
import sys
import tempfile

import pytest
from PIL import Image
from docvortex.render._internal.docx.assets import DocxAssetError

sys.path.insert(0, str(Path(__file__).resolve().parent))
from verify_upstream import identity, results, ROOT, BASE

DEST = ROOT/'crates/docvortex-render/tests/fixtures/docx-images.json'
SOURCE = 'tests/unittest/test_docx_assets.py'
ROWS = []


def encode(data):
    """保留包括损坏签名和空载荷在内的每个输入字节。"""
    return b64encode(data).decode('ascii')


def observe(fn, op):
    """只观察原测试传给图片准备函数的参数，内部递归由原版自身完成。"""
    @wraps(fn)
    def traced(*args, **kwargs):
        """记录实际调用的路径和调用顺序，避免将当前目录误作显式资源目录。"""
        params = signature(fn).bind(*args, **kwargs)
        params.apply_defaults()
        entry = params.arguments
        resolver = entry.get('asset_resolver')
        item = dict(suite=os.environ['PYTEST_CURRENT_TEST'].rsplit(' (',1)[0], op=op, calls=[], resolver=resolver is not None)
        if op == 'block':
            item['block'] = entry['block'].to_dict()
        elif op == 'html':
            item['source'] = entry['source']
        else:
            item.update(data=encode(entry['data']), declared=entry['declared_extension'])
        if resolver is not None:
            def load(name):
                """在真实回调返回后复制响应。抛出异常时仍保留实际请求路径。"""
                rec = dict(path=name)
                item['calls'].append(rec)
                data = resolver(name)
                rec['data'] = encode(data)
                return data
            entry['asset_resolver'] = load
        ROWS.append(item)
        try:
            image = fn(*params.args, **params.kwargs)
        except DocxAssetError as exc:
            item['error'] = str(exc)
            raise
        item.update(ext=image.extension, size=[image.width_px, image.height_px],
                    svg=encode(image.svg_data) if image.svg_data is not None else None)
        if 'webp_is_converted' in item['suite']:
            with Image.open(BytesIO(image.data)) as picture:
                item['rgba'] = encode(picture.convert('RGBA').tobytes())
        else:
            item['image'] = encode(image.data)
        return image
    return traced


def pytest_collection_modifyitems(items):
    """保持原模块内部函数不变，只替换测试侧导入的三个入口。"""
    mod, = {item.module for item in items}
    for name, op in [('prepare_image_bytes','bytes'),('prepare_block_image','block'),('prepare_html_image','html')]:
        setattr(mod, name, observe(getattr(mod, name), op))


def main():
    """在隔离工作区运行原版，拒绝缺失的回调、跳过的 WebP 断言或母本漂移。"""
    identity()
    os.chdir(BASE)
    with tempfile.TemporaryDirectory() as tmp:
        junit = Path(tmp)/'test.xml'
        code = pytest.main(['-q','-p','no:cacheprovider','--junitxml',str(junit),SOURCE], plugins=[sys.modules[__name__]])
        assert code == 0 and results(junit)['totals'] == {'passed':28}
    assert len({x['suite'] for x in ROWS}) == 27
    wire = (json.dumps(ROWS,ensure_ascii=False,sort_keys=True,indent=1)+'\n').encode()
    if '--init' in sys.argv:
        DEST.parent.mkdir(parents=True, exist_ok=True)
        with DEST.open('xb') as f:
            f.write(wire)
    assert wire == DEST.read_bytes()
    print('DOCX images',len(ROWS),'calls',sum('error' in x for x in ROWS),'rejections',sha256(wire).hexdigest())
    identity()


if __name__ == '__main__':
    main()
