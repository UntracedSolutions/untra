#!/usr/bin/env bash
# Измеритель растра canvas (measure.py): собирает untra, рисует сцены fp.js профилем Windows и
# печатает по 16 сценам число отличающихся пикселей (и макс. отклонение) против PNG Chrome 157
# Windows по классам GPU: nvidia-graphite, amd-graphite, nogpu.
# Запуск из корня worktree после `source env.sh`: /Volumes/Untra/tmp/slot crates/gfx/tests/gpu/measure.sh [профиль...]
# Без аргументов — crates/profile/examples/windows-x64-cft157-ref.json. Шрифты — UNTRA_FONTS_DIR
# (по умолчанию /mnt/c/Windows/Fonts). MEASURE_KEEP=<каталог> — сохранить свои PNG (<метка>/<сцена>.png).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
here=crates/gfx/tests/gpu
tmp=${TMPDIR:-/Volumes/Untra/tmp}/gpu-measure.$$
mkdir -p "$tmp"
trap 'rm -rf "$tmp"' EXIT
python3 -I "$here/measure.py" js harness/collect/fp.js "$tmp/scenes.js"
cargo build --release --quiet -p untra-cli
[ $# -gt 0 ] || set -- crates/profile/examples/windows-x64-cft157-ref.json
for prof in "$@"; do
  UNTRA_FONTS_DIR=${UNTRA_FONTS_DIR:-/mnt/c/Windows/Fonts} UNTRA_GATE_PLATFORM=windows-x64 UNTRA_ALLOW_ARCH_MISMATCH=1 \
    "${CARGO_TARGET_DIR:-target}/release/untra" run harness/pages/fp.html --url http://127.0.0.1/fp.html \
    --profile "$prof" --eval "$(cat "$tmp/scenes.js")" > "$tmp/out.json" 2> "$tmp/err.txt" ||
    { tail -n 5 "$tmp/err.txt"; exit 1; }
  MEASURE_KEEP=${MEASURE_KEEP:-} python3 -I "$here/measure.py" cmp "$tmp/out.json" "$(basename "$prof" .json)"
done
