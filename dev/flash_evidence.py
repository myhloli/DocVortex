"""冻结 PDF 原生行、文字证据、词界、区域投影、上下标和行内回写，每页可独立回放。"""
import sys
import json
from hashlib import sha256
from pathlib import Path
from collections import Counter
from dataclasses import fields
from copy import deepcopy
from loguru import logger
import docvortex
import docvortex.analyzers.pdf as api
from docvortex.analyzers.native.pdf import native_text as nt
from docvortex.analyzers.native.pdf.line_merging import merge_text_line_clusters
from docvortex.analyzers.native.pdf._script_geometry import paired_script_roles
sys.path.insert(0,str(Path(__file__).resolve().parent))
from pdf_native_reference import ROOT,ORACLE,P,read,encode,save,PDFDocument
OUT=P/'evidence'
ANGLES=(0.,90.,180.,270.)
LINE_FIELDS=('text','bbox','angle','source_index','source_bbox','ink_bbox','baseline','em_height','geometry_state',
             'geometry_confidence','split_y_candidate','visual_row_id','run_index','effective_height','font_signature',
             'font_coverage','dominant_font_weight','median_glyph_width','leading_emphasis_width','leading_typography_width',
             'split_from_row','preserve_split_boundary','semantic_type','restored_inline_cluster','compact_formula_cluster',
             'formula_candidate_only','paragraph_terminal','native_typographic_scale','inline_math_regions')


def describe(line):
    """记录应用原生排版证据后的行，字符保留原始编号和合并成员。"""
    return dict(**{k:getattr(line,k)for k in LINE_FIELDS},chars=[c['char_idx']for c in line.chars])


def feature(line,geometry):
    """几何、字距和上下标角色独立核验，另在句首保护一个字符。"""
    chars=line.chars
    args=dict(tight_bboxes=geometry.tight_bboxes,origins=geometry.origins)
    roles=api.classify_char_script_roles(chars,**args)
    return dict(roles=roles,paired=paired_script_roles(chars,roles,**args),
                guarded=api.classify_char_script_roles(chars,protected_body_indices={0},**args),
                tight=api.join_tight_text(chars,**args),
                before=[i for i in range(1,len(chars))if api.needs_tight_space(chars[i-1],chars[i],**args)],
                ligature=[i for i in range(len(chars))if api.is_ligature_expansion_space(chars,i,**args)],
                cjk=[i for i in range(1,len(chars)-1)if api.is_generated_cjk_space(chars[i-1],chars[i],chars[i+1],origins=geometry.origins)])


def capture(page,n,folder,full):
    """同时通过自有快照、裸几何和真实调用方模型观察证据。"""
    s=page.get_snapshot()
    size=s.page_size
    geom,records=s._native_text.prepare_visual_evidence(size,s.rotation,ANGLES)
    folder.mkdir(exist_ok=True,parents=True)
    packed=[[a,b,c,[v['char_idx']for v in members],*rest]for a,b,c,members,*rest in records]
    lines=nt._build_native_line_items_from_records(records,size)
    save(folder,'records',packed)
    save(folder,'items',[describe(v)for v in lines])
    save(folder,'features',[feature(v,geom)for v in lines])
    merged=merge_text_line_clusters(list(lines),size,[])
    save(folder,'merged',[describe(v)for v in merged])
    table=api.prepare_table_page(page,snapshot=s)
    save(folder,'table',dict(page_size=table.page_size,drawing_lines=table.drawing_lines,rectangles=table.rectangles))
    whole=(0.,0.,*size)
    save(folder,'spatial',[api.project_native_table_text(table,whole,angle=a)for a in (0,90,180,270)])
    result=dict(records=len(packed),items=len(lines),merged=len(merged),chars=len(geom.chars),table_rules=len(table.drawing_lines),rectangles=len(table.rectangles))
    for key,opt,angles in [('snapshot',dict(snapshot=s),ANGLES),('explicit',dict(geometry=s.text_geometry,vector_geometry=s.vector_geometry),(0.,))]:
        ev=api.prepare_text_evidence(page,supported_angles=angles,include_lines=True,**opt)
        assert ev.geometry is not None and ev.vector_geometry is not None
        vr=[dict(bbox=v.bbox,text=v.text,angle=v.angle,row_index=v.row_index,chars=[c['char_idx']for c in v.chars])for v in ev.lines]
        save(folder,key,dict(links=ev.links,styles=ev.styles,scripts=ev.scripts,lines=vr,page_size=ev.page_size))
        result[key]=[len(ev.styles),len(ev.links),len(ev.scripts)]
        targets=[]
        blocks=[dict(type='text',content=v.text,bbox=[n/size[j%2]for j,n in enumerate(v.bbox)])for v in ev.lines]
        if blocks:targets.append(blocks)
        if full:targets.append(full)
        writes=[]
        for target in targets:
            dest=deepcopy(target)
            diag=[]
            api.apply_text_evidence(dest,ev,diagnostics=diag)
            writes.append(dict(blocks=target,result=dest,diagnostics=diag))
        save(folder,key+'-writes',writes)
    return result


def main():
    """仅从固定版隔离环境和已登记的真实输入采集，每页写完后才进入完成清单。"""
    assert docvortex.__version__=='0.11.2' and Path(docvortex.__file__).is_relative_to(Path(sys.prefix))
    logger.remove()
    OUT.mkdir(exist_ok=True)
    rows=[]
    for group in ['tests','fixed','scene','long']:
        for row in read(P/group/'index.json'):
            if row.get('error'):continue
            key=row['key']
            ref=ORACLE/'reference'/key/'record.json'
            pages=read(ref).get('model',{}).get('pages',[])if ref.exists()else []
            src=(ROOT/row['path']).read_bytes()
            assert sha256(src).hexdigest()==row['sha']
            case=dict(key=key,path=row['path'],sha=row['sha'],pages=[])
            with PDFDocument(src)as doc:
                for i in range(doc.page_count):
                    folder=OUT/key/str(i)
                    done=folder/'done.json'
                    if '--resume'in sys.argv and done.exists():item=read(done)
                    else:
                        print(group,key,i,flush=True)
                        item=capture(doc[i],i,folder,pages[i]if i<len(pages)else None)
                        done.write_bytes(encode(item))
                    case['pages'].append(item)
            rows.append(case)
            if len(rows)%10==0:(OUT/'index.json').write_bytes(encode(rows))
    (OUT/'index.json').write_bytes(encode(rows))
    print('documents',len(rows),'pages',sum(len(r['pages'])for r in rows),flush=True)


if __name__=='__main__':main()
