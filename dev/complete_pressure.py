"""可选地合并独立并行生成的压力参照。只复制来自同一份冻结原版、同一输入且完整回读的缺失项。"""
from pathlib import Path
import sys
import json
import shutil
from pypdf import PdfReader
import docvortex as dv

sys.path.insert(0,str(Path(__file__).resolve().parent))
import export_reference as original
from verify_upstream import identity

KEY='pressure-csv-10000x10'


def verify():
    """验证所有旧记录及完成的两个独立布局结果，提前发现截断、输入变化或诊断不符。"""
    identity()
    folder=original.out/KEY
    source=original.out.parent/'reflow-isolated'/KEY
    record=json.loads((folder/'manifest.json').read_bytes())
    second=json.loads((source/'manifest.json').read_bytes())
    assert set(original.variants)==record.keys()|second.keys()
    assert second.keys()=={'original.pdf','reflow.pdf'}
    bundle=original.oracle/KEY/'bundle'
    doc=dv.load_bundle(bundle)
    middle=original.hashed(doc.middle_json.to_json(skip_defaults=False).encode())
    manifest=original.hashed((bundle/'manifest.json').read_bytes())
    for path,items in [(folder,record),(source,second)]:
        for name,row in items.items():
            assert row['middle']==middle and row['source']==manifest
            if 'error' not in row:
                raw=(path/name).read_bytes()
                assert len(raw)==row['size'] and original.hashed(raw)==row['sha256']
    assert second['original.pdf']['error']['message']=='Original PDF layout does not support source format: csv'
    for path,items,name,title in [(source,second,'reflow.pdf','A & B_中文 100%'),(folder,record,'default.pdf','DocVortex Document')]:
        row=items[name]
        assert row['mime']=='application/pdf' and not row['assets']
        reader=PdfReader(path/name,strict=True)
        assert len(reader.pages)==5314 and reader.metadata.title==title
        print(name,len(reader.pages),reader.metadata.title,row['sha256'],row['elapsed'],flush=True)
    assert second['reflow.pdf']['diagnostics']==record['default.pdf']['diagnostics']
    return folder,source,record,second


def merge(folder,source,record,second):
    """缺失文件独占创建，摘要确认后原子更新清单，最后再由原脚本检查全部参照。"""
    for name,item in second.items():
        if name in record:
            assert all(record[name][k]==v for k,v in item.items() if k!='elapsed')
            continue
        path=name+'.error.log' if 'error' in item else name
        with (source/path).open('rb') as src,(folder/path).open('xb') as dst:
            shutil.copyfileobj(src,dst)
        assert original.hashed((source/path).read_bytes())==original.hashed((folder/path).read_bytes())
        record[name]=item
    original.put_json(folder/'manifest.json',record)
    original.main()


if __name__=='__main__':
    validated=verify()
    if sys.argv[1:]==['--merge']:
        merge(*validated)
