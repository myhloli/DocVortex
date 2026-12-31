"""固定版本展开原始场景，分开比较实际几何、每个字符的基线原点及素材引用。"""
from pathlib import Path
from collections import Counter
import json
import sys
import hashlib
from loguru import logger
from docvortex.analyzers.native.ofd.scene import OfdSceneBuilder
from docvortex.analyzers.native.ofd.package import OfdPackage

BASE=Path('output/native')
ROOT=BASE/'ofd-scenes'


def read(path):
    """读取按原始文件摘要寻址的记录。"""
    return json.loads(path.read_bytes())


def digest(data):
    """使用完整输入摘要，绝不按同名附件复用。"""
    return hashlib.sha256(data).hexdigest()


def snapshot(s):
    """展开未经过段落、分栏、表格规则的页面坐标与资源摘要。"""
    lines=[[l.text,l.bbox,l.angle,l.font_size,l.paint_order,l.layer_type,l.template_id,l.styles,l.source_bbox,l.source_order,l.has_nonzero_delta_y,
            l.glyphs[0].bbox,l.glyphs[-1].bbox,[g.origin for g in l.glyphs]]for l in s.text_lines]
    axes=[[l.bbox,l.orientation=='horizontal',l.width,l.paint_order]for l in s.axis_lines]
    images=[[p.bbox,p.paint_order,p.image_base64]for p in s.images]
    return [s.physical_box,s.content_box,lines,axes,images,[[d['code'],d['message']] for d in s.diagnostics]]


def capture():
    """从原始数据重新构造，关闭测试注入，保留直接异常并去重重复输入。"""
    logger.remove()
    keys={}
    for group in ['ofd-real','ofd']:
        for row in read(BASE/group/'index.json'):
            request=read(BASE/group/row['key'])['request']
            key=request['input']
            keys.setdefault(key,[]).extend(row['tests'])
    ROOT.mkdir(exist_ok=True)
    for k in keys:
        data=(BASE/'inputs'/k).read_bytes()
        assert digest(data)==k
        try:
            with OfdPackage(data) as package:
                value=list(map(snapshot,OfdSceneBuilder(package).build()))
        except Exception as e:
            value=[type(e).__name__,str(e)]
        (ROOT/k).write_text(json.dumps(value,ensure_ascii=False,allow_nan=False))
    (ROOT/'index.json').write_text(json.dumps(list(keys)))
    (ROOT/'sources.json').write_text(json.dumps(keys,indent=1))
    print('captured',len(keys))


def compare():
    """按数值位置递归比对，保存首次及全部失配索引。"""
    sys.path.insert(0,str(Path(__file__).resolve().parent))
    from iwork_media import png
    keys=read(ROOT/'index.json')
    pairs={}
    dest=BASE/'ofd-real/media-equivalents.json'
    dest.unlink(missing_ok=True)
    total=Counter()
    kinds=Counter()
    diff=[]
    for i,k in enumerate(keys):
        a,b=read(ROOT/k),read(ROOT/'rust'/k)
        if a and isinstance(a[0],list):
            total['pages']+=len(a)
            for p in a:
                total['lines']+=len(p[2])
                total['characters']+=sum(len(l[0])for l in p[2])
                total['axes']+=len(p[3])
                total['images']+=len(p[4])
        else:total['errors']+=1
        if a and isinstance(a[0],list) and len(a)==len(b):
            for l,r in zip(a,b):
                for x,y in zip(l[4],r[4]):
                    if x[2]==y[2] or x[:2]!=y[:2]:continue
                    if not all((u or '').startswith('data:image/png;')for u in (x[2],y[2])):continue
                    old,info,fields,rows=png(x[2])
                    new,meta,extra,data=png(y[2])
                    if info!=meta or fields!=extra or rows!=data:continue
                    pairs[old,new]=dict(original=old,rust=new,**info,scan=digest(rows))
                    x[2]=y[2]
        if a!=b:
            def visit(x,y,path):
                """保留全部坐标差异，按记录字段聚合供开发定位。"""
                if x==y:return
                if type(x)==type(y)==list and len(x)==len(y):
                    for j,(l,r)in enumerate(zip(x,y)):visit(l,r,path+[j])
                else:
                    kinds[str(path[1:2]+path[3:4])]+=1
                    diff.append((i,path,str(x)[:100],str(y)[:100]))
            visit(a,b,[])
    print(total,'diff',len(diff),len(set(d[0] for d in diff)),kinds.most_common(10))
    print(*diff[:4],sep='\n')
    (ROOT/'report.json').write_text(json.dumps(dict(count=len(keys),totals=total,differences=diff),ensure_ascii=False))
    assert not diff
    print(len(pairs),'PNG pairs, identical pixels, scanlines and non-IDAT chunks')
    (ROOT/'images.json').write_text(json.dumps(list(pairs.values()),indent=1))
    dest.write_text(json.dumps(sorted(pairs),indent=1))


if __name__=='__main__':
    capture() if '--capture'in sys.argv else compare()
