#!/usr/bin/env bash
# Копирует эталонные профили Linux и Windows (crates/profile/examples/*-ref.json) и рабочий windows-x64-chrome157.json в пакеты npm и pypi и в контекст Docker.
# Запускать перед сборкой пакетов/образа; копии не коммитятся. Умолчаний нет: выбор — только явный (UNTRA_PROFILE/--profile).
# Использование: sync_profiles.sh [каталог контекста Docker]
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
dests=("$root/packaging/npm/profiles" "$root/packaging/pypi/untra/profiles")
[ $# -ge 1 ] && dests+=("$1/profiles")
for d in "${dests[@]}"; do
  rm -rf "$d"; mkdir -p "$d"
  cp "$root"/crates/profile/examples/*-ref.json "$root"/crates/profile/examples/windows-x64-chrome157.json "$d/"
done
