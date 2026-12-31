"""按固定源码、安装位置和真实外部样本重跑上游测试。保留全部失败、缺件和诊断，不把基线运行折算为 Rust 通过数。"""
from collections import Counter
from pathlib import Path
import json,os,sys,subprocess,tempfile,xml.etree.ElementTree as ET
import docvortex

sys.path.insert(0,str(Path(__file__).resolve().parent))
from flash_public import configured,BASE,ROOT
REV='f92089f75d120f42763d81d5b61a071288025e72'
OUT=ROOT/'output/oracle'


def identity():
    """校验上游 Git 提交及隔离安装，源码字节不能因测试而发生变化。"""
    assert docvortex.__version__=='0.11.2' and Path(docvortex.__file__).is_relative_to(Path(sys.prefix))
    assert subprocess.check_output(['git','rev-parse','HEAD'],cwd=BASE,text=True).strip()==REV
    assert not subprocess.check_output(['git','--no-optional-locks','status','--porcelain'],cwd=BASE)


def results(file):
    """从每一项的测试报告独立计数，保留失败断言与跳过原因用于后续核实。"""
    root=ET.parse(file)
    items={}
    for case in root.iter('testcase'):
        name=case.get('classname').split('.')
        end=next(i for i,v in enumerate(name)if v.startswith('test_'))
        filename='/'.join(name[:end+1])+'.py'
        rec=items.setdefault(filename,dict(totals=Counter(),other=[]))
        status='passed'
        for tag in ('skipped','error','failure'):
            failure=case.find(tag)
            if failure is not None:
                status=tag
                rec['other'].append(dict(case=case.get('name'),status=status,message=failure.get('message')))
                break
        rec['totals'][status]+=1
    counts=Counter()
    for row in items.values():counts.update(row['totals'])
    return dict(totals=counts,suites=items)


def main():
    """真实文件按哈希接受，保留未选用外部样本时的控制组和包含额外原件的完整组。"""
    identity()
    expanded='--expanded'in sys.argv
    mode='expanded'if expanded else 'control'
    env=os.environ.copy()
    env.update(ORT_DISABLE_TELEMETRY='1',PYTHONDONTWRITEBYTECODE='1')
    extras=configured()
    for k in extras:env.pop(k,None)
    if expanded:
        env.update(extras)
        tl=ROOT/'output/tex-validation/tl/bin/universal-darwin'
        if (tl/'xelatex').exists():
            env.update(PATH=str(tl)+os.pathsep+env['PATH'],MINERU_REQUIRE_TEXLIVE='1',
                       TEXMFVAR=str(ROOT/'output/tex-validation/home/texmf-var'))
    folder=Path(tempfile.mkdtemp(dir=OUT,prefix=mode+'-'))
    print('running',folder,flush=True)
    junit=folder/'run.xml'
    cmd=[sys.executable,'-IB','-m','pytest','-n','4','-q','-rsf','-p','no:cacheprovider',
         '--junitxml',junit,'--basetemp',folder/'tmp','tests']
    proc=subprocess.run(cmd,cwd=BASE,env=env)
    report=results(junit)
    report.update(baseline=REV,mode=mode,code=proc.returncode,run=str(folder.relative_to(ROOT)))
    (folder/'results.json').write_text(json.dumps(report,ensure_ascii=False,indent=1))
    (OUT/(mode+'.json')).write_text(json.dumps(report,ensure_ascii=False,indent=1))
    print('totals',report['totals'],flush=True)
    identity()
    expected=json.loads((ROOT/'migration/test-matrix.json').read_bytes())
    assert {s:sum(v['totals'].values())for s,v in report['suites'].items()}=={s['suite']:s['cases']for s in expected['suites']}
    raise SystemExit(proc.returncode)


if __name__=='__main__':main()
