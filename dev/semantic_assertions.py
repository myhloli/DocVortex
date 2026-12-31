"""将原版注释锚点、列表、链接、公式、物理行测试中的渲染与工具调用交给 Rust 重算。"""
from collections import Counter
from functools import wraps
from hashlib import sha256
from io import BytesIO
from base64 import b64decode
from PIL import Image
from inspect import signature
from pathlib import Path
import json, os, subprocess, sys, tempfile
import pytest
from loguru import logger
from lxml import etree
from pypdf import PdfReader
from docvortex.schema import parse_inline_spans
sys.path.insert(0,str(Path(__file__).resolve().parent))
from verify_upstream import identity,results,ROOT,BASE
import check_docx,check_epub

OUT=ROOT/'output/semantic-assertions'
BINARY=ROOT/'target/release/examples/check_semantics'
ROWS=[]
SUITES=['test_text_list_continuation','test_geometry_api','unittest/test_text_utils',
        'unittest/test_docx_math','unittest/test_svg_raster','unittest/test_visual_annotation_anchor',
        'unittest/test_flash_shared_helpers','unittest/test_text_boundary_rules']


def digest(data):
    """计算每个输入和返回值的完整指纹。"""
    return sha256(data).hexdigest()


def packed(value):
    """结构化数据只接受可逆的 JSON 类型。"""
    return json.dumps(value,ensure_ascii=False,allow_nan=False).encode()


def call(request):
    """独立启动只接收输入的 Rust 进程，原件、参考输出与 Rust 结果分开存放。"""
    raw=packed(request)
    key=digest(raw)
    folder=OUT/'artifacts'/key
    folder.mkdir(parents=True,exist_ok=True)
    (folder/'input.json').write_bytes(raw)
    with tempfile.TemporaryDirectory(dir=folder) as work:
        data=subprocess.check_output([BINARY],cwd=work,input=raw,env=dict(
            PATH='/nonexistent',DOCVORTEX_RUNTIME_DIR=str(ROOT/'output/runtime')))
    suffix=request.get('format','json')
    (folder/('rust.'+suffix)).write_bytes(data)
    row=dict(op=request.get('format',request['op']),key=key,rust=digest(data),
             suite=os.environ['PYTEST_CURRENT_TEST'].rsplit(' (',1)[0])
    ROWS.append(row)
    return data,folder,row


def pages(data):
    """逐页比较可访问正文和注释个数。精确页目标与同一页内不同落点使用上游原断言。"""
    reader=PdfReader(BytesIO(data),strict=True)
    return [(''.join(p.extract_text().split()),len(p.get('/Annots')or[])) for p in reader.pages]


def render(fn,fixed=None):
    """只转递测试实际提供的选项，未传入的使用原版和 Rust 各自的默认值。"""
    @wraps(fn)
    def bridge(middle,*args,**options):
        """原断言读取 Rust 原始字节。文本和结构化结果另与原版完整比较。"""
        expected=fn(middle,*args,**options)
        if fixed:
            assert not args and options.keys()<={'mode','layout','modified_at'}
            fmt=fixed
            layout=options.get('layout','auto')
        else:
            [target]=args
            assert options.keys()<={'options'}
            fmt=target.value
            layout=getattr(options.get('options'),'layout','auto')
        modified=options.get('modified_at')
        item=dict(op='render',middle=middle.to_dict(),full=middle.to_dict(skip_defaults=False),format=fmt,layout=layout,
                  mode=options.get('mode','default'),modified=modified.isoformat() if modified else None)
        # 构造时禁止携带显式空的嵌套续行字段。单个测试会在合法构造后再插入空块。
        if 'test_empty_body_does_not_claim_the_visual_annotation_target' in os.environ['PYTEST_CURRENT_TEST']:
            item['insert_first']=item['middle']['pages'][0]['blocks'].pop(0)
            assert item['insert_first']['index']==2 and item['insert_first']['content'][0]['content']==' '
        data,path,row=call(item)
        if isinstance(expected,bytes):
            result=data
            reference=path/('reference.'+fmt)
            reference.write_bytes(expected)
            row['reference']=digest(expected)
            if fmt=='pdf':
                a,b=pages(expected),pages(data)
                assert a==b,(a,b)
                row.update(pages=len(a),links=sum(n for _,n in a))
            else:
                assert fmt in ('docx','epub')
                pkg=(check_docx if fmt=='docx'else check_epub).check(
                    (row['key'],reference,path/('rust.'+fmt),dict(params=dict(modified_at=item['modified']))))
                assert not pkg.get('differences') and not pkg.get('error'),pkg
        else:
            result=json.loads(data)if fmt=='structured_content'else data.decode()
            assert result==expected
            row['reference']=digest(packed(expected)if isinstance(expected,dict)else expected.encode())
        return result
    return bridge


