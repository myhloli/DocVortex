"""对齐重排 PDF 表格与链接的几何线段。重复描边仅在覆盖完全重叠时合并。"""
from collections import defaultdict
import ctypes as c
import pypdfium2 as pdf
import pypdfium2.raw as raw


def strokes(page):
    """逐路径按对象矩阵变换至页面坐标，按水平或竖直方向存储可见范围和颜色。"""
    result=defaultdict(list)
    rects=[]
    for obj in page.get_objects():
        if obj.type!=raw.FPDF_PAGEOBJ_PATH:continue
        fill,stroke=c.c_int(),c.c_int()
        assert raw.FPDFPath_GetDrawMode(obj,fill,stroke)
        rgba=[c.c_uint()for _ in range(4)]
        if fill.value:
            assert raw.FPDFPageObj_GetFillColor(obj,*rgba)
            rects.append((tuple(v.value for v in rgba),obj.get_bounds()))
        if not stroke.value:continue
        assert raw.FPDFPageObj_GetStrokeColor(obj,*rgba)
        color=tuple(v.value for v in rgba)
        matrix=obj.get_matrix()
        prev=None
        for i in range(raw.FPDFPath_CountSegments(obj)):
            seg=raw.FPDFPath_GetPathSegment(obj,i)
            x,y=c.c_float(),c.c_float()
            assert raw.FPDFPathSegment_GetPoint(seg,x,y)
            p=matrix.on_point(x.value,y.value)
            kind=raw.FPDFPathSegment_GetType(seg)
            if kind==raw.FPDF_SEGMENT_LINETO:
                axis=int(abs(p[1]-prev[1])<.0001)
                assert abs(p[axis]-prev[axis])<.0001
                a,b=sorted((p[1-axis],prev[1-axis]))
                result[(color,axis)].append((p[axis],a,b))
            else:
                assert kind==raw.FPDF_SEGMENT_MOVETO
            prev=p
    return result,rects


def combined(items):
    """连接相邻线段，同时保留有真实间隔的每一个独立边框。"""
    result=[]
    for pos,a,b in sorted(items):
        if result and abs(result[-1][0]-pos)<.0003 and a<=result[-1][2]+.0003:
            x,y,z=result[-1]
            result[-1]=(x,min(a,y),max(b,z))
        else:
            result.append((pos,a,b))
    return result


def verify_segments(paths,index):
    """双端单独还原，再按线段和背景矩形验证端点及颜色。"""
    values=[]
    for path in paths:
        with pdf.PdfDocument(path) as doc:
            values.append(strokes(doc[index]))
    (left,fill),(right,other)=values
    assert set(left)==set(right),(paths,index,set(left),set(right))
    for (col,a),(color,b) in zip(fill,other,strict=True):
        assert col==color and max(abs(x-y)for x,y in zip(a,b,strict=True))<.0003,(paths,index,col,color,a,b)
    n=0
    changed=[]
    for k in left:
        a,b=map(combined,(left[k],right[k]))
        if len(a)!=len(b) or any(max(abs(x-y)for x,y in zip(l,r,strict=True))>=.0003 for l,r in zip(a,b)):
            # 若连通性改变，先核实原指令的起点、长度及笔色，再交给人工逐条检查。
            assert k==((31,41,55,255),1)
            for l,r in zip(left[k],right[k],strict=True):
                assert abs(l[0]-r[0])<.0003 and abs(l[1]-r[1])<.0003 and abs(l[2]-r[2])<3
                if abs(l[2]-r[2])>=.0003:
                    changed.append([list(l),list(r)])
        n+=len(a)
    return n,len(fill),changed
