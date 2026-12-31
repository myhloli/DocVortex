"""锁定 v0.11.2 全量测试身份，区分原版结果、替换内核的观测、实际差分输入和领域归属。"""
from collections import Counter, defaultdict
from hashlib import sha256
from pathlib import Path
import json
import sys

ROOT = Path(__file__).resolve().parents[1]
MATRIX = ROOT/'migration/test-matrix.json'
BASE = 'f92089f75d120f42763d81d5b61a071288025e72'
REPORTS = {
    'control':'output/oracle/control.json',
    'expanded':'output/oracle/expanded.json',
    'adapter':'output/native-compat/all.json',
}
INDEX = 'output/m8-test-links.json'
DRAW = ('tests/unittest/test_captioned_repeated_rasters.py', 'test_libreoffice_neighbour_caption_owners', 'failure')
FONT = ('tests/test_native_font_runtime.py', 'test_native_font_callback_and_diagnostics_do_not_deadlock', 'failure')

# 领域仅决定去哪里核实 Rust 的对应能力，和是否实际观测到该编号是两个独立维度。
AREAS = {
    'distribution': ('cli', 'check_delivery.py check_consumer.py notices.py'),
    'engineering': ('xtask', 'verify_history.sh test_links.py'),
    'bench': ('xtask', 'bench_pair.py bench_report.py'),
    'sdk': ('sdk cli', 'verify_sdk.sh check_cli.py public_probe.py'),
    'schema': ('schema common', 'verify_m2.sh schema_cases.py'),
    'resources': ('common formats', 'verify_m2.sh verify_metadata.sh verify_ort.sh'),
    'post': ('common', 'verify_m2.sh post_reference.py'),
    'output': ('render', 'verify_m3.sh verify_history.sh'),
    'pdf-output': ('render', 'verify_m3.sh layout_pages.py pdf_readback.py'),
    'web': ('formats', 'verify_m4.sh'),
    'delimited': ('formats', 'verify_m2.sh'),
    'office': ('office formats', 'verify_m5.sh'),
    'ofd': ('ofd core', 'verify_ofd.sh'),
    'image': ('image', 'verify_image.sh'),
    'long': ('pagination pdf', 'verify_pagination.sh verify_long.sh'),
    'kernel': ('core pdfium', 'verify_native.sh legacy_core.py'),
    'pdf': ('pdf pdfium', 'verify_pdf.sh verify_pdf_sdk.sh'),
    'table': ('flash core', 'verify_tables.sh verify_regions.sh'),
    'flash': ('flash', 'verify_pipe.sh verify_evidence.sh verify_tagged.sh verify_history.sh'),
}


def read(path):
    """按项目相对路径读入已完成的验证记录。"""
    return json.loads((ROOT/path).read_bytes())


