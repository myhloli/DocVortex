"""对原版轻量属性读取、宿主复用、缺失源文件和协议回读运行真实测试，并按触发点取证。"""
from pathlib import Path
import os,sys,tempfile
from unittest.mock import Mock
from struct import pack
from base64 import b64encode
from functools import wraps
sys.path.insert(0,str(Path(__file__).resolve().parent))
import native_reference as ref
from loguru import logger
from docvortex import metadata
from docvortex.foundation import ooxml_zip

SUITES=('document_metadata','complete_pipeline','public_pipeline','document_envelope','public_export_api',
        'brand_protocol','ooxml_budget_integration','converter_lifecycle','visual_asset_failures',
        'postprocess_owned_materialization','export_path_relationships')


def summary_stream(meta):
    """将测试替身已经提供的标题与作者编码成 OLE 标准属性流，交给常规读取代码处理。"""
    header=bytearray(48)
    header[0:2]=b'\xfe\xff'
    header[24:28]=pack('<I',1)
    header[28:44]=bytes.fromhex('e0859ff2f94f6810ab9108002b27b3d9')
    header[44:48]=pack('<I',48)
    body=bytearray(24)
    body[4:8]=pack('<I',2)
    for idx,(prop,value)in enumerate([(2,meta.title),(4,meta.author)]):
        body[8+8*idx:16+8*idx]=pack('<II',prop,len(body))
        raw=(value+'\0').encode('utf-16-le')
        body.extend(pack('<II',31,len(raw)//2)+raw)
        body.extend(bytes(-len(body)%4))
    body[:4]=pack('<I',len(body))
    return b64encode(header+body).decode()


def observe_dependencies():
    """只采集两项上游测试的主动替换，不从组装好的属性或预期错误反推输入。"""
    import olefile
    from docvortex.analyzers.native.office.legacy.ole import BoundedOleReader
    original=BoundedOleReader.metadata_with_diagnostics
    calls=[]
    @wraps(original)
    def watch(reader):
        """记录外部解码器在抛错时已提供的部分属性，保留同一异常内容。"""
        dependency=olefile.OleFileIO.get_metadata
        if not dependency.__module__.endswith('test_document_metadata'):
            return original(reader)
        @wraps(dependency)
        def capture(file):
            """观察原单测的模拟流读取，异常继续向固定版解析器传播。"""
            try:return dependency(file)
            except ValueError as exc:
                calls.append(dict(summary=summary_stream(file.metadata),exception=str(exc)))
                raise
        olefile.OleFileIO.get_metadata=capture
        try:return original(reader)
        finally:olefile.OleFileIO.get_metadata=dependency
    BoundedOleReader.metadata_with_diagnostics=watch
    def overrides(op):
        """为主动替换的读取器附加明确标记；真实文档直接从源字节取证。"""
        if op=='analyze' and isinstance(ref.api.extract_metadata,Mock):
            exc=ref.api.extract_metadata.side_effect
            assert type(exc) is ref.DocumentError
            return dict(metadata_failure=ref.error(exc))
        if op=='extract_metadata' and calls:
            assert len(calls)==1
            return dict(ole_failure=calls.pop())
        return {}
    return overrides


def main():
    """观察测试在真实 API 上的调用，仅在独立目录创建临时文档，错误案例同样回放。"""
    assert ref.dv.__version__=='0.11.2' and Path(ref.dv.__file__).is_relative_to(Path(sys.prefix))
    logger.remove()
    ref.SOURCES.mkdir(parents=True,exist_ok=True)
    out=ref.OUT/'metadata'
    out.mkdir(exist_ok=True)
    for module,field in [(metadata,'_METADATA_INPUT_LIMIT'),(ooxml_zip,'MAX_ENTRY_BYTES')]:
        ref.LIMITS[module.__name__.rsplit('.',1)[-1]+'.'+field]=(module,field,getattr(module,field))
    overrides=observe_dependencies()
    for op in ('extract_metadata','analyze'):
        ref.observe(ref.api,op,observe_injection=overrides)
    os.chdir(ref.ORIGINAL)
    temp=tempfile.mkdtemp(prefix='pytest-',dir=out)
    code=ref.pytest.main(['-q','-p','no:cacheprovider','--basetemp',temp,*['tests/test_'+s+'.py'for s in SUITES]])
    ref.save(out)
    raise SystemExit(code)


if __name__=='__main__':main()
