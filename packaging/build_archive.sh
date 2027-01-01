#!/usr/bin/env bash
# Локальная сборка релизного архива: untra-v<версия>-<target>.tar.gz с файлом `untra` в корне,
# для x86_64-pc-windows-msvc — .zip с файлами `untra.exe` (загрузчик) и `untra.dll` (движок, ADR 130). Рядом с бинарником — `chromium-data/`: таблицы
# агента с лицензиями, которые он читает с диска (ADR 040 п. 1); без них страница не открывается.
# Использование: build_archive.sh <версия> <target> <путь к бинарнику> <выходной каталог>
# Для windows `untra.dll` берётся из каталога бинарника (рядом с untra.exe); нет её — ошибка, не пропуск.
# Пара обязана быть из одной сборки с заданным UNTRA_BUILD_ID: метки в файлах сверяются, `dev` отвергается.
# Ничего не публикует. После сборки архивов всех целей: gen_checksums.py <версия> <каталог>.
set -euo pipefail
[ $# -eq 4 ] || { echo "использование: $0 <версия> <target> <бинарник> <каталог>" >&2; exit 2; }
version=$1 target=$2 binary=$3 out=$4
case $target in
  aarch64-apple-darwin|x86_64-apple-darwin|aarch64-unknown-linux-gnu|x86_64-unknown-linux-gnu) ;;
  x86_64-pc-windows-msvc) ;;
  *) echo "неизвестная цель: $target" >&2; exit 2 ;;
esac
[ -f "$binary" ] && { [ -x "$binary" ] || [ "$target" = x86_64-pc-windows-msvc ]; } || { echo "нет исполняемого файла: $binary" >&2; exit 1; }
mkdir -p "$out"
data=$(cd "$(dirname "$0")/../third_party/chromium-data" && pwd)
res=third_party/blink/renderer/core/html/resources
stage=$(mktemp -d "$out/.stage.XXXXXX")
trap 'rm -rf "$stage"' EXIT
mkdir -p "$stage/chromium-data/$res"
install -m 0644 "$data/LICENSE" "$stage/chromium-data/"
install -m 0644 "$data/$res"/*.css "$data/$res/LICENSE-LGPL-2" "$stage/chromium-data/$res/"
find "$stage/chromium-data" -type d -exec chmod 0755 {} +
if [ "$target" = x86_64-pc-windows-msvc ]; then
  dll="$(dirname "$binary")/untra.dll"
  [ -f "$dll" ] || { echo "нет untra.dll рядом с $binary: поставка Windows — пара untra.exe + untra.dll (ADR 130)" >&2; exit 1; }
  # PE: untra.exe — исполняемый файл меньше 1 МиБ (загрузчик, не прежний цельный exe), untra.dll — образ с признаком DLL.
  python3 -I - "$binary" "$dll" <<'PY' || exit 1
import mmap, os, re, struct, sys
def pe_flags(path):
    b = open(path, 'rb').read(4096)
    if b[:2] != b'MZ':
        sys.exit('не PE: ' + path)
    off = struct.unpack_from('<I', b, 0x3c)[0]
    if b[off:off + 4] != b'PE\0\0':
        sys.exit('нет сигнатуры PE: ' + path)
    return struct.unpack_from('<H', b, off + 22)[0]
exe, dll = sys.argv[1:3]
if pe_flags(exe) & 0x2000:
    sys.exit('untra.exe — это DLL: ' + exe)
if not pe_flags(dll) & 0x2000:
    sys.exit('untra.dll без признака DLL: ' + dll)
if os.path.getsize(exe) >= 1 << 20:
    sys.exit('untra.exe не меньше 1 МиБ: это не загрузчик (ADR 130): ' + exe)
# Метка сборки (STAMP в crates/launcher/src/lib.rs): разные метки загрузчик отвергнет у пользователя кодом 127.
def build(path):
    with open(path, 'rb') as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as m:
        found = {x.group(1).decode() for x in re.finditer(rb'untra-build:([0-9A-Za-z.-]+\+[0-9A-Za-z._-]+)\0', m)}
    if len(found) != 1:
        sys.exit(f'{path}: меток сборки {len(found)}, нужна одна: {sorted(found)}')
    return found.pop()
exe_build, dll_build = build(exe), build(dll)
if exe_build != dll_build:
    sys.exit(f'untra.exe и untra.dll из разных сборок: {exe_build} и {dll_build}')
if exe_build.split('+', 1)[1] == 'dev':
    sys.exit('сборка без UNTRA_BUILD_ID (dev) не поставляется: ' + exe_build)
PY
  archive="$out/untra-v$version-$target.zip"
  # Детерминированно: время записи 1980-01-01 (наименьшее в zip), одни и те же права и степень сжатия.
  install -m 0755 "$binary" "$stage/untra.exe"
  install -m 0644 "$dll" "$stage/untra.dll"
  python3 -I - "$stage" "$archive" <<'PY'
import os, pathlib, sys, zipfile
stage, dst = pathlib.Path(sys.argv[1]), sys.argv[2]
tmp = dst + '.tmp'
with zipfile.ZipFile(tmp, 'w') as z:
    for f in sorted(p for p in stage.rglob('*') if p.is_file()):
        name = f.relative_to(stage).as_posix()
        info = zipfile.ZipInfo(name, (1980, 1, 1, 0, 0, 0))
        mode = 0o755 if name == 'untra.exe' else 0o644
        info.compress_type, info.external_attr, info.create_system = zipfile.ZIP_DEFLATED, mode << 16, 3
        z.writestr(info, f.read_bytes(), compresslevel=9)
os.replace(tmp, dst)
PY
  echo "$archive"
  exit 0
fi
install -m 0755 "$binary" "$stage/untra"
archive="$out/untra-v$version-$target.tar.gz"
# Детерминированно: порядок, владелец, mtime фиксированы; gzip без имени и времени.
tar --sort=name --owner=0 --group=0 --numeric-owner --mtime='@0' -cf - -C "$stage" untra chromium-data | gzip -n -9 > "$archive"
echo "$archive"
