"""对原件、残余页、完整文本分析链分别采集原生阶段，保留来源与中间产物，支持按文档恢复。"""
from array import array
from collections.abc import Set
from dataclasses import fields,is_dataclass
from functools import wraps
from hashlib import sha256
from pathlib import Path
import sys,os,json,traceback
from loguru import logger
import docvortex
from docvortex.analyzers.native.pdf import pipeline as p,tagged,graphics,isolated_graphics
from docvortex.analyzers.native.pdf.models import _LineItem
from docvortex.document.pdf import Bbox,PDFDocument
sys.path.insert(0,str(Path(__file__).resolve().parent))
from pdf_native_reference import P,ROOT,ORACLE,read,encode,save
from flash_tagged import ranges
OUT=P/'pipe'
CACHES={'compound_baseline_cache','isolated_path_cache','drawing_component_cache','local_axis_table_cache',
        '_marker_features','_graphic_numeric_features'}


def portable(v):
    """投影为可跨平台比较的纯数据，保留所有段落与标签判断标记，忽略仅影响加速的缓存身份。"""
    if v is None or isinstance(v,(str,bool,int,float)):return v
    if isinstance(v,Bbox):return list(v)
    if isinstance(v,bytes):return ranges(v)
    if isinstance(v,Set):return [portable(x)for x in sorted(v)]
    if isinstance(v,(list,tuple)):return [portable(x)for x in v]
    if isinstance(v,dict):
        if any(isinstance(k,(tuple,frozenset))for k in v):
            return [[portable(k),portable(x)]for k,x in sorted(v.items(),key=lambda t:t[0])]
        return {str(k):portable(x)for k,x in v.items()}
    if is_dataclass(v):
        data={}
        for field in fields(v):
            k=field.name
            if k in CACHES:continue
            val=getattr(v,k)
            if k=='chars':val=[c['char_idx']for c in val]
            if k in ('paragraph_group','title_band_id')and val is not None and not isinstance(val,(str,int,float)):
                raise ValueError('unstable identity '+k)
            data[k]=portable(val)
        return data
    if hasattr(v,'tolist'):return v.tolist()
    raise TypeError(type(v))


def present(src):
    """只对字符使用原始编号投影，页级图元和文字行保留其完整记录。"""
    fields_to_keep='page_size page_index chars lines drawing_lines image_bboxes signature_bboxes form_bboxes form_infos path_infos text_visibility_uncertain trusted_text_bboxes raw_vector_summary'
    d={k:getattr(src,k)for k in fields_to_keep.split()}
    d['chars']=[c['char_idx']for c in d['chars']]
    return d


def inputs():
    """按主语料和两种结构准备条件生成输入，不按解析结果过滤失败或空页。"""
    for row in read(P/'evidence/index.json'):
        yield dict(key=row['key'],path=row['path'],sha=row['sha'],layout=True,group='native',ids=None)
    from flash_public import configured
    for path in configured().values():
        f=Path(path)
        yield dict(key='public-'+f.stem,path=str(f.relative_to(ROOT)),sha=sha256(f.read_bytes()).hexdigest(),layout=True,group='native',ids=None)
    for g in ['marked','tagged']:
        for i,row in enumerate(read(P/g/'index.json')):
            import zlib
            state=json.loads(zlib.decompress((P/g/(row['key']+'-state.json.zlib')).read_bytes()))
            if state and state['complete'] and not state['released_link_text'] and not state['released_flattened_text']:continue
            yield dict(key=f'{g}-{i}',path=row['path'],sha=row['key'].split('-')[0],layout=g=='tagged',group=g,ids=row.get('ids'))


