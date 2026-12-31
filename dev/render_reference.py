"""固定版真实 Bundle 的合并计划与各文字格式渲染基准。"""
from __future__ import annotations
from dataclasses import asdict
import hashlib
import json
from pathlib import Path

import docvortex as dv
from docvortex.render import MarkdownRenderOptions, HtmlRenderOptions, StructuredContentRenderOptions, RenderMode
from docvortex.options import LatexDelimitersConfig
from docvortex.render._internal.common.planner import build_render_plan

root=Path(__file__).resolve().parents[1]
reference=root/'output/oracle/reference'
out=root/'output/render'
base_url='https://example.org/assets/中文 目录/'
delimiters=LatexDelimitersConfig.model_validate(dict(display=dict(left=r'\[',right=r'\]'),inline=dict(left=r'\(',right=r'\)')))
variants={
    "default.md":("markdown",None),
    "default.html":("html",None),
    "default.json":("structured_content",None),
    "full.md":("markdown",MarkdownRenderOptions(mode=RenderMode.FULL,asset_base_url=base_url,latex_delimiters=delimiters)),
    "full.html":("html",HtmlRenderOptions(mode=RenderMode.FULL,asset_base_url=base_url,include_source_map=True,standalone=False)),
    "full.json":("structured_content",StructuredContentRenderOptions(asset_base_url=base_url,latex_delimiters=delimiters)),
    "mapped.html":("html",HtmlRenderOptions(include_source_map=True,document_title='报告 <表> & "title"')),
}


def sha(data):
    """对预期文本和旁文件分别生成摘要。"""
    return hashlib.sha256(data).hexdigest()


def snapshot(plan):
    """同时保留被消费的块和来源引用，辨别分页变化和错误合并。"""
    return [[dict(page_idx=p.page_idx,block=p.block.model_dump(mode="json"),
                  removed=p.removed,sources=asdict(p.sources) if p.sources else None,
                  text_contents=[[s.model_dump(mode="json") for s in spans] for spans in p.text_contents])
             for p in page] for page in plan]


def dump(path,data):
    """只写出独立验收目录，避免修改原版 Bundle。"""
    path.write_text(json.dumps(data,ensure_ascii=False,separators=(',',':')))


def capture(bundle):
    """每组渲染使用同一份加载结果，最后确认原语义数据和资源没有被改写。"""
    key=bundle.parent.name
    result=dv.load_bundle(bundle)
    middle=result.middle_json
    before=middle.to_json(skip_defaults=False)
    dest=out/key
    dest.mkdir(exist_ok=True,parents=True)
    records={}
    for name,(fmt,options) in variants.items():
        asset=dv.render_artifact(middle,fmt,options=options,assets=result.assets)
        (dest/name).write_bytes(asset.content)
        records[name]=dict(sha256=sha(asset.content),size=len(asset.content),mime=asset.mime_type,
                           assets={k:sha(v) for k,v in asset.assets.items()},diagnostics=[asdict(d) for d in asset.diagnostics])
    for mode in RenderMode:
        plan=build_render_plan(middle,mode,include_source_map=True)
        dump(dest/(mode.value+'.plan'),snapshot(plan))
    assert before==middle.to_json(skip_defaults=False)
    dump(dest/'manifest.json',records)
    return key


def main():
    """全量遍历已验证过的旧包，不以目标格式是否已有现成结果为过滤条件。"""
    keys=[]
    for b in sorted(reference.glob('*/bundle')):
        keys.append(capture(b))
        print(len(keys),keys[-1],flush=True)
    assert len(keys)==104
    dump(out/'manifest.json',dict(keys=keys,variants=list(variants),base_url=base_url,delimiters=delimiters.model_dump(mode='json')))


if __name__=='__main__':
    main()
