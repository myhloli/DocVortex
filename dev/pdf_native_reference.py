"""采集 v0.11.2 的 PDF 原生数据，按文档、页和接口分开保存，保留未归一化的字段与原始索引。"""
from pathlib import Path
from hashlib import sha256
from dataclasses import fields,is_dataclass
from collections import Counter
import sys
import json
import zlib
from loguru import logger
import docvortex
from docvortex.document.pdf import Bbox,PDFDocument
ROOT=Path(__file__).resolve().parents[1]
ORACLE=ROOT/'output/oracle'
P=ROOT/'output/native/pdf'
LONG=P.parent/'pagination'


def read(file):
    """读取固定输入清单。"""
    return json.loads(file.read_bytes())


def project(obj):
    """只做容器的无损转换，几何数值、字段存在性和字符顺序保持原版。"""
    if isinstance(obj,Bbox):return list(obj)
    if is_dataclass(obj):return {f.name:getattr(obj,f.name)for f in fields(obj)}
    if isinstance(obj,(frozenset,set)):return sorted(obj)
    if isinstance(obj,bytes):return dict(hex=obj.hex())
    raise TypeError(type(obj))


def encode(v):
    """严格 JSON，浮点数不舍入。"""
    return json.dumps(v,default=project,ensure_ascii=False,allow_nan=False,separators=(',',':')).encode()


def save(folder,key,value):
    """大记录分块压缩，避免整本保存在内存。"""
    raw=encode(value)
    (folder/(key+'.json.zlib')).write_bytes(zlib.compress(raw,1))
    return sha256(raw).hexdigest()


def inputs(group):
    """按源文件 SHA 去重，附加图文长页和多种旋转、裁剪、表单情形。"""
    if group=='fixed':
        for k,v in read(ORACLE/'inputs.json').items():
            if v['suffix']=='pdf':yield k,ORACLE/'inputs'/v['path']
    elif group=='long':
        seen=set()
        for i,r in enumerate(read(LONG/'long.json')):
            if not r['trace']or r['input']in seen or r['limits']['broken']:continue
            seen.add(r['input'])
            yield f'long-{i:03}',LONG/'blobs'/r['input']
    elif group in ('tests','scene'):
        for i,sha in enumerate(read(P/f'{group}-inputs.json')):
            yield f'{group}-{i:05}',P/'inputs'/sha
    else:raise ValueError(group)


def capture(doc,n,folder,full):
    """在同页核验文档入口和脱离句柄的快照，独立采集可见与全量字符。"""
    info=dict(size=doc.page_size(n),rotation=doc.page_rotation(n),count=doc.page_char_count(n))
    for visible in (False,True):
        key='visible'if visible else 'text'
        snap=doc.get_page_snapshot(n,visible_only=visible)
        geo=snap.text_geometry
        page=dict(text=geo,unicode=sorted(snap.unicode_map_error_indices))
        info[key]=save(folder,key,page)
        info[key+'_chars']=len(geo.chars)
        lines=snap.get_lines()
        info[key+'_lines']=save(folder,key+'_lines',lines)
        if not visible:
            info['vector']=save(folder,'vector',snap.vector_geometry)
            info['links']=save(folder,'links',snap.link_annotations)
        if full:
            extended=doc.get_page_chars_with_geometry(n,visible_only=visible)
            assert encode(extended)==encode(geo),(n,visible,'geometry')
            simple=doc.get_page_chars(n,visible_only=visible)
            info[key+'_simple']=save(folder,key+'_simple',simple)
            info[key+"_direct_lines"]=save(folder,key+"_direct_lines",doc.get_page_lines(n,visible_only=visible))
        del geo,page,lines,snap
    item=doc._extract_native_page(n)
    native={k:getattr(item,k)for k in ('form_bboxes','signature_bboxes','image_infos','form_infos','text_visibility_uncertain')}
    info['objects']=save(folder,'objects',native)
    info['images']=len(item.image_infos)
    info['paths']=len(item.path_infos)
    info['forms']=len(item.form_infos)
    info['annotations']=len(item.link_annotations)
    info['drawings']=len(item.drawing_lines)
    if full:
        assert encode(doc.get_page_vector_geometry(n))==encode(dict(drawing_lines=item.drawing_lines,path_infos=item.path_infos))
        assert encode(doc.get_page_link_annotations(n))==encode(item.link_annotations)
        assert encode(doc.get_page_signature_bboxes(n))==encode(item.signature_bboxes)
        assert encode(doc.get_page_form_bboxes(n))==encode(item.form_bboxes)
        info['images_direct']=save(folder,'images_direct',dict(bboxes=doc.get_page_image_bboxes(n),infos=doc.get_page_image_infos(n)))
    return info


def main(group):
    """异常单列。逐个持久化完成记录，已有相同输入可以从上一份未完成文档继续。"""
    assert docvortex.__version__=='0.11.2'and Path(docvortex.__file__).is_relative_to(Path(sys.prefix))
    logger.remove()
    base=P/group
    base.mkdir(exist_ok=True,parents=True)
    rows=[]
    for key,path in inputs(group):
        result=base/key
        result.mkdir(exist_ok=True)
        src=path.read_bytes()
        info=dict(key=key,path=str(path.relative_to(ROOT)),sha=sha256(src).hexdigest())
        target=result/'doc.json'
        if target.exists()and '--resume'in sys.argv:
            saved=read(target)
            assert info['sha']==saved['sha']
            rows.append(saved)
            continue
        print('reading',key,len(src),flush=True)
        try:
            with PDFDocument(src)as doc:
                info.update(page_count=doc.page_count,metadata=doc.metadata,pages=[])
                if group=='fixed':info['classification']=doc.classify()
                for n in range(doc.page_count):
                    folder=result/str(n)
                    folder.mkdir(exist_ok=True)
                    info['pages'].append(capture(doc,n,folder,group!='long'))
        except Exception as exc:
            if isinstance(exc,(AssertionError,TypeError)):raise
            info['error']=dict(kind=type(exc).__name__,message=str(exc))
            print('reject',key,info['error'])
        target.write_bytes(encode(info))
        rows.append(info)
        (base/'index.json').write_bytes(encode(rows))
    stats=Counter()
    for row in rows:
        for p in row.get('pages',[]):
            stats.update({k:p[k]for k in ['count','text_chars','visible_chars','drawings','annotations','images','paths','forms']})
            stats['pages']+=1
        if 'error'in row:stats['errors']+=1
    (base/'index.json').write_bytes(encode(rows))
    print(group,len(rows),dict(stats),flush=True)


if __name__=='__main__':
    main(sys.argv[1]if len(sys.argv)>1 else 'fixed')
