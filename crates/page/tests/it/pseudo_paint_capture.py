#!/usr/bin/env python3
"""Снимает эталоны `pseudo_paint.tsv`, `marker_paint.tsv` и `top_paint.tsv` в Chrome for Testing 157.0.8103.78 win64 и linux64.

    pseudo_paint_capture.py <chrome> <каталог временных файлов> [--check] [--sheet <имя>] [--keep <каталог снимков>]

Платформа — по имени файла: `chrome.exe` запускает мост `harness/collect/winbridge.ps1` (профиль — рядом с
каталогом Chrome, удаляется после закрытия), иначе Chrome запускается сам, библиотеки — через `LD_LIBRARY_PATH`. На каждый
масштаб (1 и 2) — свой процесс со свежим профилем, без GPU; наружу Chrome не ходит. `--check` файлы не пишет, а
сверяет новый съём с записанным.

Ячейки 200×150 по 6 в ряд на одной странице; режим `view` — окно, `swap` — окно после класса `on` на `html`,
поставленного уже нарисованной странице. Имя, режим и HTML — первые столбцы, их правят руками; дальше — точки
`x,y=rrggbb` от Chrome: win64 при масштабе 1 и 2, linux64 при масштабе 1 и 2; `=` — те же, что у win64. В HTML `%T%` —
плитка 40×30 из четырёх цветов, `%A%` — она же с полупрозрачной правой половиной, `%AHEM%` — шрифт
`tests/data/Ahem.ttf`; всё в `data:`.
"""

import base64
import fcntl
import json
import os
import pathlib
import select
import shutil
import struct
import subprocess
import sys
import tempfile
import zlib

HERE = pathlib.Path(__file__).parent
BRIDGE = HERE.parents[3] / "harness/collect/winbridge.ps1"
COLUMNS, W, H = 6, 200, 150
# Листы: через сколько строк искать границы цветов и сколько точек брать.
SHEETS = {"pseudo": (7, 24), "marker": (1, 60), "top": (7, 24)}
# Одной плиткой: сглаживание градиентов считается от её угла. Без LCD: растр текста серый (`gfx/SPEC.md`).
ONE_TILE = [f"--{k}=4096" for k in ("default-tile-width", "default-tile-height", "max-untiled-layer-width", "max-untiled-layer-height")]
HEAD = "<!doctype html><meta charset=utf-8>"
FONT = "<style>@font-face{font-family:Ahem;src:url(%AHEM%)}</style>"


def b64(kind, data):
    return f"data:{kind};base64,{base64.b64encode(data).decode()}"


