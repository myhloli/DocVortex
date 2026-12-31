"""在冻结的 Office 测试实际调用处保存输入、资源预算与所有原生页面。"""
import os
import io
import json
import sys
import tempfile
import inspect
import importlib
from pathlib import Path
from functools import wraps
from loguru import logger

sys.path.insert(0,str(Path(__file__).resolve().parent))
import native_reference as ref

SUITES="""
docx_complex_fields docx_footnotes docx_header_footer docx_preparse_reuse
docx_special_char_tables docx_table_context docx_table_metafiles flash_docx_equationxml
flash_image_mtef flash_iwork flash_legacy_chart_data flash_legacy_doc flash_legacy_doc_mtef
flash_legacy_ppt flash_legacy_xls flash_legacy_xls_ppt_mtef flash_mtef_v5 flash_numbers
flash_odf flash_office_image_mtef flash_office_metafile flash_office_models
flash_office_mtef_v5 flash_office_package_normalizers flash_office_title_types
flash_ooxml_mtef flash_pages flash_rtf flash_shared_helpers flash_spreadsheet_projector
flash_wps legacy_picture_limits odf_grid_build_width office_demo_exports office_image_alt_text
office_image_limit_fallback office_robust_fixtures office_table_hyperlinks rtf_prelude_index
spreadsheet_sparse_adapters visual_annotation_anchor word_comments xls_record_views
xlsx_image_sources xlsx_package_normalizer xlsx_projection_cache xlsx_resource_budget
office_parser_regressions docx_assets docx_table
""".split()
NATIVE='docvortex.analyzers.native.office.'
SPECIAL=[]


def wrap(cls,suffix):
    """直接记录转换器结果，不将模拟模型、磁盘路径或调用方的流对象传给产品。"""
    original=cls.convert
    signature=inspect.signature(original)

    @wraps(original)
    def convert(self,*args,**kwargs):
        """保持真实流的读写位置与读取限制，无法无副作用检查的定制流另列。"""
        test=os.environ.get("PYTEST_CURRENT_TEST",os.environ.get("NATIVE_FIXTURE","")).split(' (')[0]
        params=signature.bind(self,*args,**kwargs)
        source=list(params.arguments.values())[1]
        if isinstance(source,io.BytesIO):
            data=source.getvalue()
            if suffix not in ('pptx','xlsx'):
                data=data[source.tell():]
        elif type(source) in (io.BufferedReader,io.FileIO):
            with ref.BUILTIN_OPEN(source.name,'rb')as f:
                data=f.read()
        else:
            SPECIAL.append([test,suffix,type(source).__name__])
            return original(self,*args,**kwargs)
        key=ref.digest(data)
        path=ref.SOURCES/key
        if not os.path.isfile(path):
            with ref.BUILTIN_OPEN(path,'wb') as f:
                f.write(data)
        row=dict(request=dict(op="predict",params=dict(file_suffix=suffix),input=key,limits=ref.capture_options()))
        if suffix=="xlsx" and test.endswith("::test_ole_stripped_copy_is_checked_again"):
            # 将回调返回的第二份真实 ZIP 单独保存，验证规范化副本仍执行资源检查。
            normalized=original.__globals__["strip_xlsx_ole_objects_for_openpyxl"].return_value
            assert isinstance(normalized,bytes)
            request=row["request"]
            request["normalized"]=ref.digest(normalized)
            (ref.SOURCES/request["normalized"]).write_bytes(normalized)
        try:
            value=original(self,*args,**kwargs)
        except Exception as exc:
            row['error']=ref.error(exc)
            raise
        else:
            row['result']=dict(pages=self.pages)
            return value
        finally:
            if 'result' in row or 'error' in row:
                payload=ref.packed(row)
                _,tests=ref.CASES.setdefault(ref.digest(payload),(payload,[]))
                if test not in tests:
                    tests.append(test)
    cls.convert=convert


def observe():
    """登记每个模块实际持有的常量，避免注入试验污染常规解析。"""
    for ext in "doc docx ppt pptx xls xlsx odt odp ods rtf".split():
        module='odf.converters' if ext.startswith('od')else 'rtf.converter' if ext=='rtf'else f'{ext}.{ext}_converter'
        typ=getattr(importlib.import_module(NATIVE+module),ext.title()+'Converter')
        wrap(typ,ext)
    for name in ('iwork.converter','metadata','equation.image','equation.mtef','equation.mtef_v5','docx.package_normalizer','pptx.package_normalizer','xlsx.package_normalizer'):
        importlib.import_module(NATIVE+name)
    for module,mod in list(sys.modules.items()):
        if not module.startswith((NATIVE,'docvortex.document.iwork'))or not mod:
            continue
        for k,v in vars(mod).items():
            if (k.lstrip('_').startswith('MAX_')or k.endswith('_LIMIT')) and type(v)is int:
                ref.LIMITS['.'.join(module.split('.')[-2:])+'.'+k]=(mod,k,v)
    for op in ('extract_metadata','analyze'):
        ref.observe(ref.api,op)


