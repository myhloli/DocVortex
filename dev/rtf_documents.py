"""组合交错 RTF 组并使用固定 SDK 建立字节级对照，覆盖脚注、列表、代码页和公式。"""
from io import BytesIO
import os
from pathlib import Path
from random import Random
import sys
from loguru import logger

sys.path.insert(0,str(Path(__file__).resolve().parent))
import native_reference as ref

STYLES=br"{\stylesheet{\s0 Normal;}{\s1\b heading 1;}{\s2\sbasedon1\b0\i Heading 2;}{\s3 Source Code;}{\s4 Title;}{\s5 Quote;}{\s6\sbasedon7\i Caption;}{\s7\sbasedon6\b Base;}}"
FONTS=br"{\fonttbl{\f1\fcharset134 cn;}{\f2\fcharset128 jp;}{\f3\cpg65001 utf;}}"
LISTS=br"{\*\listtable{\list{\listlevel\levelnfc1\levelstartat3}{\listlevel\levelnfc4}\listid3}}{\*\listoverridetable{\listoverride\listid3\ls42}}"
PARTS=[
    br"{\f1\'b2\'e2\'ca\'d4}",br"{\f2\'82\'a0}",br"{\f3\'f0\'9f\'98\'80}",br"{\upr{ANSI}{\*\ud \u23383?}}",
    br"{\b b{\i i} {\ul text} \ulnone}",br"{\super 2} {\sub x} {\strike y}",br"\tab \page \line ",br"{\v hidden}{\v0 visible}",
    br"{\field{\*\fldinst HYPERLINK \\l place}{\fldrslt link}}",br"{\field{\*\fldinst HYPERLINK https://example.org/}{\fldrslt \i example}}",
    br"{\footnote note {\endnote sub}}",br"{\annotation comment}",br"{\v{\annotation visible}}",br"{\mmath{\moMath{\mr alpha}}}",
    br"{\mmath{\moMath{\mf{\mnum{\mr 1}}{\mden{\mr 2}}}}}",br"{\*\bkmkstart place}",br"\{x\}",br"{} ",
]


def generate(seed):
    """样式表包含循环与显式取消，每份文档使用可重放的独立随机种子。"""
    rng=Random(seed)
    chunks=[br"{\rtf1\ansi\ansicpg1252\deflang1033",FONTS,STYLES,LISTS,br"{\info{\title T\'e9st}{\author W}{\creatim\yr2026\mo4\dy3}\nofpages3}{\header Title}{\footer 2}"]
    for _ in range(rng.randrange(2,12)):
        parts=b' '.join(rng.choices(PARTS,k=rng.randint(1,8)))
        style=br"\pard\plain\s%d "%rng.randrange(8)
        if rng.randrange(5)==0:
            chunks.extend([br"\pard\trowd\trhdr\cellx240\cellx600\intbl ",parts,br"\cell ",style,br"\intbl A\cell\row\pard "])
        else:
            chunks.append(style)
            if rng.randrange(3)==0:
                chunks.append(br"\ls42\ilvl%d "%rng.randrange(4))
            chunks.extend([parts,br" \par "])
    chunks.append(b"}")
    return b''.join(chunks)


def main():
    """直接调用及带模型后处理路径分别核验，异常也作为差分数据保存。"""
    assert ref.dv.__version__=='0.11.2'
    logger.remove()
    folder=ref.OUT/'office-rtf'
    folder.mkdir(exist_ok=True)
    ref.observe(ref.models.RtfModel,'predict','rtf')
    ref.observe(ref.api,'analyze')
    ref.observe(ref.api,'extract_metadata')
    model=ref.models.RtfModel()
    for seed in range(512):
        os.environ['NATIVE_FIXTURE']=f'rtf/combined-{seed}'
        data=generate(seed)
        model.predict(BytesIO(data))
        if seed%8==0:
            ref.api.extract_metadata(data,file_suffix='rtf')
            ref.api.analyze(data,file_suffix='rtf')
    ref.save(folder)


if __name__=='__main__':
    main()
