#!/usr/bin/env bash
# Ворота Untra: ./x <имя>. Вывод — не больше 50 строк, код 0 или 1.
set -o pipefail
cd "$(dirname "$0")" || exit 1
# env.sh — кэши и инструменты машины разработки; без него сборка берёт то, что стоит в системе.
# shellcheck disable=SC1091
if [ -f ./env.sh ]; then source ./env.sh || exit 1; fi
if [ -d /Volumes/Untra/tmp ]; then export TMPDIR=/Volumes/Untra/tmp; else export TMPDIR=${TMPDIR:-/tmp}; fi
export PATH="${CARGO_HOME:-$HOME/.cargo}/bin:$PATH"
mkdir -p "$TMPDIR"
# Сборка с нуля в чистой системе: своя сборка и harness ей не нужны.
if [ "$1" = "fresh-build" ]; then shift; exec bash harness/fresh-build.sh "$@"; fi
# ADR 023: вывод полевого состояния признаков идёт от формы по одним исходникам, иначе устаревший
# features.json не дал бы собрать инструмент, который его перевыводит.
if [ "$1" = "collect" ] && [ "$2" = "features" ] && [ "$3" != "--verify" ]; then
  export UNTRA_FIELD_FEATURES=off
fi
# ADR 044, последствия п. 2: ворота на машине не той платформы, что эталон, снимают проверку
# архитектуры профиля явным флагом — только когда платформа ворот задана.
if [ -n "$UNTRA_GATE_PLATFORM" ]; then
  export UNTRA_ALLOW_ARCH_MISMATCH=1
fi
# lint читает исходники и сам зовёт clippy: браузер ему не нужен, а harness в dev с признаком `testing`
# берёт те же сборки js, bindings, dom и page, что и тесты (решение №103).
# capture и show-score с готовым UNTRA_BIN движка тоже не собирают; show-score считает картинки — с оптимизацией.
if [ "$1" = "show-score" ] && [ -n "$UNTRA_BIN" ]; then
  prof=debug build=(--config 'profile.dev.package.untra-harness.opt-level=2' -p untra-harness --features untra-harness/testing)
elif [ "$1" = "lint" ] || { [ "$1" = "capture" ] && [ -n "$UNTRA_BIN" ]; }; then
  prof=debug build=(-p untra-harness --features untra-harness/testing)
else
  prof=release build=(--release -p untra-cli -p untra-harness)
fi
if ! out=$(cargo build --quiet "${build[@]}" 2>&1); then
  echo "сборка не удалась:"
  printf '%s\n' "$out" | tail -n 30
  exit 1
fi
exec "${CARGO_TARGET_DIR:-target}/$prof/untra-harness" "$@"
