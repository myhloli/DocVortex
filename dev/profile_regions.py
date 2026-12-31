"""开发验收用的候选命中统计，保留负例和各分支的第一来源。"""
import json
import zlib
from collections import Counter
from pathlib import Path

P=Path(__file__).resolve().parents[1]/'output/native/pdf/calls'
profile=[]
counts=Counter()
for i,row in enumerate(json.loads((P/'regions.json').read_bytes())):
    v=json.loads(zlib.decompress((P/(row['key']+'.zlib')).read_bytes()))
    s=v['request']['source']
    stages={k:len(items)for k,items in v['result'].items()if items}
    counts.update(stages)
    profile.append(dict(i=i,test=row['tests'][0].split('::')[-1],lines=len(s['lines']),rules=len(s['drawing_lines']),**stages))
(P/'regions-profile.json').write_text(json.dumps(profile,ensure_ascii=False))
print(len(profile),counts)
