"""冻结 SDK 侧基准子进程。两端进程使用同一请求文件，正文和素材由主控在计时区外核验。"""
import json
import sys
from pathlib import Path
from time import perf_counter
import docvortex as dv
from docvortex.document.contracts import HtmlSourceContext
from docvortex.render import RenderFormat


def document(item, warm):
    """预热一遍解析，再测同一输入的分阶段调用和完整转换，内存轮仅执行后者。"""
    directory = Path(item['destination'])
    data = Path(item['path']).read_bytes()
    options = dict(file_suffix=item['suffix'], parse_mode=item['parse_mode'])
    if item['context']:
        options['source_context'] = HtmlSourceContext(**item['context'])
    row = {}
    if warm:
        start = perf_counter()
        cold = dv.parse(data, **options)
        cold_parse = perf_counter() - start
        print('ready', flush=True)
        page_count = len(cold.middle_json.pages)
        del cold
        start = perf_counter()
        model = dv.analyze(data, **options)
        analyzed = perf_counter() - start
        result = dv.postprocess_document(model)
        del model
        parsed = perf_counter() - start
        artifact = dv.render_artifact(result.middle_json, 'markdown', assets=result.assets)
        rendered = perf_counter() - start
        artifact.write(directory/'staged/out.md')
        saved = perf_counter() - start
        assert page_count == len(result.middle_json.pages)
        row = dict(cold_parse=cold_parse, analyze=analyzed, postprocess=parsed-analyzed,
                   parse=parsed, render=rendered-parsed, write=saved-rendered, pipeline=saved)
        del result, artifact
    dst = directory/'direct/out.md'
    start = perf_counter()
    dv.convert(data, dst, **options)
    row['convert'] = perf_counter() - start
    return row


def outputs(item):
    """独立加载同一个 v0.11.2 Bundle，先预热一遍，再逐个测量七种默认格式。"""
    result = dv.load_bundle(item['bundle'])
    row = {}
    for index in range(2):
        products = []
        seconds = 0.0
        for fmt in RenderFormat:
            start = perf_counter()
            artifact = dv.render_artifact(result.middle_json, fmt, assets=result.assets)
            elapsed = perf_counter() - start
            assert artifact.content
            seconds += elapsed
            row[fmt.value] = elapsed
            products.append(artifact)
        row['multi_export'] = seconds
        if index == 0:
            print('ready', flush=True)
        del products, artifact
    return row


def main():
    """只在参照解释器进程中加载 Python 库。"""
    assert dv.__version__ == '0.11.2' and Path(dv.__file__).is_relative_to(Path(sys.prefix))
    params = json.loads(Path(sys.argv[1]).read_bytes())
    mode = params['mode']
    if mode not in ('single', 'render'):
        print('ready', flush=True)
    rows = [outputs(item) if mode == 'render' else document(item, mode == 'single') for item in params['items']]
    print(json.dumps(rows))


if __name__ == '__main__':
    main()
