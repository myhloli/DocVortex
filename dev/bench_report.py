"""从原始配对数据重建 M8 报告。缺测、换程序、缺反序、缺旁文件或手改汇总都不能通过。"""
from argparse import ArgumentParser
from collections import Counter, defaultdict
from hashlib import sha256
from math import isclose, isfinite
from pathlib import Path
from statistics import median
import json
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import bench_pair as bench

RENDER = 'markdown html latex docx epub structured_content pdf'.split()
FIELDS = {
    'single': 'cold_parse analyze postprocess parse render write pipeline convert cold_start_parse'.split(),
    'render': RENDER + ['multi_export'],
    'series': ['convert'],
    'memory': ['parent_rss', 'tree_rss'],
    'series-rss': ['parent_rss', 'tree_rss'],
}
COUNT = 5


def check_side(data, side, mode, names, expected):
    """验证每一端的计量单位、耗时闭合、连续文档分项、进程树与文件数。"""
    rows, stats, samples = data['rows'], data['metrics'], data['sampling']
    assert len(rows) == len(names) and set(stats) == set(FIELDS[mode])
    assert all(0 < v and isfinite(v) for v in stats.values())
    if mode == 'render':
        files = 0
    else:
        files = sum(len(expected[k][side]) for k in names) * (2 if mode == 'single' else 1)
    assert data['files'] == files
    memory = mode in ('memory', 'series-rss')
    fields = {'convert'} if memory else set(stats) - {'cold_start_parse'}
    for row in rows:
        assert set(row) == fields and all(0 < v and isfinite(v) for v in row.values())
        if mode == 'single':
            assert stats['cold_start_parse'] >= row['cold_parse']
            assert isclose(row['analyze'] + row['postprocess'], row['parse'])
            assert isclose(row['parse'] + row['render'] + row['write'], row['pipeline'])
        elif mode == 'render':
            assert isclose(row['multi_export'], sum(row[k] for k in RENDER))
    if memory:
        assert samples['samples'] > 0
        if not samples['peaks']:
            # 小 CSV/TSV 仅在当前进程运行，首个采样周期内已退出。峰值取 wait4 的完整生命周期值。
            assert mode == 'memory' and side == 'B' and names[0] in ('fixture-csv','fixture-tsv')
            assert samples['tree'] == 0 and samples['samples'] == 1
        else:
            assert str(samples['parent']) in samples['peaks']
        assert stats['tree_rss'] == max(stats['parent_rss'], samples['tree'])
        assert samples['tree'] >= max(samples['peaks'].values(), default=0)
    else:
        assert samples == dict(tree=0, samples=0, peaks={})
        assert all(sum(row[k] for row in rows) == stats[k] for k in fields)


def rebuild(output, record, phase, expected, hasher):
    """只从完整的五个配对重新生成中位数，用文件名与内容摘要固定原始样本。"""
    mode, name = record['mode'], record['name']
    pairs = []
    wait4_only = Counter()
    for i in range(COUNT):
        path = output/'raw'/mode/name/f'{phase}-{i}.json'
        pair = bench.read(path)
        assert (pair['mode'], pair['name'], pair['documents']) == (mode, name, record['documents'])
        assert pair['order'] == ('BA' if (i + (phase == 'reverse')) % 2 else 'AB')
        for side in 'AB':
            check_side(pair[side], side, mode, record['documents'], expected)
            if mode in ('memory','series-rss') and not pair[side]['sampling']['peaks']:
                wait4_only[side] += 1
        hasher.update((path.relative_to(output).as_posix() + ' ' + bench.digest(path) + '\n').encode())
        pairs.append(pair)
    result = bench.reduce_pairs(pairs)
    assert record[phase] == result, (mode, name, phase)
    if wait4_only:
        record.setdefault('wait4_only', {})[phase] = dict(wait4_only)
    return result


