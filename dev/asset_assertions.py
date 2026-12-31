"""在公开接口实测素材物化、单文件 HTML、回调次序、后处理及失败时的输入保护。"""
from dataclasses import asdict
from functools import wraps
from pathlib import Path
import sys

from docvortex.result import AnalysisResult
from docvortex.schema import MiddleJson
from docvortex.assets import AssetStore

sys.path.insert(0, str(Path(__file__).resolve().parent))
import semantic_assertions as bridge

SUITES = ['test_public_image_api','test_export_html_images','test_export_image_names','test_postprocess_owned_materialization']


def files(assets):
    """校验迭代顺序和完整字节，不重命名或按字母排序。"""
    return [[p,b.hex()] for p,b in (assets or {}).items()]


def compare(op, request, original, output, calls=None):
    """先执行原测试调用，再从 Rust 独立结果比较参数、宿主调用、返回值和完整错误文本。"""
    try:
        expected = original()
    except ValueError as exc:
        response = dict(Err=str(exc))
        expected = None
    else:
        response = dict(Ok=output(expected))
    value, folder, row = bridge.raw_result(op,request)
    reference = dict(calls=calls or [],result=response)
    raw = bridge.packed(reference)
    row['reference'] = bridge.digest(raw)
    (folder/'reference.json').write_bytes(raw)
    if value != reference:
        raise AssertionError((op,folder,str(value)[:230],str(reference)[:230]))
    if 'Err' in response:
        raise ValueError(value['result']['Err'])
    return expected,value['result']['Ok']


def embed(fn):
    """内嵌图片要求 HTML 文本、路径拒绝和 MIME 选择与原接口一致。"""
    @wraps(fn)
    def traced(html, assets):
        """原版断言继续检查 Rust 写出的字节。"""
        request = dict(html=html,assets=files(assets))
        return compare('embed',request,lambda:fn(html,assets),lambda x:x)[1]
    return traced


def materialize(fn):
    """仅将宿主回调返回的内容交给另一端，不预先提供调用目标和次序。"""
    @wraps(fn)
    def traced(middle, assets=None, *, image_resolver=None, asset_resolver=None):
        """回调由原用例提供，检查 Rust 主动请求的块类型、原始页号和载荷路径。"""
        responses, calls = [],[]
        def image(block,page):
            """记录原始图片回调，保留显式空返回。"""
            calls.append(['image',str(block.type),page])
            result = image_resolver(block,page)
            responses.append(None if result is None else [result[0].hex(),result[1]])
            return result

        def load(path):
            """输出期望的回调路径不发送给 Rust。"""
            calls.append(['asset',path])
            data = asset_resolver(path)
            responses.append(data.hex())
            return data

        q = dict(middle=middle.to_dict(),assets=files(assets),image=image_resolver is not None,
                 asset=asset_resolver is not None,responses=responses)
        _, result = compare('materialize',q,lambda:fn(middle,assets,image_resolver=image if image_resolver else None,
                              asset_resolver=load if asset_resolver else None),
                            lambda x:dict(middle=x[0].to_dict(skip_defaults=False),wire=x[0].to_dict(),assets=files(x[1])),calls)
        # 全量视图保留嵌套块的默认值用于校验，反序列化则按公开接口使用精简视图。
        return MiddleJson.model_validate(result['wire']),AssetStore({k:bytes.fromhex(v) for k,v in result['assets']})
    return traced


def validate(fn):
    """将缺失素材与完整交付的验证一并交给两套实现。"""
    @wraps(fn)
    def traced(middle,assets):
        """拒绝原因和首个出错位置应一致。"""
        q = dict(middle=middle.to_dict(),assets=files(assets))
        return compare('validate',q,lambda:fn(middle,assets),lambda x:x)[1]
    return traced


