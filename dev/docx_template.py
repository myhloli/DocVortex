"""构建仅含固定样式和页面属性的空白 Word 样板，不接受任何输入文档。"""
from importlib.metadata import distribution
from io import BytesIO
from pathlib import Path
from zipfile import ZIP_DEFLATED,ZipFile,ZipInfo
from docx import Document
import docvortex
from docvortex.render._internal.docx.styles import configure_document,usable_width_emu,usable_width_twips


def generate():
    """保持默认版式、主题与字体表，不包含测试正文、链接、嵌入媒体或外部关系。"""
    root=Path(__file__).resolve().parents[1]
    pkg=distribution('python-docx')
    assert pkg.version=='1.2.0' and docvortex.__version__=='0.11.2'
    license=next(pkg.locate_file(p) for p in pkg.files if str(p).endswith('/licenses/LICENSE'))
    (root/'licenses'/'python-docx-template.txt').write_bytes(license.read_bytes())
    doc=Document()
    configure_document(doc)
    assert (usable_width_emu(doc),usable_width_twips(doc))==(6120130,9638)
    assert not doc.paragraphs and not doc.tables and not doc.inline_shapes
    data=BytesIO()
    doc.save(data)
    with ZipFile(data) as src,ZipFile(root/'resources/docx/blank.docx','w') as out:
        for name in src.namelist():
            raw=src.read(name)
            assert not name.startswith('word/media/') and b'TargetMode="External"' not in raw
            out.writestr(ZipInfo(name),raw,compress_type=ZIP_DEFLATED)


if __name__=="__main__":
    generate()
