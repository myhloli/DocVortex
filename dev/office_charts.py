"""采集真实 OOXML 图表和组合、日期、多层分类、散点、气泡及嵌入工作簿的完整回退链。"""
from io import BytesIO
from pathlib import Path
from hashlib import sha256
import datetime as dt
import json
from zipfile import ZipFile,is_zipfile
import openpyxl
from docvortex.analyzers.native.office import ooxml_chart as old

root=Path(__file__).resolve().parents[1]/'output/native'
output=root/'office-charts'
cases={}


def put(data):
    """二进制输入与预期文本分离，重放时先校验摘要。"""
    key=sha256(data).hexdigest()
    (root/'inputs'/key).write_bytes(data)
    return key


def capture(label,xml,book):
    """同时保留有工作簿、仅有缓存和被截断工作簿三种调用。"""
    k=(put(xml),put(book))
    if k in cases:
        return
    spec=old.parse_chart_spec_from_ooxml(xml)
    cases[k]=dict(label=label,xml=k[0],book=k[1],cache=old.extract_chart_html_from_ooxml(xml,None),
                  full=old.extract_chart_html_from_ooxml(xml,book),fallback=old.html_table_from_excel_bytes(book),
                  truncated=old.extract_chart_html_from_ooxml(xml,book[:35]),
                  chart_type=spec.chart_type if spec else None)


def workbook():
    """包括跳过的空工作表、转义的工作表名、文本、浮点、日期与跨列引用。"""
    w=openpyxl.Workbook()
    s=w.create_sheet("Retail '26")
    s.append([])
    s.append(["A <>","B'","C", "D", "E"])
    for i in range(4):
        s.append([44000+i,"三 & 四" if i==2 else i*0.5,i**3,44000-i,dt.datetime(2024,10,2,11,i)])
    out=BytesIO()
    w.save(out)
    return out.getvalue()


def sample(kinds,epoch=False,distinct=False,malformed=False,levels=False):
    """生成可审核的最小图表，工作簿和缓存数值有意不同以检查优先级。"""
    def ref(tag,col,values,number=True):
        """向量包含稀疏缓存索引。"""
        kind='num' if number else 'str'
        pts=''.join(f'<pt idx="{i}"><v>{value}</v></pt>'for i,value in enumerate(values) if value is not None)
        formula=f"'Retail ''26'!${col}$3:${col}$6" if not malformed else "bad!A1:C3"
        if levels and tag=='cat':
            return f'<cat><multiLvlStrRef><multiLvlStrCache><lvl>{pts}</lvl><lvl><pt idx="1"><v>L2</v></pt></lvl></multiLvlStrCache></multiLvlStrRef></cat>'
        return f'<{tag}><{kind}Ref><f>{formula}</f><{kind}Cache>{pts}</{kind}Cache></{kind}Ref></{tag}>'
    def series(kind,n):
        """按图表种类选择分类或 X/Y、气泡尺寸引用。"""
        tx='<tx><strRef><f>\'Retail \'\'26\'!$B$2</f><strCache><pt idx="0"><v>甲 &amp; 乙</v></pt></strCache></strRef></tx>' if not n else ''
        if kind in ('bubbleChart','scatterChart'):
            separate=n and distinct
            value=ref('xVal','D' if separate else 'A',[2 if separate else 1,None,3])+ref('yVal','B' if n else 'C',[11,15])
            if kind=='bubbleChart':
                value+=ref('bubbleSize','C',[5,4,6])
        else:
            value=ref('cat','A',[0.5,59,60,61,41256.25,42000,None,'词'])+ref('val','B' if n else 'C',[3,None,5])
        return '<ser>'+tx+value+'</ser>'
    plots=''.join('<'+name+'>'+series(name,0)+series(name,1)+'</'+name+'>' for name in kinds)
    axis='dateAx'if epoch is not None else 'catAx'
    return f'<chartSpace xmlns="{old._CHART_NS}" xmlns:a="{old._DRAWING_NS}"><date1904 val="{int(bool(epoch))}"/><chart><plotArea>{plots}<{axis}><title><a:t> 日期 </a:t></title></{axis}><valAx><axPos val="b"/><title><a:t>X</a:t></title></valAx></plotArea></chart></chartSpace>'.encode()


def main():
    """从冻结的 Office 单测实际输入提取图表和嵌入工作簿，再扩展协议边界。"""
    output.mkdir(exist_ok=True)
    folder=root/'office'
    for i,case in enumerate(json.loads((folder/'index.json').read_text())):
        if case['group'] not in ('docx','pptx','xlsx'):
            continue
        data=(root/'inputs'/json.loads((folder/case['key']).read_text())['request']['input']).read_bytes()
        if not is_zipfile(BytesIO(data)):
            continue
        with ZipFile(BytesIO(data))as z:
            books=[z.read(s)for s in z.namelist()if s.endswith('.xlsx')]
            for name in z.namelist():
                if '/charts/chart' in name and name.endswith('.xml'):
                    for book in books or [data if name.startswith('xl/')else b'']:
                        capture(f'{i}/{name}',z.read(name),book)
    book=workbook()
    for kind in old._PLOT_TAGS:
        for epoch in (True,False,None):
            for distinct,malformed in [(True,False),(False,True)]:
                capture(kind,sample([kind],epoch,distinct,malformed),book)
    capture('multi',sample(['lineChart','barChart'],levels=True,malformed=True),book)
    capture('mixed',sample(['bubbleChart','barChart']),book)
    capture('absent',b'<empty/>',book)
    capture('bad',b'bad',b'bad')
    (output/'index.json').write_text(json.dumps(list(cases.values()),ensure_ascii=False))
    print(len(cases),'charts,',len(cases)*4,'renderings')


if __name__=='__main__':
    main()
