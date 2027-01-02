#!/usr/bin/env python3
"""Снимает точки `border_radius.tsv`: третий столбец — `x,y=rrggbb` от угла ячейки 100×70 (8 в ряд).

Chrome for Testing 157.0.8103.78 linux64, `--headless --disable-gpu`, масштаб 1, свежий профиль, плитка
4096 вместо 256 (`ONE_TILE`) и `--disable-lcd-text` — как у `paint_effects_joint.tsv`. Причина: наш снимок —
один растр, а cc режет страницу на плитки 256 с шагом 254; Skia сглаживает фигуру, от которой в плитку
попало не больше 32 px, другим блиттером (SkScan_AAAPath.cpp:1829), и край у границы плиток другой.
Запуск: `border_radius_capture.py <chrome> <каталог временных файлов>`; имена и HTML берутся из самой таблицы.
Точки: сетка через 14 px и по строкам через 5 px — первый и последний пиксель фигуры с соседями внутрь.
"""
import os, struct, subprocess, sys, tempfile, zlib

SHEET = os.path.join(os.path.dirname(os.path.abspath(__file__)), "border_radius.tsv")
COLUMNS, CW, CH = 8, 100, 70
ONE_TILE = [f"--{k}=4096" for k in ("default-tile-width", "default-tile-height", "max-untiled-layer-width", "max-untiled-layer-height")]


def page(rows):
    cell = lambda i, html: (f"<div style='position:absolute;left:{i % COLUMNS * CW + 15}px;top:{i // COLUMNS * CH + 12}px'>{html}</div>")
    return "<!DOCTYPE html><meta charset=utf-8><body style='margin:0;background:#fff'>" + "".join(cell(i, r[1]) for i, r in enumerate(rows))


def png(path):
    b, i, data = open(path, "rb").read(), 8, b""
    while i < len(b):
        n, kind = struct.unpack(">I4s", b[i:i + 8])
        chunk = b[i + 8:i + 8 + n]
        i += 12 + n
        if kind == b"IHDR":
            w, h, _, color = struct.unpack(">IIBB", chunk[:10])
        elif kind == b"IDAT":
            data += chunk
    bpp = {2: 3, 6: 4}[color]
    raw, stride, prev, rows = zlib.decompress(data), w * bpp, bytearray(w * bpp), []
    for y in range(h):
        kind, line = raw[y * (stride + 1)], bytearray(raw[y * (stride + 1) + 1:(y + 1) * (stride + 1)])
        for k in range(stride):
            a, u, c = (line[k - bpp] if k >= bpp else 0), prev[k], (prev[k - bpp] if k >= bpp else 0)
            q = a + u - c
            pa, pb, pc = abs(q - a), abs(q - u), abs(q - c)
            line[k] = line[k] + (0, a, u, a + u >> 1, a if pa <= pb and pa <= pc else u if pb <= pc else c)[kind] & 255
        rows.append([bytes(line[k * bpp:k * bpp + 3]) for k in range(w)])
        prev = line
    return rows


def points(rows, i):
    left, top = i % COLUMNS * CW, i // COLUMNS * CH
    at = lambda x, y: rows[top + y][left + x].hex()
    out = {(x, y) for y in range(6, CH, 14) for x in range(8, CW, 14)}
    for y in range(3, CH, 5):
        ink = [x for x in range(CW) if at(x, y) != "ffffff"]
        if ink:
            out |= {(x, y) for x in (ink[0], ink[0] + 1, ink[0] + 4, ink[-1] - 4, ink[-1] - 1, ink[-1]) if 0 <= x < CW}
    return " ".join(f"{x},{y}={at(x, y)}" for x, y in sorted(out, key=lambda p: (p[1], p[0])))


def main():
    chrome, tmp = sys.argv[1:3]
    rows = [line.rstrip("\n").split("\t")[:2] for line in open(SHEET, encoding="utf-8")]
    with tempfile.TemporaryDirectory(dir=tmp) as d:
        html, shot = os.path.join(d, "p.html"), os.path.join(d, "p.png")
        open(html, "w", encoding="utf-8").write(page(rows))
        height = -(-len(rows) // COLUMNS) * CH
        subprocess.run([chrome, "--headless", "--disable-gpu", "--no-sandbox", "--hide-scrollbars", *ONE_TILE, "--disable-lcd-text", f"--user-data-dir={d}/profile",
                        f"--window-size={COLUMNS * CW},{height}", "--force-device-scale-factor=1", f"--screenshot={shot}", "file://" + html],
                       check=True, stderr=subprocess.DEVNULL)
        image = png(shot)
    with open(SHEET, "w", encoding="utf-8") as f:
        f.writelines(f"{n}\t{h}\t{points(image, i)}\n" for i, (n, h) in enumerate(rows))


main()