def exported():
    """旧 DOCX 写入器的全部有效样本，额外覆盖真实段落、页边区、表格和公式。"""
    from binary_checks import pairs
    logger.remove()
    for key,path,_,_ in pairs('docx'):
        os.environ["NATIVE_FIXTURE"]='export/'+key
        try:
            ref.api.analyze(path.read_bytes(),file_suffix='docx')
        except (ValueError,ref.DocumentError):
            pass
        print(key,len(ref.CASES),flush=True)


def wps_terminators(data):
    """将原测试的两个模拟宽字符串写进真实属性流，在 Rust 侧同样经过 OLE 提取。"""
    import struct
    import olefile
    parts=[]
    for s in ("标题\x00\x1f\x00作者","作者\x00\x00\x1f\x00Normal.dotm"):
        raw=struct.pack('<II',31,len(s))+s.encode('utf-16-le')
        parts.append(raw+bytes(-len(raw)%4))
    memory=io.BytesIO(data)
    with olefile.OleFileIO(memory,write_mode=True) as ole:
        key='\x05SummaryInformation'
        header=ole.openstream(key).read(48)
        assert int.from_bytes(header[44:48],'little')==48
        size=24+sum(map(len,parts))
        section=struct.pack('<IIIIII',size,2,2,24,4,24+len(parts[0]))+b''.join(parts)
        ole.write_stream(key,(header+section).ljust(ole.get_size(key),b'\0'))
        key='\x05DocumentSummaryInformation'
        if ole.exists(key):
            info=ole.openstream(key).read(48)
            ole.write_stream(key,(info+struct.pack('<II',8,0)).ljust(ole.get_size(key),b'\0'))
    return memory.getvalue()


def injected():
    """分离同一输入下由测试主动注入的回调失败与正常调用，保留原输出。"""
    cases={}
    for old,(raw,tests) in ref.CASES.items():
        row=json.loads(raw)
        request=row['request']
        names=[t.split('::')[-1] for t in tests]
        if 'test_wps_ole_string_terminator' in names:
            old_key=request['input']
            data=wps_terminators((ref.SOURCES/old_key).read_bytes())
            request.update(input=ref.digest(data),injected='ole-wide-strings',original=old_key)
            (ref.SOURCES/request['input']).write_bytes(data)
        if any(v.startswith("test_unrenderable_table_vector_uses_placeholder_and_keeps_next_table[render-") for v in names):
            request['limits']['office.image.render_metafile']=0
        if 'test_fallback_failure_does_not_skip_later_table' in names:
            request['limits']['docx.fallback.first_table']=0
        if row.get('error',{}).get('message')=='injected lifecycle failure':
            request['limits']['docx.lifecycle.add_header_footer']=0
        if row.get('error',{}).get('message')=='controlled projection failure':
            request['limits']['xlsx.projection.complete']=0
        payload=ref.packed(row)
        cases[ref.digest(payload)]=(payload,tests)
    ref.CASES=cases


def main():
    """在独立目录执行，不修改原仓库工作树和捕获时的基线源文件。"""
    assert ref.dv.__version__=='0.11.2' and Path(ref.dv.__file__).is_relative_to(Path(sys.prefix))
    group=sys.argv[1]
    folder=ref.OUT/group
    folder.mkdir(exist_ok=True,parents=True)
    ref.SOURCES.mkdir(exist_ok=True)
    observe()
    os.chdir(ref.ORIGINAL)
    exitcode=0
    if group=='office-export':
        exported()
    else:
        temp=tempfile.mkdtemp(prefix='pytest-',dir=folder)
        tests=sys.argv[2:] or SUITES
        exitcode=ref.pytest.main(['-q','-p','no:cacheprovider','--basetemp',temp,*['tests/unittest/test_'+s+'.py'for s in tests]])
    (folder/'streams.json').write_text(json.dumps(SPECIAL,indent=2))
    injected()
    ref.save(folder)
    sys.exit(exitcode)


if __name__=='__main__':
    main()
