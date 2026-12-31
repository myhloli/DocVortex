"""脱离磁盘文档重放 iWork 的 UTF-16 索引、画布和稀疏表格，包含拒绝与恢复语义。"""
from dataclasses import asdict
from copy import deepcopy
from pathlib import Path
from random import Random
import json
import docvortex as dv
from docvortex.analyzers.native.office.iwork.converter import _Canvas,_keynote_pages,numbers_pages,pages_document
from docvortex.errors import DocumentError

OUT=Path(__file__).resolve().parents[1]/'output/native/iwork-projection.jsonl'
STYLES={'1':dict(name='TS-paragraphstyle-Heading 2'),'2':dict(name='Title'),'3':dict(parent=1,italic=1),
        '4':dict(script=1,underline=1),'5':dict(bold=0,parent=6,script=2),'6':dict(bold=1,italic=0,strikethrough=1,parent=5),
        '7':dict(labels=[3,2,3])}
LINKS={'8':'https://example.net','9':'https://example.org','10':'javascript:invalid','11':'#memo','12':'ftp://example.net/data'}
TYPES=['shape','group','comment','chart','shape','shape','table']


def story(rng):
    """在任何 UTF-16 单元插入样式事件，包括非法半字边界与显式取消。"""
    text=''.join(rng.choices(['甲','✨','🧪','abc','β','乙 ','丙  ','丁','\u2028','\u2029','\x04','\x05','\f','\n','\r','\t','\ufffc','\x0e'],k=rng.randint(6,64)))
    storage=dict(text=text)
    for key,values in dict(paragraph=[1,2,3,0,None],depth=[0,1,2,None],list=[None,7,0],character=[3,4,5,6,None],link=[8,9,10,11,12,None],deleted=[1,None,None],notes=[10,22],attachments=[50,51,52,53,56,90]).items():
        if rng.random()<.25:continue
        events=[]
        if key=='paragraph':events.append([0,rng.choice(values)])
        for idx in range(len(text.encode('utf-16-le'))//2+1):
            if rng.random()<(.12 if key!='deleted'else .03):events.append([idx,rng.choice(values)])
        storage[key]=events
    return storage


def table(rng):
    """组合不同小数位、超长指数、苹果日期、隐藏行列和重叠合并。"""
    cells=[]
    rows,cols=rng.randint(2,12),rng.randint(3,9)
    for i in range(rng.randint(0,22)):
        r,c=rng.randrange(rows),rng.randrange(cols)
        number=f'{rng.randrange(-9999999999999999999,10**19)}e{rng.choice([-101,-23,-3,-2,-1,0,2,48,73])}'
        unit=rng.choice(['%','USD',''])
        values=rng.choice([['A&<B>\nC'],[''],[number,unit,rng.choice([0,1,2,6,15,None])],[rng.uniform(-1e10,1e10),'date'],[1e14,'date']])
        cells.append([r,c,*values])
    return dict(name=rng.choice(['','账簿','M&A']),show_name=rng.random()<.5,rows=rows,columns=cols,cells=cells,
                header_rows=rng.randrange(3),header_columns=rng.randrange(3),merges=rng.choice([[],[[0,0,2,3]],[[1,1,2,2],[2,2,1,1]]]),
                hidden_rows=rng.choice([[1],[]]),hidden_columns=rng.choice([[1],[]]),
                problem=rng.choice([None,None,None,'row 0: no version-5 cell storage']),unresolved=rng.randrange(2))


def graph(seed):
    """同一组对象按不同文档类型投影，组间保留重复引用、循环和缺失对象。"""
    rng=Random(seed)
    suffix=('numbers','pages','key')[seed%3]
    text=dict(layout=suffix=='pages'and seed%2==0,body=1,sections=[0,1],threads=[],links=LINKS,styles=STYLES,
              storages={'1':story(rng),'2':story(rng),'3':story(rng),'10':{'text':'附注'},'11':{'text':'第一章\n第二章'}},
              contents={'90':11},captions={'53':10})
    elements={str(i):dict(kind=kind,x=rng.randint(-5,14),y=rng.randint(0,160),width=45,height=12,text=rng.randint(1,3),
                          page=rng.choice([0,1,None]),children=[51,52,50,54,91])for i,kind in enumerate(TYPES,50)}
    if rng.random()>.5:text['threads']=[dict(storage=2,boxes=[54,55])]
    ids=[50,51,52,53,54,55,56,57]
    rng.shuffle(ids)
    slides=[dict(drawables=ids[i:i+4],title=ids[i],number=ids[i+1],notes=' 笔记 ')for i in (0,4)]
    sheets=[dict(name='账簿',drawables=ids[i:i+4])for i in (0,4)]
    return dict(suffix=suffix,text=text,elements=elements,tables={'56':table(rng),'57':table(rng)},slides=slides,sheets=sheets,hidden=[],
                charts={'53':dict(rows=[['<a>','B']],columns=['项目','日期'],labels=['A&B'])})


def record(index):
    """用旧版真实画布类执行；线程绑定会修改部分引用，需要在调用前复制输入。"""
    diagnostics=[]
    canvas=_Canvas(None,deepcopy(index),diagnostics)
    suffix=index['suffix']
    try:
        if suffix=='key':
            pages=_keynote_pages(canvas)
        elif suffix=='numbers':
            pages=numbers_pages(index['sheets'],canvas.emit,canvas.ordered)
        else:
            pages=pages_document(canvas.index['text'],canvas.elements,canvas.emit,diagnostics)
    except DocumentError as exc:
        return dict(code=exc.code,message=str(exc))
    return dict(pages=pages,diagnostics=[asdict(d) for d in diagnostics])


def main():
    """逐行留存图和投影，便于仅载入一份用例。"""
    assert dv.__version__=='0.11.2'
    with OUT.open('w')as f:
        for seed in range(1200):
            idx=graph(seed)
            f.write(json.dumps([idx,record(idx)],ensure_ascii=False)+'\n')
    print(OUT,1200)


if __name__=='__main__':
    main()
