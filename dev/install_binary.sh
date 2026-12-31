#!/bin/sh
# 先在目标目录建立新文件再原子替换。避免复用 macOS 仍缓存旧签名的可执行文件节点。
set -eu
test "$#" = 2
source_binary=$1
target_binary=$2
test -x "$source_binary"
test ! -d "$target_binary"
temporary=$(mktemp "$target_binary.staging.XXXXXX")
trap 'rm -f "$temporary"' EXIT
cp -p "$source_binary" "$temporary"
cmp "$source_binary" "$temporary"
if [ "$(uname -s)" = Darwin ];then
    codesign --verify "$temporary"
fi
mv -f "$temporary" "$target_binary"