def area(suite):
    """按原测试对象映射到新的主责模块，构建与发布等工具单列。"""
    key = Path(suite).stem.removeprefix('test_')
    if key.startswith(('benchmark_', 'nonpdf_benchmark', 'long_image_benchmark')):
        return 'bench'
    if key.startswith(('ci_', 'release_', 'native_build_', 'native_wheel_', 'nonpdf_wheel_', 'runtime_dependencies')):
        return 'distribution'
    if key.startswith(('architecture', 'backend_architecture', 'history_geometry_tools', 'xdist_', 'score_',
                       'flash_corpus_', 'flash_recheck_report', 'flash_bbox_grid_', 'flash_layout_replication_gt',
                       'long_image_annotations', 'long_image_pagination_tools', 'shared_boundaries', 'refactor_')):
        return 'engineering'
    if key in ('flash_iwork','flash_numbers','flash_pages'):
        return 'office'
    if key=='flash_csv':
        return 'delimited'
    if key=='html_namespace':
        return 'web'
    if key in ('pdf_table_round2','pdf_table_cache','pdf_structured_tables','pdf_title_space','render_pdf_pagination'):
        return 'pdf-output'
    if key in ('pdf_adaptive_raster','pdf_unicode_fallback','pdf_unicode_map_errors','pdf_text_dedup','pdf_object_clipping'):
        return 'pdf'
    if key in ('pdf_grouped_tables','pdf_banded_rowspan'):
        return 'table'
    if key.startswith(('native_pdf_table', 'native_table_performance', 'flash_table_', 'flash_perfect_tables')):
        return 'table'
    if key.startswith(('compute_backend', 'native_', 'rule_')):
        return 'kernel'
    if key == 'docx_table':
        return 'output'
    if key.startswith(('middle_json_export', 'public_export_api', 'epub_render', 'export_', 'render', 'structured_content',
                       'docx_render', 'docx_math', 'docx_assets', 'formula_exports', 'markdown_', 'latex_', 'html_',
                       'svg_raster', 'emfplus_', 'visual_asset_failures')):
        return 'output'
    if key.startswith(('pdf_cjk_', 'pdf_paragraph_cache', 'pdf_diagnostic_levels', 'pdf_formula_layout',
                       'pdf_title_font_plan', 'pdf_render_diagnostics', 'pdf_original_layout')) or key == 'pdf_render':
        return 'pdf-output'
    if key.startswith(('image_pagination', 'streaming_png_', 'single_image_', 'wide_folds', 'pdf_pagination')):
        return 'long'
    if key.startswith(('public_image_', 'image_')):
        return 'image'
    if key.startswith(('flash_ofd', 'ofd_')):
        return 'ofd'
    if key.startswith(('flash_html', 'flash_markup', 'flash_tex', 'flash_epub', 'flash_mhtml', 'epub_')):
        return 'web'
    if key.startswith(('flash_docx', 'flash_image_mtef', 'flash_legacy', 'flash_mtef', 'flash_odf', 'flash_office',
                       'flash_ooxml', 'flash_rtf', 'flash_spreadsheet', 'flash_wps', 'docx_', 'xls', 'rtf_', 'office_',
                       'odf_', 'word_', 'legacy_', 'spreadsheet_', 'ooxml_')):
        return 'office'
    if key.startswith(('detection_', 'guess_', 'document_metadata', 'magika_')):
        return 'resources'
    if key.startswith(('table_', 'text_', 'postprocess_', 'generated_cjk', 'ligature_', 'symbol_fonts')):
        return 'post'
    if key.startswith(('brand_protocol', 'document_envelope', 'geometry_api', 'validated_geometry', 'middle_json', 'model_json')):
        return 'schema'
    if key.startswith(('pdf_classify', 'pdf_analysis', 'pdf_bitmap', 'pdf_document', 'pdf_font_runtime', 'pdf_render_pool',
                       'pdf_render_session', 'pdf_rewrite_', 'pdf_ocr_', 'pdf_snapshot', 'pdf_structure', 'pdfium_',
                       'pdf_object_bridge', 'system_font_pdf', 'pdf_drawing_lines', 'pdf_visualization')):
        return 'pdf'
    if key.startswith(('cli_', 'complete_pipeline', 'converter_lifecycle', 'format_matrix', 'public_pipeline',
                       'backend_block_object', 'model_tape', 'flash_model')):
        return 'sdk'
    if key.startswith(('flash_', 'pdf_', 'form_', 'captioned_', 'coincident_', 'confirmed_', 'covered_', 'deferred_',
                       'hybrid_', 'raster_', 'visual_annotation_', 'mixed_font_')):
        return 'flash'
    raise ValueError(suite)


