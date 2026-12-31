"""生成 RTF 所用的代码页映射、语言 ID、数学词汇与独立解码摘要。"""
from codecs import lookup
from pathlib import Path
import hashlib
import json
import locale
import sysconfig
from docvortex.analyzers.native.office.rtf import math as model

ROOT=Path(__file__).resolve().parents[1]
OUT=ROOT/'resources/office'
OUT.mkdir(exist_ok=True,parents=True)


def codec(index):
    """只考虑固定环境支持的 cp 编号。"""
    try:
        return lookup('cp'+str(index)).name
    except LookupError:
        return None


def entry(seq,name):
    """一个有效映射占一个 BMP 单元，未映射项记为替换字符。"""
    text=seq.decode(name,'replace')
    return (text if len(text)==1 else '\ufffd').encode('utf-16-le')


def reference(name):
    """按独立的输入边界对 65,536 个字节对的解码结果按序摘要。"""
    h=hashlib.sha256()
    for i in range(65536):
        raw=i.to_bytes(2,'big').decode(name,'replace').encode()
        h.update(bytes([len(raw)]))
        h.update(raw)
    return h.hexdigest()


def main():
    """把公开标准映射导出成 Rust 可直接读取的紧凑常量资源。"""
    names={i:n for i in range(65536) if (n:=codec(i))}
    names.update({10000:'mac_roman',54936:'gb18030'})
    data=bytearray()
    offsets={}
    for i,n in names.items():
        if i in (65001,54936):
            continue
        singles=[entry(bytes([c]),n)for c in range(256)]
        rows=[len(data)]+[0]*256
        data.extend(b''.join(singles))
        if i in (932,936,949,950,1361):
            for lead in range(128,256):
                if singles[lead]!=b'\xfd\xff':
                    continue
                row=b''.join(entry(bytes([lead,c]),n)for c in range(256))
                if row!=b'\xfd\xff'*256:
                    rows[1+lead]=len(data)
                    data.extend(row)
        offsets[str(i)]=rows if any(rows[1:]) else rows[:1]
    (OUT/'codepages.bin').write_bytes(data)
    tables=dict(offsets=offsets,locale=locale.windows_locale,math=model._CONTROL_TO_LOCAL,props=sorted(model._PROPERTY_LOCAL_NAMES),script=model._SCR_VALUES)
    (OUT/'rtf.json').write_text(json.dumps(tables,separators=(',',':'),sort_keys=True)+'\n')
    (ROOT/'licenses/cpython-tables.txt').write_bytes((Path(sysconfig.get_path('stdlib'))/'LICENSE.txt').read_bytes())
    oracle={k:reference(v)for k,v in names.items() if k!=54936}
    (ROOT/'output/native/rtf-codepages.json').write_text(json.dumps(oracle,indent=1))
    print(len(names),len(data),len(oracle)*65536)


if __name__=='__main__':
    main()
