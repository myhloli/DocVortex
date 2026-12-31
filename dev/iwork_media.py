"""复原 iWork 里 PDF 重编码 PNG 的所有扫描行，逐个检查容器、像素、属性和有序摘要。"""
from base64 import b64decode
from io import BytesIO
from pathlib import Path
from hashlib import sha256
import json
import sys
import zlib
from PIL import Image

ROOT=Path(__file__).resolve().parents[1]/'output/native/office-iwork'
DST=ROOT/'media-equivalents.json'


def read(name):
    """加载当前捕获目录中的协议结果。"""
    return json.loads((ROOT/name).read_bytes())


def png(uri):
    """校验 PNG 所有 CRC，仅将 IDAT 压缩方式排除在逐字节比较之外。"""
    mime,encoded=uri.split(',',1)
    assert mime=='data:image/png;base64'
    raw=b64decode(encoded,validate=True)
    with Image.open(BytesIO(raw))as img:
        info=dict(mode=img.mode,size=img.size,pixels=sha256(img.tobytes()).hexdigest())
    assert raw[:8]==b'\x89PNG\r\n\x1a\n'
    pos=8
    misc=[]
    stream=bytearray()
    while pos<len(raw):
        size=int.from_bytes(raw[pos:pos+4],"big")
        chunk=raw[pos+4:pos+8+size]
        assert zlib.crc32(chunk)==int.from_bytes(raw[pos+8+size:pos+12+size],"big")
        if chunk[:4]==b'IDAT':
            stream.extend(chunk[4:])
        else:
            misc.append(chunk)
        pos+=size+12
    assert pos==len(raw)and misc[-1]==b'IEND'
    inflater=zlib.decompressobj()
    scan=inflater.decompress(stream)+inflater.flush()
    assert inflater.eof and not inflater.unused_data
    return sha256(raw).hexdigest(),info,misc,scan


def main():
    """仅登记相同页、同一块实际验证过的图像；复跑器重新检查其它所有字段。"""
    index=read('index.json')
    pairs={}
    for i in read('report-all.json')['failures']:
        key=index[i]['key']
        a=read(key)['result']
        b=read('rust/'+key)['result']
        for j,(left,right)in enumerate(zip(a['model']['pages'],b['model']['pages'],strict=True)):
            for k,(l,r)in enumerate(zip(left,right,strict=True)):
                if l.get('image_base64')==r.get('image_base64'):continue
                h,info,extra,raw=png(l['image_base64'])
                p,meta,other,scan=png(r['image_base64'])
                assert info==meta and extra==other and raw==scan,(i,j,k,info,meta)
                row=pairs.setdefault((h,p),dict(original=h,rust=p,**info,scan=sha256(raw).hexdigest(),uses=[]))
                row['uses'].append([key,j,k])
    (ROOT/'media-report.json').write_text(json.dumps(list(pairs.values()),indent=1))
    DST.write_text(json.dumps(sorted(pairs),indent=1))
    print(sum(len(p['uses'])for p in pairs.values()),'PNG references,',len(pairs),'unique pairs, identical decoded samples, scanlines and non-IDAT chunks')


if __name__=='__main__':
    if sys.argv[1:]==['--reset']:
        DST.unlink(missing_ok=True)
    else:
        main()
