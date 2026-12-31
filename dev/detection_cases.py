"""原始判型测试与路径读取开销，保留文件名、混合签名、无置信度的分类结果及 I/O 异常。"""
from functools import wraps
from hashlib import sha256
from pathlib import Path
import io
import json
import os
import sys
import tempfile
import pytest
from docvortex.document import detection

sys.path.insert(0,str(Path(__file__).resolve().parent))
from verify_upstream import identity, ROOT, BASE
OUT=ROOT/'output/detection/observed'
ROWS=[]


def trace(by_path):
    """用原测试的分类器，等原始调用结束后再从独立文件句柄留存输入。"""
    name='guess_suffix_by_path' if by_path else 'guess_suffix_by_bytes'
    original=getattr(detection,name)
    @wraps(original)
    def observed(*args,**kwargs):
        """直接取文件描述符避免为上游读取量的统计添加观测开销。"""
        node=os.environ.get('PYTEST_CURRENT_TEST','').rsplit(' (',1)[0]
        hint=args[0] if by_path else (args[1] if len(args)>1 else kwargs.get('file_path'))
        entry=dict(suite=node,by_path=by_path,name=Path(hint).name if hint else None,
                   unknown=detection._magika.__name__=='classifier')
        try:
            got=original(*args,**kwargs)
        except OSError as exc:
            assert by_path and exc.errno in (2,21)
            ROWS.append(dict(**entry,error=exc.errno))
            raise
        if by_path:
            with io.FileIO(args[0],'r') as f:source=f.read()
        else:source=args[0]
        key=sha256(source).hexdigest()
        dest=OUT/key
        if not dest.exists():dest.write_bytes(source)
        ROWS.append(dict(**entry,key=key,expected=got))
        return got
    setattr(detection,name,observed)


def main():
    """运行所有真实断言，使用上游确定的输入快照作为逐项 Rust 对照。"""
    identity()
    OUT.mkdir(exist_ok=True,parents=True)
    os.chdir(BASE)
    trace(True)
    trace(False)
    code=pytest.main(['-q','-p','no:cacheprovider','--basetemp',tempfile.mkdtemp(dir=OUT),
        'tests/test_detection_bounded_reads.py','tests/unittest/test_guess_suffix_ooxml.py',
        'tests/unittest/test_guess_suffix_ole2.py'])
    if code:raise SystemExit(code)
    assert all(row['suite'] for row in ROWS)
    (OUT/'index.json').write_text(json.dumps(ROWS,ensure_ascii=False,indent=1))
    print(len(ROWS),'calls',len({v['suite']for v in ROWS}),'nodeids',sum(v['unknown']for v in ROWS),'unknown')
    identity()


if __name__=='__main__':
    main()