def verify_reference(reports, expected):
    """只接纳已明确查证的既有异常。两条地图原件回归均须实际执行。"""
    for key, report in reports.items():
        identity = report['identity']['reference'] if key == 'adapter' else report['baseline']
        assert identity == BASE
        assert {s:sum(v['totals'].values()) for s,v in report['suites'].items()} == expected
        combined = Counter()
        other = set()
        for name, rec in report['suites'].items():
            combined.update(rec['totals'])
            other.update((name, item['case'], item['status']) for item in rec['other'])
        assert combined == report['totals'] and len(other) + combined['passed'] == sum(expected.values())
        if key == 'control':
            assert report['code'] == 0 and combined['passed'] >= 16939 and all(t[2] == 'skipped' for t in other)
        else:
            known = {DRAW, FONT} if key == 'adapter' else {DRAW}
            assert other == known, (key, other)
            assert report['code'] == 1
    for name, files in reports['adapter']['identity']['crates'].items():
        root = ROOT/'crates'/name
        assert {str(p.relative_to(root)):sha256(p.read_bytes()).hexdigest()
                for p in [root/'Cargo.toml', *root.rglob('*.rs')]} == files, name


def counts(ids, inputs, calls):
    """独立计数调用交集，避免将同一测试的多个阶段或两类证据相加。"""
    direct, native = ids & inputs, ids & calls
    return dict(input=len(direct), kernel=len(native), both=len(direct & native), union=len(direct | native),
                no_observed_call=len(ids - direct - native))


def build():
    """按收集日志建立全量清单，同时绑定三套 JUnit 汇总和具体输入的可查路径。"""
    ids = {line for line in (ROOT/'output/oracle/collect.log').read_text().splitlines()
           if line.startswith('tests/') and '::' in line}
    by_file = defaultdict(set)
    for test in ids:
        by_file[test.split('::')[0]].add(test)
    assert len(ids) == 16958 and len(by_file) == 407
    expected = {name:len(tests) for name,tests in by_file.items()}
    reports = {k:read(p) for k,p in REPORTS.items()}
    verify_reference(reports, expected)
    links = read(INDEX)
    inputs, calls = set(links['tests']), set(reports['adapter']['calls'])
    assert links['nodeids'] == len(ids) and not links['unmatched_capture_labels']
    assert inputs <= ids and calls <= ids
    assert all(links['tests'].values()) and all(reports['adapter']['calls'].values())
    suites = []
    totals = defaultdict(Counter)
    for suite, tests in sorted(by_file.items()):
        category = area(suite)
        sources, drivers = AREAS[category]
        paths = ['crates/' + ('docvortex' if k=='sdk' else 'xtask' if k=='xtask' else 'docvortex-'+k)
                 for k in sources.split()]
        checks = ['dev/'+name for name in drivers.split()]
        assert all((ROOT/p).exists() for p in [*paths, *checks]), suite
        hits = counts(tests, inputs, calls)
        totals[category].update(hits | dict(suites=1, cases=len(tests)))
        observations = {k:rec['suites'][suite]['totals'] for k,rec in reports.items()}
        state = 'observed' if hits['union'] == len(tests) else 'partly_observed' if hits['union'] else 'mapped'
        suites.append(dict(suite=suite, cases=len(tests), state=state, domain=category, rust=paths, evidence=checks,
                           runs=observations, observations=hits, input_sources=links['summary'].get(suite,{})))
    return dict(baseline=BASE, total=len(ids), evidence=REPORTS | dict(input_index=INDEX),
                runs={k:rec['totals'] for k,rec in reports.items()},
                observations=counts(ids, inputs, calls), domains=dict(sorted(totals.items())), suites=suites)


def main():
    """只有整份映射构造成功才写盘，检查模式验证清单与原始证据保持一致。"""
    report = build()
    if '--check' in sys.argv:
        assert report == read(MATRIX)
    else:
        tmp = MATRIX.with_suffix('.tmp')
        tmp.write_text(json.dumps(report, ensure_ascii=False, indent=1) + '\n')
        tmp.replace(MATRIX)
    print(len(report['suites']), 'suites', report['total'], 'cases', report['observations'])
    print(Counter(row['state'] for row in report['suites']))


if __name__ == '__main__':
    main()
