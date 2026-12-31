"""冻结 v0.11.2 的两张标准提示图，避免用户机器字体影响内容与素材名。"""
from docvortex.analyzers.native.office import image
from pathlib import Path
from base64 import b64decode

dst=Path(__file__).resolve().parents[1]/'resources/office'
dst.mkdir(exist_ok=True)
for name,make in [('vector',image.get_standard_vector_placeholder_data_uri),('limit',image.get_image_limit_placeholder_data_uri)]:
    header,raw=make().split(',',1)
    assert header=='data:image/jpeg;base64'
    (dst/f'{name}.jpg').write_bytes(b64decode(raw,validate=True))

# OpenDocument 的两种矢量预览提示图与 OOXML 的提示不同。
from docvortex.analyzers.native.office.odf.text import _serialize_odf_image

for ext in ('svg','svm'):
    uri=_serialize_odf_image(b'invalid',part_name='item.'+ext,content_type=None)
    header,raw=uri.split(',',1)
    assert header=='data:image/jpeg;base64'
    (dst/f'odf-{ext}.jpg').write_bytes(b64decode(raw,validate=True))
