"""补充 OFD 原始测试的非标准投影。显式区分可表示的浮点输入和 Python 特有运算。"""
from functools import wraps
import os, json, sys, tempfile
from pathlib import Path
import pytest
from docvortex.analyzers.native.ofd import assembly
sys.path.insert(0,str(Path(__file__).resolve().parent))
from ofd_numbers import bits
from verify_upstream import BASE,ROOT,identity

OUT=ROOT/'output/native/ofd-boundary'
ROWS=[]
OTHER=[]


def observe(name):
    """按调用现场的类型判断是否能保留所有实际参数，不能用合法数字替换异常。"""
    original=getattr(assembly,name)

    @wraps(original)
    def call(*args):
        """在不可表示时记录宿主异常或参数类型，不计入 Rust 逐位相同的分母。"""
        case=os.environ['PYTEST_CURRENT_TEST'].rsplit(' (',1)[0]
        try:
            result=original(*args)
        except Exception as exc:
            OTHER.append(dict(suite=case,kind=type(exc).__name__,reason=str(exc)))
            raise
        if name=='upright_box':
            box,angle=args
            points=[box]
            output=[bits(n)for n in result]
        else:
            line=args[0]
            angle=line.angle
            points=[g.origin for g in line.glyphs]
            output=bits(result)
        if type(angle) is not int or not -(2**31)<=angle<2**31:
            OTHER.append(dict(suite=case,kind='angle',reason=type(angle).__name__))
        elif any(type(n)not in (int,float)or type(n)is int and float(n)!=n for p in points for n in p):
            OTHER.append(dict(suite=case,kind='coordinate',reason=type(points[0][0]).__name__))
        else:
            values=[[bits(n)for n in p]for p in points]
            inputs=[values[0]if name=='upright_box'else values,angle]
            ROWS.append(dict(op=name,inputs=inputs,expected=output,suite=case))
        return result
    setattr(assembly,name,call)


def main():
    """重放包含极大整数、无穷、NaN、四分之一转及负零的两组测试。"""
    identity()
    OUT.mkdir(parents=True,exist_ok=True)
    os.chdir(BASE)
    for name in ('upright_box','line_baseline'):observe(name)
    code=pytest.main(['-q','-p','no:cacheprovider','--basetemp',tempfile.mkdtemp(dir=OUT),
                      'tests/test_ofd_projection_reuse.py',
                      '-k','projection_keeps_nonstandard or baseline_preserves_unusual'])
    if code:raise SystemExit(code)
    assert len({e['suite']for e in ROWS+OTHER})==len(ROWS)+len(OTHER)==107
    for name,items in [('index',ROWS),('host',OTHER)]:
        (OUT/(name+'.json')).write_text(json.dumps(items,ensure_ascii=False,allow_nan=False,indent=1))
        print(name,len(items))
    identity()


if __name__=='__main__':
    main()
