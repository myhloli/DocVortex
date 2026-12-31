"""依据逐项验收结果登记七种格式、扩展名和 WPS 路径。压力样本独立记录。"""
from hashlib import sha256
import json
from pathlib import Path
import sys

ROOT=Path(__file__).resolve().parents[1]
MATRIX=ROOT/'migration/format-matrix.json'
RECORD=ROOT/'migration/format-evidence.json'
OUTPUT=ROOT/'output/exports'


def read(p):
    """从稳定路径读取差分报告。"""
    return json.loads(p.read_bytes())


def main():
    """核对实际文件、错误、资源、读取结果和 PDF 指纹后更新已验证的小格。"""
    table=read(MATRIX)
    inputs=read(ROOT/'output/oracle/inputs.json')
    pdf={key:r['sha'][1] for r in read(OUTPUT/'pdf-pages.json')['results'] for key in r['labels']}
    checks=read(OUTPUT/'pdf-checked.json')
    assert checks['calls']==len(pdf) and checks['views']==121
    evidence=read(RECORD) if RECORD.exists() else dict(baseline=table['baseline'],cases={})
    assert evidence['baseline']==table['baseline']
    for dirname in sys.argv[1:]:
        base=Path(dirname).resolve()
        cases=read(base/'compare.json')
        assert cases['total']==cases['matched'] and all(not item['differences'] for item in cases['records'])
        records=read(base/'chain.json')
        assert not records['differences'] and records['count']==len(records['records'])
        names={v['case'] for v in cases['records']}
        for r in records['records']:
            key=r['key']
            assert key in inputs and key in names
            if not key.startswith(('matrix-','named-')):
                continue
            suffix=key.split('-')[-1]
            targets=table['formats'][suffix]
            assert len(targets)==7 and targets.keys()==r['formats'].keys()
            path=base/'products'/key
            written=read(path/'renders.json')
            for fmt,entry in r['formats'].items():
                assert 'error' not in entry and 'diff' not in entry
                product,=(path/fmt).glob('out.*')
                assert entry['sha256']==written[fmt]['sha256']==sha256(product.read_bytes()).hexdigest()
                if fmt in ('epub','docx'):
                    b=entry['binary']
                    assert not b['differences'] and not b.get('error') and b['readback'][0]==b['readback'][1]
                if fmt=='pdf':
                    assert entry['readback']=='pdf-pages' and pdf[key+'.default']==entry['sha256']
            evidence['cases'][key]=dict(folder=str(base.relative_to(ROOT)),input=inputs[key]['sha256'],
                                       exports={fmt:entry['sha256'] for fmt,entry in r['formats'].items()})
            if key.startswith('matrix-'):
                for fmt in targets:
                    targets[fmt]='verified'
    required={k for k in inputs if k.startswith(('matrix-','named-'))}
    seen=evidence['cases'].keys()
    evidence['pending']=sorted(required-seen)
    for file,data in [(MATRIX,table),(RECORD,evidence)]:
        file.write_text(json.dumps(data,ensure_ascii=False,indent=2,sort_keys=file==RECORD)+'\n')
    print(len(seen),'of',len(required),'fixed input paths,',sum(s=='verified' for row in table['formats'].values() for s in row.values()),'of 147 cells')


if __name__=='__main__':
    main()
