#!/usr/bin/env python3
# Проверки heavyperf.py и window.sh без сети и браузеров: python3 -I test_heavyperf.py (Linux).
# HEAVYPERF_DIR — каталог проверяемых файлов (по умолчанию свой).
import importlib.util, json, os, subprocess, sys, tempfile, threading, time, unittest
from pathlib import Path

DIR = Path(os.environ.get("HEAVYPERF_DIR") or Path(__file__).resolve().parent)
spec = importlib.util.spec_from_file_location("heavyperf", DIR / "heavyperf.py")
hp = importlib.util.module_from_spec(spec)
spec.loader.exec_module(hp)
CW = Path("/mnt/e/untra-transfer/cft-win64/chrome-win64/chrome.exe")


def rec(kind, i, **kw):
    return dict(dict(item="s", kind=kind, round=i, ok=True, dcl_ms=1, load_ms=1, cpu_ms=1, mem=1 << 20, viewport=[929, 861]), **kw)


def doc(records, rounds=2, **kw):
    return dict(dict(platform="linux", complete=True, rounds=rounds, plan={"sites": ["s"]}, startup=[], pages=[], sites=records,
                     skipped=[]), **kw)


FULL = [rec(k, i) for i in range(2) for k in ("untra", "chrome")]


class Report(unittest.TestCase):
    def report(self, d, **env):
        t = Path(tempfile.mkdtemp())
        (t / "a.json").write_text(json.dumps(d), encoding="utf-8")
        r = subprocess.run([sys.executable, "-I", str(DIR / "heavyperf.py"), "report", str(t / "o.json"), str(t / "a.json")],
                           capture_output=True, text=True, env=dict(os.environ, **env))
        self.assertNotIn("Traceback", r.stderr)
        return r.returncode, r.stdout

    def test_full(self):
        self.assertEqual(self.report(doc(FULL))[0], 0)

    def test_missing_library_is_not_failure(self):
        self.assertEqual(self.report(doc(FULL, skipped=["vue100: нет lib/x"]))[0], 0)

    def test_no_rounds(self):
        self.assertEqual(self.report(doc([], skipped=["sites: предел времени, кругов 0 из 2"]))[0], 1)

    def test_partial_rounds(self):
        self.assertEqual(self.report(doc(FULL[:2], skipped=["sites: предел времени, кругов 1 из 2"]))[0], 1)

    def test_guard_everywhere(self):
        self.assertEqual(self.report(doc([dict(r, guard=True, status=403, title="t") for r in FULL]))[0], 1)

    def test_interrupted(self):
        self.assertEqual(self.report(doc(FULL, complete=False))[0], 1)

    def test_viewport_mismatch_visible(self):
        out = self.report(doc([dict(r, viewport=[913, 700]) if r["kind"] == "chrome" else r for r in FULL]))[1]
        self.assertIn("ОКНО linux", out)

    def test_probe_marked(self):
        self.assertIn("ПРОБА", self.report(doc(FULL), HEAVYPERF_MAXLOAD="999", HEAVYPERF_LOAD="50")[1])
        self.assertNotIn("ПРОБА", self.report(doc(FULL), HEAVYPERF_MAXLOAD="3", HEAVYPERF_LOAD="1")[1])


class Window(unittest.TestCase):
    @unittest.skipUnless(CW.is_file(), "нет хоста WSL с CfT")
    def test_run_code_is_passed(self):
        """Прогон платформы завершился отказом, а отчёт чист: код окна не 0."""
        for win, lin, want in ((0, 0, 0), (1, 0, 1), (0, 124, 1)):
            t = Path(tempfile.mkdtemp())
            (t / "bin").mkdir()
            for name, code in (("python.exe", win), ("python3", lin)):  # отчёт заглушки — всегда 0
                f = t / "bin" / name
                f.write_text(f'#!/bin/sh\n[ "$3" = run ] && exit {code}\nexit 0\n')
                f.chmod(0o755)
            env = dict(os.environ, PATH=f"{t}/bin:{os.environ['PATH']}", HEAVYPERF_OUT=str(t / "out"), HEAVYPERF_MAXLOAD="9999",
                       HEAVYPERF_PROFILE=__file__)
            r = subprocess.run(["bash", str(DIR / "window.sh"), __file__, __file__], env=env, capture_output=True, text=True)
            self.assertEqual(r.returncode, want, r.stdout + r.stderr)


class Failed(unittest.TestCase):
    def test_sampler_stops(self):
        """Отказ навигации: поток опроса ОЗУ после захода не живёт."""
        class Fake:
            sid = None

            def __init__(self, cfg, kind):
                self.proc = self.c = self
                self.t0 = 0

            def sample(self):
                return 1

            def call(self, *a, **kw):
                return {"errorText": "net::ERR_FAILED"}

            events = []

            def close(self):
                pass

        real, hp.Browser = hp.Browser, Fake
        try:
            for fn in (lambda: hp.page_run({"work": "/tmp"}, "untra", "x"), lambda: hp.site_run({}, "untra", "https://x/")):
                before = threading.active_count()
                with self.assertRaises(RuntimeError):
                    fn()
                time.sleep(0.2)
                self.assertEqual(threading.active_count(), before)
        finally:
            hp.Browser = real

    def test_unreadable_memory_is_counted(self):
        real = hp.Path.read_text

        def deny(self, *a, **kw):
            if self.name == "smaps_rollup":
                raise PermissionError(13, "Permission denied")
            return real(self, *a, **kw)

        proc = hp.Proc(["/bin/sleep", "5"])
        hp.Path.read_text = deny
        try:
            peak = hp.Peak(proc)
            time.sleep(0.3)
            with self.assertRaisesRegex(RuntimeError, "smaps_rollup"):
                peak.done()
            self.assertGreater(peak.lost, 0)
        finally:
            hp.Path.read_text = real
            proc.close()


if __name__ == "__main__":
    unittest.main()