def summarize(output, partial=False):
    """按每份文档、每个阶段判定回退，禁止用整体加速抵消单项。汇总只使用首轮。"""
    meta = bench.read(output/'environment.json')
    assert meta == bench.identity() | dict(count=COUNT)
    jobs = bench.cases()
    assert len(jobs) == 137
    expected = bench.read(bench.PRE/'expectations.json')
    assert all(sum(len(v[s]) for v in expected.values()) == 936 for s in 'AB')
    groups = defaultdict(lambda: defaultdict(list))
    confirmed, reversed_only, pending, results = [], [], [], []
    flagged, raw, checked, repeats = [], sha256(), 0, 0
    docs = bench.read(bench.PRE/'inputs.json')
    for (mode, name), items in jobs.items():
        path = output/'cases'/mode/f'{name}.json'
        if partial and not path.exists():
            continue
        record = bench.read(path)
        names = [item['key'] for item in items]
        assert (record['mode'], record['name'], record['documents']) == (mode, name, names)
        first = rebuild(output, record, 'forward', expected, raw)
        checked += first['checked_files']
        group = docs[name]['group'] if mode in ('single', 'memory') else name if mode.startswith('series') else 'all'
        label = mode + '/' + name
        for metric, row in first['metrics'].items():
            for scope in ([group, 'all'] if mode in ('single', 'memory') else [group]):
                groups[mode + '/' + scope][metric].append(row)
        flagged.extend(label + '/' + key for key in first['regressions'])
        if 'reverse' in record:
            assert first['regressions']
            second = rebuild(output, record, 'reverse', expected, raw)
            checked += second['checked_files']
            repeats += 1
            for key in second['regressions']:
                target = confirmed if key in first['regressions'] else reversed_only
                target.append(label + '/' + key)
        elif first['regressions']:
            pending.append(label)
        results.append(record)
    stats = {}
    for group, fields in groups.items():
        stats[group] = {
            key: dict(samples=len(rows), median_ratio=median(v['ratio'] for v in rows),
                      sum_oracle=sum(v['oracle'] for v in rows), sum_rust=sum(v['rust'] for v in rows),
                      above_threshold=sum(v['ratio'] > bench.THRESHOLD for v in rows))
            for key, rows in fields.items()
        }
    pairs = (len(results) + repeats) * COUNT
    if not partial:
        assert len(results) == 137 and not pending
        assert len(list((output/'raw').glob('*/*/*.json'))) == pairs
        assert len(list((output/'cases').glob('*/*.json'))) == len(results)
    return dict(environment=meta, units={'time':'seconds', 'rss':'bytes'}, groups=stats,
                forward=len(results), reverse=repeats, pairs=pairs, checked_files=checked,
                raw_sha256=raw.hexdigest(), flagged=flagged, confirmed=confirmed, reverse_only=reversed_only,
                missing_reverse=pending, cases=results)


def main():
    """预览只输出进度，正式结果写入独立清单，核验模式不覆盖任何结果。"""
    parser = ArgumentParser(description=__doc__)
    parser.add_argument('output', nargs='?', type=Path, default=bench.ROOT/'output/M8-performance')
    mutually = parser.add_mutually_exclusive_group()
    mutually.add_argument('--partial', action='store_true')
    mutually.add_argument('--check', action='store_true')
    args = parser.parse_args()
    report = summarize(args.output, args.partial)
    print({k:report[k] for k in ('forward','reverse','pairs','checked_files')})
    for group in ('flagged','confirmed','reverse_only','missing_reverse'):
        print(group, len(report[group]), dict(Counter(s.split('/')[-1] for s in report[group])))
    if args.partial:
        return
    path = bench.ROOT/'migration/performance-macos-arm64.json'
    if args.check:
        assert report == json.loads(path.read_bytes())
    else:
        bench.save(path, report)
    print('validated', path, report['raw_sha256'])


if __name__ == '__main__':
    main()
