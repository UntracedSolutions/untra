#!/usr/bin/env python3
"""Снимает эталон `custom_scrollbar.tsv`: третий столбец — вывод `custom_scrollbar.js`.

Chrome for Testing 157.0.8103.78 win64, `--headless`, окно 1200×800, масштаб 1 (у имени `dpr<k>-…` — k), свежий профиль.
Запуск из WSL: `custom_scrollbar_capture.py <chrome.exe> <новый каталог на диске Windows>`.
"""

import html
import pathlib
import re
import subprocess
import sys

HERE = pathlib.Path(__file__)
TSV, PROBE = HERE.with_name("custom_scrollbar.tsv"), HERE.with_name("custom_scrollbar.js")
HEAD = "<!doctype html><meta charset=utf-8>"


def main(chrome, tmp):
    tmp = pathlib.Path(tmp)
    tmp.mkdir()
    win = subprocess.run(["wslpath", "-m", tmp], check=True, capture_output=True, text=True).stdout.strip()
    probe, out = PROBE.read_text(encoding="utf-8").strip(), []
    for line in TSV.read_text(encoding="utf-8").splitlines():
        name, page = line.split("\t")[:2]
        shown = f"<script>onload = () => {{ let r = innerWidth + 'x' + innerHeight + '; ' + {probe};"
        shown += "document.documentElement.innerHTML = '<body><pre></pre>'; document.querySelector('pre').textContent = r }</script>"
        (tmp / f"{name}.html").write_text(HEAD + page + shown, encoding="utf-8")
        scale = re.match(r"(?:dpr([\d.]+)-)?", name)[1] or "1"
        args = ["--headless", "--disable-gpu", f"--force-device-scale-factor={scale}", "--window-size=1200,800"]
        args += [f"--user-data-dir={win}/profile", "--dump-dom", f"file:///{win}/{name}.html"]
        dom = subprocess.run([chrome, *args], check=True, timeout=120, capture_output=True).stdout.decode()
        got = html.unescape(re.search(r"<pre>(.*?)</pre>", dom, re.S)[1])
        out.append(f"{name}\t{page}\t{got}\n")
        print(name, got[:60])
    TSV.write_text("".join(out), encoding="utf-8")


main(*sys.argv[1:])
