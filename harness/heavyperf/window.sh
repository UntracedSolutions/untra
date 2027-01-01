#!/usr/bin/env bash
# window.sh <бинарник linux> <untra.exe> — тихое окно №106 А3. Запуск: UNTRA_PRIO=1 /Volumes/Untra/tmp/slot bash window.sh …
# Пишет $OUT/heavyperf.json и таблицу до 40 строк ($OUT/table.txt). Общий предел 40 минут.
# Проба: HEAVYPERF_ROUNDS=1 HEAVYPERF_MAXLOAD=999 (числа недействительны).
# Код: 0 — всё снято; 1 — отказы, неполные круги, прерванный прогон (отчёт написан); 2 — нагрузка не спала; 9 — нет файла.
UL=${1:?бинарник linux}; UW=${2:?untra.exe}
S=${HEAVYPERF_LOGS:?каталог журналов}; H=$(cd "$(dirname "$0")" && pwd)
CL=/Volumes/Untra/tools/chrome/157.0.8103.78/chrome-linux64/chrome
CW=/mnt/e/untra-transfer/cft-win64/chrome-win64/chrome.exe
PROFILE=${HEAVYPERF_PROFILE:-$S/profiles/amd-seed1.json}
OUT=${HEAVYPERF_OUT:-$S/meas/heavyperf-$(date +%d%m-%H%M)}
ROUNDS=${HEAVYPERF_ROUNDS:-7}; MAXLOAD=${HEAVYPERF_MAXLOAD:-3}
for f in "$UL" "$UW" "$CL" "$CW" "$PROFILE"; do [ -f "$f" ] || { echo "СТОП: нет $f"; exit 9; }; done
mkdir -p "$OUT" || exit 9
END=$(($(date +%s) + 2400))
# ждать спада нагрузки не дольше 10 минут из общих 40
until awk -v m="$MAXLOAD" '{exit !($1<m)}' /proc/loadavg; do
  [ $(($(date +%s) + 1800)) -lt $END ] || { echo "СТОП: нагрузка не спала: $(cat /proc/loadavg)"; exit 2; }
  sleep 5
done
export HEAVYPERF_MAXLOAD=$MAXLOAD HEAVYPERF_LOAD=$(cut -d' ' -f1 /proc/loadavg)  # в отчёт
echo "старт $(date +%T) load $(cut -d' ' -f1-3 /proc/loadavg); вывод $OUT"
W=$(mktemp -d /mnt/d/untra-win/tmp/heavyperf-XXXXXX) || exit 9  # новый каталог: старый windows.json не подхватится
left() { echo $((END - $(date +%s) - 60)); }
# Windows — целевая платформа, ей 2/3 остатка; Linux получает всё, что осталось.
b=$(($(left) * 2 / 3))
timeout -k 10 $((b + 90)) python.exe -I "$(wslpath -w "$H/heavyperf.py")" run "$(wslpath -w "$UW")" "$(wslpath -w "$CW")" \
  "$(wslpath -w "$PROFILE")" "$(wslpath -w $W)" "$(wslpath -w $W/windows.json)" "$ROUNDS" $b ${HEAVYPERF_SCENARIOS:-} 2> "$OUT/windows.log"
cw=$?; echo "windows код $cw $(date +%T)"
cp $W/windows.json "$OUT/windows.json" 2>/dev/null
b=$(left); LW=$OUT/linux-work
timeout -k 10 $((b + 45)) python3 -I "$H/heavyperf.py" run "$UL" "$CL" "$PROFILE" "$LW" "$OUT/linux.json" "$ROUNDS" $b ${HEAVYPERF_SCENARIOS:-} 2> "$OUT/linux.log"
cl=$?; echo "linux код $cl $(date +%T)"
python3 -I "$H/heavyperf.py" report "$OUT/heavyperf.json" "$OUT/windows.json" "$OUT/linux.json" > "$OUT/table.txt"
c=$?
[ $cw = 0 ] && [ $cl = 0 ] || [ $c != 0 ] || c=1  # отказ прогона отчётом не гасится
cat "$OUT/table.txt"
echo "конец $(date +%T) load $(cut -d' ' -f1 /proc/loadavg), код $c"
exit $c
