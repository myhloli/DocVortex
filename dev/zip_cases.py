"""在 v0.11.2 原始用例内旁录 OOXML 预检与公开入口，保留本次调用中实际缩小的预算。"""
from functools import wraps
from hashlib import sha256
from io import BytesIO
from pathlib import Path
from zipfile import ZipFile
import json
import os
import sys
import tempfile

import pytest
from docvortex import api
from docvortex.analyzers.native.office import ooxml_chart
from docvortex.analyzers.native.office.docx.docx_converter import DocxConverter
from docvortex.analyzers.native.office.pptx.pptx_converter import PptxConverter
from docvortex.analyzers.native.office.xlsx.xlsx_converter import XlsxConverter
from docvortex.document import detection
from docvortex.errors import DocumentError, ResourceLimitError
from docvortex.foundation import ooxml_zip

sys.path.insert(0,str(Path(__file__).resolve().parent))
from verify_upstream import identity, ROOT, BASE, results
OUT=ROOT/'output/zip-cases'
LIMITS={k:v for k,v in vars(ooxml_zip).items() if k.startswith('MAX_') and isinstance(v,int)}
ROWS=[]


def source_bytes(value):
    """以独立句柄或借用流快照读取输入，确保原调用看见相同的位置和原件。"""
    if isinstance(value,(bytes,bytearray)):
        return bytes(value)
    if isinstance(value,(str,Path)):
        return Path(value).read_bytes()
    if isinstance(value,BytesIO):
        return value.getvalue()
    return Path(value.name).read_bytes()


def capture(owner,attr,operation,offset=0):
    """仅记录在测试中实际发生的输入和业务异常，不替代判型和任何读取逻辑。"""
    original=getattr(owner,attr)
    @wraps(original)
    def traced(*args,**kwargs):
        """在调用前冻结预算，退出后核实资源异常类型和公开错误三元组。"""
        suite=os.environ.get('PYTEST_CURRENT_TEST','').rsplit(' (',1)[0]
        if operation=='directory' and 'test_classic_zip_accepts_exactly' not in suite:
            return original(*args,**kwargs)
        value=args[offset] if len(args)>offset else kwargs['file']
        data=source_bytes(value)
        key=sha256(data).hexdigest()
        file=OUT/key
        if not file.exists():file.write_bytes(data)
        limits={'ooxml_zip.'+k:getattr(ooxml_zip,k) for k,v in LIMITS.items() if getattr(ooxml_zip,k)!=v}
        row=dict(suite=suite,op=operation,key=key,limits=limits,suffix=kwargs.get('file_suffix'),
                 path=isinstance(value,(str,Path)),probe=kwargs.get('ooxml_only',False))
        try:
            result=original(*args,**kwargs)
        except DocumentError as e:
            row.update(error=dict(code=e.code,message=e.message,param=e.param),limit=isinstance(e,ResourceLimitError))
            ROWS.append(row)
            raise
        if operation=='package':
            row['expected']=[args[0].is_ooxml,len(args[0].infolist())]
        elif operation=='directory':
            row['expected']=65535
        else:
            raise AssertionError((operation,suite,'unexpected success'))
        ROWS.append(row)
        return result
    setattr(owner,attr,traced)


def extra():
    """对包含引号、换行和中文的合法成员名检查拒绝消息中的转义与界限。"""
    for name in ("it's a book.xml",'内部/正文.xml','test\nname.xml','foo\\path.xml'):
        stream=BytesIO()
        with ZipFile(stream,'w') as archive:
            archive.writestr(name,b'x'*129)
        with pytest.MonkeyPatch.context() as patch:
            patch.setattr(ooxml_zip,'MAX_ENTRY_BYTES',128)
            with pytest.raises(ResourceLimitError):
                ooxml_zip.validate_ooxml_package(stream.getvalue())


def main():
    """保存两个原版测试文件的实参清单，并保留未触发文件读取的纯模拟测试。"""
    identity()
    OUT.mkdir(exist_ok=True)
    os.chdir(BASE)
    capture(ooxml_zip.OoxmlZipFile,'__init__','package',1)
    capture(ooxml_zip,'_check_directory_before_open','directory')
    for method in ('guess_suffix_by_bytes','guess_suffix_by_path'):
        capture(detection,method,method)
    for method in ('parse','extract_metadata'):
        capture(api,method,method)
    for prefix,target in [('docx',DocxConverter),('pptx',PptxConverter),('xlsx',XlsxConverter)]:
        capture(target,'convert',prefix,1)
    capture(ooxml_chart,'html_table_from_excel_bytes','workbook')
    junit=OUT/'suite.xml'
    code=pytest.main(['-q','-p','no:cacheprovider','--basetemp',tempfile.mkdtemp(dir=OUT),
                      '--junitxml',str(junit),'tests/test_ooxml_zip_budget.py','tests/test_ooxml_budget_integration.py'])
    assert not code,code
    extra()
    report=results(junit)
    report.update(code=code,tests=len({row['suite'] for row in ROWS if row['suite']}),calls=len(ROWS))
    (OUT/'index.json').write_text(json.dumps(ROWS,ensure_ascii=False,indent=1))
    (OUT/'capture.json').write_text(json.dumps(report,ensure_ascii=False,indent=1))
    print(report['totals'],report['tests'],report['calls'])


if __name__=='__main__':
    main()
