"""注册原生语义真值夹具，并为 loadgroup 配置调度。"""

import pytest

from _xdist_scheduling import schedule_items
from native_analyzer_goldens import native_golden as native_golden


@pytest.hookimpl(tryfirst=True)
def pytest_collection_modifyitems(config: pytest.Config, items: list[pytest.Item]) -> None:
    """在 xdist 将分组写入 nodeid 前设置顺序，串行和默认 load 保留原有行为。"""
    if config.pluginmanager.hasplugin("xdist") and (
        config.getoption("dist") == "loadgroup" or config.getoption("loadgroup", default=False)
    ):
        schedule_items(items)
