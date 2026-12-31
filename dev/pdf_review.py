"""为所有实质变化生成并排整页和差异区域，按画面摘要合并重复视图。"""
from collections import defaultdict
from pathlib import Path
import json

from PIL import Image,ImageChops,ImageDraw
import numpy as np

ROOT=Path(__file__).resolve().parents[1]
OUT=ROOT/'output/exports'
CACHE=OUT/'pdf-readback'
DEST=OUT/'pdf-review'


def delta(a,b):
    """保持数组位置，一项结构不匹配就强制复核。"""
    if len(a)!=len(b):
        return float('inf')
    return max((abs((x or 0)-(y or 0)) for x,y in zip(a,b)),default=0.)


def reasons(page):
    """数值仅用于排队，所有差异仍须通过独立严格比对和已裁决指纹。"""
    reasons=[]
    if 'visible_diff' in page:
        reasons.append('text')
    if page.get('coords',[0])[0]>.01:
        reasons.append('position')
    if 'images_diff' in page:
        a,b=page['images_diff']
        if len(a)!=len(b) or any(x[:2]!=y[:2] or delta(x[-1],y[-1])>.01 for x,y in zip(a,b)):
            reasons.append('images')
    if 'links_diff' in page:
        a,b=page['links_diff']
        if len(a)!=len(b) or any(delta(x[-1],y[-1])>.01 or
            (isinstance(x[0],list) and isinstance(y[0],list) and delta(x[0][2:],y[0][2:])>.01) for x,y in zip(a,b)):
            reasons.append('links')
    _,changed,ink,_=page.get('visual',[0]*4)
    if changed>ink*.01 or changed>200:
        reasons.append('paint')
    return reasons


def regions(left,right):
    """查找像素变化最集中的区域，给细字和透明图片留出相同的视觉上下文。"""
    d=np.asarray(ImageChops.difference(left,right)).max(axis=2)
    h,w=d.shape
    pw,ph=min(w,390),min(h,128)
    integral=np.zeros((h+1,w+1),np.uint64)
    integral[1:,1:]=d.astype(np.uint64).cumsum(0).cumsum(1)
    sums=integral[ph:,pw:]+integral[:-ph,:-pw]-integral[ph:,:-pw]-integral[:-ph:,pw:]
    y,x=np.unravel_index(sums.argmax(),sums.shape)
    return tuple(int(n) for n in (x,y,x+pw,y+ph))


def cards(views):
    """每个视觉对左边为旧版、右边为 Rust，附独立页码和差异细节。"""
    index=[]
    sheets=[]
    for i,((a,b),refs)in enumerate(views.items()):
        first=refs[0]
        s=first['sha']
        j=first['page']
        l,r=[Image.open(CACHE/key/f'{j}.png').convert('RGB') for key in s]
        box=regions(l,r)
        index.append(dict(rgb=[a,b],references=refs,box=box))
        for name,width,height,rows in [('focus',390,128,6),('full',332,425,2)]:
            if len(sheets)<2:sheets.append(None)
            slot=int(name=='full')
            if i%rows==0:
                sheets[slot]=Image.new('RGB',(width*4+26,(height+25)*rows//2+6),'#eeeeee')
            canvas=sheets[slot]
            x,y=6+(i%2)*(width*2+13),4+(i%rows//2)*(height+25)
            label=f"{i:03} {first['label']} p{j+1} {' '.join(first['reasons'])}"
            ImageDraw.Draw(canvas).text((x,y+2),label,fill='black')
            for k,im in enumerate([l,r]):
                if name=='focus':im=im.crop(box)
                im.thumbnail((width,height),Image.Resampling.LANCZOS)
                canvas.paste(im,(x+k*(width+2),y+20))
            if i%rows==rows-1 or i==len(views)-1:
                canvas.save(DEST/f'{name}-{i//rows:02}.png')
    return index


def main():
    """只生成新的核对材料，不写入已批准清单。"""
    DEST.mkdir(exist_ok=True)
    data=json.loads((OUT/'pdf-pages.json').read_text())
    views=defaultdict(list)
    for pair in data['results']:
        docs=[json.loads((CACHE/key/'record.json').read_text()) for key in pair['sha']]
        for p in pair['pages']:
            why=reasons(p)
            if not why:continue
            i=p['index']
            rgb=tuple(d['pages'][i]['rgb'] for d in docs)
            views[rgb].append(dict(label=pair['labels'][0],page=i,sha=pair['sha'],reasons=why))
    index=cards(views)
    (DEST/'views.json').write_text(json.dumps(index,indent=2))
    print(len(views),sum(map(len,views.values())),flush=True)


if __name__=='__main__':
    main()
