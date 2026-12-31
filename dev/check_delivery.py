"""发行包完整运行测试。不依赖源树中的任何可执行文件。工作进程沙箱与主程序使用相同白名单。"""
from dataclasses import asdict
from pathlib import Path
import json
import sys
import tempfile
import shutil
import docvortex as dv
from loguru import logger

sys.path.insert(0,str(Path(__file__).resolve().parent))
import check_docx,check_epub,cli_arguments
from offline import DIST,ROOT,NAME,unpack,run,validate_guards
from package import digest,VERSION
from binary_checks import OUTPUT,image_key,digest as sha
from check_chain import TYPES,load,confirmation

BASE=ROOT/'output/oracle'
INPUTS=load(BASE/'inputs.json')


def bundle_check(path,key):
    """从两端结果包回读协议。摘要引用按先前核实的媒体对逐个约束。"""
    new=dv.load_bundle(path/'parse'/key/'bundle')
    # HTML 锚点取决于绝对来源 URI。两端必须使用同一条实际路径和同一原件。
    reference=path/'path-reference'/key
    dv.parse(path/INPUTS[key]['path'],keep_model_json=True).save_bundle(reference)
    old=dv.load_bundle(reference)
    expected=dict(model=old.model_json.to_dict(skip_defaults=False),middle=old.middle_json.to_dict(skip_defaults=False),
                  assets={k:sha(v)for k,v in old.assets.items()},diagnostics=[asdict(d)for d in old.diagnostics])
    group='ofd-real' if key.endswith('-ofd') else 'office-parts'
    confirmation(new,path,key,expected,group)
    return new,dv.load_bundle(BASE/'reference'/key/'bundle')


def check_artifact(path,doc,fmt,key,mode):
    """正文、素材和文件清单逐一回读。PDF 复用逐页裁决的整文件指纹，DOCX、EPUB 必须再次开包。"""
    files={p.relative_to(path.parent).as_posix():p for p in path.parent.rglob('*') if p.is_file()}
    data=files.pop(path.name).read_bytes()
    assets=doc.assets
    if mode=='convert':
        # 直接转换使用分析阶段的素材集合；结果包另含模型内嵌媒体的外置副本。
        keys=load(BASE/'reference'/key/'record.json')['assets']
        assets={k:doc.assets[k] for k in keys}
    entry=dict(sha256=sha(data),bytes=len(data),assets=len(files))
    if fmt=='pdf':
        assert not files
        assert data==(OUTPUT/'rust'/key/'default.pdf').read_bytes(),(key,mode,entry)
        entry['check']='pdf_pages'
    else:
        expected=dv.render_artifact(doc.middle_json,fmt,assets=assets)
        assert set(files)==set(expected.assets),(mode,key,fmt,len(files),len(expected.assets))
        for k,f in files.items():
            actual=f.read_bytes()
            known=expected.assets[k]
            assert actual==known or (fmt=='latex' and k.endswith('.png') and image_key(actual)==image_key(known)),(mode,key,fmt,k)
        if fmt in ('docx','epub'):
            ref=path.parent/('reference.'+fmt)
            ref.write_bytes(expected.content)
            report=(check_docx if fmt=='docx' else check_epub).check((key,ref,path,{}))
            assert not report['differences'] and not report.get('error'),(key,mode,fmt,report)
            entry['check']='package_and_readback'
        else:
            assert data==expected.content,(mode,key,fmt,len(data),len(expected.content))
            entry['check']='full_content'
    return entry


def exercise(path,call,key):
    """模拟用户的常规转换和两代结果包复用，删除测试输入副本后才运行导出。"""
    item=INPUTS[key]
    source=path/item['path']
    shutil.copy2(BASE/'inputs'/item['path'],source)
    assert digest(source)==item['sha256']
    bundle=path/'parse'/key/'bundle'
    assert call('bundle',source,'-o',bundle)==str(bundle/'manifest.json')
    new,old=bundle_check(path,key)
    output=path/'artifacts'/key
    chosen=TYPES if item['group']=='matrix' else {'markdown':'md'}
    results={}
    for mode,command,origin,doc in [('convert','convert',source,new),('bundle','export',bundle/'manifest.json',new),
                                   ('baseline','export',path/'v0.11.2'/key,old)]:
        if mode=='bundle':
            source.unlink()
        if mode=='baseline':
            shutil.copytree(BASE/'reference'/key/'bundle',origin)
        for fmt,suffix in chosen.items():
            target=output/mode/fmt/('报告.'+suffix)
            assert call(command,origin,'--format',fmt,'-o',target)==str(target)
            results[mode+'.'+fmt]=check_artifact(target,doc,fmt,key,mode)
    return results


