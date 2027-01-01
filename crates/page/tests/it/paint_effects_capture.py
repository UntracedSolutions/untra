#!/usr/bin/env python3
"""Снимает эталоны `paint_effects.tsv`, `paint_effects_leaf.tsv`, `paint_effects_card.tsv`, `paint_effects_hidden.tsv` и `paint_effects_joint.tsv`: третий столбец — точки `x,y=rrggbb` ячейки.

Chrome for Testing 157.0.8103.78 linux64, `--headless --disable-gpu`, масштаб 1, свежий профиль.
Запуск: `paint_effects_capture.py <chrome> <каталог временных файлов> [снимок.png]`; библиотеки
Chrome — через `LD_LIBRARY_PATH`. Ячейки — 200×150 по 6 в ряд, у каждого файла своя страница, строки `root-*` —
каждая своей страницей в окне 1200×800: они меняют `html` и `body`.

Страница `paint_effects_joint.tsv` — одной плиткой и без LCD: у границ плиток 256 px размытие другое
(`box_shadow.rs`). Шрифт `/Ahem.ttf` ячеек подставляется адресом `data:`.

Переснимаются все строки. Новые ячейки — в файл, где они не меняют высоту страницы, или в новый: от
неё зависят пиксели граней. viz умножает матрицу грани на проекцию `2 / h` и окно `h / 2` во `float`
(`DirectRenderer::CalculateTargetToDeviceTransform`, direct_renderer.cc:112; transform_util.cc:101), а
их произведение у каждой седьмой высоты — не 1, а на единицу младшего разряда меньше. На таких
страницах (3601, 3800, 3900; не 3600 и не 4050) сдвигаются c-cube-bf, c-cube-bg, c-cross-3,
c-face-filter и c-bf-persp-back; проверено на 30 высотах, от содержимого добавки не зависит.
Предположение: у остальных граней точки эталона не лежат на пороге округления сглаженного края.
"""

import base64
import pathlib
import shutil
import struct
import subprocess
import sys
import tempfile
import zlib

SHEETS = [pathlib.Path(__file__).with_name(f"paint_effects{n}.tsv") for n in ("", "_leaf", "_card", "_hidden", "_joint")]
FONT = pathlib.Path(__file__).parent.with_name("data") / "Ahem.ttf"
ONE_TILE = [f"--{k}=4096" for k in ("default-tile-width", "default-tile-height", "max-untiled-layer-width", "max-untiled-layer-height")]
KEYS = {"paint_effects_joint": [*ONE_TILE, "--disable-lcd-text"]}
COLUMNS, W, H = 6, 200, 150
HEAD = "<!doctype html><meta charset=utf-8>"


def decode(png):
    """Строки пикселей RGB(A) снимка (8 бит, без чередования)."""
    at, data, size = 8, b"", None
    while at < len(png):
        n, kind = struct.unpack(">I4s", png[at : at + 8])
        body = png[at + 8 : at + 8 + n]
        if kind == b"IHDR":
            size = struct.unpack(">IIBBBBB", body)
        elif kind == b"IDAT":
            data += body
        at += n + 12
    w, h, depth, color, _, _, lace = size
    assert depth == 8 and lace == 0 and color in (2, 6), size
    bpp = 3 if color == 2 else 4
    raw, stride, prev, rows = zlib.decompress(data), w * bpp, bytearray(w * bpp), []
    for y in range(h):
        line = bytearray(raw[y * (stride + 1) + 1 : (y + 1) * (stride + 1)])
        mode = raw[y * (stride + 1)]
        for i in range(stride if mode else 0):
            a = line[i - bpp] if i >= bpp else 0
            b, c = prev[i], prev[i - bpp] if i >= bpp else 0
            if mode == 4:
                p = a + b - c
                pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                add = a if pa <= pb and pa <= pc else b if pb <= pc else c
            else:
                add = (0, a, b, (a + b) // 2)[mode]
            line[i] = (line[i] + add) & 255
        rows.append(line)
        prev = line
    return rows, bpp


def shoot(chrome, tmp, html, w, h, keep=None, keys=()):
    with tempfile.TemporaryDirectory(dir=tmp, prefix="cft-", ignore_cleanup_errors=True) as d:
        page, png = pathlib.Path(d, "page.html"), pathlib.Path(d, "out.png")
        font = "data:font/ttf;base64," + base64.b64encode(FONT.read_bytes()).decode()
        page.write_text(html.replace("url(/Ahem.ttf)", f"url({font})"), encoding="utf-8")
        args = ["--headless", "--disable-gpu", "--no-sandbox", "--hide-scrollbars", "--force-device-scale-factor=1", *keys]
        args += [f"--user-data-dir={d}/profile", f"--window-size={w},{h}", f"--screenshot={png}", page.as_uri()]
        subprocess.run([chrome, *args], check=True, timeout=120, stderr=subprocess.DEVNULL)
        if keep:
            shutil.copyfile(png, keep)
        rows, bpp = decode(png.read_bytes())
        assert (len(rows[0]) // bpp, len(rows)) == (w, h), "размер снимка"
        return rows, bpp


def points(shot, x0, y0):
    """Сетка через 25 точек и до 24 точек на границах цветов: там видны сдвиг, размытие, порядок."""
    rows, bpp = shot
    px = lambda x, y: bytes(rows[y0 + y][(x0 + x) * bpp : (x0 + x) * bpp + 3])
    at = [(x, y) for y in range(12, H, 25) for x in range(12, W, 25)]
    edges = [
        (x, y)
        for y in range(5, H - 5, 7)
        for x in range(5, W - 5)
        if sum(abs(a - b) for a, b in zip(px(x, y), px(x + 1, y))) > 12
    ]
    at += edges[:: max(1, -(-len(edges) // 24))]
    return " ".join(f"{x},{y}={px(x, y).hex()}" for x, y in dict.fromkeys(at))


def capture(tsv, chrome, tmp, keep=None):
    cells = [line.split("\t")[:2] for line in tsv.read_text(encoding="utf-8").splitlines()]
    grid = [c for c in cells if not c[0].startswith("root-")]
    place = {name: (i % COLUMNS * W, i // COLUMNS * H) for i, (name, _) in enumerate(grid)}
    height = -(-len(grid) // COLUMNS) * H
    html = HEAD + "<style>body{margin:0;background:#fff}</style>"
    html += f"<div style='position:relative;width:1200px;height:{height}px;overflow:hidden'>"
    for name, body in grid:
        x, y = place[name]
        html += f"<div style='position:absolute;left:{x}px;top:{y}px;width:200px;height:150px'>{body}</div>"
    shot = shoot(chrome, tmp, html + "</div>", COLUMNS * W, height, keep, KEYS.get(tsv.stem, ()))
    out = []
    for name, body in cells:
        if name in place:
            found = points(shot, *place[name])
        else:
            page = HEAD + "<style>body{margin:0}</style>" + body
            # Окно 200×150 Chrome снимает без содержимого: страница снимается большой, точки — из угла.
            found = points(shoot(chrome, tmp, page, COLUMNS * W, 800), 0, 0)
        out.append(f"{name}\t{body}\t{found}\n")
    tsv.write_text("".join(out), encoding="utf-8")


def main(chrome, tmp, keep=None):
    for tsv in SHEETS:
        capture(tsv, chrome, tmp, keep and pathlib.Path(keep).with_stem(f"{pathlib.Path(keep).stem}-{tsv.stem}"))


main(*sys.argv[1:])
