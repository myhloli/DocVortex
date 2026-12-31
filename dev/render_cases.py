"""从原测试采集渲染输入输出，附加系统化的行内样式、定界符和路径组合。"""
from __future__ import annotations
import dataclasses
import functools
import inspect
import json
import hashlib
import os
from pathlib import Path
import sys
from collections import Counter

import pytest
from docvortex.render import markdown,html,structured_content
from docvortex.render._internal.markdown import inline,assets,table,blocks
from docvortex.render._internal.common import index,list_items
from docvortex.render._internal.html import sanitizer
from docvortex.schema import parse_inline_spans
from docvortex.options import LatexDelimitersConfig
from docvortex.foundation import _image_payload

root=Path(__file__).resolve().parents[1]
target=root/'output/render'
target.mkdir(parents=True,exist_ok=True)
cases={}
errors=[]
callbacks=[]


def encode(obj):
    """只转写稳定参数，完整语义树按合法嵌套格式输出。"""
    if hasattr(obj,"model_dump"):
        try:
            data=obj.model_dump(mode="json")
        except UnicodeError:
            data=obj.model_dump(mode="python",by_alias=True)
        if "pages" in data:
            for p in data["pages"]:
                for b in p["blocks"]:
                    clean(b)
        return data
    if dataclasses.is_dataclass(obj):
        return dataclasses.asdict(obj)
    if isinstance(obj,(set,frozenset)):
        return sorted(obj)
    raise TypeError(type(obj))


def clean(b):
    """不向嵌套节点注入空的续接标识。"""
    if isinstance(b.get("content"),list):
        for item in b["content"]:
            if item.get("continues_prev") is None:
                item.pop("continues_prev",None)
            clean(item)


def record(module,name):
    """将公开函数及模块内别名同步指向只做记录的包装器。"""
    f=getattr(module,name)
    signature=inspect.signature(f)

    @functools.wraps(f)
    def wrap(*args,**kwargs):
        """在旧版执行后记录可序列化结果，将宿主回调和异常另行列出。"""
        bound=signature.bind(*args,**kwargs)
        bound.apply_defaults()
        call=bound.arguments
        if name=="render_single_block":
            callback=call.get("image_renderer")
            responses=[]
            parents=[]
            if callback is not None:
                def capture(parent):
                    """观察宿主实际收到的父块和返回值，保留原回调次数、对象及异常。"""
                    result=callback(parent)
                    parents.append(parent is call["block"])
                    responses.append(result)
                    return result
                kwargs=dict(kwargs,image_renderer=capture)
        suite=os.environ.get('PYTEST_CURRENT_TEST','generated').split(' (')[0]
        try:
            value=f(*args,**kwargs)
        except Exception as e:
            errors.append([name,suite,type(e).__name__,str(e)[:500]])
            raise
        if name=="render_single_block" and callback is not None:
            assert all(parents)
            call=dict(call,image_renderer=responses)
            callbacks.append(dict(suite=suite,calls=len(responses),parent_verified=all(parents)))
        if any(callable(x) for x in call.values()):
            callbacks.append([name,suite])
            return value
        if name=="sanitize_image_source":
            # 安全单测会调整单次限制，连同实参一起冻结，避免把测试策略误当成默认值。
            call=dict(call,svg_limit=_image_payload.MAX_GENERATED_SVG_BYTES,raster_limit=_image_payload.MAX_RASTER_IMAGE_BYTES)
        encoded=json.dumps(dict(op=name,args=call,expected=value),ensure_ascii=False,default=encode)
        try:
            wire=encoded.encode()
        except UnicodeError:
            # Rust 字符串不能容纳孤立代理项，留存完整 UTF-16 输入交给验收端按接口规则转换。
            units=encoded.encode("utf-16-le","surrogatepass")
            encoded=json.dumps(dict(op=name,utf16=units.hex(),expected=value),ensure_ascii=False,default=encode)
            wire=encoded.encode()
        key=hashlib.sha256(wire).hexdigest()
        if key not in cases:
            cases[key]=dict(**json.loads(encoded),suites=[])
        if suite not in cases[key]["suites"]:cases[key]["suites"].append(suite)
        return value

    for mod in list(sys.modules.values()):
        if getattr(mod,'__name__','').startswith('docvortex') and getattr(mod,name,None) is f:
            setattr(mod,name,wrap)


def generated():
    """参数化原实现，覆盖混合空白、可见空格标记、文字标签和图片 URL。"""
    default=LatexDelimitersConfig()
    values=["简体 繁體", " \t \n", "  ", " tail ", "head	", " x\t \n y ", " \u3000", "<b>中文 &amp;</b>",
            "a &#123; &apos; &notxyz; &raw;", "a[x](y) ~~", "x%q&k?foo#y", "$a$ b", "😀", "a_foo * _", "a\\*\\_\\\\*", "line\r\nbreak"]
    for text in values:
        for mask in range(128):
            if mask&96==96:continue
            styles=[s for i,s in enumerate(("bold","italic","underline","emphasis","strikethrough","superscript","subscript")) if mask&(1<<i)]
            spans=parse_inline_spans([dict(type="text",content=text,styles=styles)])
            inline.render_inline_content(spans,default)
        inline.render_inline_content(parse_inline_spans([dict(type="code_inline",content=text)]),default)
        inline.render_internal_link(text,"a # b(x)\\d")
        for source in ["", "images/a b.png", text, "data:image/png;base64,a+b", "https://ex.org/x[2]/目录?#A"]:
            assets.normalize_image_source(source)
            assets.build_markdown_image(source,text)
    for label in ["", "a.","v.", "I.","mix.","iv.","MMMCMXCIX.","IIII.","0.","99.","00.","1048576.","５.","一、","[图]","(1.","(iv)", "*","+","-","--","1)"]:
        for prefix in [""," \t","\n "]:
            for separator in [" ","\t\t","", "\n"]:
                spans=parse_inline_spans([dict(type="text",content=prefix+label+separator+"测试",styles=["bold"])])
                list_items.parse_list_item_marker(spans)


def main():
    """回放原版公开文本渲染入口与 HTML 资源清洗契约。"""
    for mod,names in [
        (markdown,"render_markdown"),
        (html,"render_html"),
        (structured_content,"render_structured_content"),
        (table,"format_embedded_html render_html_table"),
        (blocks,"render_single_block"),
        (index,"strip_index_page_tail looks_like_index_page_token"),
        (list_items,"parse_list_item_marker has_markdown_unordered_marker reference_list_needs_bullets"),
        (assets,"normalize_image_source build_markdown_image resolve_image_source"),
        (inline,"render_inline_content render_internal_link"),
        (sanitizer,"sanitize_html_fragment sanitize_image_source sanitize_link_url is_supported_html_markup"),
    ]:
        for name in names.split():record(mod,name)
    generated()
    os.chdir(root/'output/oracle/source')
    names=['markdown_render','render_list_index_utils','html_render','html_security','html_source_map',
           'structured_content_render','render_html_table','render_image_renderer','render_api','table_merge',
           'table_merge_grid','table_merge_cell_structure','table_merge_cell_merge','table_continuation_captions']
    result=pytest.main(['-q','-p','no:cacheprovider',*['tests/unittest/test_'+n+'.py' for n in names],
                        'tests/test_html_namespace.py'])
    for name,value in [('cases',list(cases.values())),('errors',errors),('callbacks',callbacks)]:
        (target/(name+'.json')).write_text(json.dumps(value,ensure_ascii=False))
    print(len(cases),len(errors),len(callbacks),Counter(x['op'] for x in cases.values()))
    sys.exit(result)


if __name__=='__main__':
    main()
