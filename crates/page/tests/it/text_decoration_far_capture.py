#!/usr/bin/env python3
"""Запись Chrome для `text_decoration_far.html`: рисует ли он линию, унесённую отступом на ±1e9px, и меняет ли она текст.

Снимается сама страница (дважды) и она же без линий. Chrome 157.0.8103.78 (linux64), ключи — как у
`border_radius_capture.py`: плитка растра 4096 (`ONE_TILE`) и `--disable-lcd-text`; окно 320x720.
В записи на строку страницы (30px) — `=`, если она та же, что без линии, иначе её закрашенные точки.
Запуск: `text_decoration_far_capture.py <chrome> <каталог>`; `-` вместо chrome — по готовым снимкам каталога.
"""
import os, subprocess, sys, tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
source = open(f"{HERE}/border_radius_capture.py", encoding="utf-8").read()
lib = {"__file__": f"{HERE}/border_radius_capture.py"}
exec(source[:source.index("\ndef points")], lib)

WIDTH, ROW = 320, 30
NAMES = [f"{around}-{position}-{side}" for around in ("flow", "shadow", "opacity", "plane")
         for position in ("auto", "from-font", "under") for side in ("below", "above")]


def shot(chrome, out, name, html):
    if chrome != "-":
        with tempfile.TemporaryDirectory(dir=out) as d:
            with open(f"{d}/p.html", "w", encoding="utf-8") as f:
                f.write(html)
            subprocess.run([chrome, "--headless", "--disable-gpu", "--no-sandbox", "--hide-scrollbars", *lib["ONE_TILE"], "--disable-lcd-text",
                            f"--user-data-dir={d}/profile", f"--window-size={WIDTH},{len(NAMES) * ROW}", "--force-device-scale-factor=1",
                            f"--screenshot={out}/{name}.png", f"file://{d}/p.html"],
                           check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=60)
    return [[p[:3].hex() for p in line] for line in lib["png"](f"{out}/{name}.png")]


def painted(rows):
    out = []
    for y, line in enumerate(rows):
        runs, x = [], 0
        while x < WIDTH:
            start = x
            while x < WIDTH and line[x] == line[start]:
                x += 1
            if line[start] != "ffffff":
                runs.append(f"{start}-{x - 1}:{line[start]}")
        if runs:
            out.append(f"y{y} " + " ".join(runs))
    return " ; ".join(out) or "ПУСТО"


if __name__ == "__main__":
    chrome, out = sys.argv[1:]
    page = open(f"{HERE}/text_decoration_far.html", encoding="utf-8").read()
    bare = shot(chrome, out, "none", page.replace("text-decoration:underline", "text-decoration:none"))
    lined, again = shot(chrome, out, "line", page), shot(chrome, out, "line2", page)
    assert lined == again, "повтор расходится"
    assert (len(lined[0]), len(lined)) == (WIDTH, len(NAMES) * ROW), "размер снимка"
    with open(f"{HERE}/text_decoration_far.txt", "w", encoding="utf-8") as f:
        for i, name in enumerate(NAMES):
            a, b = (image[i * ROW:(i + 1) * ROW] for image in (lined, bare))
            f.write(f"{name} | {'=' if a == b else painted(a)}\n")
