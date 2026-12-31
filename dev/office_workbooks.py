"""在原版和 Rust 模型之间重放真实 XLSX 包，覆盖稀疏合并、图表、日期、富文本和超链接。"""
from datetime import datetime,date,time,timedelta
from pathlib import Path
from io import BytesIO
from random import Random
import os
import sys
from loguru import logger
from openpyxl import Workbook
from openpyxl.cell.rich_text import CellRichText,TextBlock
from openpyxl.cell.text import InlineFont
from openpyxl.chart import BarChart,Reference
from openpyxl.utils.datetime import CALENDAR_MAC_1904
sys.path.insert(0,str(Path(__file__).resolve().parent))
import native_reference as ref


def random_sheet(sheet,rng,seed):
    """同一簇内叠加合并区，另建互不相连的远端数据，检验选择和边界裁剪。"""
    values=[True,False,' ',0,2.5,1e-5,'半角\r\n第二行\n','<i>文本 & "x"</i>','A','a','x','中','ཀ','1/2','03/04','',date(2020,2,29),time(9,22,19,335000),datetime(2021,7,1,12,1,11),timedelta(days=2,hours=2),CellRichText('A',TextBlock(InlineFont(b=True,i=True),' B'),'℃')]
    for _ in range(rng.randrange(1,43)):
        cell=sheet.cell(rng.randrange(1,17),rng.randrange(1,16),rng.choice(values))
        if rng.randrange(8)==0:
            cell.hyperlink=rng.choice(['https://example.org/?a=1&b=2','../a/文档','#here','javascript:x','ftp://example.org/','mailto:a@b.com'])
    occupied=set()
    for _ in range(rng.randrange(12)):
        i,j=rng.randint(1,16),rng.randint(1,16)
        h,w=rng.choice([1,2,3,5,9,67]),rng.choice([1,2,4,71])
        cells={(r,c) for r in range(i,i+h) for c in range(j,j+w)}
        if (h==w==1) or occupied & cells:
            continue
        occupied.update(cells)
        sheet.merge_cells(start_row=i,start_column=j,end_row=i+h-1,end_column=j+w-1)
    if seed%3==0:
        sheet.cell(1000+seed,501,'distant')
    if seed%4==0:
        chart=BarChart()
        chart.add_data(Reference(sheet,min_col=4,max_col=6,min_row=1,max_row=14),titles_from_data=True)
        chart.set_categories(Reference(sheet,min_col=2,min_row=2,max_row=14))
        sheet.add_chart(chart,'A4')


def main():
    """固定每份工作簿的随机种子，保留完整包和原生输出供任一端单独复现。"""
    assert ref.dv.__version__=='0.11.2'
    logger.remove()
    folder=ref.OUT/'office-sheets'
    folder.mkdir(exist_ok=True)
    ref.observe(ref.models.XlsxModel,'predict','xlsx')
    model=ref.models.XlsxModel()
    for seed in range(512):
        os.environ['NATIVE_FIXTURE']=f'xlsx/rich-sparse-{seed}'
        book=Workbook()
        if seed%5==0:
            book.epoch=CALENDAR_MAC_1904
        sheet=book.active
        sheet.title='表 1' if seed%8 else "Bob's"
        random_sheet(sheet,Random(seed),seed)
        if seed%7==0:
            book.create_sheet("Blank")
            book.create_sheet("Hidden").sheet_state='veryHidden'
            book.create_sheet("续").append(["a","b"])
        buf=BytesIO()
        book.save(buf)
        buf.seek(0)
        model.predict(buf)
    ref.save(folder)


if __name__=='__main__':
    main()
