"""逐项记录风险输入、几何回读以及调用顺序，避免在观察时额外触发按需读取。"""
from functools import wraps
from unittest.mock import Mock
from contextlib import contextmanager
from inspect import signature
from importlib import import_module
from flash_calls import BASE,replace,save
from flash_scene import record
from docvortex.analyzers.native.pdf.layout_diagnostics import LayoutDiagnosticPage


def observing(callback,events,key):
    """仅在原版实际读取时保存返回材料，回放时还须验证读取页码和次数。"""
    @wraps(callback)
    def read(*args,**kwargs):
        """标签位置记录为键，未触发的回调保持空映射。"""
        result=callback(*args,**kwargs)
        events.append(dict(key=key,args=record(args),kwargs=record(kwargs),result=record(result)))
        return result
    return read


def observe_mock(name,mock,sequence):
    """只记录测试代码显式替换的依赖及其提供的模拟证据，不采集真实判定器的返回作为评分输入。"""
    def call(*args,**kwargs):
        """使用原测试提供的模拟结果，不改变其调用计数及副作用顺序。"""
        response=mock(*args,**kwargs)
        sequence.append([name,record(response)])
        return response
    return call


@contextmanager
def injected(f,request):
    """按实际调用恢复单项检测器的替换，避免把模拟测试误当成无证据的空白页。"""
    original={}
    if f.__name__=='assess_layout_pages':
        original={k:v for k,v in f.__globals__.items() if isinstance(v,Mock)}
    try:
        if original:
            sequence=[]
            request['injected']=dict(names=sorted(original),sequence=sequence)
            for k,v in original.items():
                f.__globals__[k]=observe_mock(k,v,sequence)
        yield
    finally:
        f.__globals__.update(original)


def watch(f):
    """还原位置参数与可选参数，并在嵌套函数实际改变输入之前记录。"""
    sig=signature(f)
    @wraps(f)
    def wrapper(*args,**kwargs):
        """按真实回调路径取证，所有值都交还原调用者。"""
        call=sig.bind(*args,**kwargs)
        call.apply_defaults()
        events=[];request={}
        for k,v in call.arguments.items():
            if callable(v):
                request[k]=dict(callback=True)
                call.arguments[k]=observing(v,events,k)
            else:request[k]=record(v)
        request['events']=events
        with injected(f,request):
            result=f(*call.args,**call.kwargs)
        save(f.__name__,request,record(result))
        return result
    return wrapper


def risks():
    """覆盖公开评分、全部正交分项和直接诊断路径，测试清单由固定版本的源码引用决定。"""
    names={
        'risk':'extract_scored_layout_risk extract_layout_risk',
        'risk_scoring':'assess_layout_pages',
        'program_risk':'program_equation_conflict',
        'fragment_risk':'fragmented_region shattered_math_risk',
        'grid_risk':'unowned_grid_risk',
        'grouping_risk':'grouping_loss_risk displaced_note_points',
        'gutter_risk':'collapsed_column_risk',
        'overlap_risk':'overlap_risk dense_equation_cluster fragmented_marginal_equation shattered_display_bands',
        'paragraph_risk':'paragraph_boundary_risk',
        'native_conflicts':'nested_block_risk table_container_risk with_body_note_lines',
        'spatial_confidence':'spatial_fragmentation',
        'table_risk':'table_structure_risk',
        'table_integrity':'table_row_integrity_risk',
        'vector_risk':'wants_vectors vector_conflict',
        'image_risk':'image_prose_absorption_risk',
    }
    for suffix,ops in names.items():
        module=import_module('docvortex.analyzers.native.pdf.layout_'+suffix)
        for name in ops.split():replace(module,name,watch)
    for name in ['diagnose','major_missing_visual']:
        setattr(LayoutDiagnosticPage,name,watch(getattr(LayoutDiagnosticPage,name)))
    import re
    pattern=re.compile(r'layout_.*risk|assess_layout_page|assess_layout_pages|score_layout_pages|LayoutDiagnosticPage|layout_confidence|layout_diagnostics|extract_layout_risk|layout_spatial_confidence|layout_table_integrity|layout_native_conflicts')
    folder=BASE/'tests'
    return [str(p.relative_to(folder).with_suffix('')) for p in sorted(folder.rglob('test_*.py')) if pattern.search(p.read_text())]
