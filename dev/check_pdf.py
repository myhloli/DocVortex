"""独立回读验收。未见过的 PDF 即使差异很小也必须检查并重做对应页面裁决。"""
import argparse
from collections import Counter
from pathlib import Path
import json
import sys

import numpy as np
from PIL import Image
from pypdf import PdfReader

sys.path.insert(0,str(Path(__file__).resolve().parent))
from binary_checks import ROOT,OUTPUT,digest
from pdf_readback import CACHE,documents
from pdf_review import reasons

LARGE='pressure-csv-10000x10'
LEDGER=ROOT/'migration/pdf-visual-macos-arm64.json'
BUNDLES=ROOT/'output/oracle/reference'


def fingerprint(item):
    """规范化对象键序，保留全部数组次序与数值。"""
    return digest(json.dumps(item,sort_keys=True,separators=(',',':')).encode())


def images():
    """逐页解压图像流和独立透明通道，与源 GIF 首帧逐像素比对。"""
    counts=[]
    for layout in ['default','reflow']:
        docs=[PdfReader(OUTPUT/side/'matrix-docx'/(layout+'.pdf')) for side in ['reference','rust']]
        for i,suffix in enumerate(['23_1','23_2','32_1'],6):
            with Image.open(BUNDLES/'matrix-docx/bundle/images'/f'page_2_table_image_{suffix}.gif') as img:
                expected=np.array(img.convert('RGBA'))
            for index,doc in enumerate(docs):
                x,=[v.get_object() for v in doc.pages[i]['/Resources']['/XObject'].values() if v.get_object().get('/Width')==320]
                rgb=np.frombuffer(x.get_data(),np.uint8).reshape(320,320,3)
                np.testing.assert_array_equal(rgb,expected[:,:,:3])
                if index==0:
                    assert list(x['/Mask'])==[0]*6
                    counts.append(int(((rgb==0).all(2)&(expected[:,:,3]>0)).sum()))
                else:
                    alpha=np.frombuffer(x['/SMask'].get_data(),np.uint8).reshape(320,320)
                    np.testing.assert_array_equal(alpha,expected[:,:,3])
    assert counts==[3610,3853,4771]*2
    return counts


def verify_text(key,left,right,counts):
    """只接受逐字证实的旧读端缺字、制表符方块和代理对截断，校验码点来自原始内容。"""
    if left==right:
        return
    source=json.loads((BUNDLES/key/'bundle/middle.json').read_text())['pages']
    body=json.dumps(source,ensure_ascii=False)
    if len(left)!=len(right):
        assert key in ('matrix-doc','matrix-docx') and '■' not in body and r'\t' in body
        counts['tab']+=left.count('■')
        left=left.replace('■','')
    for x,y in zip(left,right,strict=True):
        if x==y:
            continue
        assert y in body and ((x=='ὃ' and y=='🐱') or (x=='\0' and y in '￥\uf8ed\uf8f8\uf8eb\uf8f6￨\U00100b7a\U00100194\U00100193\uf052⭐🧾📚')),(key,x,y)
        counts['substitutions']+=1


def verify_pair(result,counts,views):
    """检查页、文字、链接、图像顺序、回读记录及每个需要人工核对的画面。"""
    assert result['counts'][0]==result['counts'][1]==len(result['pages']) and result['metadata']
    docs=[json.loads((CACHE/k/'record.json').read_text()) for k in result['sha']]
    label=result['labels'][0]
    key=label.rsplit('.',1)[0]
    for p,l,r in zip(result['pages'],docs[0]['pages'],docs[1]['pages'],strict=True):
        counts['pages']+=1
        counts['characters']+=len(l['visible'])
        counts['exact_rgb']+=p['rgb']
        for field in ('size','rotation','pixels'):
            assert l[field]==r[field]
        verify_text(key,l['visible'],r['visible'],counts)
        for (a,_),(b,_) in zip(l['links'],r['links'],strict=True):
            assert a==b or (isinstance(a,list) and isinstance(b,list) and a[:2]==b[:2])
            counts['links']+=1
        for a,b in zip(l['images'],r['images'],strict=True):
            assert a[0]==b[0]
            counts['images']+=1
            if a[1]!=b[1]:
                assert key=='matrix-docx' and p['index'] in (6,7,8) and a[0]==[320,320]
                counts['masks']+=1
        why=reasons(p)
        if why:
            views.setdefault((l['rgb'],r['rgb']),[]).append(dict(label=label,page=p['index'],sha=result['sha'],reasons=why))
    return fingerprint([result,*docs])


def main():
    """固定文档身份、所有回读结果及人工结论，压力项单独流式验证。"""
    ap=argparse.ArgumentParser()
    ap.add_argument('--partial',action='store_true',help='仅供原版超大样例未结束时记录临时进度')
    opts=ap.parse_args()
    ledger=json.loads(LEDGER.read_text())
    report=json.loads((OUTPUT/'pdf-pages.json').read_text())
    verified={}
    external={}
    for key,variant,left,right,kind in documents():
        name=key+'.'+variant
        if kind=='pending':
            assert opts.partial and key==LARGE
            external[name]=kind
        elif 'error' in left[1] or 'error' in right[1]:
            assert 'error' in left[1] and 'error' in right[1]
            external[name]='error'
        else:
            pair=[digest(row[0].read_bytes()) for row in (left,right)]
            assert pair==[row[1]['sha256'] for row in (left,right)]
            if key==LARGE:
                external[name]='pressure'
                continue
            verified[name]=pair
    assert external==dict(report['skipped']) and len(verified)+len(external)==392
    assert verified=={k:r['sha'] for r in report['results'] for k in r['labels']}
    assert len(verified)==307 and len(report['results'])==176
    if not opts.partial:
        assert Counter(external.values())=={'error':83,'pressure':2}
        pressure=[json.loads((OUTPUT/f'{k}-pdf-pressure.json').read_text()) for k in ('reference','rust')]
        for layout in ('default','reflow'):
            for side,result in zip(('reference','rust'),pressure,strict=True):
                assert result[layout]['sha256']==digest((OUTPUT/side/LARGE/(layout+'.pdf')).read_bytes())
                assert result[layout]['cells']==100010 and len(result[layout]['pages'])==5314
            for k in ('pages','visuals'):
                assert pressure[0][layout][k]==pressure[1][layout][k]
    views={}
    c=Counter()
    for v in report['results']:
        label=v['labels'][0]
        assert verify_pair(v,c,views)==ledger['pairs'][label],label
    assert len(views)==len(ledger['views'])==121 and len(ledger['pairs'])==176
    assert (c['pages'],c['characters'],c['links'],c['images'],c['masks'],c['tab'])==(1292,1737583,623,515,6,36)
    for i,((a,b),refs) in enumerate(views.items()):
        entry=ledger['views'][i]
        assert [a,b]==entry['rgb'] and entry['refs']==[[r['label'],r['page']+1,r['reasons']] for r in refs]
        assert entry['decision'] in ledger['decisions'] and ledger['decisions'][entry['decision']]
    summary=dict(complete=not opts.partial,calls=len(verified),others=Counter(external.values()),counts=c,
                 views=len(views),reviewed=sum(map(len,views.values())),opaque_black=images())
    (OUTPUT/'pdf-checked.json').write_text(json.dumps(summary,indent=2)+'\n')
    print(summary)


if __name__=='__main__':
    main()
