"""检查超大 CSV 的全部行列在分页 PDF 中恰出现一次，独立于旧版输出。"""
import json
from pathlib import Path
from hashlib import sha256
from itertools import chain
import sys
from bs4 import BeautifulSoup
from docvortex.document.pdf import initialize_pdfium_runtime
import pypdfium2 as pdfium
ROOT=Path(__file__).resolve().parents[1]
BASE=ROOT/'output/exports'
KEY='pressure-csv-10000x10'


def check(path,values):
    """整篇按阅读顺序逐项匹配，并留存每页的边界项和页内数量以复核切口。"""
    data=path.read_bytes()
    pages=[]
    count=0
    visuals=[]
    tail=['table unavailable','page_idx=0, block_index=0, block_type=table_body']
    with pdfium.PdfDocument(data) as pdf:
        for i,page in enumerate(pdf):
            text=page.get_textpage()
            current=[s.strip() for s in text.get_text_range().splitlines() if s.strip()]
            text.close()
            assert current,(i,'blank')
            if i+1==len(pdf):
                assert current[-2:]==tail,current[-2:]
                current=current[:-2]
            assert values[count:count+len(current)]==current,(i,count,current[:3])
            count+=len(current)
            pages.append([len(current),current[:1],current[-1:],list(page.get_size()),page.get_rotation()])
            bitmap=page.render(scale=0.625)
            visuals.append(sha256(bitmap.to_pil().convert('RGB').tobytes()).hexdigest())
            bitmap.close()
            if i in (0,len(pdf)//2,len(pdf)-1):
                bitmap=page.render(scale=1)
                bitmap.to_pil().save(BASE/f'{path.parent.parent.name}-{path.stem}-large-{i}.png')
                bitmap.close()
            page.close()
    assert count==len(values)
    return dict(sha256=sha256(data).hexdigest(),cells=count,pages=pages,visuals=visuals)


def main():
    """以已冻结的源表格顺序为准，不从导出结果推导正确答案。"""
    initialize_pdfium_runtime()
    source=json.loads((ROOT/'output/oracle/reference'/KEY/'bundle/middle.json').read_text())
    tree=BeautifulSoup(source['pages'][0]['blocks'][0]['content'][0]['content'],'html.parser')
    rows=tree.find_all('tr')
    values=[c.get_text() for c in chain.from_iterable(row.find_all(['td','th']) for row in rows)]
    assert len(rows)==10001 and len(values)==100010
    docs={v['name']:v for v in json.loads((BASE/'rust/default.pdf_reflow.pdf_original.pdf.json').read_text()) if v['case']==KEY}
    overall={}
    for side in sys.argv[1:] or ['reference','rust']:
        report={}
        for layout in ('default','reflow'):
            report[layout]=check(BASE/side/KEY/(layout+'.pdf'),values)
            m=docs if side=='rust' else json.loads((BASE/side/KEY/'manifest.json').read_text())
            assert report[layout]['sha256']==m[layout+'.pdf']['sha256']
            print(side,layout,report[layout]['cells'],len(report[layout]['pages']),flush=True)
        assert report['default']['pages']==report['reflow']['pages']
        overall[side]=report
        assert report['default']['visuals']==report['reflow']['visuals']
        (BASE/f'{side}-pdf-pressure.json').write_text(json.dumps(report,indent=1))

    if len(overall)==2:
        for layout in ('default','reflow'):
            left,right=[overall[k][layout] for k in ('reference','rust')]
            assert left['pages']==right['pages'],layout
            changes=[i for i,(a,b) in enumerate(zip(left['visuals'],right['visuals'],strict=True)) if a!=b]
            print(layout,'visual differences',len(changes),changes[:5],flush=True)
            assert not changes


if __name__=='__main__':
    main()
