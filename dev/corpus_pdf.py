"""检查 iWork 实际导出的 PDF 读回结果。首次运行只生成核对图，后续要求人工核实的指纹匹配。"""
from collections import Counter,defaultdict
from pathlib import Path
import argparse
import sys
import json

sys.path.insert(0,str(Path(__file__).resolve().parent))
from check_pdf import fingerprint,ROOT,digest
import pdf_review as view
from pdf_lines import verify_segments

BASE=ROOT/'output/M5-iwork-corpus'
LEDGER=ROOT/'migration/iwork-visual-macos-arm64.json'


def read(path):
    """读取 UTF-8 结果，缺失时直接中断。"""
    return json.loads(path.read_bytes())


def verify(key,binary,views,stats,lines):
    """校验 PDF 指纹、双端完整字流、资源、链接与页几何，同时收集变化框。"""
    assert binary['metadata'] and binary['counts'][0]==binary['counts'][1]==len(binary['pages'])
    docs=[]
    for sha,name in zip(binary['sha'],('reference.pdf','pdf/out.pdf'),strict=True):
        assert digest((BASE/'products'/key/name).read_bytes())==sha
        docs.append(read(view.CACHE/sha/'record.json'))
    for i,(left,right,page) in enumerate(zip(*(d['pages'] for d in docs),binary['pages'],strict=True)):
        assert page['index']==i
        stats['pages']+=1
        stats['characters']+=len(left['visible'])
        stats['exact_rgb']+=left['rgb']==right['rgb']
        for field in ('size','rotation','pixels'):
            assert left[field]==right[field],(key,i,field)
        if left['visible']!=right['visible']:
            source=json.dumps(read(BASE/'parse'/key/'bundle/middle.json')['pages'],ensure_ascii=False)
            for a,b in zip(left['visible'],right['visible'],strict=True):
                if a==b:continue
                assert b in source and ((a=='\0' and b in 'ㄧㄨ🤖🖌🎨👨💻🙂🚀✅') or (a,b) in [('ὢ','😨'),('ὠ','😎')]),(key,i,a,b)
                stats['recovered']+=1
        elif left['objects']!=right['objects']:
            assert left['objects'].replace(' ','')==right['objects'].replace(' ',''),(key,i)
            stats['wrap_spaces']+=1
        for field in ('links','images'):
            for a,b in zip(left[field],right[field],strict=True):
                assert a[:-1]==b[:-1] and view.delta(a[-1],b[-1])<=.00013,(key,i,field,a,b)
                stats[field]+=1
        if any(page['paths']):
            paths=[BASE/'products'/key/name for name in ('reference.pdf','pdf/out.pdf')]
            segments,backgrounds,changed=verify_segments(paths,i)
            stats['segments']+=segments
            stats['backgrounds']+=backgrounds
            if changed:
                lines.append(dict(key=key,index=i,positions=changed))
        why=view.reasons(page)
        if left['paths']!=right['paths']:
            why.append('paths')
            stats['path_groups']+=1
        if left['objects']!=right['objects'] and left['visible']==right['visible']:
            why.append('spaces')
        if why:
            views[(left['rgb'],right['rgb'])].append(dict(label=key,page=i,sha=binary['sha'],reasons=why))
    return fingerprint([binary,*docs])


def main():
    """按源文件和读回摘要绑定每处裁决，展示模式不会更改人工清单。"""
    ap=argparse.ArgumentParser()
    ap.add_argument('--review',action='store_true')
    args=ap.parse_args()
    result=read(BASE/'chain.json')
    assert not result['failures'] and not result['differences'] and result['errors']=={'docx':1}
    assert len(result['totals'])==7 and set(result['totals'].values())=={1080}
    views=defaultdict(list)
    stats=Counter()
    lines=[]
    hashes={row['key']:verify(row['key'],row['formats']['pdf']['binary'],views,stats,lines) for row in sorted(result['records'],key=lambda r:r['key'])}
    assert len(hashes)==result['count']==1080
    report=dict(digest=fingerprint(hashes),counts=stats,hashes=hashes,lines=lines)
    (BASE/'pdf-audit.json').write_text(json.dumps(report,indent=1))
    print(stats,len(views),'views',sum(map(len,views.values())),'pages to review',flush=True)
    if args.review:
        view.DEST=BASE/'review'
        view.DEST.mkdir(exist_ok=True)
        index=view.cards(views)
        (view.DEST/'views.json').write_text(json.dumps(index,indent=1))
    ledger=read(LEDGER) if LEDGER.exists() else {}
    if ledger.get('digest')!=report['digest']:
        sys.exit('读回结果有变化，请核实后更新人工裁决')
    assert ledger['counts']==stats
    for (rgb,refs),entry in zip(views.items(),ledger['views'],strict=True):
        assert list(rgb)==entry['rgb'] and refs==entry['references'] and entry['decision']
    for pair,entry in zip(lines,ledger['lines'],strict=True):
        assert entry['pair']==pair and entry['decision']
    print(len(views),'reviewed,',len(lines),'line differences checked')


if __name__=='__main__':
    main()
