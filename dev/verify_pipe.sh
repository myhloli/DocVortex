#!/bin/bash
# 从完整文档、残余页及调用前输入三条路径验收 PDF 原生模型。各阶段分批执行，避免同时展开整本的全部证据。
set -euo pipefail
cd "$(dirname "$0")/.."
py="$PWD/output/oracle/venv/bin/python"
export DOCVORTEX_RUNTIME_DIR="$PWD/output/runtime"
groups="vectors containers rasters resplit early_math native_prose page_notes closing spatial_math display_math doc_notes profiles structural breaks assemble paragraphs association risks guards markers boundaries margins text_rules context_rules"
if [[ "${1:-}" == --capture ]]; then
    for group in $groups;do "$py" -IB dev/flash_calls.py "$group";done
    "$py" -IB dev/frozen_pages.py --capture
    "$py" -IB dev/flash_pipe.py --resume
    "$py" -IB dev/flash_models.py --resume
    "$py" -IB dev/flash_predict.py
fi
cargo fmt -p docvortex-flash --check
cargo clippy --locked --all-targets --all-features -p docvortex-flash -- -D warnings
cargo build --locked --release -p docvortex-flash --features validation --example check_flash --example check_pipe --example check_models
cargo build --locked --release -p xtask --example check_predict
# 离线运行验收对象，明确只从清单读取原件和断言。
verify_flash_case(){
    local name="$1"
    shift
    env -i PATH=/nonexistent DOCVORTEX_RUNTIME_DIR="$DOCVORTEX_RUNTIME_DIR" "target/release/examples/check_$name" "$@"
}
for group in $groups;do
    test "$(cat "output/native/pdf/calls/$group-skips.json")" = "[]"
    verify_flash_case flash "$group"
done
verify_flash_case flash frozen_pages
"$py" -IB dev/frozen_pages.py
verify_flash_case predict
verify_flash_case models model,extension,errors,assessments,confidence
verify_flash_case models layout,input,diagnostics,major,model,extension,errors,assessments,confidence
for stages in \
  raw,strong,styles,links,spaces,geometry,reference_headers \
  source,xrepair,marginals,forms,separators \
  early_index,caption_graphics,partitions,protected,strong_filtered,rule_code \
  proposals,tables,classified_tables,background_code,form_images,graphics \
  detached,raster_plan,raster_blocks,claims,unclaimed,reclaimed,derivations \
  native_prose,footnotes,seams,compact,prepared,profiles,classified \
  semantic,formula_input,formulas,canonical,index,sentences,explicit \
  titles,resolved,assembled_rows,text_blocks,paragraphs,absolute,tight \
  bound,ordered,final,output,scripts,layout;do
    verify_flash_case pipe "$stages"
done
