#!/usr/bin/env python3
"""Эталоны `iframe_paint*.tsv`: снимки своих страниц в Chrome for Testing (Linux).

    iframe_paint.py <chrome> [<каталог библиотек> [<страница>...]] [--check]

Страницы отдают два сервера на 127.0.0.1. Подстановки: %PEER% — чужой источник того же сайта
(другой порт), %CROSS% — чужой сайт (localhost). Наружу Chrome не ходит. `--check` не пишет
файлы, а сверяет новый съём с записанным.

Запись: `# сцена плотность`, затем строки пикселей сцены `y0-y1<TAB>rrggbbxN ...` — цвета с числом
повторов, одинаковые соседние строки сложены. У страницы с шагом строк номера — по записанным.
"""
import base64
import fcntl
import http.server
import json
import os
import re
import select
import struct
import subprocess
import sys
import tempfile
import threading
import zlib

HERE = os.path.dirname(os.path.abspath(__file__))
FONT = os.path.join(HERE, "../../../gfx/tests/data/webfont/KaTeX_Main-Regular.woff2")
# Плотности, шаг записанных строк и ключи страниц. Страница теней — одной плиткой и без LCD: у границ плиток
# 256 px размытие другое (`box_shadow.rs`).
TILE = [f"--{k}=4096" for k in (
    "default-tile-width", "default-tile-height", "max-untiled-layer-width", "max-untiled-layer-height")]
PAGES = {
    "iframe_paint": ((1, 1.5), 1, []),
    "iframe_paint_scrolled": ((1, 1.5), 1, []),
    "iframe_paint_text": ((1, 1.5), 1, []),
    "iframe_paint_effects": ((1, 1.5), 1, []),
    "iframe_paint_shadow": ((1, 1.5, 2), 4, [*TILE, "--disable-lcd-text"]),
}
COLUMNS, WIDTH, HEIGHT = 6, 160, 120


def read(name):
    with open(os.path.join(HERE, name), encoding="utf-8") as f:
        return f.read()


def documents():
    docs = {p: read(p + ".html") for p in PAGES}
    parts = re.split(r"^=== (\S+)\n", read("iframe_paint_frames.txt"), flags=re.M)
    docs.update(zip(parts[1::2], parts[2::2]))
    return docs


def serve(docs, names):
    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            path = self.path.split("?")[0].lstrip("/")
            if path == "font.woff2":
                with open(FONT, "rb") as f:
                    kind, body = "font/woff2", f.read()
            elif path in docs:
                text = docs[path]
                for k, v in names.items():
                    text = text.replace(k, v)
                kind, body = "text/html; charset=utf-8", text.encode()
            else:
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header("Content-Type", kind)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *_):
            pass

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server.server_port


