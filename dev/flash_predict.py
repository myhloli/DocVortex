"""从公开模型调用记录修复器收到的候选、宿主返回及同一模型在下一次调用前后的状态。"""
from pathlib import Path
from hashlib import sha256
import sys
sys.path.insert(0,str(Path(__file__).resolve().parent))
from flash_pipe import P,ORACLE,ROOT,PDFDocument,docvortex,portable,encode,logger
tests=ORACLE/'source/tests'
sys.path.extend([str(tests),str(tests/'unittest')])
from test_pdf_unicode_error_line_repair import SAMPLE,_sample_transcript,TaggedPdfBuilder
from docvortex.analyzers.native import PdfModel
from docvortex.analyzers.pdf import assess_layout_page
from docvortex.errors import InvalidRequestError
from pypdf import PdfReader
from pypdf.generic import NameObject

OUT=P/'predict'


def tagged():
    """复用真实文件里没有 Unicode 映射的字形，构造有标签文字与残余文字同时存在的页面。"""
    owner=TaggedPdfBuilder(pages=2)
    first=owner.node('P',[owner.text('Owned text')])
    last=owner.node('P',[owner.text('Fully claimed text',page=1)],page=1)
    font=PdfReader(SAMPLE).pages[1]['/Resources']['/Font']['/C2_0']
    owner.pages[0]['/Resources']['/Font'][NameObject('/Bad')]=font.clone(owner.writer)
    owner.commands[0].extend(b'BT /F1 12 Tf 20 210 Td (Residual ) Tj /Bad 12 Tf <0138> Tj ET\n')
    return owner.finish([first,last])


def answer(op,batch):
    """按源用例给出全量、部分、空白和无效返回，不在宿主修复器中修改输入。"""
    if op=='partial':
        if batch[0].page_index==1:
            target=next(c for c in batch if c.text=='S ĸ Ø, D ĸ Ø')
            return {target.candidate_id:'  S←∅, D←∅  ',batch[0].candidate_id:' \t',batch[1].candidate_id:0}
        return {0:None,2:[],3:{}}[batch[0].page_index]
    if op=='math':
        return {c.candidate_id:c.text.replace('Mc(i)','M̂(i)') for c in batch if c.text.startswith('subsequence (')}
    if op=='residual':
        assert len(batch)==1 and batch[0].text=='Residual ĸ'
        return {batch[0].candidate_id:'Residual fixed'}
    if op=='clean': raise AssertionError('unexpected repair')
    return {c.candidate_id:_sample_transcript(c.text)for c in batch}


def predict(model,doc,op,layout,mode):
    """同一预测器持续复用，比较模型状态、页级独立评分、错误字段和批次的实际顺序。"""
    batches=[]
    replies=[]
    def repair(batch):
        """保存真实候选。Rust 类型只允许返回有效的字符串映射。"""
        batches.append(portable(batch))
        value=answer(op,batch)
        replies.append({str(k):s for k,s in value.items()if isinstance(s,str)}if isinstance(value,dict)else {})
        return value
    result={}
    try:
        pages=model.predict(doc,pdf_structure=mode,collect_layout_diagnostics=layout,
                            unicode_error_line_repairer=repair if op!='none'else None)
        result.update(pages=pages,standalone=[assess_layout_page(p)for p in pages])
    except InvalidRequestError as exc:
        assert mode=='invalid'
        result.update(error=dict(code=exc.code,param=exc.param,message=exc.message))
    if op in ('all','partial'): assert list(map(len,batches))==[4,9,3,5]
    if op=='residual':assert len(batches)==1 and model.extensions and len(pages)==2
    result.update(batches=batches,extensions=model.extensions,diagnostics=model.diagnostics,
                  confidence=model.layout_page_confidences,assessments=model.layout_page_assessments)
    return dict(op=op,mode=mode,layout=layout,replies=replies,expected=portable(result))


def main():
    """每份 PDF 一次打开，按给定顺序在同一模型上交叉测试各分支。"""
    assert docvortex.__version__=='0.11.2' and Path(docvortex.__file__).is_relative_to(Path(sys.prefix))
    logger.remove()
    OUT.mkdir(exist_ok=True)
    clean=TaggedPdfBuilder()
    inputs=[
        ('sample',SAMPLE.read_bytes(),[('none',False,'auto'),('all',True,'auto'),('none',False,'invalid'),
                                      ('partial',False,'off'),('all',False,'auto')]),
        ('clean',clean.finish([clean.node('P',[clean.text('Clean text')])]),[('clean',True,'auto'),
                    ('none',False,'invalid'),('clean',False,'off')]),
        ('mixed',tagged(),[('residual',True,'auto'),('none',False,'off'),('residual',False,'auto')]),
        ('math',SAMPLE.with_name('mixed_elements_pages_39_40.pdf').read_bytes(),[('math',False,'auto'),('math',True,'off')])
    ]
    model=PdfModel()
    records=[]
    for name,data,actions in inputs:
        path=OUT/(name+'.pdf')
        path.write_bytes(data)
        with PDFDocument(data)as doc:
            cases=[predict(model,doc,*a)for a in actions]
        records.append(dict(path=str(path.relative_to(ROOT)),sha=sha256(data).hexdigest(),cases=cases))
        print(name,[(v['op'],list(map(len,v['expected']['batches'])))for v in cases])
    (OUT/'index.json').write_bytes(encode(records))


if __name__=='__main__':main()
