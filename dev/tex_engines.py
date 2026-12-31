"""验收每个真实 HTML 的两种数学载体，逐项核实输入并统计固定版也存在的失败。"""
from collections import Counter
from hashlib import sha256
import json
from pathlib import Path

BASE=Path(__file__).resolve().parents[1]
HASH=sha256((BASE/"dev/tex_web.cjs").read_bytes()).hexdigest()


def summary(group,expected):
    """检查每篇文章输入散列及每个算式的定位，要求两个引擎都返回结果或具体错误。"""
    folder=BASE/"output"/group
    report=json.loads((folder/'chain.json').read_bytes())
    assert not report['differences'] and report['count']==len(report['records'])
    errors={engine:Counter() for engine in ('mathjax','katex')}
    kinds=Counter()
    seen=set()
    for item in report['records']:
        path=folder/'products'/item['key']
        html=(path/'html/out.html').read_bytes()
        formulas=(path/'formulas.json').read_bytes()
        actual=json.loads((path/'engines.json').read_bytes())
        assert sha256(html).hexdigest()==item['formats']['html']['sha256']==actual['html']
        assert sha256(formulas).hexdigest()==actual['input'] and HASH==actual['script']
        assert item['formats']['html']['formulas']==len(actual['entries'])
        for formula,record in zip(json.loads(formulas),actual['entries'],strict=True):
            content=json.dumps(formula,ensure_ascii=False,separators=(',',':')).encode()
            assert record["key"]==sha256(content).hexdigest()
            seen.add(record["key"])
            keys=[]
            for engine,counter in errors.items():
                result=record[engine]
                if 'error' in result:
                    assert result['error']
                    counter[result["error"]]+=1
                else:
                    assert len(bytes.fromhex(result['hash']))==32
                    keys.append(engine)
            kinds['+'.join(keys) or 'neither']+=1
    assert kinds.total()==expected==report['formulas']
    return dict(papers=report['count'],count=expected,unique=len(seen),success=kinds,
                failed={k:v.total() for k,v in errors.items()},errors=errors)


def main():
    """统计各样本组的完整覆盖与已知解析限制，不因跨组重复而删除单篇结果。"""
    reports={}
    for group,count in [('tex-blind',82019),('tex-hard',64964),('tex-dev',299149)]:
        r=summary(group,count)
        reports[group]=r
        print(group,r["papers"],r["count"],r["unique"],r["success"],r["failed"])
    out=BASE/'output/m4-engines.json'
    out.write_text(json.dumps(dict(script=HASH,groups=reports),ensure_ascii=False,indent=2))


if __name__=='__main__':
    main()
