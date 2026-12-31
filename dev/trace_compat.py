"""pytest 侧只读记录 PyO3 调用位置。未观察到时不推断该测试未执行任何本地代码。"""
from pathlib import Path
import json
import os
import sys
import types
import pytest

# 给 cProfile 留出独占的 PROFILER_ID，避免影响上游三角函数计数测试。
ID=4
calls={}
targets={}
native_types=set()
active=None
loaded=None


def observe(code,offset,target,first):
    """按实际函数对象、类及接收者身份登记调用。非目标位置停止跟踪，不替换任何被测函数。"""
    global loaded
    mod=sys.modules.get('docvortex._native')
    if mod is not None and mod is not loaded and 'PROTOCOL_VERSION' in vars(mod):
        loaded=mod
        targets.clear()
        native_types.clear()
        for name,value in vars(mod).items():
            if type(value) in (types.BuiltinFunctionType,type) and not name.startswith('_'):
                targets[id(value)]=name
                if type(value) is type:
                    native_types.add(id(value))
    name=targets.get(id(target))
    if name is None and type(target) is types.MethodDescriptorType and id(type(first)) in native_types:
        name=targets[id(type(first))]+'.'+target.__name__
    if name is None and type(target) is types.BuiltinFunctionType:
        owner=type(target.__self__)
        if id(owner) in native_types:
            name=targets[id(owner)]+'.'+target.__name__
    if name is None:
        return sys.monitoring.DISABLE
    if active is not None:
        calls.setdefault(active,set()).add(name)


def pytest_sessionstart(session):
    """每个测试子进程独立占用一个空闲监控通道，无需修改上游源文件。"""
    sys.monitoring.use_tool_id(ID,'docvortex-rs-compat')
    sys.monitoring.register_callback(ID,sys.monitoring.events.CALL,observe)
    sys.monitoring.set_events(ID,sys.monitoring.events.CALL)


@pytest.hookimpl(wrapper=True)
def pytest_runtest_call(item):
    """仅归属实际测试调用，排除采集、布置和清理阶段的其他用例。"""
    global active
    active=item.nodeid
    try:
        return (yield)
    finally:
        active=None


def pytest_sessionfinish(session,exitstatus):
    """释放监控通道，按 pytest 进程保留命中的调用明细。"""
    sys.monitoring.set_events(ID,0)
    sys.monitoring.free_tool_id(ID)
    path=Path(os.environ['DOCVORTEX_TEST_RECORD'])/f'trace-{os.getpid()}.json'
    path.write_text(json.dumps({k:sorted(v)for k,v in calls.items()},sort_keys=True))
