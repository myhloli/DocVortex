"""将上游仅验证局部属性的输入放回完整容器，分别重放原版与 Rust 的公开解析、后处理和素材路径。"""
from io import BytesIO
from pathlib import Path
from zipfile import ZipFile
import os,sys,tempfile

from lxml import etree
from loguru import logger
import pytest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import native_reference as ref
from verify_upstream import identity,BASE,results

GROUPS={'web-chapters':'flash_epub','web-notes':'epub_quoted_note_types','office-styles':'xlsx_package_normalizer'}


def book(module):
    """取原测试元素的实际属性，替换同套 EPUB 中带往返链接的第一条注释。"""
    source=module.build_epub_notes_fixture()
    chapter='EPUB/chapter.xhtml'
    def probe(fn):
        """将原始、成对、残缺和集合类型分别在原 EPUB 中重新分析，保留隐藏和跨章内容。"""
        def record(element):
            """记录当前标记所影响的页面、块、锚点与链接，原始单测继续使用自身判断。"""
            expected=fn(element)
            stream=BytesIO()
            with ZipFile(BytesIO(source)) as archive,ZipFile(stream,'w')as target:
                for info in archive.infolist():
                    data=archive.read(info.filename)
                    if info.filename==chapter:
                        root=etree.fromstring(data)
                        node,=root.xpath('//*[@id="fn-one"]')
                        node.set(module.EPUB_TYPE,element.get(module.EPUB_TYPE))
                        data=etree.tostring(root)
                    info.date_time=(2026,1,1,0,0,0)
                    target.writestr(info,data)
            ref.api.analyze(stream.getvalue(),file_suffix='epub')
            return expected
        return record
    module._is_individual_note=probe(module._is_individual_note)
    module._epub_types=probe(module._epub_types)


def workbook(module):
    """将图表、样式或绘图部件分别置入真实工作簿模板，也保留测试传入的完整文件。"""
    original=module.normalize_xlsx_package
    def record(data):
        """转换前后的容器都走公开接口。只有零散部件时，把它们按原路径插入同套工作簿。"""
        expected=original(data)
        for raw in dict.fromkeys((data,expected)):
            parts=module._unpack(raw)
            if 'xl/workbook.xml' not in parts:
                template=module.workbook_parts.__wrapped__()
                raw=module._pack(template|parts)
            try:
                ref.api.analyze(raw,file_suffix='xlsx')
            except ref.DocumentError:
                # 解析失败本身也要相同，完整错误已经由参照采集器保存。
                pass
        return expected
    module.normalize_xlsx_package=record


def angle_controls(module):
    """仅改变单个几何形状，核对第一个异常的类型、位置以及规范化后的图表和图片。"""
    for angles in [('0',),('360',),('0.85',),('-90',),('361',),('bad',),('cd2',),('cd2','361'),
                   ('361','cd2'),('10','360','cd2'),('',),('nan',),('Inf',)]:
        parts=module.workbook_parts.__wrapped__()
        module._add_shape(parts,module._geometry(angles))
        os.environ['NATIVE_FIXTURE']='angle/'+repr(angles)
        module.normalize_xlsx_package(module._pack(parts))



def pytest_collection_modifyitems(items):
    """一次只采一个上游文件，避免改变其他测试对转换器的引用。"""
    module,={item.module for item in items}
    if module.__name__.endswith('test_flash_epub'):
        import epub_chapters
        epub_chapters.install(module)
    elif module.__name__.endswith('test_epub_quoted_note_types'):
        book(module)
    else:
        assert module.__name__.endswith('test_xlsx_package_normalizer')
        workbook(module)


def main():
    """只有原始测试全过才登记额外端到端用例，完整的容器和生成结果均留在本机。"""
    identity()
    logger.remove()
    group=sys.argv[1]
    folder=ref.OUT/group
    folder.mkdir(exist_ok=True,parents=True)
    ref.SOURCES.mkdir(exist_ok=True,parents=True)
    if group.startswith('web-'):
        ref.web_limits()
    ref.observe(ref.api,'analyze')
    run=Path(tempfile.mkdtemp(dir=folder))
    os.chdir(BASE)
    code=pytest.main(['-q','-p','no:cacheprovider','--tb=short','--basetemp',str(run/'tmp'),
                      '--junitxml',str(run/'tests.xml'),f'tests/unittest/test_{GROUPS[group]}.py'],
                     plugins=[sys.modules[__name__]])
    assert code==0 and results(run/'tests.xml')['totals']==dict(passed={'web-notes':31,'office-styles':34,'web-chapters':46}[group])
    tests={t for _,ids in ref.CASES.values()for t in ids}
    print(run,len(ref.CASES),'calls',len(tests),'tests')
    assert len(tests)>20
    if group=='office-styles':
        mod,={m for k,m in sys.modules.items() if k.split('.')[-1]=='test_xlsx_package_normalizer'}
        angle_controls(mod)
    ref.save(folder)
    identity()


if __name__=='__main__':
    main()