def check_layout(path,layout):
    """M3 的重排验证额外指定了标题。核对全部页面对象和默认标题，再由 PDFium 独立回读像素。"""
    from pypdf import PdfReader
    import pypdfium2 as pdfium
    source=OUTPUT/'rust/matrix-pdf'/(layout+'.pdf')
    if layout=='original':
        assert path.read_bytes()==source.read_bytes()
        return
    assert path.read_bytes().rsplit(b'/Title',1)[0]==source.read_bytes().rsplit(b'/Title',1)[0]
    reference=PdfReader(source,strict=True)
    actual=PdfReader(path,strict=True)
    assert reference.metadata.title=='A & B_中文 100%'
    assert dict(actual.metadata)=={**reference.metadata,'/Title':'DocVortex Document'}
    with pdfium.PdfDocument(source) as a,pdfium.PdfDocument(path) as b:
        assert len(a)==len(b)==3
        for i in range(len(a)):
            assert a[i].render().to_pil().tobytes()==b[i].render().to_pil().tobytes()


def pdf_diagnostics(path,cli,worker):
    """以相同结果包分别检查 DEBUG 的每次报告、结构化去重、INFO 静默和输出不变。"""
    records={}
    for key in ('matrix-pdf','matrix-docx','pdf-002','duplicate-link'):
        source=path/('日志 '+key)
        if key=='duplicate-link':
            from docvortex.schema import MiddleJson

            value=load(BASE/'reference/matrix-html/bundle/middle.json')
            link=dict(type='hyperlink',url='#missing',content=[dict(type='text',content='section')])
            value['pages'][0]['blocks'][1]['content']=[link,dict(type='text',content=' and '),link]
            dv.DocumentResult(MiddleJson.from_dict(value)).save_bundle(source)
        else:
            shutil.copytree(BASE/'reference'/key/'bundle',source)
        doc=dv.load_bundle(source)
        messages=[]
        sink=logger.add(lambda m:messages.append(m.record['message']),level='DEBUG')
        try:
            artifact=dv.render_artifact(doc.middle_json,'pdf',assets=doc.assets)
        finally:
            logger.remove(sink)
        expected=[m for m in messages if m.startswith('pdf_')]
        assert expected and set(expected)=={f'{d.code}: {d.message}' for d in artifact.diagnostics}
        if key=='duplicate-link':
            assert len(expected)==2 and len(artifact.diagnostics)==1
        targets=[]
        for level in ('INFO','DEBUG'):
            logs=[]
            dest=path/f'{key}.{level}.pdf'
            assert run(path,cli,worker,'--log-level',level,'export',source,'--format','pdf','-o',dest,logs=logs)==str(dest)
            assert not any(s.startswith(('WARN pdf_','INFO pdf_','ERROR pdf_')) for s in logs)
            assert [s[6:] for s in logs if s.startswith('DEBUG pdf_')]==(expected if level=='DEBUG' else []),key
            targets.append(digest(dest))
        assert targets[0]==targets[1]
        records[key]=dict(reports=len(expected),messages=sha(json.dumps(expected,ensure_ascii=False).encode()),pdf=targets[0])
    return records


