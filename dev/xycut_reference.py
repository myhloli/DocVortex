"""从固定版本生成几何阅读顺序对照，覆盖分栏、多重跨栏和无效坐标。"""
import json
from pathlib import Path
from random import Random
import sys
import docvortex
from docvortex.analyzers.native._shared import xycut


def main():
    """固定抽样参数，保留输入索引以核对稳定性和遗漏。"""
    assert docvortex.__version__=="0.11.2" and Path(docvortex.__file__).is_relative_to(Path(sys.prefix))
    rng=Random(3537)
    rows=[]
    for i in range(2400):
        boxes=[]
        for j in range(rng.randint(0,44)):
            x,y=rng.randrange(-2,9)*10,rng.randrange(0,11)*10
            w,h=rng.choice([0,2,6,8,12,25,64,121]),rng.choice([2,4,7,18,40])
            boxes.append(None if (i+j)%29==0 else [x,y,x+w,y+h])
        params=dict(beta=rng.choice([1.3,2.0,0.7]),density_threshold=rng.choice([0.9,0.5,0.65]),root_median_width=rng.choice([None,5.,25.]),min_vertical_gap=rng.choice([2.,5.,12.]))
        result=xycut.sort_entries([dict(index=k,bbox=box)for k,box in enumerate(boxes)],**params)
        rows.append(dict(boxes=boxes,expected=[e["index"]for e in result],**params))
    dest=Path(__file__).resolve().parents[1]/'output/native/xycut.json'
    dest.parent.mkdir(exist_ok=True,parents=True)
    dest.write_text(json.dumps(rows,separators=(',',':')))
    print(len(rows),"cases",sum(len(r['boxes'])for r in rows),"entries")


if __name__=='__main__':
    main()
