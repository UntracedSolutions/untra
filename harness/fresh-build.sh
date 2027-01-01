#!/usr/bin/env bash
# ./x fresh-build [дерево git] — сборка с нуля в чистой Ubuntu 24.04 по шагам из docs/usage.md («### Linux»).
# Внутри только выгрузка `git archive <дерево>` (по умолчанию HEAD; перед публикацией — публикуемое дерево) и то, что ставят сами шаги. Docker, а без него — bubblewrap.
# FRESH_DIR — рабочий каталог (по умолчанию $TMPDIR/fresh-build); после зелёной сборки удаляется, с FRESH_KEEP=1 остаётся.
set -euo pipefail
cd "$(dirname "$0")/.."
TREE=${1:-HEAD}
D=${FRESH_DIR:-${TMPDIR:-/tmp}/fresh-build}
BASE=https://cdimage.ubuntu.com/ubuntu-base/releases/24.04/release
fail() { echo "fresh-build: КРАСНЫЙ: $*"; exit 1; }

[ ! -e "$D/root" ] || fail "каталог $D/root уже есть: сборка с нуля требует пустого"
mkdir -p "$D/root/root/untra"
git archive "$TREE" | tar -xf - -C "$D/root/root/untra"
SRC=$D/root/root/untra; DOC=$SRC/docs/usage.md
cargo_args=$(sed -n "s/^SKIA_GN_ARGS = '\(.*\)'$/\1/p" "$SRC/.cargo/config.toml")
[ "$cargo_args" = "$(cat "$SRC/packaging/skia-gn-args.txt")" ] || fail "SKIA_GN_ARGS в .cargo/config.toml разошлись с packaging/skia-gn-args.txt"
# Шаги — первый блок кода под «### Linux»; клонирование заменяет выгрузка.
awk '/^### /{on=($0=="### Linux")} on&&/^```/{n++; next} on&&n==1' "$DOC" > "$D/steps"
grep -q '^cargo build' "$D/steps" || fail "в docs/usage.md нет шагов сборки для Linux"
{
  echo 'set -eo pipefail; cd /root; export DEBIAN_FRONTEND=noninteractive'
  echo 'command -v sudo >/dev/null || sudo() { "$@"; }'
  grep -v '^git clone ' "$D/steps"
  cat <<'IN'
bin=$PWD/target/release/untra
"$bin" --version | grep -q '^untra ' || { echo "нет версии"; exit 1; }
printf '<!doctype html><title>t</title><p id=p>0</p><script>p.textContent=6*7+" ok"</script>' > /root/page.html
"$bin" /root/page.html --dump text | grep -q '42 ok' || { echo "страница не исполнена"; exit 1; }
printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}' \
  '{"jsonrpc":"2.0","method":"notifications/initialized"}' '{"jsonrpc":"2.0","id":2,"method":"tools/list"}' \
  | timeout 60 "$bin" mcp | grep -q '"name":"navigate"' || { echo "mcp не отдал tools/list"; exit 1; }
echo FRESH-OK
IN
} > "$D/root/root/run.sh"

if command -v docker >/dev/null 2>&1; then
  run() { docker run --rm ${CARGO_BUILD_JOBS:+-e "CARGO_BUILD_JOBS=$CARGO_BUILD_JOBS"} -v "$PWD_ROOT:/root" ubuntu:24.04 \
    bash -c "bash /root/run.sh; c=\$?; chown -R $(id -u):$(id -g) /root; exit \$c"; }
  PWD_ROOT=$(cd "$D/root/root" && pwd)
elif command -v bwrap >/dev/null 2>&1; then
  f=$(curl -fsSL "$BASE/SHA256SUMS" | grep -o '[0-9a-f]\{64\} \*ubuntu-base-24\.04[.0-9]*-base-amd64\.tar\.gz' | tail -n 1)
  name=${f#*\*}; [ -n "$name" ] || fail "не нашёлся образ ubuntu-base"
  [ -f "$D/$name" ] || curl -fsSL -o "$D/$name" "$BASE/$name"
  echo "${f%% *}  $D/$name" | sha256sum -c --quiet || fail "сумма образа не сошлась"
  tar -xzf "$D/$name" -C "$D/root" --exclude='dev/*' --no-same-owner
  cp -L /etc/resolv.conf "$D/root/etc/resolv.conf"
  echo 'APT::Sandbox::User "root";' > "$D/root/etc/apt/apt.conf.d/99sandbox"
  # В пространстве имён один пользователь: смена владельца файлов при установке пакетов невозможна и не нужна.
  printf '%s\n' '#include <sys/types.h>' \
    'int chown(const char*p,uid_t u,gid_t g){return 0;} int fchown(int f,uid_t u,gid_t g){return 0;}' \
    'int lchown(const char*p,uid_t u,gid_t g){return 0;} int fchownat(int d,const char*p,uid_t u,gid_t g,int f){return 0;}' \
    | cc -shared -fPIC -xc - -o "$D/root/usr/local/lib/nochown.so"
  sed -i 's/^sudo apt-get /LD_PRELOAD=\/usr\/local\/lib\/nochown.so apt-get /' "$D/root/root/run.sh"
  run() {
    env -i bwrap --unshare-user --unshare-pid --uid 0 --gid 0 --bind "$D/root" / --proc /proc --dev /dev --tmpfs /tmp --die-with-parent \
      ${CARGO_BUILD_JOBS:+--setenv CARGO_BUILD_JOBS "$CARGO_BUILD_JOBS"} --setenv HOME /root --setenv LANG C.UTF-8 --setenv PATH /usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin bash /root/run.sh
  }
else
  fail "нужен docker или bwrap"
fi
t=$SECONDS
if run > "$D/log" 2>&1 && grep -q '^FRESH-OK$' "$D/log" && ! grep -q "DOWNLOAD AND INSTALL SUCCEEDED" "$D/log"; then
  echo "fresh-build: зелёный, $(git rev-parse --short "$TREE"), $(( (SECONDS - t) / 60 )) мин"
  [ "${FRESH_KEEP:-0}" = 1 ] || rm -rf "${D:?}/root"
else
  tail -n 30 "$D/log"; fail "лог $D/log"
fi
