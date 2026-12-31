"""通过冻结的文档入口检查每页尺寸、页码投影、覆盖与旋转，不借用渲染器的输出。"""
from dataclasses import asdict
from hashlib import sha256
from pathlib import Path
import json

from docvortex.document.pdf import PDFDocument
from docvortex.document.pdf.constants import MODEL_JSON_VISUAL_BLOCK_TYPES
from docvortex.document.pdf.layout import (
    LAYOUT_EXTENSION,attach_layout_image_rotations,extract_layout_geometry,
    remap_layout_geometry,merge_layout_extensions
)

ROOT=Path(__file__).resolve().parents[1]


def main():
    """原序与乱序都要求映射保持源页标，旋转仅出现在含图的视觉块。"""
    oracle=ROOT/'output/oracle'
    cases=[]
    types=sorted(MODEL_JSON_VISUAL_BLOCK_TYPES)
    blocks=[dict(type=t,angle=angle,image_base64=image) for t in types+['text'] for angle in (0,90,180,270,45) for image in ('','AA==')]
    for key,item in json.loads((oracle/'inputs.json').read_text()).items():
        if item['suffix']!='pdf':
            continue
        data=(oracle/'inputs'/item['path']).read_bytes()
        assert sha256(data).hexdigest()==item['sha256']
        with PDFDocument(data) as doc:
            raw,errors=extract_layout_geometry(doc,None)
            ids=list(reversed(range(1,doc.page_count*2,2)))
            selected,selected_errors=extract_layout_geometry(doc,ids)
            assert remap_layout_geometry(raw,ids)==selected
            rotated=remap_layout_geometry(selected,None)
            attach_layout_image_rotations(rotated,[blocks]*len(ids),ids)
            subset=ids[::2]
            merged=merge_layout_extensions({LAYOUT_EXTENSION:selected},{LAYOUT_EXTENSION:rotated},subset)
            erased=merge_layout_extensions(merged,{},ids[1::2])
            cases.append(dict(case=key,path=item['path'],ids=ids,sha256=item['sha256'],raw=raw,errors=list(map(asdict,errors)),selected=selected,
                              selected_errors=list(map(asdict,selected_errors)),rotated=rotated,merged=merged,erased=erased))
    (ROOT/'output/exports/layout.json').write_text(json.dumps(dict(types=types,blocks=blocks,cases=cases),indent=1))
    print(len(cases),sum(len(c['ids'])for c in cases),types)


if __name__=='__main__':
    main()
