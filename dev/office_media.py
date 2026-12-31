"""字节变化时逐一复核格式、尺寸、DPI、RGBA、SVG 向量标记和内嵌图。"""
from pathlib import Path
from hashlib import sha256
import json
import base64
import sys
from PIL import Image

ROOT=Path(__file__).resolve().parents[1]
sys.path.insert(0,str(ROOT.parent/'metafile-render/tools/rust_port'))
from compare_render import inspect_svg,compare_pixels,thumbnail

FOLDER=ROOT/'output/native/office-parts'


def inspect(a,b,key):
    """不允许格式变化、标记变化、隐藏图变化或未知的后备图差异。"""
    header,left=a.split(',',1)
    other,right=b.split(',',1)
    assert header==other and header.endswith(';base64'),(key,header,other)
    x,y=[base64.b64decode(s,validate=True)for s in (left,right)]
    row={'mime':header[5:-7],'original':sha256(x).hexdigest(),'rust':sha256(y).hexdigest(),'key':key}
    if header.startswith('data:image/svg+xml;'):
        result,images=inspect_svg(x,y)
        assert result['markup'] and result['counts'][0]==result['counts'][1],(key,result)
        assert all(m.get('identical_pixels') for m in result['images'][1:]),(key,result)
        m=result['images'][0]
        row['other_images']=len(result['images'])-1
    else:
        m,images=compare_pixels(x,y)
    assert images is not None,(key,m)
    row.update(m)
    return row,images


def main():
    """单独保存逐像素通过项与必须人工确认的项，汇总只接收已核对的指纹。"""
    dst=FOLDER/'media-equivalents.json'
    dst.unlink(missing_ok=True)
    cases=json.loads((FOLDER/'parts.json').read_text())
    differences=json.loads((FOLDER/'report-image.json').read_text())['different']
    reviewed=ROOT/'migration/office-visual-macos-arm64.json'
    allow=json.loads(reviewed.read_text()) if reviewed.exists() else {}
    rows=[]
    unique={}
    cards=[]
    unmet=set()
    for i in differences:
        actual=json.loads((FOLDER/'rust'/f'{i}.json').read_text())['result']
        pair=(cases[i]['result'],actual)
        if pair in unique:
            unique[pair]['uses'].append(i)
            continue
        row,images=inspect(*pair,i)
        row['uses']=[i]
        unique[pair]=row
        if not row['identical_pixels']:
            k=row['diff_sha256']
            cards.append(thumbnail(str(i)+' '+k[:6],row['mime'],images,row))
            if k not in allow:
                unmet.add(k)
        rows.append(row)
    (FOLDER/'image-report.json').write_text(json.dumps(rows,indent=1))
    for start in range(0,len(cards),6):
        batch=cards[start:start+6]
        out=Image.new('RGB',(1020,183*len(batch)))
        for j,card in enumerate(batch):
            out.paste(card,(0,j*183))
        out.save(FOLDER/f'page-{start//6}.png')
    print(len(differences),'changed encodings,',len(rows),'unique pairs,',len(cards),'pixel changes,',len(unmet),'unreviewed')
    assert not unmet
    dst.write_text(json.dumps(sorted([[r['original'],r['rust']]for r in rows]),indent=1))


if __name__=='__main__':
    main()
