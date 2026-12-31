"""重放包、无签名文本、伪装输入及真实样本的三种公开判型方式。"""
from pathlib import Path
from io import BytesIO
from zipfile import ZipFile, ZIP_DEFLATED
import json
import sys
import warnings

from docvortex.document.detection import guess_suffix_by_bytes, guess_suffix_by_path
from docvortex.document.iwork import read_index
from docvortex.errors import DocumentError

ROOT = Path(__file__).resolve().parents[1]
OUT = ROOT / "output/detection"
ORACLE = ROOT / "output/oracle"
sys.path.insert(0, str(ORACLE / "source/tests/unittest"))
import test_guess_suffix_ooxml as office


def archive(parts):
    """建立只用于测试的压缩容器，允许特意构造同名条目。"""
    out = BytesIO()
    with ZipFile(out, "w", ZIP_DEFLATED) as z, warnings.catch_warnings():
        warnings.simplefilter("ignore", UserWarning)
        for name, contents in parts:
            z.writestr(name, contents)
    return out.getvalue()


def controls():
    """固定覆盖签名优先级、命名空间和 OOXML 主关系的多种兼容写法。"""
    yield "alt.docx", office._build_ooxml_package()
    yield "strict.xlsx", office._build_ooxml_package(office_rel=office.STRICT_OFFICE_REL)
    yield "comment.docx",office._build_ooxml_package(main_xml=b'<!--<presentation/>--><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"/>')
    yield "unrelated.xlsx",office._build_ooxml_package(main_xml=b'<document xmlns="urn:unrelated"/>')
    yield "root.docx",office._build_ooxml_package(main_part="word/document.xml", include_root_rels=False)
    yield "strict.pptx",office._build_ooxml_package(main_xml=b'<p:presentation xmlns:p="http://purl.oclc.org/ooxml/presentationml/main"/>')
    yield "override.docx",office._build_ooxml_package(content_types=f'<Types><Override PartName="/content/main.xml" ContentType="{office.PPT_MAIN_CT}"/></Types>')
    yield "fake.doc",bytes.fromhex("d0cf11e0a1b11ae1")+bytes(512)
    yield "rtf.csv", b"\xef\xbb\xbf \r\n{\\RTF1\\ANSI body}"
    yield "bad-rtf.tsv", b" "*65+b"{\\RTF1\\ANSI body}"
    yield "mixed.mht", b'From: a@b\r\nContent-Type: Multipart/Related; \r\n boundary="abc"\r\n\r\nx'
    yield "noheader.mhtml", b"multipart/related;boundary=X"
    yield "single.tsv", b"name\tcity\nAlice\tLondon\nBob\tParis\n"*5
    yield "empty.pages", b""
    yield "empty.tex", b""
    yield "empty.htm", b""
    yield "plain.tex", b"1+1=2"
    yield "fake.numbers", b"Simple text"
    yield "ole.wps", bytes.fromhex("d0cf11e0a1b11ae1")
    yield "wrong.dps", b"%PDF-1.7\n"
    yield "root.epub", archive([("META-INF/container.xml",'<container><rootfile full-path="/a.xml"/></container>'),("a.xml","")])
    yield "broken.epub", archive([("META-INF/container.xml",'<container><rootfile full-path="/missing"/></container>')])
    yield "manifest.xls",archive([("META-INF/manifest.xml",'<m:manifest xmlns:m="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0"><m:file-entry m:full-path="/" m:media-type="application/vnd.oasis.opendocument.spreadsheet"/></m:manifest>')])
    yield "duplicate.docx",archive([("word/document.xml","1"),("word/document.xml","2")])
    yield "zero.pages",archive([("Index/Document.iwa","")])
    yield "encrypted.key",archive([("Index/Document.iwa",""),(".iwpv2","")])
    yield "invalid.numbers",archive([("Index/Document.iwa",b"abcd")])
    yield "ofd.epub",archive([("mimetype","application/epub+zip"),("OFD.xml",'<OFD xmlns="http://www.ofdspec.org" Version="1.0"><DocBody/></OFD>')])
    yield "signature.png", b"\x89PNG\r\n\x1a\n" + bytes(128)


def result(function,*args):
    """区分判型失败的字符串标签与需要上报的包读取错误。"""
    try:
        return function(*args)
    except DocumentError as e:
        return dict(code=e.code,message=e.message,param=e.param)


def main():
    """记录实际文件、仅内容和多种别名的预期值，单列 iWork 的完整索引。"""
    OUT.mkdir(parents=True,exist_ok=True)
    paths = [ORACLE / "inputs" / item["path"] for item in json.loads((ORACLE/"inputs.json").read_text()).values()]
    for name,data in controls():
        (OUT/name).write_bytes(data)
        paths.append(OUT/name)
    rows=[]
    for path in paths:
        data=path.read_bytes()
        names=[None,path.name,"file.wps","file.et","file.dps","misnamed.csv","misnamed.html","misnamed.tex"]
        expected = [result(guess_suffix_by_bytes,data,name) for name in names]
        rows.append(dict(path=str(path.relative_to(ROOT)),names=names,expected=expected,by_path=result(guess_suffix_by_path,path)))
        if expected[0] in ("pages","numbers","key"):
            with ZipFile(path) as package:
                index=read_index(package,metadata_only=False)
            (OUT/(path.name+".json")).write_text(json.dumps(index,ensure_ascii=False))
    (OUT/"reference.json").write_text(json.dumps(rows,ensure_ascii=False,indent=2))
    print(len(rows),sum(1+len(row["names"]) for row in rows))


if __name__ == "__main__":
    main()
