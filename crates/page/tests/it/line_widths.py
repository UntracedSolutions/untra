#!/usr/bin/env python3
"""Эталон `line_widths.tsv`: `lineWidths()` страницы `line_widths.html` в Chrome for Testing 157 (Linux).

    line_widths.py <chrome> [<каталог библиотек>] [--check]

Запись: `# плотность`, затем строки страницы. Плотность задаёт `--force-device-scale-factor`; затем сценарий проверяет, что
`Emulation.setDeviceMetricsOverride` с плотностью 3 меняет `devicePixelRatio`, но не ширины. `--check` не пишет файл, а
сверяет новый съём с записанным. Сеть не нужна.
"""
import os
import subprocess
import sys
import tempfile
import time

from iframe_paint import Devtools

HERE = os.path.dirname(os.path.abspath(__file__))
DENSITIES = ["1", "1.1", "1.25", "1.4", "1.5", "1.6666667", "2"]


def page(name):
    with open(os.path.join(HERE, name), encoding="utf-8") as f:
        return f.read()


def capture(chrome, libs, density):
    with tempfile.TemporaryDirectory(prefix="line-widths-", ignore_cleanup_errors=True) as tmp:
        c = Devtools(chrome, libs, [
            "--headless=new", "--no-sandbox", "--disable-gpu", "--no-first-run", "--no-proxy-server",
            "--disable-background-networking", "--disable-component-update", "--disable-sync",
            "--host-resolver-rules=MAP * ~NOTFOUND", f"--user-data-dir={tmp}/profile", "--window-size=960,900",
            "--hide-scrollbars", f"--force-device-scale-factor={density}", "about:blank"])
        try:
            target = next(t for t in c.call("Target.getTargets")["targetInfos"] if t["type"] == "page")
            s = c.call("Target.attachToTarget", targetId=target["targetId"], flatten=True)["sessionId"]
            frame = c.call("Page.getFrameTree", s)["frameTree"]["frame"]["id"]
            c.call("Page.setDocumentContent", s, frameId=frame, html=page("line_widths.html"))

            def value(js):
                r = c.call("Runtime.evaluate", s, expression=js, returnByValue=True)
                assert "exceptionDetails" not in r, r
                return r["result"]["value"]

            assert abs(value("devicePixelRatio") - float(density)) < 1e-6, value("devicePixelRatio")
            out = value("lineWidths()")
            c.call("Emulation.setDeviceMetricsOverride", s, width=960, height=800, deviceScaleFactor=3, mobile=False)
            until = time.monotonic() + 10
            while abs(value("devicePixelRatio") - 3) > 1e-6:
                assert time.monotonic() < until, value("devicePixelRatio")
                time.sleep(0.05)
            assert value("lineWidths()") == out, "переопределение плотности изменило ширины"
            c.call("Browser.close")
        finally:
            try:
                c.process.wait(10)
            except subprocess.TimeoutExpired:
                c.process.kill()
                c.process.wait()
            os.close(c.w)
            os.close(c.r)
    return out


def main():
    args = [a for a in sys.argv[1:] if a != "--check"]
    chrome, libs = args[0], args[1] if len(args) > 1 else None
    got = "".join(f"# {d}\n{capture(chrome, libs, d)}\n" for d in DENSITIES)
    if "--check" not in sys.argv:
        with open(os.path.join(HERE, "line_widths.tsv"), "w", encoding="utf-8") as f:
            f.write(got)
        return
    same = got == page("line_widths.tsv")
    print("совпадает" if same else "расходится")
    sys.exit(not same)


if __name__ == "__main__":
    main()
