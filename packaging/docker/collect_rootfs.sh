#!/bin/sh
# Минимальная корневая ФС для образа без оболочки: бинарник, его разделяемые библиотеки (по ldd), загрузчик,
# сертификаты, настройки fontconfig, запись пользователя 10001. Использование: collect_rootfs.sh <untra> <каталог>
set -eu
[ $# -eq 2 ] || { echo "использование: $0 <бинарник> <каталог>" >&2; exit 2; }
bin=$1 out=$2
deps=$(ldd "$bin")
case $deps in *"not found"*) echo "$deps" | grep 'not found' >&2; exit 1 ;; esac
mkdir -p "$out/usr/local/bin" "$out/etc/ssl/certs" "$out/home/untra" "$out/tmp"
chmod 1777 "$out/tmp"
install -m 0755 "$bin" "$out/usr/local/bin/untra"
# «имя => /путь (адрес)» и загрузчик «/lib64/ld-linux-… (адрес)»; libnss нужны glibc для имён хостов
{ echo "$deps" | awk '$2 == "=>" { print $3 } $1 ~ /^\// { print $1 }'
  libc=$(echo "$deps" | awk '$1 == "libc.so.6" { print $3 }')
  for n in libnss_dns.so.2 libnss_files.so.2 libresolv.so.2; do [ ! -e "$(dirname "$libc")/$n" ] || echo "$(dirname "$libc")/$n"; done
} | sort -u | while read -r f; do
  mkdir -p "$out$(dirname "$f")"
  cp -L "$f" "$out$f"
done
cp -L /etc/ssl/certs/ca-certificates.crt "$out/etc/ssl/certs/"
cp -RL /etc/fonts "$out/etc/fonts"
echo 'untra:x:10001:10001::/home/untra:/nonexistent' > "$out/etc/passwd"
echo 'untra:x:10001:' > "$out/etc/group"
echo 'hosts: files dns' > "$out/etc/nsswitch.conf"
