"""按标签版提供的哈希验签额外原件。只复制通过验签的文件，不存档个人语料目录或无关内容。"""
from pathlib import Path
from hashlib import sha256,file_digest
import sys,gzip,json,subprocess,os,tempfile
ROOT=Path(__file__).resolve().parents[1]
BASE=ROOT/'output/oracle/source'
P=BASE/'tests/fixtures'
DST=ROOT/'output/native/pdf/public'
DST.mkdir(exist_ok=True,parents=True)
ENV={
    'leica':'LEICA_COURRIER_109','rogers':'ROGERS_2013_ANNUAL_REPORT','bsh-siemens':'BSH_SIEMENS',
    'sogeti-brand':'SOGETI_BRAND','eagle-eye-brand':'EAGLE_EYE_BRAND','internvl':'INTERNVL_PDF',
    'sandag':'SANDAG_PDF','rrt':'RRT_ALGORITHM_PDF','draw':'LIBREOFFICE_DRAW_GUIDE','thunderstormpreparedness':'NWS_GUIDE',
}
SOURCES=json.loads((P/'flash_r19_public_source_regressions.json').read_bytes())
SOURCES['thunderstormpreparedness']=json.loads((P/'flash_r21_callout_underlay.json').read_bytes())
for file,labels in [('r15_graphic_holdout',['sandag']),('r19_visual_ownership_difficulty',['bsh-siemens','sogeti-brand']),('r20_visual_ownership',['eagle-eye-brand'])]:
    sources=json.loads(gzip.decompress((P/('flash_layout_gt_'+file+'_v1.json.gz')).read_bytes()))['sources']
    for label in labels:SOURCES[label]=sources[label]
# RRT 先核对指定页的版面、公式和标题，再固定实际下载的原件指纹。其他原件由仓库测试或标注提供指纹。
SOURCES.update(rrt=dict(sha256='00f328f865c516ba7de2d80112a6e9adfb020db47f99317dc9152890d02c0df0',
                         source_url='https://arxiv.org/pdf/1704.00264'),
               internvl=dict(sha256='a948f7499c06b8a6cb0073149f1b8f41d3acd10c4bb29fe79f250806f32e5fab'),
               draw=dict(source_url='https://books.libreoffice.org/en/DG75/DG75-DrawGuide.pdf',sha256='acc41bb2ddd44224d6baac834311cd92b254a8f59ed244a1eab55b97984fd5c4'))


def accept(label,data):
    """仅接受原件哈希吻合的下载或本机副本。"""
    if sha256(data).hexdigest()!=SOURCES[label]['sha256']:return False
    target=DST/(label+'.pdf')
    if not target.exists():target.write_bytes(data)
    print('verified',label,len(data),flush=True)
    return True


def local(roots):
    """扫描用户指定的语料库，记录整件哈希命中和明确含有目标文档标识的路径。"""
    expected={v['sha256']:k for k,v in SOURCES.items()}
    n=0
    for folder in roots:
        for p in Path(folder).rglob('*'):
            if p.suffix.lower()!='.pdf' or p.is_symlink() or not p.is_file():continue
            try:data=p.read_bytes()
            except OSError:continue
            n+=1
            if label:=expected.get(sha256(data).hexdigest()):accept(label,data)
            if b'sandag.maps.arcgis.com' in data or b'Bike Map Legend'in data or b'SANDAG'in data or b'path planning' in data[:16384] and b'RRT' in data[:16384]:
                print('check',sha256(data).hexdigest(),flush=True)
    print('checked',n,flush=True)


def fetch():
    """按固定用例自带的原始 URL 获取文件，内容变化时明确拒收。"""
    for k,v in reversed(SOURCES.items()):
        if 'source_url'not in v:continue
        if (DST/(k+'.pdf')).exists() and accept(k,(DST/(k+'.pdf')).read_bytes()):continue
        print(k,v['source_url'],flush=True)
        r=subprocess.run(['curl','--proto','=https','--proto-redir','=https','--retry','1','--max-time','150','-fsSL',v['source_url']],stdout=subprocess.PIPE)
        if r.returncode or not accept(k,r.stdout):print('unavailable',k,len(r.stdout),sha256(r.stdout).hexdigest(),flush=True)


def regional_map():
    """仅提取原链接在 2023 年 9 月的单条公开归档，依次校验压缩记录、响应目标和原版 PDF 摘要。"""
    filename='crawl-data/CC-MAIN-2023-40/segments/1695233505362.29/warc/CC-MAIN-20230921073711-20230921103711-00525.warc.gz'
    archive=ROOT/'output/downloads/sandag-20230921.warc.gz'
    if not archive.exists():
        data=subprocess.check_output(['curl','-qfsS','--proto','=https','--retry','2','--max-time','90',
                   '--max-filesize','546996','--range','1088750386-1089297381','https://data.commoncrawl.org/'+filename])
    else:
        data=archive.read_bytes()
    assert len(data)==546996 and sha256(data).hexdigest()=='4353a7861bdf6d574fa965072a369c24ff21f6508ebdc8dfd5b7be6cb77a9879'
    record,header,payload=gzip.decompress(data).split(b'\r\n\r\n',2)
    assert b'WARC-Type: response' in record.splitlines()
    assert b'WARC-Target-URI: '+SOURCES['sandag']['source_url'].encode() in record.splitlines()
    assert header.startswith(b'HTTP/1.1 200 OK') and payload.endswith(b'\r\n\r\n')
    assert len(payload)==620229+4 and accept('sandag',payload[:-4])
    if not archive.exists():
        archive.parent.mkdir(parents=True,exist_ok=True)
        archive.write_bytes(data)
    assert (DST/'sandag.pdf').read_bytes()==payload[:-4]


def configured():
    """提供已验签文件的路径，允许外部另行指定按公开内容检查的两份原件。"""
    env={}
    for k,name in ENV.items():
        p=DST/(k+'.pdf')
        if not p.is_file():continue
        if k in SOURCES:
            with p.open('rb')as f:assert file_digest(f,'sha256').hexdigest()==SOURCES[k]['sha256']
        env['DOCVORTEX_'+(''if k=='sandag'else 'TEST_')+name]=str(p)
    return env


if __name__=='__main__':
    if sys.argv[1]=='sandag':regional_map()
    elif sys.argv[1]=='fetch':fetch()
    elif sys.argv[1]=='local':local(sys.argv[2:])
    elif sys.argv[1]=='env':
        for k,v in configured().items():print(k+'='+v)