def tile(right_alpha):
    quads = [[(221, 34, 34), (34, 160, 34)], [(34, 34, 221), (230, 210, 34)]]
    raw = b"".join(
        b"\0" + b"".join(bytes((*quads[y // 15][x // 20], 255 if x < 20 else right_alpha)) for x in range(40)) for y in range(30)
    )
    part = lambda kind, body: struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))
    head = struct.pack(">IIBBBBB", 40, 30, 8, 6, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + part(b"IHDR", head) + part(b"IDAT", zlib.compress(raw, 9)) + part(b"IEND", b"")


def fill(html):
    html = html.replace("%T%", b64("image/png", tile(255))).replace("%A%", b64("image/png", tile(128)))
    return html.replace("%AHEM%", b64("font/ttf", (HERE / "../data/Ahem.ttf").read_bytes()))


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


def points(shot, x0, y0, w, h, scale, step, most, every):
    """Сетка через `step` и до `most` точек на границах цветов: там видны сдвиг, размер, порядок."""
    rows, bpp = shot
    px = lambda x, y: bytes(rows[y0 + y][(x0 + x) * bpp : (x0 + x) * bpp + 3])
    at = [(x, y) for y in range(step // 2 * scale, h, step * scale) for x in range(step // 2 * scale, w, step * scale)]
    edges = [
        (x, y)
        for y in range(5, h - 5, every * scale)
        for x in range(5, w - 5)
        if sum(abs(a - b) for a, b in zip(px(x, y), px(x + 1, y))) > 12
    ]
    at += edges[:: max(1, -(-len(edges) // most))]
    return " ".join(f"{x},{y}={px(x, y).hex()}" for x, y in dict.fromkeys(at))


def windows(path):
    return subprocess.check_output(["wslpath", "-w", str(path)], text=True).strip()


class Chrome:
    """CDP по трубе: Chrome читает fd 3 и пишет в fd 4."""

    def __init__(self, chrome, tmp, scale):
        ends = [*os.pipe(), *os.pipe()]
        r, self.w, self.r, w = (fcntl.fcntl(fd, fcntl.F_DUPFD_CLOEXEC, 10) for fd in ends)
        for fd in ends:
            os.close(fd)
        flags = ["--headless", "--disable-gpu", "--no-sandbox", "--no-first-run", "--no-proxy-server", "--disable-sync"]
        flags += ["--disable-background-networking", "--disable-component-update", "--host-resolver-rules=MAP * ~NOTFOUND"]
        flags += [f"--force-device-scale-factor={scale}", *ONE_TILE, "--disable-lcd-text"]
        self.windows, self.sweep = chrome.endswith(".exe"), None
        if self.windows:
            profile = self.profile = tempfile.mkdtemp(dir=pathlib.Path(chrome).parents[1], prefix="pseudo-paint-")
            self.sweep = ["powershell.exe", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File",
                          windows(BRIDGE), windows(chrome), windows(profile)]
            self.process = subprocess.Popen([*self.sweep, *flags, "about:blank"], stdin=r, stdout=w, stderr=subprocess.DEVNULL)
        else:
            flags += [f"--user-data-dir={tmp}/profile", "about:blank"]
            self.process = subprocess.Popen(
                ["bash", "-c", f'exec "$0" "$@" 3<&{r} 4>&{w}', chrome, "--remote-debugging-pipe", *flags],
                pass_fds=(r, w), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        os.close(r)
        os.close(w)
        self.scale, self.tmp, self.id, self.buffer, self.events = scale, tmp, 0, b"", []

    def read(self):
        while b"\0" not in self.buffer:
            if not select.select([self.r], [], [], 60)[0]:
                raise TimeoutError("Chrome молчит")
            part = os.read(self.r, 1 << 20)
            if not part:
                raise EOFError("Chrome закрылся")
            self.buffer += part
        message, self.buffer = self.buffer.split(b"\0", 1)
        return json.loads(message)

    def call(self, method, session=None, **params):
        self.id += 1
        data = json.dumps({"id": self.id, "method": method, "params": params, **({"sessionId": session} if session else {})}).encode() + b"\0"
        while data:
            data = data[os.write(self.w, data) :]
        while (m := self.read()).get("id") != self.id:
            self.events.append(m.get("method"))
        if "error" in m:
            raise RuntimeError(f"{method}: {m['error']}")
        return m["result"]

    def close(self):
        if not self.windows:
            self.call("Browser.close")
        os.close(self.w)
        try:
            self.process.wait(60)
        finally:
            if self.process.poll() is None:
                self.process.kill()
            os.close(self.r)
            if self.windows:
                subprocess.run([*self.sweep, "-Sweep"], timeout=90, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                shutil.rmtree(self.profile)

    def shoot(self, html, mode, w, h):
        """PNG страницы."""
        page = pathlib.Path(self.tmp, "page.html")
        page.write_text(fill(html), encoding="utf-8")
        target = self.call("Target.createTarget", url="about:blank")["targetId"]
        s = self.call("Target.attachToTarget", targetId=target, flatten=True)["sessionId"]
        js = lambda text: self.call("Runtime.evaluate", s, expression=text, awaitPromise=True, returnByValue=True)["result"].get("value")
        frames = "new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(r)))"
        self.call("Emulation.setDeviceMetricsOverride", s, width=w, height=h, deviceScaleFactor=self.scale, mobile=False)
        self.call("Page.enable", s)
        self.events.clear()
        self.call("Page.navigate", s, url="file:" + windows(page).replace("\\", "/") if self.windows else page.as_uri())
        while "Page.loadEventFired" not in self.events:
            self.events.append(self.read().get("method"))
        js(f"document.fonts.ready.then(()=>{frames})")
        if mode == "swap":
            self.call("Page.captureScreenshot", s, format="png")
            js(f"document.documentElement.classList.add('on');{frames}.then(()=>new Promise(r=>setTimeout(r,200))).then(()=>{frames})")
        got = self.call("Page.captureScreenshot", s, format="png")
        self.call("Target.closeTarget", targetId=target)
        return base64.b64decode(got["data"])


def take(chrome, cells, keep, sheet):
    out, (rows, most) = {}, SHEETS[sheet]
    for mode in dict.fromkeys(c[1] for c in cells):
        grid = [c for c in cells if c[1] == mode]
        height = -(-len(grid) // COLUMNS) * H
        html = f"{HEAD}{FONT}<style>body{{margin:0;background:#fff}}</style>"
        html += f"<div style='position:relative;width:1200px;height:{height}px;overflow:hidden'>"
        place = {c[0]: (i % COLUMNS * W, i // COLUMNS * H) for i, c in enumerate(grid)}
        for name, _, body in grid:
            x, y = place[name]
            html += f"<div style='position:absolute;left:{x}px;top:{y}px;width:200px;height:150px'>{body}</div>"
        data = chrome.shoot(html + "</div>", mode, COLUMNS * W, height)
        if keep:
            pathlib.Path(keep, f"{sheet}-{mode}@{chrome.scale}.png").write_bytes(data)
        shot, k = decode(data), chrome.scale
        for name, (x, y) in place.items():
            out[name] = points(shot, x * k, y * k, W * k, H * k, k, 25, most, rows)
    return [out[c[0]] for c in cells]


def main(chrome, tmp, *rest):
    after = lambda flag: rest[rest.index(flag) + 1] if flag in rest else None
    at, failed = 3 if chrome.endswith(".exe") else 5, False
    for sheet in [after("--sheet")] if "--sheet" in rest else SHEETS:
        tsv = HERE / f"{sheet}_paint.tsv"
        cells = [line.split("\t") for line in tsv.read_text(encoding="utf-8").splitlines()]
        assert len({c[0] for c in cells}) == len(cells), "имена повторяются"
        cells = [[*c[:5], *(c[3 + i] if v == "=" else v for i, v in enumerate(c[5:]))] for c in cells]
        new = [c[:] for c in cells]
        for scale in (1, 2):
            with tempfile.TemporaryDirectory(dir=tmp, prefix="cft-", ignore_cleanup_errors=True) as d:
                c = Chrome(chrome, d, scale)
                try:
                    got = take(c, [c[:3] for c in cells], after("--keep"), sheet)
                finally:
                    c.close()
            for cell, points in zip(new, got):
                cell[at + scale - 1] = points
        changed = [n[0] for n, o in zip(new, cells) if n != o]
        print(sheet, "ячеек", len(cells), "отличаются от записанных:", *changed)
        failed |= bool(changed)
        if "--check" not in rest:
            new = [[*c[:5], *("=" if v == c[3 + i] else v for i, v in enumerate(c[5:]))] for c in new]
            tsv.write_text("".join("\t".join(c) + "\n" for c in new), encoding="utf-8")
    sys.exit("--check" in rest and failed)


main(*sys.argv[1:])
