#!/usr/bin/env python3
"""Снимает `top_layer_round.tsv`: столбцы 3 и 4 — попадания и строки снимка; имена и HTML берутся из самой таблицы.

Chrome for Testing 157.0.8103.78 linux64, окно 800×600, флаги — как у `border_radius_capture.py`, каждая
строка — своя страница. Попадания — `id` из `elementFromPoint` в точках `HITS`. Снимок — строки
`y = 2, 7, …, 197` по `x` от 0 до 299, точки `rrggbb*повторы`.
Запуск: `top_layer_round.py <chrome> <каталог временных файлов>`.
"""
import html, itertools, os, re, subprocess, sys, tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
SHEET = os.path.join(HERE, "top_layer_round.tsv")
HITS = [(x, y) for y in (3, 43, 47, 100, 157, 197) for x in (3, 43, 47, 150, 217, 257)]
source = open(os.path.join(HERE, "border_radius_capture.py"), encoding="utf-8").read()
capture = {"__file__": __file__}
exec(source[:source.index("\ndef points")], capture)  # `png` и `ONE_TILE` съёмки скруглений
READ = f"<script>document.body.dataset.hits={[list(p) for p in HITS]}.map(p=>document.elementFromPoint(...p)?.id||'-').join(' ')+'|'+innerWidth+'x'+innerHeight</script>"


def run(chrome, d, size, *args):
    return subprocess.run([chrome, "--headless", "--disable-gpu", "--no-sandbox", "--hide-scrollbars", *capture["ONE_TILE"], "--disable-lcd-text",
                           f"--user-data-dir={d}/profile", f"--window-size={size}", "--force-device-scale-factor=1", *args, f"file://{d}/p.html"],
                          check=True, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True).stdout


def main():
    chrome, tmp = sys.argv[1:]
    out = []
    for name, body in (line.rstrip("\n").split("\t")[:2] for line in open(SHEET, encoding="utf-8")):
        with tempfile.TemporaryDirectory(dir=tmp) as d:
            page = lambda tail: open(f"{d}/p.html", "w", encoding="utf-8").write("<!DOCTYPE html><meta charset=utf-8>" + body + tail)
            page("")
            run(chrome, d, "800,600", f"--screenshot={d}/p.png")
            image = capture["png"](f"{d}/p.png")
            page(READ)
            # Без снимка окно страницы на 200 ниже заданного; у снимка — ровно 800×600.
            hits, view = html.unescape(re.search(r'data-hits="([^"]*)"', run(chrome, d, "800,800", "--dump-dom"))[1]).split("|")
            assert view == "800x600", view
        rows = []
        for y in range(2, 200, 5):
            line = [image[y][x].hex() for x in range(300)]
            rows.append(" ".join(f"{c}*{len(list(g))}" for c, g in itertools.groupby(line)))
        out.append(f"{name}\t{body}\t{hits}\t{'/'.join(rows)}\n")
    open(SHEET, "w", encoding="utf-8").writelines(out)


main()
