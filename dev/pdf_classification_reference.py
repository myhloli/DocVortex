"""对照公开 PDF 分类以及早停前后的真实抽样、资源和文字信号，避免只验证类别字符串。"""
from pathlib import Path
from hashlib import sha256
from collections import Counter
from importlib import import_module
import sys,json
from loguru import logger
import docvortex
from docvortex.document.pdf import PDFDocument
sys.path.insert(0,str(Path(__file__).resolve().parent))
from pdf_native_reference import P,ROOT,read,encode,save
m=import_module("docvortex.document.pdf.classify")

def all_inputs():
    """固定标签、字体、图层、长页和分类样本按源摘要去重，不依赖去重后的顺序做决策。"""
    seen=set()
    for collection in ["fixed","classification","tests","scene","long"]:
        if collection=="classification":
            paths=[P/'inputs'/k for k in read(P/'classification-inputs.json')]
        else:
            paths=[ROOT/x['path']for x in read(P/collection/'index.json')]
        for path in paths:
            data=path.read_bytes()
            sha=sha256(data).hexdigest()
            if sha in seen:continue
            seen.add(sha)
            yield collection,path,sha,data

def signals(samples,resources):
    """计算抽样页质量、局部字体、混杂脚本与连续标点的信号。"""
    result={}
    for k in ['text_quality','unicode_map_error','u72xx_text','cross_script_text','sampled_ascii_punct']:
        result[k]=getattr(m,f'_get_{k}_signal_from_samples')(samples)
    result['cid']=m._get_cid_font_usage_signal_from_samples(samples,resources['cid_without_to_unicode_usage'])
    result['latin']=m._get_latin_font_cjk_usage_signal_from_samples(samples,resources['latin_charset_with_to_unicode'],30,0.01,0.8)
    return result

def main():
    """按文档落盘并保留每个独立字段的原始类型，资源失败单列。"""
    assert docvortex.__version__=='0.11.2'
    logger.remove()
    dest=P/'classification'
    dest.mkdir(exist_ok=True)
    (dest/'sampling.json').write_bytes(encode([[n,b,m.get_sample_page_indices(n,b)]for n in [*range(52),66,99,101,255,1000,9001]for b in range(15)]))
    (dest/'scripts.json').write_bytes(encode(m.SUSPICIOUS_CROSS_SCRIPT_RANGES))
    records=[]
    for group,path,sha,data in all_inputs():
        row=dict(group=group,key=sha,path=str(path.relative_to(ROOT)))
        file=dest/(sha+'.json')
        if file.exists()and '--resume'in sys.argv:
            records.append(read(file))
            continue
        with PDFDocument(data)as doc:
            print(group,len(records),sha[:10],flush=True)
            row['classification']=doc.classify()
            raw=doc._pdf_doc
            idx=m.get_sample_page_indices(len(raw))
            row['indices']=idx
            row['extreme']=m.get_extreme_aspect_ratio_page_pdfium(raw,idx)
            if row['extreme'][0]is None:
                samples=m._collect_pdfium_text_samples(raw,idx)
                row['sample_count']=len(samples)
                row['probes']=sum(s['pixel_probe_performed']for s in samples)
                row['samples']=save(dest,sha,samples)
                try:
                    fonts=m._get_font_resource_signals_pypdf(data,idx)
                    row['fonts']=fonts
                    row['signals']=signals(samples,fonts)
                except Exception as e:row['error']=type(e).__name__+':'+str(e)
        file.write_bytes(encode(row))
        records.append(row)
    (dest/'index.json').write_bytes(encode(records))
    print(len(records),'categories',Counter(x['classification']for x in records),'samples',sum(x.get('sample_count',0)for x in records),'probes',sum(x.get('probes',0)for x in records),'errors',Counter(str(x.get('error'))[:80]for x in records))
if __name__=='__main__':main()
