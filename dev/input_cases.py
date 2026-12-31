"""记录上游 CSV 的真实参数、错误与预算，另行记录按两种路径风格调用的纯词法预检。"""
from pathlib import Path, PureWindowsPath
from functools import wraps
from base64 import b64encode
from collections import Counter
import sys, os, json, tempfile
import pytest
from docvortex.analyzers.native import CsvModel,csv
from docvortex.export import middle
sys.path.insert(0,str(Path(__file__).resolve().parent))
from verify_upstream import BASE, ROOT, identity

OUT=ROOT/'output/input-cases'
ROWS=[]
VALIDATE=middle._validate_export_path_relationships
PREDICT=CsvModel.predict


def capture(op,inputs,call):
    """只冻结操作前的参数和本次的返回值或显式拒绝消息。"""
    node=os.environ['PYTEST_CURRENT_TEST'].rsplit(' (',1)[0]
    row=dict(suite=node,op=op,input=inputs)
    try:
        row['result']=call()
        return row['result']
    except ValueError as exc:
        row['error']=str(exc)
        raise
    finally:
        ROWS.append(row)


@wraps(VALIDATE)
def validate(relative_paths):
    """原测试在同一台机器切换 PureWindowsPath。记录传给前缀比较器的各级原始分量。"""
    paths=list(relative_paths)
    win=middle.Path is PureWindowsPath
    return capture('windows' if win else 'posix',
        [[v,middle.Path(v).parts] for v in paths],lambda:VALIDATE(relative_paths))


@wraps(PREDICT)
def predict(self,file_binary,*,prefer_tab=False):
    """读取测试主动覆盖的限制和当前流起点，不改变解析时的文件位置。"""
    pos=file_binary.tell()
    data=file_binary.read()
    file_binary.seek(pos)
    limits=[getattr(csv,'MAX_CSV_'+name) for name in ['BYTES','ROWS','COLUMNS','GRID_SLOTS','RENDERED_BYTES']]
    args=dict(bytes=b64encode(data).decode(),prefer_tab=prefer_tab,limits=limits)
    return capture('csv',args,lambda:PREDICT(self,file_binary,prefer_tab=prefer_tab))


def main():
    """三类记录独立计数，路径检查不实际写文件。真实提交另有四组 SDK 测试。"""
    identity()
    OUT.mkdir(parents=True,exist_ok=True)
    middle._validate_export_path_relationships=validate
    CsvModel.predict=predict
    os.chdir(BASE)
    code=pytest.main(['-q','-p','no:cacheprovider','--basetemp',tempfile.mkdtemp(dir=OUT),
                     'tests/unittest/test_flash_csv.py','tests/test_export_path_relationships.py'])
    if code:raise SystemExit(code)
    for name in ('paths','csv'):
        rows=[r for r in ROWS if (r['op']=='csv')==(name=='csv')]
        print(name,Counter((r['op'],'error'in r)for r in rows))
        assert rows
        (OUT/(name+'.json')).write_text(json.dumps(rows,ensure_ascii=False,indent=1))
    identity()


if __name__=='__main__':
    main()
