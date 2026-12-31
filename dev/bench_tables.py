"""从原始配对验证后的汇总导出 Markdown 数表。文字结论和优化事项另行核实。"""
from argparse import ArgumentParser
from pathlib import Path
from statistics import median
import json

ROOT=Path(__file__).resolve().parents[1]
STAGES={'cold_start_parse':'含进程启动的第一次解析','cold_parse':'第一次解析','analyze':'分析',
        'postprocess':'后处理和素材','parse':'解析合计','render':'Markdown 渲染','write':'写文件',
        'pipeline':'分阶段全链','convert':'直接转换','multi_export':'七种输出合计',
        'tree_rss':'进程树峰值','parent_rss':'主进程峰值','structured_content':'结构化内容'}
GROUPS={'nonpdf':'非 PDF','pdf':'PDF','all':'全部'}


def percent(ratio):
    """按 Rust 相对参照的差值给出符号，负数表示耗时或峰值下降。"""
    return f'{100*(ratio-1):+.2f}%'


def number(value,key):
    """单项计时按毫秒展示，内存统一按二进制 MiB 展示。"""
    return f'{value/1048576:,.2f}' if key.endswith('_rss') else f'{value*1000:,.4f}'


def tables(data):
    """各单件取五轮中位数后再求和，进程峰值不做加法。反序配对单列，不混入首轮。"""
    assert data['forward']==137 and not data['missing_reverse']
    cases={(v['mode'],v['name']):v for v in data['cases']}
    rows=['# macOS ARM64 配对测量','',
          f"共 {data['forward']} 组，另有 {data['reverse']} 组反序复测。合计 {data['pairs']} 对，计时区外校验 {data['checked_files']:,} 次文件内容。",'',
          f"原始记录摘要为 `{data['raw_sha256']}`。负数表示 Rust 耗时或内存减少。", '',
          '## 单进程连续转换','',
          '每组从同一进程处理多份输入。耗时单位为秒，内存单位为 MiB。峰值来自独立一轮进程，表中各行分别取五次中位数。','',
          '|语料|指标|参照|Rust|变化|','|---|---|---:|---:|---:|']
    for name,group in GROUPS.items():
        for mode in ('series','series-rss'):
            test=cases[mode,name]
            for key,stats in test['forward']['metrics'].items():
                unit='s' if mode=='series' else 'MiB'
                div=1 if mode=='series' else 1048576
                rows.append(f"|{group} {len(test['documents'])} 份|{STAGES[key]} ({unit})|"
                            f"{stats['oracle']/div:.3f}|{stats['rust']/div:.3f}|{percent(stats['ratio'])}|")
    rows.extend(['','## 单份文档与重复导出','',
                 '两端各自取每份文件的中位耗时，再按语料求和，单位为秒。每个阶段单独统计，取中位数后各阶段之和可能不等于整链。逐件变化中位数对每份文件赋予相同权重。','',
                 '|语料|阶段|件数|参照|Rust|总变化|逐件变化中位数|首轮回退超过 5% 的件数|',
                 '|---|---|---:|---:|---:|---:|---:|---:|'])
    for suite in ('single/nonpdf','single/pdf','single/all','render/all'):
        label='Bundle' if suite.startswith('render') else GROUPS[suite.split('/')[1]]
        for key,v in data['groups'][suite].items():
            rows.append(f"|{label}|{STAGES.get(key,key)}|{v['samples']}|{v['sum_oracle']:.4f}|{v['sum_rust']:.4f}|"
                        f"{percent(v['sum_rust']/v['sum_oracle'])}|{percent(v['median_ratio'])}|{v['above_threshold']}|")
    rows.extend(['','## 单件转换内存','',
                 '单位为 MiB。先对每份文件的五轮峰值取中位数，再列出该组所有文件中位数的中位数和最大值。两端最大值可能来自不同文件。','',
                 '|语料|指标|参照中位|Rust 中位|参照最大|Rust 最大|逐件变化中位数|',
                 '|---|---|---:|---:|---:|---:|---:|'])
    for name,group in GROUPS.items():
        for key in ('parent_rss','tree_rss'):
            samples=[cases['memory',file]['forward']['metrics'][key] for file in cases['series',name]['documents']]
            cols=[f'{func(v[side] for v in samples)/1048576:.2f}'for func in (median,max)for side in ('oracle','rust')]
            rows.append(f"|{group}|{STAGES[key]}|"+'|'.join(cols)+f"|{percent(median(v['ratio'] for v in samples))}|")
    rows.extend(['','## 反序复测','',
                 '只要首轮任一指标越过 5% 线，该组所有阶段都再测五对。下表包括仅在复测中越线的阶段。耗时为毫秒，内存为 MiB。','',
                 '|测量|输入|指标|参照|Rust|变化|反序参照|反序 Rust|反序变化|',
                 '|---|---|---|---:|---:|---:|---:|---:|---:|'])
    for token in data['flagged']+data['reverse_only']:
        mode,name,key=token.split('/')
        test=cases[mode,name]
        cols=[]
        for phase in ('forward','reverse'):
            row=test[phase]['metrics'][key]
            cols.extend([number(row['oracle'],key),number(row['rust'],key),percent(row['ratio'])])
        rows.append(f"|{mode}|{name}|{STAGES.get(key,key)}|"+'|'.join(cols)+'|')
    if not data['flagged']:
        rows.append('|无|无|无|—|—|—|—|—|—|')
    return '\n'.join(rows)+'\n'


def main():
    """默认输出当前报告；校验模式要求逐字节一致。"""
    parser=ArgumentParser(description=__doc__)
    parser.add_argument('--check',action='store_true')
    parser.add_argument('--initial',action='store_true')
    args=parser.parse_args()
    name='performance-'+('initial-' if args.initial else '')+'macos-arm64'
    source=ROOT/'migration'/(name+'.json')
    dest=source.with_suffix('.md')
    text=tables(json.loads(source.read_bytes()))
    if args.check:assert dest.read_text()==text
    else:dest.write_text(text)
    print(dest)


if __name__=='__main__':
    main()