def options(path,call):
    """验证参数校验、两种 PDF 布局、日志、资源冲突、精简结果包和拒绝 OCR 的路径。"""
    doc=path/'报告.pdf'
    csv=path/'数据.csv'
    scan=path/'扫描.pdf'
    for source,destination in [('matrix-pdf.pdf',doc),('matrix-csv.csv',csv),('pdf-015.pdf',scan)]:
        shutil.copy2(BASE/'inputs'/source,destination)
    assert call('classify',doc)=='txt'
    assert call('classify',scan)=='ocr'
    target=path/'切片'
    assert call('--log-level','WARNING','bundle',doc,'-o',target,'--pages','r1','--parse-mode','txt',
                '--pdf-structure','off','--without-model')==str(target/'manifest.json')
    loaded=dv.load_bundle(target)
    assert loaded.model_json is None and len(loaded.middle_json.pages)==1
    sliced=dv.parse(doc,page_range='r1',parse_mode='txt',pdf_structure='off')
    assert loaded.to_dict()['pages']==sliced.to_dict()['pages']
    assert dict(loaded.assets)==dict(sliced.assets)
    for layout in ['original','reflow']:
        name=path/('page-'+layout+'.pdf')
        call('convert',doc,'--format','pdf','-o',name,'--pdf-layout',layout)
        check_layout(name,layout)
    html=path/'分节/网页.html'
    call('export',target,'-o',html,'--format','html','--source-map','--full','--fragment')
    from docvortex.render import HtmlRenderOptions,RenderMode
    expected=dv.render_artifact(loaded.middle_json,'html',assets=loaded.assets,
        options=HtmlRenderOptions(mode=RenderMode.FULL,include_source_map=True,standalone=False))
    assert html.read_bytes()==expected.content
    before=digest(html)
    call('export',target,'--format','html','-o',html,expected=1)
    assert digest(html)==before
    call('export',target,'--format','html','-o',html,'--overwrite')
    assert digest(html)!=before
    for args in [[scan],[doc,'--parse-mode','ocr']]:
        assert 'PDF OCR is not supported' in call('convert',*args,'-o',path/'x.md',expected=1)
    for params,code in [([doc,'--pdf-layout','original'],1),([doc,'--format','html','--pdf-layout','reflow'],1),
                        ([csv,'--pages','1'],1),([csv,'--parse-mode','txt'],1),([csv,'--source-map'],1),
                        ([csv,'--format','epub','--full'],1),([csv,'--format','pdf','--pdf-layout','original'],1),
                        ([doc,'--format','unknown'],2),([path/'absent.doc'],2),([path],2)]:
        call('convert',*params,'-o',path/'x.md',expected=code)
    assert not (path/'x.md').exists()


def main():
    """先确认拒绝无关程序、网络和开发路径，再跑扩展名兼容与全部三条产物链。"""
    assert dv.__version__=='0.11.2' and Path(dv.__file__).is_relative_to(Path(sys.prefix))
    logger.remove()
    subset=set(sys.argv[1:])
    report=ROOT/'output'/('m8-delivery-subset.json' if subset else 'm8-delivery.json')
    record=dict(archive=digest(DIST/(NAME+'.tar.gz')),cases={},complete=False)
    with tempfile.TemporaryDirectory(prefix='M8-离线 验证 ') as scratch:
        path=Path(scratch).resolve()
        root=unpack(path,NAME)
        binary=root/'bin/docvortex-rs'
        worker=root/'bin/docvortex-pdf-worker'
        validate_guards(path,[binary,worker])
        def call(*args,expected=0):
            """限制执行白名单为两个产品文件，PATH 不含任何系统或开发工具。"""
            return run(path,binary,worker,*args,expected=expected)
        assert call('--version')==f'docvortex-rs {VERSION}'
        options(path,call)
        record['pdf_diagnostics']=pdf_diagnostics(path,binary,worker)
        print('options and isolation verified',flush=True)
        for key,item in INPUTS.items():
            if item['group'] not in ('matrix','named') or subset and key not in subset:
                continue
            record['cases'][key]=exercise(path,call,key)
            report.write_text(json.dumps(record,ensure_ascii=False,indent=1))
            print(key,len(record['cases'][key]),flush=True)
        record['arguments']=cli_arguments.verify(path,binary,worker)
        print('CLI choices and paths',record['arguments'],flush=True)
    assert len(record['cases'])==(len(subset) if subset else 52)
    record['files']=sum(1+t['assets'] for values in record['cases'].values() for t in values.values())
    record['products']=sum(len(t) for t in record['cases'].values())
    record['complete']=True
    report.write_text(json.dumps(record,ensure_ascii=False,indent=1))
    print(len(record['cases']),'documents',record['products'],'products',record['files'],'files',flush=True)


if __name__=='__main__':
    main()
