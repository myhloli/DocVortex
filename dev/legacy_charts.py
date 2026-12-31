"""使用原版 Excel、MSGraph 与实际存储流验证旧图表和损坏流回退。"""
import json,sys,io,hashlib
from pathlib import Path
import olefile
from loguru import logger
from docvortex.analyzers.native.office.xls.embedded_chart import extract_embedded_chart_html as render
sys.path.insert(0,str(Path('output/oracle/source/tests/unittest').absolute()))
import test_flash_legacy_chart_data as graph


def cases():
    """导入固定测试的二进制构造器，并取出归档中的各个旧 Excel 工作簿流。"""
    yield graph._excel_chart_workbook()
    yield graph._graph_chart_workbook()
    yield graph._graph_chart_workbook(exclude_last_row=True)
    yield graph._excel_chart_workbook().replace(graph._chart_brai(2,1),graph.biff_record(0x1051,b'\0'*8))
    for row in json.loads((base/'office/index.json').read_text()):
        if row['group'] not in ('doc','ppt','xls','wps'):
            continue
        key=json.loads((base/'office'/row['key']).read_text())['request']['input']
        data=(base/'inputs'/key).read_bytes()
        if not olefile.isOleFile(io.BytesIO(data)):
            continue
        with olefile.OleFileIO(io.BytesIO(data)) as ole:
            for path in ole.listdir():
                if path[-1].lower() in ('workbook','book'):
                    yield ole.openstream(path).read()


def main():
    """同一流只测一次，保留完整流和两个截断边界的结果。"""
    logger.remove()
    values={}
    for data in cases():
        for buf in (data,data[:13],data[:len(data)//2]):
            k=hashlib.sha256(buf).hexdigest()
            if k in values:
                continue
            (base/'inputs'/k).write_bytes(buf)
            try:
                values[k]=dict(html=render(buf))
            except Exception as error:
                values[k]=dict(error=type(error).__name__,message=str(error))
    (base/'legacy-charts.json').write_text(json.dumps(values,ensure_ascii=False))
    print(len(values),sum(bool(v.get('html'))for v in values.values()))


if __name__=='__main__':
    base=Path('output/native')
    main()
