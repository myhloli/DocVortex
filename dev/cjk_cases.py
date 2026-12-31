"""捕获 v0.11.2 中文混排中的实测换行、公式尺寸与公开 PDF 产物。仅包裹测试模块的局部调用。"""
from functools import wraps
from inspect import signature
from pathlib import Path
import json
import os
import sys
import tempfile

import pytest
from loguru import logger
from reportlab.pdfbase.pdfmetrics import stringWidth

sys.path.insert(0, str(Path(__file__).resolve().parent))
import semantic_assertions as bridge
from verify_upstream import ROOT, BASE, identity, results

OUT = ROOT/'output/cjk'
SUITES = ['test_pdf_cjk_' + suffix for suffix in ('style','objects','wrapping')]
MEASURED = []


def lines(paragraph, width):
    """仅取独立书写单元的文本、位置和绘制宽度，区分无宽度锚点与公式对象。"""
    rows = []
    for line in paragraph.blPara.lines:
        text = ''
        images = []
        drawn = 0.
        if isinstance(line,tuple):
            # 纯文本按剩余行宽和单词列表表示。当前原例只包含一段无空白的中文。
            extra,words = line
            assert len(words)==1 and paragraph.style.firstLineIndent==0
            rows.append(dict(text=words[0],images=[],width=width-extra))
            continue
        for f in line.words:
            cb = getattr(f,'cbDefn',None)
            if getattr(cb,'kind',None) == 'img':
                drawn += float(cb.width)
                images.append([len(text), float(cb.width), float(cb.height), float(cb.valign)])
                text += '\0'
            else:
                text += f.text
                drawn += stringWidth(f.text,f.fontName,f.fontSize)
        # ReportLab 的 currentWidth 含试放后退回下一行的字符，实际画出的宽度按最终片段独立测量。
        rows.append(dict(text=text, images=images, width=drawn, trial=line.currentWidth, extra=line.extraSpace))
    return rows


def trace(fn, suffix):
    """原测试给定文本、边界、字号和段落宽度。测试替身的公式尺寸作为输入，实际移行结果由 Rust 计算。"""
    @wraps(fn)
    def new(*args,**kwargs):
        """只读取有直接协议对应的段落。ReportLab 内部类型与手工修改的私有属性单独保留。"""
        p = fn(*args,**kwargs)
        suite = os.environ['PYTEST_CURRENT_TEST'].rsplit(' (',1)[0]
        arg = signature(fn).bind(*args,**kwargs)
        arg.apply_defaults()
        args = arg.arguments
        formulas = []
        if suffix == 'style':
            if '::test_plain_cjk_keeps_exact_line_layout' not in suite or args['cls'].__name__ == 'Paragraph':
                return p
            spans = [dict(type='text', content=p.getPlainText())]
        elif suffix == 'wrapping':
            spans = [span.to_dict() for span in args['spans']]
        else:
            assert suffix == 'objects'
            spans = []
            for part in args['parts']:
                if isinstance(part,str):
                    spans.append(dict(type='text',content=part))
                else:
                    spans.append(dict(type='equation_inline',content=str(part)))
                    formulas.append(part)
        item = dict(suite=suite, style=suffix, spans=spans, formulas=formulas, reports=[],
                    block=args.get('block_type','text'), anchor=args.get('anchor'),
                    indent=p.style.firstLineIndent, leading=p.style.leading, size=p.style.fontSize,
                    preserve=args.get('preserve_newlines',suffix=='objects'), cjk=p.style.wordWrap=='CJK')
        MEASURED.append(item)
        old = p.wrap
        @wraps(old)
        def wrap(width,height):
            """同一段落重复排版保留调用顺序，记录重测结果而非第一次快照。"""
            result = old(width,height)
            current=item
            if p.blPara.lines and isinstance(p.blPara.lines[0],tuple):
                # 该测试在两次调用中间删除了公式。第二次使用修改后的输入，不把先前公式重新塞入段落。
                assert len(p.frags)==1 and len(item['reports'])==1 and formulas
                current=dict(item,spans=[dict(type='text',content=p.getPlainText())],formulas=[],reports=[])
                MEASURED.append(current)
            current['reports'].append(dict(width=width,lines=lines(p,width)))
            return result
        p.wrap = wrap
        return p
    return new


def pytest_collection_modifyitems(items):
    """保留断言和原始辅助构造函数。公开渲染的三个路径均直接交给 Rust 生成 PDF。"""
    for module in {x.module for x in items}:
        suffix = module.__name__.rsplit('_',1)[1]
        module._paragraph = trace(module._paragraph,suffix)
        if hasattr(module,'render_pdf'):
            module.render_pdf = bridge.render(module.render_pdf,'pdf')


def main():
    """测量输入、PDF 和断言回读分别登记，未完成批次不能覆盖已验证的输入索引。"""
    identity()
    logger.remove()
    OUT.mkdir(parents=True,exist_ok=True)
    bridge.OUT = OUT
    os.chdir(BASE)
    run = Path(tempfile.mkdtemp(dir=OUT))
    junit = run/'tests.xml'
    code = pytest.main(['-q','--tb=short','-p','no:cacheprovider','--basetemp',str(run/'tmp'),'--junitxml',str(junit),
                        *['tests/unittest/'+s+'.py' for s in SUITES]], plugins=[sys.modules[__name__]])
    report = results(junit)
    report.update(code=code,program=bridge.digest(bridge.BINARY.read_bytes()),paragraphs=len(MEASURED),
                  measures=sum(len(x['reports']) for x in MEASURED),outputs=len(bridge.ROWS))
    print(run,report['totals'],report['paragraphs'],report['measures'],report['outputs'])
    for key,data in [('index',bridge.ROWS),('measure',MEASURED),('report',report)]:
        (run/(key+'.json')).write_text(json.dumps(data,ensure_ascii=False,allow_nan=False,indent=1))
    identity()
    if code:raise SystemExit(code)
    assert report['totals']=={'passed':67} and report['outputs']==5
    for key in ['index','measure','report']:
        (OUT/(key+'.json')).write_bytes((run/(key+'.json')).read_bytes())


if __name__ == '__main__':
    main()