class Trace:
    """一次安装，每份文档的目录和阶段编号独立绑定。"""
    def __init__(self):
        """在真实调用链边界记录值，不调用测试侧的替代实现。"""
        self.active=None
        self.paths=[]
        self.watch('_recover_placed_repeated_rasters',self.before_raster,True)
        self.watch('_collect_document_sources',self.sources)
        self.watch('_classify_raw_page_marginals',self.xrepair,True)
        self.watch('_classify_raw_page_marginals',self.marginals)
        self.watch('_detect_repeated_header_separator_bboxes',self.forms)
        self.graph=None
        for name in ('_detect_native_diagram_components','_detect_stacked_column_graphics',
                     '_detect_native_raster_axis_graphics','_detect_native_bar_graphics',
                     '_detect_captioned_concentric_path_graphics','_detect_complex_path_containers',
                     '_detect_axis_path_graphics','_detect_complex_drawing_components'):
            self.graphic(graphics,name)
        self.graphic(isolated_graphics,'isolated_vector_components')
        self.watch('_detect_strong_graphic_bboxes',self.graphics_before,True)
        self.watch('_detect_strong_graphic_bboxes',self.graphics_after)
        self.watch('_prepare_document_sources',self.prepared)
        self.watch('_classify_document_text',self.profiles)
        self.watch('_finalize_prepared_page',self.final)

    def watch(self,name,observer,before=False):
        """委托基线函数完成计算，在其输入或返回值上做只读投影。"""
        f=getattr(p,name)
        @wraps(f)
        def call(*args,**kwargs):
            """每次调用在图元转移或清除前完成冻结。"""
            if before:observer(None,*args,**kwargs)
            result=f(*args,**kwargs)
            if not before:observer(result,*args,**kwargs)
            return result
        setattr(p,name,call)

    def put(self,i,key,v):
        """按原页位置写压缩文件，记录输入对应的期望摘要。"""
        folder=self.active/str(i)
        folder.mkdir(exist_ok=True,parents=True)
        self.paths[i][key]=save(folder,key,portable(v))

    def before_raster(self,_,sources,infos,*args,**kwargs):
        """在重复底图排除和图像重定位前保存页面文字、线条和初始图像。"""
        for i,(src,images)in enumerate(zip(sources,infos,strict=True)):
            self.put(i,'raw',present(src)|dict(images=images))

    def graphic(self,module,name):
        """仅在第一次全页图形证据调用时观察各组件的几何结果。"""
        f=getattr(module,name)
        @wraps(f)
        def call(*args,**kwargs):
            """保留候选顺序，在强图形并集计算之前保存副本。"""
            result=f(*args,**kwargs)
            if self.graph is not None:self.graph[name]=portable(result)
            return result
        setattr(module,name,call)

    def graphics_before(self,_,source):
        """启动逐页的图形候选记录。"""
        if 'strong' not in self.paths[source.page_index]:self.graph={}

    def graphics_after(self,out,source):
        """仅保存首次检测，避免后续几何、去噪和认领改动污染初态。"""
        if self.graph is not None:
            self.put(source.page_index,'strong',dict(self.graph,result=out))
            self.graph=None

    def xrepair(self,_,pages):
        """记录仅启用 X 方向修复后的整页文字行。"""
        for i,src in enumerate(pages):self.put(i,'xrepair',src.lines)

    def marginals(self,_,pages):
        """记录跨页页眉页脚判定后的页面。"""
        for i,src in enumerate(pages):self.put(i,'marginals',src)

    def forms(self,out,pages):
        """记录图形容器规范化后、读取跨页表格状态之前的各页。"""
        for i,src in enumerate(pages):
            self.put(i,'forms',src)
            self.put(i,'separators',out[i])

    def sources(self,out,*args,**kwargs):
        """文档源的版面和行内证据分别保存。"""
        for i,src in enumerate(out.page_sources):
            self.put(i,'source',src)
            self.put(i,'styles',out.page_style_lines[i])
            self.put(i,'links',out.page_link_lines[i])
            self.put(i,'spaces',out.page_spacing_lines[i])

    def prepared(self,out,*args,**kwargs):
        """候选认领后剩余正文与固定块按原记录保存。"""
        for i,v in enumerate(out):self.put(i,'prepared',v)

    def profiles(self,out,pages,*args,**kwargs):
        """记录跨页分类后的标题和字体统计。"""
        self.put(0,'profiles',out)
        for i,v in enumerate(pages):self.put(i,'classified',v)

    def final(self,out,prepared,i,*args,**kwargs):
        """输出在行内样式和链接写回之前的页面。"""
        self.put(i,'final',out)

    def capture(self,row):
        """针对结构选页从原文件中解析并排除已确认的图元，其他文档固定强制原生路径。"""
        folder=OUT/row['key']
        folder.mkdir(exist_ok=True,parents=True)
        self.active=folder
        src=(ROOT/row['path']).read_bytes()
        assert sha256(src).hexdigest()==row['sha']
        with PDFDocument(src)as doc:
            source=doc
            if row['group']!='native':
                doc._structure_page_indices=row['ids']
                t=tagged.prepare_tagged_analysis(doc,collect_layout_diagnostics=row['layout'])
                source=tagged._ResidualSource(doc,t.pages,t.claimed if t.trusted_order else None,t.blocks,layout_body_glyphs=t.layout_body_glyphs if row['layout']else None)
            self.paths=[{}for _ in range(source.page_count)]
            scripts,geometry=[],[]
            layout=[]if row['layout']else None
            pages=p._analyze_native_document(source,script_diagnostics=scripts,geometry_diagnostics=geometry,layout_pages=layout)
            assert len(pages)==len(self.paths)
            for i,blocks in enumerate(pages):
                self.put(i,'output',blocks)
                self.put(i,'scripts',scripts[i])
                if layout is not None:self.put(i,'layout',layout[i])
            if pages:
                self.put(0,'geometry',geometry[0])
                self.put(0,'reference_headers',getattr(source,'reference_header_pages',set()))
            return dict(row,pages=self.paths,blocks=sum(map(len,pages)))


def main():
    """所有中间产物写完后原子替换完成标记，意外中断可按指纹续采。"""
    assert docvortex.__version__=='0.11.2' and Path(docvortex.__file__).is_relative_to(Path(sys.prefix))
    logger.remove()
    from flash_taps import install
    trace=Trace()
    install(trace)
    OUT.mkdir(exist_ok=True)
    rows=list(inputs())
    index=[]
    failed=[]
    for i,row in enumerate(rows):
        key=row['key']
        done=OUT/key/'manifest.json'
        if '--resume'in sys.argv and done.is_file() and read(done)['sha']==row['sha'] and all('early_index'in v and 'ordered'in v for v in read(done)['pages']):
            item=read(done)
        else:
            print(i,key,flush=True)
            try:item=trace.capture(row)
            except Exception:
                traceback.print_exc()
                item=dict(row,error=traceback.format_exc())
                failed.append(i)
                if len(failed)>3:raise
            else:
                tmp=done.with_suffix('.tmp');tmp.write_bytes(encode(item));tmp.replace(done)
        index.append(item)
        if i%10==0:(OUT/'partial.json').write_bytes(encode(index))
    if not failed:
        (OUT/'complete.tmp').write_bytes(encode(index))
        (OUT/'complete.tmp').replace(OUT/'index.json')
    print('docs',len(index),'pages',sum(len(r.get('pages',()))for r in index),'blocks',sum(r.get('blocks',0)for r in index),'failed',failed,flush=True)
    assert not failed


if __name__=='__main__':main()
