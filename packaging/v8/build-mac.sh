#!/usr/bin/env bash
# Архив V8 (rusty_v8 v152.2.0) с патчем arm64-ah-safe-fp.patch для хоста Mac ARM64
# (ADR 143): FP-кодогенерация arm64 — при FPCR.AH=1 биты V8 x64, при AH=0 — родные arm64.
# Использование: packaging/v8/build-mac.sh [каталог исходников]
#   каталог — по умолчанию /Volumes/Untra/tools/v8-src (там rusty_v8/, pybin/, target/).
# Нет rusty_v8/ — клонирует метку v152.2.0 с подмодулями (сеть). Патч накладывается, если
# ещё не наложен (`git -C v8 apply --check`); сборка — `V8_FROM_SOURCE=1 cargo build --release`
# через очередь /Volumes/Untra/tmp/slot. Итог — /Volumes/Untra/tools/v8-cache/librusty_v8.afp.a
# (готовый librusty_v8.a не трогается). Холодная сборка ~40 мин, повторная — инкрементальная.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
src=${1:-/Volumes/Untra/tools/v8-src}
tag=v152.2.0
patch="$here/arm64-ah-safe-fp.patch"
out_dir=/Volumes/Untra/tools/v8-cache
out="$out_dir/librusty_v8.afp.a"
slot=/Volumes/Untra/tmp/slot

[ "$(uname -s)/$(uname -m)" = Darwin/arm64 ] || { echo "только Mac ARM64" >&2; exit 2; }
[ -f "$patch" ] || { echo "нет патча: $patch" >&2; exit 1; }
mkdir -p "$src"
cd "$src"

if [ ! -d rusty_v8/.git ]; then
  git clone --depth 1 --branch "$tag" --recurse-submodules --shallow-submodules \
    https://github.com/denoland/rusty_v8.git rusty_v8
fi
have=$(git -C rusty_v8 describe --tags --exact-match 2>/dev/null || true)
[ "$have" = "$tag" ] || { echo "rusty_v8 не на $tag (сейчас: ${have:-не метка})" >&2; exit 1; }
git -C rusty_v8 submodule update --init --recursive --depth 1

if git -C rusty_v8/v8 apply --reverse --check "$patch" 2>/dev/null; then
  echo "патч уже наложен"
else
  git -C rusty_v8/v8 apply --check "$patch"
  git -C rusty_v8/v8 apply "$patch"
  echo "патч наложен"
fi

# Сборка — как у готового архива: gn-аргументы rusty_v8 по умолчанию и фичи крейта `v8` из
# Cargo.toml рабочей области (v8_enable_pointer_compression: без неё раскладка Smi и снимок
# другие — падают `it::collection`, `snapshot_*`); v8_arm64_ah_safe_fp по умолчанию true.
# Python — свой, если есть (pybin/python3).
# shellcheck disable=SC1091
source "$repo/env.sh"
unset RUSTY_V8_ARCHIVE
if [ -x "$src/pybin/python3" ]; then
  export PATH="$src/pybin:$PATH" PYTHON="$src/pybin/python3"
fi
run=()
[ -x "$slot" ] && run=("$slot")
log="$src/build-afp.log"
echo "сборка, журнал: $log"
if ! (cd rusty_v8 && V8_FROM_SOURCE=1 CARGO_TARGET_DIR="$src/target" ${run[@]+"${run[@]}"} cargo build --release -j 6 \
  --features v8_enable_pointer_compression >"$log" 2>&1); then
  echo "сборка не удалась" >&2
  grep -E 'FAILED|error' "$log" | head -n 20 >&2 || true
  tail -n 20 "$log" >&2
  exit 1
fi

lib="$src/target/release/gn_out/obj/librusty_v8.a"
[ -f "$lib" ] || { echo "нет $lib" >&2; exit 1; }
grep -q '^v8_enable_pointer_compression = true' "$src/target/release/gn_out/args.gn" \
  || { echo "архив без сжатия указателей (args.gn)" >&2; exit 1; }
mkdir -p "$out_dir"
cp "$lib" "$out.tmp"
mv -f "$out.tmp" "$out"
echo "$out"
