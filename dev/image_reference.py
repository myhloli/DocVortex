"""采集公开图片 API 的实际输入、输出及独立的多位深回归样本，参照代码只在验收时加载。"""
from collections import Counter
from hashlib import sha256
from functools import wraps
from inspect import signature
from pathlib import Path
from io import BytesIO
import os
import base64
import json
import tempfile
import sys

import numpy as np
from PIL import Image
import pytest
import docvortex as dv
from docvortex import image,assets
from docvortex.foundation import _image_operations as ops

ROOT=Path(__file__).resolve().parents[1]
BASE=ROOT/'output/oracle/source'
DST=ROOT/'output/native/image'
STORE=DST/'blobs'
ROWS={}
ORIGIN='upstream'


def blob(data):
    """独立保存连续原始字节并绑定摘要，避免 JSON 浮点损失。"""
    h=sha256(data).hexdigest()
    p=STORE/h
    if not p.exists():p.write_bytes(data)
    return h


def encode(v):
    """保留数据类型、顺序和形状，包括窄通道和负步幅来源。"""
    if isinstance(v,np.ndarray):return dict(dtype=v.dtype.name,shape=v.shape,bytes=blob(v.tobytes()))
    if isinstance(v,bytes):return dict(data=blob(v))
    if isinstance(v,Image.Image):return encode(np.asarray(v))
    if isinstance(v,(list,tuple)):return list(map(encode,v))
    if isinstance(v,np.generic):return encode(v.item())
    if isinstance(v,assets.ImageArtifact):return dict(data=blob(v.data),format=v.image_format,mime=v.mime_type,extension=v.extension,size=[v.width,v.height])
    if isinstance(v,str) and v.startswith('data:image/'):
        mime,data=v.split(';base64,')
        return dict(uri=mime,data=blob(base64.b64decode(data,validate=True)))
    return v


def observe(module,name):
    """仅在入口记录，不对底层数值实现做替换。"""
    original=getattr(module,name)
    sig=signature(original)

    @wraps(original)
    def wrapper(*args,**kw):
        """在运行前拍摄输入，执行后保留异常原文、类型和可写性检查。"""
        bound=sig.bind(*args,**kw)
        bound.apply_defaults()
        origin=os.environ.get('PYTEST_CURRENT_TEST',ORIGIN).split(' (call)')[0]
        if any(s in origin for s in ('closes_images','closes_conversion_copy','encoder_failure','mock','invalid_image_inputs','invalid_contrast_mode','empty_crop_does_not_encode')):
            return original(*args,**kw)
        params={k:encode(v)for k,v in bound.arguments.items()}
        result=dict(op=name,args=params)
        try:
            value=original(*args,**kw)
        except Exception as exc:
            result['error']=dict(kind=type(exc).__name__,message=str(exc))
            raise
        else:
            result['out']=encode(value)
            return value
        finally:
            if 'error'in result or 'out'in result:
                row=ROWS.setdefault(json.dumps(result,ensure_ascii=False,allow_nan=False),[])
                if origin not in row:row.append(origin)

    setattr(module,name,wrapper)


