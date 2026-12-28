"""复用不变路径的基线事实；文本成员与最终图体仍由各阶段独立判断。"""

from ...._compute_backend import get_native


def compound_baseline_flags(source, em):
    """普通有限矩形按对象身份和实际字号缓存，保留引用以避免身份被复用。"""
    output, pending, keys = {}, [], []
    cache = source.compound_baseline_cache
    for path in source.path_infos:
        boxes = path.rectangle_bboxes
        if not path.fill_visible or len(boxes) <= 1:
            continue
        key = (id(boxes), em)
        cached = cache.get(key)
        if cached is not None and cached[0] is boxes:
            output[id(boxes)] = cached[1]
            continue
        pending.append(boxes)
        keys.append(key)
    native = get_native()
    values = native.compound_baselines(pending, em) if pending else []
    for key, boxes, flags in zip(keys, pending, values, strict=True):
        cache[key] = (boxes, flags)
        output[id(boxes)] = flags
    return output