def png(data):
    pos, idat = 8, b""
    while pos < len(data):
        size, kind = struct.unpack(">I4s", data[pos:pos + 8])
        body = data[pos + 8:pos + 8 + size]
        if kind == b"IHDR":
            w, h, depth, color, _, _, lace = struct.unpack(">IIBBBBB", body)
            assert depth == 8 and color in (2, 6) and lace == 0, (depth, color, lace)
            n = 3 if color == 2 else 4
        elif kind == b"IDAT":
            idat += body
        pos += size + 12
    raw, stride, rows, prev = zlib.decompress(idat), w * n, [], bytearray(w * n)
    for y in range(h):
        kind = raw[y * (stride + 1)]
        line = bytearray(raw[y * (stride + 1) + 1:(y + 1) * (stride + 1)])
        for i in range(stride):
            a = line[i - n] if i >= n else 0
            b = prev[i]
            c = prev[i - n] if i >= n else 0
            if kind == 1:
                line[i] = (line[i] + a) & 255
            elif kind == 2:
                line[i] = (line[i] + b) & 255
            elif kind == 3:
                line[i] = (line[i] + (a + b) // 2) & 255
            elif kind == 4:
                p = a + b - c
                pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                line[i] = (line[i] + (a if pa <= pb and pa <= pc else b if pb <= pc else c)) & 255
        rows.append([bytes(line[x * n:x * n + 3]).hex() for x in range(w)])
        prev = line
    return rows


def encode(rows):
    out = []
    for y, row in enumerate(rows):
        runs = []
        for c in row:
            if runs and runs[-1][0] == c:
                runs[-1][1] += 1
            else:
                runs.append([c, 1])
        text = " ".join(f"{c}x{n}" for c, n in runs)
        if out and out[-1][2] == text:
            out[-1][1] = y
        else:
            out.append([y, y, text])
    return "".join(f"{a}-{b}\t{t}\n" for a, b, t in out)


class Devtools:
    """CDP по трубе: Chrome читает fd 3 и пишет в fd 4."""

    def __init__(self, chrome, libs, flags):
        ends = [*os.pipe(), *os.pipe()]
        r, self.w, self.r, w = (fcntl.fcntl(fd, fcntl.F_DUPFD_CLOEXEC, 10) for fd in ends)
        for fd in ends:
            os.close(fd)
        env = dict(os.environ)
        if libs:
            env["LD_LIBRARY_PATH"] = libs
        self.process = subprocess.Popen(
            ["bash", "-c", f'exec "$0" "$@" 3<&{r} 4>&{w}', chrome, "--remote-debugging-pipe", *flags],
            env=env, pass_fds=(r, w), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        os.close(r)
        os.close(w)
        self.id, self.buffer, self.events = 0, b"", []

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
        message = {"id": self.id, "method": method, "params": params}
        if session:
            message["sessionId"] = session
        data = json.dumps(message).encode() + b"\0"
        while data:
            data = data[os.write(self.w, data):]
        while (m := self.read()).get("id") != self.id:
            self.events.append(m.get("method"))
        if "error" in m:
            raise RuntimeError(f"{method}: {m['error']}")
        return m["result"]

    def wait(self, event):
        while event not in self.events:
            self.events.append(self.read().get("method"))


READY = """(async () => {
  const docs = [document, ...[...document.querySelectorAll('iframe')].map(f => f.contentDocument)];
  for (const d of docs) if (d) await d.fonts.ready;
  await new Promise(r => setTimeout(r, 500));
  await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
})()"""


def shot(chrome, libs, url, density, flags):
    """Снимок видимой области (`Page.captureScreenshot`): `--screenshot` снимает от начала документа."""
    with tempfile.TemporaryDirectory(prefix="iframe-paint-", ignore_cleanup_errors=True) as tmp:
        c = Devtools(chrome, libs, [
            "--headless=new", "--no-sandbox", "--disable-gpu", "--no-first-run", "--no-proxy-server",
            "--disable-background-networking", "--disable-component-update", "--disable-sync",
            "--host-resolver-rules=MAP * ~NOTFOUND , EXCLUDE 127.0.0.1 , EXCLUDE localhost",
            f"--user-data-dir={tmp}/profile", "--window-size=960,1400", "--hide-scrollbars",
            f"--force-device-scale-factor={density}", *flags, "about:blank"])
        try:
            page = next(t for t in c.call("Target.getTargets")["targetInfos"] if t["type"] == "page")
            s = c.call("Target.attachToTarget", targetId=page["targetId"], flatten=True)["sessionId"]
            c.call("Page.enable", s)
            c.events.clear()
            c.call("Page.navigate", s, url=url)
            c.wait("Page.loadEventFired")
            ready = c.call("Runtime.evaluate", s, expression=READY, awaitPromise=True)
            assert "exceptionDetails" not in ready, ready
            data = base64.b64decode(c.call("Page.captureScreenshot", s, format="png")["data"])
            c.call("Browser.close")
        finally:
            try:
                c.process.wait(10)
            except subprocess.TimeoutExpired:
                c.process.kill()
                c.process.wait()
            os.close(c.w)
            os.close(c.r)
        return png(data)


def main():
    args = [a for a in sys.argv[1:] if a != "--check"]
    chrome, libs, only = args[0], args[1] if len(args) > 1 else None, args[2:]
    docs, names = documents(), {}
    own, other = serve(docs, names), serve(docs, names)
    names.update({"%PEER%": f"http://127.0.0.1:{other}", "%CROSS%": f"http://localhost:{other}"})
    failed = False
    for page, (densities, step, flags) in PAGES.items():
        if only and page not in only:
            continue
        scenes = re.findall(r'<div class="c" id="([^"]+)"', docs[page])
        text = ""
        for density in densities:
            rows = shot(chrome, libs, f"http://127.0.0.1:{own}/{page}", density, flags)
            w, h = int(WIDTH * density), int(HEIGHT * density)
            for i, name in enumerate(scenes):
                x, y = i % COLUMNS * w, i // COLUMNS * h
                cell = [r[x:x + w] for r in rows[y:y + h]]
                assert len(cell) == h and all(len(r) == w for r in cell), f"{name}: сцена не вошла в снимок"
                text += f"# {name} {density}\n{encode(cell[::step])}"
        if "--check" in sys.argv:
            old, new = (dict(re.findall(r"^# (.+)\n((?:[^#].*\n)*)", t, flags=re.M)) for t in (read(page + ".tsv"), text))
            bad = [k for k in new if new[k] != old.get(k)]
            print(page, "сцен", len(new), "отличаются:", bad)
            failed |= bool(bad)
        else:
            with open(os.path.join(HERE, page + ".tsv"), "w", encoding="utf-8") as f:
                f.write(text)
            print(page, "записано сцен", len(scenes))
    sys.exit(failed)


if __name__ == "__main__":
    main()