def numeric(rng):
    """补足矢量化边界、原始缩放网格、非整倍面积、窄图及块尾舍入。"""
    for depth in ('uint8','uint16','float32'):
        for c in (1,2,3,4):
            for h,w in [(1,1),(7,8),(19,31),(24,48),(27,137),(8,53)]:
                a=(rng.random((h,w,c))*(65535 if depth=='uint16'else 255)).astype(depth)
                if c>=3:
                    for order in ('rgb','bgr'):
                        image.gray_image(a,color_order=order)
                        assets.calculate_contrast(a,order)
                for mode in ('nearest','linear','cubic','area','lanczos4'):
                    for size,scale in [((13,17),None),((max(1,w//2),max(1,h//2)),None),((max(1,w*3//4),max(1,h*2//3)),None),(None,(1.371,2.088)),((2*w,2*h),None)]:
                        image.resize_image(a,size,scale=scale,interpolation=mode)
                src=np.float32([[1,1],[10,1],[2,12],[17,19]])
                dst=src+rng.uniform(-3,3,(4,2)).astype('f')
                for m in [image.affine_matrix(src[:3],dst[:3]),image.perspective_matrix(src,dst),np.zeros((3,3))]:
                    for mode in ['linear','nearest','cubic']:
                        for border in ['replicate','constant']:
                            image.warp_image(a,m,(16,14),interpolation=mode,border=border,value=77)
    for w in (39,64,127,8211):
        for c in (1,2,3):
            a=rng.integers(256,size=(9,w,c),dtype='uint8')
            image.resize_image(a,(w*2//3,7))
            image.resize_image(a,(w*4//9,6))
    for dtype in ('int8','uint8','int16','uint16','int32','uint32','int64','uint64','float16','float32','float64'):
        a=rng.integers(100,size=(13,19)).astype(dtype)
        if a.dtype.kind=='f':a[0,:4]=[0.,-0.,float('nan'),float('inf')]
        for k in [(1,1),(2,4),(3,3),(51,7)]:
            for operation in ('dilate','erode','close'):image.morphology(a,k,operation=operation)
    for i in range(96):
        points=rng.integers(-9,39,(i,2),dtype=np.int32)
        if i%3==0:points=points.astype('f')/3
        r=image.minimum_rectangle(points)
        image.rectangle_corners(r)
        image.contour_area(points)
        m=image.rotation_matrix((12.3,7),i*3.2,1.1)
        image.transform_points(points,m)
        for flag in (False,True):
            image.simplify_contour(points,i/15,closed=flag)
            image.contour_length(points,closed=flag)
        mask=(rng.integers(9,size=(21,39))<i%10).astype('uint8')
        image.trace_contours(mask,external_only=i%2==0)
        image.label_components(mask)
        if i>2:image.rasterize_polygons((21,39),[points],value=i)
        lines=rng.integers(-12,49,size=(5,4),dtype='i')
        for antialias in (False,True):
            img=np.zeros((22,43)if i%3==0 else (22,43,2+i%3),dtype='uint8')
            image.draw_lines(img,lines,width=i%6+1,antialias=antialias,value=179)


def codecs(rng):
    """同一像素经不同压缩及方向声明后分别采集，独立检查转码和裁剪的颜色通道。"""
    for c in [1,2,3,4]:
        shape=(29,37,c)if c>1 else(29,37)
        a=rng.integers(256,size=shape,dtype='uint8')
        if c>2:
            for b in (a,a.astype('H')*2,a.astype('f')+.5):
                for angle in (0,90,180,270,45):
                    for crop in (assets.encode_crop_as_jpeg_data_uri,assets.encode_crop_as_webp_data_uri):
                        crop(b,(3.3,4,25.2,28.5),angle)
        with Image.fromarray(a)as pic:
            for box in ((.1,.2,.83,.7),(-1,0,2,1),(3,1,4,2)):
                assets.crop_pil_image(box,pic).close()
            for fmt in ['PNG','JPEG','WEBP','TIFF','BMP','GIF']:
                if c in (2,4)and fmt in ('JPEG','BMP'):continue
                for orientation in (range(1,9) if fmt=='JPEG' else [None]):
                    f=BytesIO()
                    opts={}
                    if orientation:
                        exif=Image.Exif()
                        exif[274]=orientation
                        opts['exif']=exif
                    pic.save(f,format=fmt,**opts)
                    data=f.getvalue()
                    for color in [True,False]:
                        for apply in [True,False]:image.decode_image(data,color=color,apply_orientation=apply)
                    if not orientation or orientation==1:
                        for target in ('png','jpeg','webp'):assets.transcode_image(data,image_format=target)
    for mode in ['1','P','I;16']:
        with Image.new(mode,(12,17))as pic:
            out=BytesIO()
            pic.save(out,format='PNG')
            image.decode_image(out.getvalue())
    image.decode_image(b'bad')


def cmyk():
    """覆盖所有单墨版与黑版组合并交错其他通道，也测原始色彩模式与八种 EXIF 方向。"""
    row,col=np.indices((256,256))
    ramp=np.stack((col,255-col,(row*59+col*11)%256,row),axis=-1).astype('uint8')
    for fmt in ('TIFF','JPEG'):
        for orient in range(1,9):
            pixels=ramp if orient==1 else ramp[:43,:79]
            with Image.frombytes('CMYK',(pixels.shape[1],pixels.shape[0]),pixels.tobytes()) as im:
                stream=BytesIO()
                exif=Image.Exif()
                exif[274]=orient
                im.save(stream,format=fmt,exif=exif)
                data=stream.getvalue()
                for color in (True,False):
                    for apply in (True,False):
                        assert image.decode_image(data,color=color,apply_orientation=apply) is not None
                for target in ('png','jpeg','webp'):
                    try:
                        assets.transcode_image(data,image_format=target)
                    except OSError as exc:
                        assert target=='png' and str(exc)=='cannot write mode CMYK as PNG'
                    else:
                        assert target!='png'
    # 与四色的 TIFF 比较。验证加载阶段对灰度、彩色与透明通道均只应用一次方向。
    for c in range(1,5):
        a=ramp[:43,:79,:c] if c>1 else ramp[:43,:79,0]
        with Image.fromarray(a) as pic:
            for orient in range(1,9):
                stream=BytesIO()
                exif=Image.Exif()
                exif[274]=orient
                pic.save(stream,format='TIFF',exif=exif)
                data=stream.getvalue()
                for color in (True,False):
                    for apply in (True,False):
                        assert image.decode_image(data,color=color,apply_orientation=apply) is not None
                for target in ('png','jpeg','webp'):
                    assets.transcode_image(data,image_format=target)
    cases=[dict(**json.loads(raw),tests=tests)for raw,tests in ROWS.items()]
    assert len(cases)==336
    (DST/'cmyk.json').write_text(json.dumps(cases,ensure_ascii=False,allow_nan=False))
    print('CMYK',len(cases),'calls')


def main():
    """旧版断言先独立运行通过，再补充随机样本，接下来 Rust 仅读取静态记录。"""
    global ORIGIN
    assert dv.__version__=='0.11.2' and Path(dv.__file__).is_relative_to(Path(sys.prefix))
    STORE.mkdir(parents=True,exist_ok=True)
    for name in image.__all__:
        if name.islower():observe(image,name)
    for name in 'calculate_contrast crop_pil_image rotate_image_to_upright encode_crop_as_jpeg_data_uri encode_crop_as_webp_data_uri transcode_image'.split():observe(assets,name)
    if sys.argv[1:]==['--cmyk']:
        ORIGIN='cmyk'
        cmyk()
        return
    os.chdir(BASE)
    suites=['test_image_numeric','test_image_operations','test_public_image_api']
    code=pytest.main(['-q','-p','no:cacheprovider','--basetemp',tempfile.mkdtemp(prefix='pytest-',dir=DST),*[f'tests/{k}.py' for k in suites]])
    if code:sys.exit(code)
    ORIGIN='generated'
    rng=np.random.default_rng(1102)
    numeric(rng)
    codecs(rng)
    cases=[dict(**json.loads(s),tests=tests) for s,tests in ROWS.items()]
    print(len(cases),Counter(item['op']for item in cases))
    (DST/'index.json').write_text(json.dumps(cases,ensure_ascii=False,allow_nan=False))


if __name__=='__main__':
    main()