def units(text):
    """逐个保留 UTF-16 码元，包括孤立代理项。"""
    b=text.encode('utf-16-le','surrogatepass')
    return [int.from_bytes(b[i:i+2],'little') for i in range(0,len(b),2)]


def spans(groups):
    """按行保留每个带样式的文字叶子和链接子项。"""
    return [[v.to_dict(skip_defaults=False)for v in group]for group in groups]


def helper(fn,name):
    """原测试仍检查链接、公式字符、行拼接结果和原始输入未被改变。"""
    @wraps(fn)
    def bridge(value,**options):
        """对类型安全的转换做双向比较，孤立代理项由实际 Rust 清洗函数处理。"""
        if name=='lines':
            arg=list(map(units,value))
        elif name=='spans':
            arg=spans(value)
        elif name=='tag':arg=value
        elif name=='boundary':arg=[value, options['next_content']]
        elif name=='svg-payload':arg=list(value)
        elif name=='mathml':
            arg=etree.tostring(value,encoding='unicode',with_tail=False)
        else:
            assert name=='hyperlink' and options==dict(allowed_schemes={'http','https','mailto','tel','ftp'},
                                                       allow_relative=True,allow_fragment=True)
            arg=value
        data,_,row=call(dict(op=name,input=arg))
        result=json.loads(data)
        expected=fn(value,**options)
        if name=='spans':
            expected=spans([expected])[0]
        if name in ('tag','boundary'):result=tuple(result)
        row['reference']=digest(packed(expected))
        assert result==expected,(result,expected)
        return parse_inline_spans(result)if name=='spans'else result
    return bridge


def raw_result(name, args):
    """保留输入和输出，两端的 XML 和栅格均交给原用例自行断言。"""
    data,folder,row=call(dict(op=name,input=args))
    return json.loads(data),folder,row


def geometry(fn, name):
    """传递显式坐标空间，未知空间必须由 Rust 自行识别和拒绝。"""
    @wraps(fn)
    def bridge(*args,**options):
        """还原 Python 的元组类型，禁止对边界值另行取整。"""
        bound=signature(fn).bind(*args,**options)
        bound.apply_defaults()
        value,_,row=raw_result(name,list(bound.arguments.values()))
        try:
            expected=fn(*args,**options)
        except ValueError as exc:
            assert value==dict(error=str(exc))
            row['reference']=digest(packed(value))
            raise ValueError(value['error']) from None
        result=tuple(value) if value is not None else None
        assert result==expected
        row['reference']=digest(packed(expected))
        return result
    return bridge


def omml(fn, error_type):
    """逐个比较公式成功或失败，并将 Rust 生成的 OMML 交给原版结构断言。"""
    @wraps(fn)
    def bridge(latex,*,display):
        """不替换矩阵、定界符、上下标等任何公式内部节点。"""
        result,folder,row=raw_result('omml',[latex,display])
        try:
            reference=fn(latex,display=display)
        except error_type as exc:
            assert result.get('Err')
            row['reference']=digest(str(exc).encode())
            raise error_type(f'LaTeX 公式无法转换为 OMML: {latex!r}') from ValueError(result['Err'])
        ref=etree.tostring(reference)
        row['reference']=digest(ref)
        (folder/'reference.xml').write_bytes(ref)
        xml=result['Ok'].encode()
        (folder/'rust.xml').write_bytes(xml)
        root=etree.fromstring(xml)
        assert reference.tag==root.tag
        return root
    return bridge