def postprocess(fn):
    """检查模型与分析结果两类入口，保留 Python 独有的可变对象身份断言。"""
    @wraps(fn)
    def traced(source, *, assets=None, keep_model_json=False):
        """Rust 进程另行校验共享字节和修改返回对象后输入不变。"""
        analysis = isinstance(source,AnalysisResult)
        assert not analysis or assets is None
        q = dict(analysis=analysis,assets=files(source.assets if analysis else assets),keep=keep_model_json,
                 diagnostics=[asdict(x) for x in source.diagnostics] if analysis else [],
                 model=(source.model_json if analysis else source).to_dict())
        return compare('own',q,lambda:fn(source,assets=assets,keep_model_json=keep_model_json),
            lambda x:dict(middle=x.middle_json.to_dict(skip_defaults=False),assets=files(x.assets),
                          model=x.model_json.to_dict(skip_defaults=False) if x.model_json else None,
                          diagnostics=[asdict(d) for d in x.diagnostics]))[0]
    return traced


def reject(fn,op):
    """渲染与打包失败必须发生在文件写入前，Rust 单独使用空白目录。"""
    @wraps(fn)
    def traced(source,*args,**kwargs):
        """只重放原测试给出的损坏素材失败路径，拒绝误接其他调用。"""
        if op == 'reject-render':
            assert args == ('html',) and set(kwargs)=={'assets'}
            middle, assets = source,kwargs['assets']
        else:
            middle, assets = source.middle_json,source.assets
            assert not kwargs and len(args)==1 and not source.diagnostics and source.model_json is None
        q = dict(middle=middle.to_dict(),assets=files(assets))
        compare(op,q,lambda:fn(source,*args,**kwargs),lambda x:None)
        raise AssertionError('损坏图片被意外接受')
    return traced


def public_images(module):
    """把图像协议、载荷签名和遍历输入交给 Rust，用原有断言检查独立返回的结果。"""
    signature = module.validate_image_payload
    uri = module.parse_image_data_uri_strict
    payloads = module.iter_image_payloads

    @wraps(signature)
    def validate_payload(data, extension):
        """保留原始扩展名中的大小写和前导点，完整比较失败原因。"""
        q = dict(assets=[], data=data.hex(), extension=extension)
        return compare("signature", q, lambda: signature(data, extension), lambda x: x)[1]

    @wraps(uri)
    def parse_uri(value):
        """严格比较解析后的扩展名和原始字节，不经过图片重编码。"""
        q = dict(assets=[], uri=value)
        data, extension = compare("uri", q, lambda: uri(value), lambda x: [x[0].hex(), x[1]])[1]
        return bytes.fromhex(data), extension

    @wraps(payloads)
    def walk(block):
        """校验完整载荷及次序，按 Rust 返回值重建原测试需要的数据类型。"""
        q = dict(assets=[], block=block.model_dump(mode="json"))
        original, actual = compare("payloads", q, lambda: list(payloads(block)),
                                   lambda nodes: [node.model_dump(mode="json") for node in nodes])
        return (type(node).model_validate(value) for node, value in zip(original, actual, strict=True))

    module.validate_image_payload = validate_payload
    module.parse_image_data_uri_strict = parse_uri
    module.iter_image_payloads = walk


def pytest_collection_modifyitems(items):
    """只替换原用例持有的入口；后处理本身和内部物化过程保持不变。"""
    for mod in {x.module for x in items}:
        name=mod.__name__.split('.')[-1]
        if name=='test_public_image_api':
            public_images(mod)
        elif name=='test_export_html_images':
            mod.embed_html_images=embed(mod.embed_html_images)
        else:
            mod.materialize_middle=materialize(mod.materialize_middle)
            mod.validate_materialized_assets=validate(mod.validate_materialized_assets)
            if name=='test_postprocess_owned_materialization':
                mod.api.postprocess=postprocess(mod.api.postprocess)
                mod.api.render=reject(mod.api.render,'reject-render')
                mod.DocumentResult.save_bundle=reject(mod.DocumentResult.save_bundle,'reject-bundle')


if __name__=='__main__':
    bridge.OUT=bridge.ROOT/'output/asset-assertions'
    bridge.main(SUITES,sys.modules[__name__])
