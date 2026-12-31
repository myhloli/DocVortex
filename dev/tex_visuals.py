"""为独立论文差异建立公式度量轨迹和逐页对照图。"""
import sys,json
from pathlib import Path
from collections import defaultdict
import docvortex as dv
from loguru import logger

sys.path.insert(0,str(Path(__file__).resolve().parent))
from illustrated import BASE,KEYS
import pdf_review as review
from pdf_trace import trace,PdfLayout
from pdf_math import checked_mathml,tex2mml,mathml_source


def measure():
    """按实际文档和调用参数采集参考排版器的显示框与基线。"""
    logger.remove()
    rows={}
    for key in KEYS:
        doc=dv.load_bundle(BASE/'parse'/key/'bundle')
        data=trace(doc.middle_json,dict(layout=PdfLayout.AUTO,document_title=None,asset_resolver=doc.assets.__getitem__))
        for row in data['math']:
            src=row['latex']
            index=(key,src,row['inline'],row['font_size'])
            row['file']=key
            row['mathml']=checked_mathml(tex2mml(mathml_source(src),inline=row['inline']))
            rows[index]=row
        (BASE/'products'/key/'trace.json').write_text(json.dumps(data,ensure_ascii=False))
    (BASE/'math.json').write_text(json.dumps(list(rows.values()),ensure_ascii=False))
    print(len(rows),'formula runs')


def views():
    """按双侧画面摘要去重，所有实质变化均须人工逐页检查。"""
    review.DEST=BASE/'review'
    review.DEST.mkdir(exist_ok=True)
    screens=defaultdict(list)
    for key in KEYS:
        info=json.loads((BASE/'products'/key/'binary.json').read_text())['pdf']
        pages=[json.loads((review.CACHE/k/'record.json').read_bytes())['pages']for k in info['sha']]
        for page in info['pages']:
            review_reasons=review.reasons(page)
            if not review_reasons:
                continue
            j=page['index']
            rgb=tuple(s[j]['rgb'] for s in pages)
            screens[rgb].append(dict(label=key,page=j,sha=info['sha'],reasons=review_reasons))
    index=review.cards(screens)
    (review.DEST/'views.json').write_text(json.dumps(index,indent=2))
    print(len(index),'visual changes')


if __name__=='__main__':
    if '--measure' in sys.argv:
        measure()
    views()