def svg(fn):
    """保留图像实际编码供上游解码，额外比较透明度和每个像素。"""
    @wraps(fn)
    def bridge(payload,*,size_hint=None):
        """不从原版拷贝任何降级结果。"""
        value,_,row=raw_result('svg',[list(payload),size_hint])
        expected=fn(payload,size_hint=size_hint)
        row['reference']=digest(packed(expected))
        if expected is None:assert value is None
        else:
            with Image.open(BytesIO(b64decode(value.split(',')[1]))) as a, Image.open(BytesIO(b64decode(expected.split(',')[1]))) as b:
                assert a.mode==b.mode and a.size==b.size and a.tobytes()==b.tobytes()
        return value
    return bridge


def pytest_collection_modifyitems(items):
    """仅在指定模块的局部命名空间替换调用，保留全部原测试和解析器。"""
    for mod in {t.module for t in items}:
        name=mod.__name__.split('.')[-1]
        if name=='test_visual_annotation_anchor':
            for fmt in 'markdown html latex docx epub pdf structured_content'.split():
                attr='render_'+fmt
                setattr(mod,attr,render(getattr(mod,attr),fmt))
        elif name=='test_text_list_continuation':
            mod.render=render(mod.render)
        elif name=='test_geometry_api':
            mod.convert_bbox=geometry(mod.convert_bbox,'convert')
            mod.rotate_bbox=geometry(mod.rotate_bbox,'rotate')
        elif name=='test_docx_math':
            mod.latex_to_omml=omml(mod.latex_to_omml,mod.DocxFormulaError)
            mod.split_formula_tag=helper(mod.split_formula_tag,'tag')
        elif name=='test_text_utils':
            mod.resolve_text_line_boundary=helper(mod.resolve_text_line_boundary,'boundary')
            mod.merge_text_line_contents=helper(mod.merge_text_line_contents,'lines')
        elif name=='test_svg_raster':
            mod.serialize_svg_image=svg(mod.serialize_svg_image)
            mod.looks_like_svg_payload=helper(mod.looks_like_svg_payload,'svg-payload')
        elif name=='test_text_boundary_rules':
            mod.merge_text_line_contents=helper(mod.merge_text_line_contents,'lines')
            mod.join_inline_spans=helper(mod.join_inline_spans,'spans')
        elif name=='test_flash_shared_helpers':
            mod.mathml_to_latex=helper(mod.mathml_to_latex,'mathml')
            mod.sanitize_hyperlink_target=helper(mod.sanitize_hyperlink_target,'hyperlink')
        else:raise AssertionError(name)


def main(suites=SUITES,plugin=None):
    """在隔离进程重放真实断言。失败也保留完整的归档，但只用全量通过的批次作为最终证据。"""
    identity()
    logger.remove()
    OUT.mkdir(exist_ok=True)
    run=Path(tempfile.mkdtemp(dir=OUT))
    os.chdir(BASE)
    code=pytest.main(['-q','--tb=short','-p','no:cacheprovider','--junitxml',str(run/'results.xml'),
                      '--basetemp',str(run/'tmp'),*(f'tests/{s}.py'for s in suites),*sys.argv[1:]],
                     plugins=[plugin or sys.modules[__name__]])
    report=results(run/'results.xml')
    report.update(code=code,program=digest(BINARY.read_bytes()),calls=Counter(r['op']for r in ROWS),
                  tests=len({r['suite']for r in ROWS}),unique=len({r['key']for r in ROWS}))
    (run/'report.json').write_text(json.dumps(report,ensure_ascii=False,indent=1))
    (run/'index.json').write_text(json.dumps(ROWS,ensure_ascii=False,indent=1))
    print(run,report['totals'],report['tests'],report['unique'],report['calls'])
    identity()
    if code:raise SystemExit(code)
    if not sys.argv[1:]:
        assert ROWS
        for name in ('index.json','report.json'):(OUT/name).write_bytes((run/name).read_bytes())


if __name__=='__main__':
    main()
