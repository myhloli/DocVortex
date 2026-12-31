"""冻结原件的版面证据、结构归属和 PdfModel 实际输出。采样点只观察，不修改预测结果。"""
from pathlib import Path
from hashlib import sha256
import sys,os,traceback,zlib
sys.path.insert(0,str(Path(__file__).resolve().parent))
from flash_pipe import P,ROOT,read,encode,save,PDFDocument,docvortex,portable,logger,inputs
from docvortex.analyzers.native.models import PdfModel
from docvortex.analyzers.native.pdf.layout_diagnostics import LayoutDiagnosticPage
OUT=P/'models'


def documents():
    """原生文档强制关闭结构推断，有树的文档分别覆盖完整读取和真实页索引切片。"""
    for row in inputs():
        if row['group']=='native':yield row
    for group in ['marked','tagged']:
        for j,row in enumerate(read(P/group/'index.json')):
            yield dict(key=f'{group}-{j}',path=row['path'],sha=row['key'].split('-')[0],layout=group=='tagged',group=group,ids=row.get('ids'))


def capture(row):
    """记录实际的结构优先或原生路径，将页级诊断之前的成员身份与最终公共模型分开保存。"""
    data=(ROOT/row['path']).read_bytes()
    assert sha256(data).hexdigest()==row['sha']
    folder=OUT/row['key']
    folder.mkdir(exist_ok=True)
    digest={}
    evidence=[]
    original=LayoutDiagnosticPage.diagnose
    major=LayoutDiagnosticPage.major_missing_visual
    reasons=[]
    def diagnose(page,blocks,page_index):
        """保留跨页抑制后的完整证据、字形归属和实际诊断内容。"""
        result=original(page,blocks,page_index)
        assert page_index==len(evidence)
        evidence.append(dict(layout=portable(page),input=portable(blocks),diagnostics=portable(result)))
        return result
    def missing(page,blocks):
        """观察原版判定，不通过二次调用重新构造结果。"""
        reason=major(page,blocks)
        reasons.append(reason)
        return reason
    LayoutDiagnosticPage.diagnose=diagnose
    LayoutDiagnosticPage.major_missing_visual=missing
    try:
        with PDFDocument(data)as doc:
            doc._structure_page_indices=row['ids']
            m=PdfModel()
            pages=m.predict(doc,pdf_structure='off'if row['group']=='native'else 'auto',collect_layout_diagnostics=row['layout'])
    finally:
        LayoutDiagnosticPage.diagnose=original
        LayoutDiagnosticPage.major_missing_visual=major
    if row['layout']:assert len(evidence)==len(pages)==len(reasons),(len(evidence),len(pages),len(reasons))
    if evidence:
        for k in ['layout','input','diagnostics']:
            digest[k]=save(folder,k,[v[k]for v in evidence])
        digest['major']=save(folder,'major',reasons)
    for k,v in dict(model=pages,extension=m.extensions,assessments=m.layout_page_assessments,
                    confidence=m.layout_page_confidences,errors=m.diagnostics).items():
        digest[k]=save(folder,k,portable(v))
    return dict(row,pages=len(pages),blocks=sum(map(len,pages)),records=digest)


def main():
    """支持按输入指纹恢复，恢复前验证每一个已完成的文件摘要。"""
    assert docvortex.__version__=='0.11.2' and Path(docvortex.__file__).is_relative_to(Path(sys.prefix))
    logger.remove()
    OUT.mkdir(exist_ok=True)
    index=[];failed=[]
    for i,row in enumerate(documents()):
        key=row['key']
        done=OUT/key/'manifest.json'
        if '--resume'in sys.argv and done.exists() and (item:=read(done))['sha']==row['sha']:
            for k,digest in item['records'].items():
                assert sha256(zlib.decompress((done.parent/(k+'.json.zlib')).read_bytes())).hexdigest()==digest
        else:
            print(i,key,flush=True)
            try:item=capture(row)
            except Exception:
                traceback.print_exc();failed.append(key)
                if len(failed)>3:raise
                continue
            tmp=done.with_suffix('.tmp');tmp.write_bytes(encode(item));tmp.replace(done)
        index.append(item)
        if i%20==0:(OUT/'partial.json').write_bytes(encode(index))
    print('docs',len(index),'pages',sum(v['pages']for v in index),'blocks',sum(v['blocks']for v in index),'failed',failed,flush=True)
    assert not failed
    (OUT/'complete.tmp').write_bytes(encode(index));(OUT/'complete.tmp').replace(OUT/'index.json')


if __name__=='__main__':main()
