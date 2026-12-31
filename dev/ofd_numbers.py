"""直接采集固定版测试中的字体缩放、投影与段落数据。浮点按完整 IEEE 位序列编码。"""
from functools import wraps
import os
from pathlib import Path
import json
import struct
import sys
import tempfile
import pytest
from docvortex.analyzers.native.ofd import assembly, text

sys.path.insert(0,str(Path(__file__).resolve().parent))
from verify_upstream import BASE, ROOT, identity
OUT=ROOT/'output/native/ofd-numbers'
ROWS=[]
FONTS={}
NAMES={'glyph_bbox':'test_cached_bounds_keep_scaling_advance_and_float_bits',
       'upright_box':'test_projection_matches_all_canonical_integer_angles',
       'line_baseline':'test_projection_matches_all_canonical_integer_angles',
       'merge_paragraph_blocks':'test_paragraph_cache_keeps_complete_order_and_ownership'}


def bits(x):
    """保留非常小的数值、无穷、负零和 NaN 的全部 64 位。"""
    return int.from_bytes(struct.pack('>d',x),'big')


def block(b):
    """保留行框、分组、正文及方向。临时的末行文字与合段结果分开验证。"""
    return [b[k]for k in ('type','bbox_mm','angle','content','line_bboxes_mm')]


def wrap(module,name):
    """围绕真实方法采集成功调用，原始测试仍负责和历史实现交叉比较。"""
    original=getattr(module,name)
    @wraps(original)
    def observed(*args,**kwargs):
        """只采集指定用例中的参数，不把其他测试的替身或钩子记作生产行为。"""
        case=os.environ.get('PYTEST_CURRENT_TEST','').removesuffix(' (call)')
        result=original(*args,**kwargs)
        if '::'+NAMES[name]+'[' not in case:
            return result
        if name=='glyph_bbox':
            resolver,_,glyph,c=args
            fmt='glyf' if '[glyf-' in case else 'cff'
            data=resolver.package.read_part.return_value
            assert FONTS.setdefault(fmt,data)==data
            inputs=[fmt,glyph,c,*[bits(kwargs[k] if kwargs[k] is not None else 0.0) for k in ('size','hscale','advance_hint')]]
            value=list(map(bits,result))
        elif name=='line_baseline':
            line=args[0]
            inputs=[[[bits(x),bits(y)] for x,y in (g.origin for g in line.glyphs)],line.angle]
            value=bits(result)
        elif name=='upright_box':
            inputs=[list(map(bits,args[0])),args[1]]
            value=list(map(bits,result))
        else:
            inputs=[[block(b),b['font_size_mm'],b['baseline_mm'],b['text_line'],b['text_scope']]for b in args[0]]
            value=list(map(block,result))
        ROWS.append(dict(op=name,inputs=inputs,expected=value,suite=case))
        return result
    setattr(module,name,observed)


def main():
    """执行原始断言，确认命中所有目标用例并保存按测试定位的样本。"""
    identity()
    OUT.mkdir(parents=True,exist_ok=True)
    os.chdir(BASE)
    for name in NAMES:
        wrap(text.FontMetricResolver if name=='glyph_bbox' else assembly,name)
    code=pytest.main(['-q','-p','no:cacheprovider','--basetemp',tempfile.mkdtemp(dir=OUT),
                      'tests/test_ofd_projection_reuse.py','tests/test_ofd_font_bounds_cache.py',
                      '-k',' or '.join(sorted(set(NAMES.values())))])
    if code:raise SystemExit(code)
    assert len({r['suite']for r in ROWS})==664 and len(ROWS)==240*7+360*9+64,len(ROWS)
    assert FONTS.keys()=={'glyf','cff'}
    for key,value in FONTS.items():(OUT/key).write_bytes(value)
    (OUT/'index.json').write_text(json.dumps(ROWS,ensure_ascii=False,allow_nan=False))
    print(len(ROWS),'calls')
    identity()


if __name__=='__main__':
    main()
