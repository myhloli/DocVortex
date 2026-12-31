"""将原测试构造的章节、独立 SVG 和层叠样式放回 EPUB，由公开接口产生独立的差分预期。"""
from copy import deepcopy
from io import BytesIO
from zipfile import ZipFile

from lxml import etree

import native_reference as ref


def rebuild(source,parts):
    """保留目录、资源及压缩方式，用原测试修改的元素替换对应部件。"""
    target=BytesIO()
    with ZipFile(BytesIO(source)) as src,ZipFile(target,'w') as dst:
        assert parts.keys()<=set(src.namelist())
        for info in src.infolist():
            data=parts.get(info.filename)
            if data is None:
                data=src.read(info.filename)
            info.date_time=(2026,1,1,0,0,0)
            dst.writestr(info,data)
    ref.api.analyze(target.getvalue(),file_suffix='epub')


def install(module):
    """仅替换测试模块的构造器引用，防止在公开解析内部递归记录。"""
    original=module.build_anchor_registry
    vector=module.convert_svg_spine
    base=module.build_epub_fixture()

    class Package(module.EpubPackage):
        """保留不可变的压缩包原件，失败时同时检查文档入口的错误映射。"""
        def __init__(self,file_bytes):
            """本地 XML 访问前的预算异常也必须由完整调用复现。"""
            self.source=file_bytes
            try:
                super().__init__(file_bytes)
            except ValueError:
                try:
                    ref.api.analyze(file_bytes,file_suffix='epub')
                except (ref.DocumentError,ValueError):
                    pass
                raise

    class Styles(module.MarkupStylesheet):
        """观察规则字符串和继承关系，独立创建有上下文的段落。"""
        def add(self,css):
            """保留选择器的顺序、重复次数和优先级。"""
            self.input_css=getattr(self,'input_css','')+css
            super().add(css)

        def resolve(self,element,inherited,inherited_visibility_hidden=False):
            """用含可追踪文字的父子树检查隐藏规则、继承、行内特异性和字重。"""
            resolved=super().resolve(element,inherited,inherited_visibility_hidden)
            root=deepcopy(element.getroottree().getroot())
            root.text='parent'
            for child in root.iterdescendants():
                child.text='child'
            chapter='EPUB/text/ch1.xhtml'
            with ZipFile(BytesIO(base)) as src:
                page=etree.fromstring(src.read(chapter))
            [body]=page.xpath('//*[local-name()="body"]')
            item=etree.SubElement(body,'p')
            item.text='before '
            if inherited.bold:
                item=etree.SubElement(item,'strong')
            item.append(root)
            root.tail=' after'
            rebuild(base,{chapter:etree.tostring(page),'EPUB/styles/book.css':self.input_css.encode()})
            return resolved

    def anchors(chapters,package):
        """跨章节构造注册表时，将隐藏元素和指向它的目标一同写回。"""
        rebuild(package.source,{name:etree.tostring(root) for name,root in chapters})
        return original(chapters,package)

    def svg(package,path,root):
        """保持独立 SVG 页面在原书的阅读顺序，检查隐藏父节点与可见后代。"""
        rebuild(package.source,{path:etree.tostring(root)})
        return vector(package,path,root)

    module.EpubPackage=Package
    module.MarkupStylesheet=Styles
    module.build_anchor_registry=anchors
    module.convert_svg_spine=svg
