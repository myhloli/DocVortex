"""M3 导出差分的隔离基准，逐件落盘并在恢复时校验全部已完成输出。"""
from __future__ import annotations

from dataclasses import asdict
from hashlib import sha256
import json
from pathlib import Path
import sys
import time
import traceback

import docvortex as dv
from docvortex.export import embed_html_images
from docvortex.render import LatexRenderOptions,PdfRenderOptions,PdfLayout

root=Path(__file__).resolve().parents[1]
out=root/"output/exports/reference"
oracle=root/"output/oracle/reference"
variants={
    "embedded.html":("embedded",None),
    "default.tex":("latex",None),
    "custom.tex":("latex",LatexRenderOptions(asset_base_path="文 档/images/",document_title="A & B_中文 100%")),
    "default.docx":("docx",None),
    "default.epub":("epub",None),
    "default.pdf":("pdf",None),
    "reflow.pdf":("pdf",PdfRenderOptions(layout=PdfLayout.REFLOW,document_title="A & B_中文 100%")),
    "original.pdf":("pdf",PdfRenderOptions(layout=PdfLayout.ORIGINAL)),
}


def put_json(path,payload):
    """使用原子替换，避免把中断的清单当作可恢复证据。"""
    temp=path.with_suffix(".saving")
    temp.write_text(json.dumps(payload,ensure_ascii=False,indent=2)+"\n")
    temp.replace(path)


def hashed(raw):
    """文本格式核对字节，容器格式的摘要只用于检查原版基准完整性。"""
    return sha256(raw).hexdigest()


def render(doc,key,name):
    """通过固定 SDK 入口获取正文、旁文件、媒体类型及诊断。"""
    format_name,options=variants[name]
    if format_name=="embedded":
        html=(root/"output/render"/key/"default.html").read_text()
        return embed_html_images(html,doc.assets).encode(),{},"text/html",[]
    artifact=dv.render_artifact(doc.middle_json,format_name,assets=doc.assets,options=options)
    return artifact.content,dict(artifact.assets),artifact.mime_type,[asdict(d) for d in artifact.diagnostics]


def case(bundle):
    """对同一包的所有变体分别记录，保留失败条件以便核验实际异常行为。"""
    key=bundle.parent.name
    doc=dv.load_bundle(bundle)
    folder=out/key
    folder.mkdir(parents=True,exist_ok=True)
    path=folder/"manifest.json"
    before=hashed(doc.middle_json.to_json(skip_defaults=False).encode())
    source=hashed((bundle/"manifest.json").read_bytes())
    records=json.loads(path.read_text()) if path.exists() else {}
    for name in variants:
        if name in records:
            row=records[name]
            assert row["middle"]==before and row["source"]==source
            if "error" not in row:
                assert hashed((folder/name).read_bytes())==row["sha256"]
                for digest in row["assets"].values():
                    assert hashed((out/"assets"/digest).read_bytes())==digest
            continue
        started=time.monotonic()
        print(key,name,flush=True)
        row=dict(middle=before,source=source)
        try:
            content,assets,mime,diagnostics=render(doc,key,name)
        except Exception as exc:
            row["error"]=dict(kind=type(exc).__name__,message=str(exc),code=getattr(exc,"code",None),param=getattr(exc,"param",None))
            (folder/(name+".error.log")).write_text(traceback.format_exc())
        else:
            assert content
            (folder/name).write_bytes(content)
            row.update(mime=mime,sha256=hashed(content),size=len(content),assets={k:hashed(v) for k,v in assets.items()},diagnostics=diagnostics)
            for asset,data in assets.items():
                dest=out/"assets"/row["assets"][asset]
                if not dest.exists():
                    dest.write_bytes(data)
        assert hashed(doc.middle_json.to_json(skip_defaults=False).encode())==before
        row["elapsed"]=time.monotonic()-started
        records[name]=row
        put_json(path,records)
    return records


def main():
    """先运行各格式基本样例，再处理真实语料和耗时压力输入。"""
    assert dv.__version__=="0.11.2" and Path(dv.__file__).is_relative_to(Path(sys.prefix))
    (out/"assets").mkdir(parents=True,exist_ok=True)
    bundles=sorted(oracle.glob("*/bundle"),key=lambda b:(b.parent.name.startswith("pressure-"),not b.parent.name.startswith("matrix-"),(b/"middle.json").stat().st_size))
    assert len(bundles)==104
    summary={name:dict(ok=0,errors={},bytes=0) for name in variants}
    for bundle in bundles:
        for name,row in case(bundle).items():
            if "error" in row:
                summary[name]["errors"][bundle.parent.name]=row["error"]
            else:
                summary[name]["ok"]+=1
                summary[name]["bytes"]+=row["size"]
    put_json(out/"summary.json",summary)
    print({name:(s["ok"],len(s["errors"])) for name,s in summary.items()})


if __name__=="__main__":
    main()
