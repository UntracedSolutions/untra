#!/usr/bin/env python3
# Сценарии тихого окна (№106 А3): untra против Chrome for Testing 157. Один файл на обе платформы,
# только stdlib: на Linux — python3 (процессы из /proc), на Windows — python.exe (функции perfwin.py).
# heavyperf.py run <untra> <chrome> <профиль> <рабочий каталог> <выход.json> <кругов> <предел, с> [сценарии]
# heavyperf.py report <выход.json> <файл json>...
# Определения, одинаковые для обоих браузеров:
#   ОЗУ     — пик суммы по дереву процессов за весь заход: Linux Private_Clean+Private_Dirty, Windows private working set;
#   ЦП      — user+kernel дерева от запуска до снятия метрик (Linux: опрос /proc, Windows: job object);
#   готово  — от запуска процесса до ответа страницы по CDP;
#   DCL/load — из Navigation Timing самой страницы.
import base64, hashlib, json, os, queue, shutil, socket, struct, subprocess, sys, threading, time, urllib.request
from pathlib import Path

WIN = os.name == "nt"
HERE = Path(__file__).resolve().parent
CHROME_ALLOWED_WIN = r"E:\untra-transfer\cft-win64\chrome-win64\chrome.exe"
SITES = [("cnn", "https://edition.cnn.com/"), ("habr", "https://habr.com/ru/feed/"), ("github", "https://github.com/")]
PAGES = [("list100", []), ("react100", ["react.production.min.js", "react-dom.production.min.js"]),
         ("preact100", ["preact.min.js"]), ("vue100", ["vue.global.prod.js"])]
NAV_TIMEOUT, SETTLE = 45, 2.0
QUIET_LOAD = 3.0  # выше — проба: числа недействительны
ATTEMPT_LIMIT = 100  # с: общий предел захода; по нему убиваются процессы этого захода
LIVE = []  # процессы текущего захода
CHROME_LIBS = Path("/Volumes/Untra/tools/chrome-libs/root/usr/lib/x86_64-linux-gnu")
# Признаки страницы проверки защиты. Только пометка строки: страница не обходится.
GUARD_STATUS = (403, 429, 503)
GUARD_WORDS = ("just a moment", "access denied", "are you a robot", "are you human", "captcha",
               "attention required", "verify you are", "unusual traffic", "ddos", "проверка браузера")


def ms(t0):
    return (time.perf_counter() - t0) * 1000


# ---- процессы ----
if WIN:
    _src = (HERE.parent / "perfwin" / "perfwin.py").read_text(encoding="utf-8")
    W = {"__name__": "perfwin_lib", "__file__": str(HERE.parent / "perfwin" / "perfwin.py")}
    exec(compile(_src.rsplit("\nmain()", 1)[0], W["__file__"], "exec"), W)  # без запуска замера

    class Proc:
        def __init__(self, args, out=subprocess.DEVNULL, err=subprocess.DEVNULL):
            self.t0 = time.perf_counter()
            self.p = subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=out, stderr=err)
            self.spawn_ms = ms(self.t0)
            LIVE.append(self)
            self.job = W["Job"](self.p)
            self.family = {}

        def sample(self):
            self.family.update(W["tree"](self.p.pid))
            return W["tree_sample"](self.p.pid)[0]

        def cpu_ms(self):
            return self.job.cpu_ms()

        def close(self):
            self.family.update(W["tree"](self.p.pid))
            if self.p.poll() is None:
                self.p.kill()
            self.p.wait()
            W["kill_family"](self.family)
            self.job.close()
else:
    TICK = os.sysconf("SC_CLK_TCK")

    def proc_tree(root):
        parent, ticks = {}, {}
        for n in os.listdir("/proc"):
            if n.isdigit():
                try:
                    f = Path(f"/proc/{n}/stat").read_text().rsplit(")", 1)[1].split()
                except OSError:  # процесс уже вышел
                    continue
                parent[int(n)] = int(f[1])
                ticks[int(n)] = (f[19], int(f[11]) + int(f[12]))  # время старта, utime+stime
        res = {root} if root in parent else set()
        while True:
            more = {p for p, pp in parent.items() if pp in res and p not in res}
            if not more:
                return {p: ticks[p] for p in res}
            res |= more

    class MemUnread(Exception):
        """ОЗУ живого процесса дерева не прочитано: сумма снимка неполна. Тики ЦП при этом уже записаны."""

    class Proc:
        def __init__(self, args, out=subprocess.DEVNULL, err=subprocess.DEVNULL):
            self.t0 = time.perf_counter()
            env = None
            if Path(args[0]).name == "chrome" and CHROME_LIBS.is_dir():  # библиотеки Chrome без sudo — только ему
                env = dict(os.environ, LD_LIBRARY_PATH=str(CHROME_LIBS))
            self.p = subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=out, stderr=err, env=env)
            self.spawn_ms = ms(self.t0)
            LIVE.append(self)
            self.family = {}  # (pid, время старта) -> тики

        def sample(self):
            mem, unread = 0, None
            for pid, (start, t) in proc_tree(self.p.pid).items():
                self.family[(pid, start)] = t
                try:
                    for line in Path(f"/proc/{pid}/smaps_rollup").read_text().splitlines():
                        if line.startswith(("Private_Clean:", "Private_Dirty:")):
                            mem += int(line.split()[1]) * 1024
                except (FileNotFoundError, ProcessLookupError):  # процесс уже вышел
                    continue
                except OSError as e:
                    unread = f"smaps_rollup {pid}: {e.strerror}"
            if unread:
                raise MemUnread(unread)
            return mem

        def ticks(self):
            try:
                self.sample()
            except MemUnread:  # для ЦП и уборки ОЗУ не нужна
                pass

        def cpu_ms(self):
            self.ticks()
            return sum(self.family.values()) * 1000 / TICK

        def close(self):
            self.ticks()
            if self.p.poll() is None:
                self.p.kill()
            self.p.wait()
            for pid, start in self.family:  # только свои PID: совпадает и время старта
                try:
                    if Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[19] == start:
                        os.kill(pid, 9)
                except OSError:
                    continue


LOST = SystemExit if WIN else MemUnread  # perfwin отказывает через sys.exit


class Peak:
    """Пик ОЗУ дерева: опрос в отдельном потоке всё время захода."""

    def __init__(self, proc):
        self.peak, self.lost, self.last, self.error, self.stop = 0, 0, None, None, threading.Event()

        def loop():
            try:
                while not self.stop.is_set():
                    try:
                        self.peak = max(self.peak, proc.sample())
                    except LOST as e:  # процесс дерева не дал ОЗУ — снимок отброшен целиком
                        self.lost, self.last = self.lost + 1, repr(e)
                    self.stop.wait(0.05)
            except BaseException as e:  # perfwin отказывает через sys.exit
                self.error = repr(e)

        self.t = threading.Thread(target=loop, daemon=True)
        self.t.start()

    def halt(self):
        self.stop.set()
        self.t.join()

    def done(self):
        self.halt()
        if self.error or not self.peak:
            raise RuntimeError(f"ОЗУ не снято: {self.error}, отброшено снимков {self.lost} ({self.last})")
        return self.peak


# ---- CDP ----
class CDP:
    def __init__(self, url):
        hostport, path = url[len("ws://"):].split("/", 1)
        host, port = hostport.split(":")
        self.s = socket.create_connection((host, int(port)), timeout=30)
        key = base64.b64encode(os.urandom(16)).decode()
        self.s.sendall((f"GET /{path} HTTP/1.1\r\nHost: {hostport}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
                        f"Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n").encode())
        self.buf = b""
        while b"\r\n\r\n" not in self.buf:
            self._recv()
        self.buf = self.buf.split(b"\r\n\r\n", 1)[1]
        self.n, self.events = 0, []

    def _recv(self):
        d = self.s.recv(65536)
        if not d:
            raise RuntimeError("WebSocket закрыт")
        self.buf += d

    def _message(self):
        msg = b""
        while True:
            while True:  # кадр целиком; при таймауте буфер не теряется
                if len(self.buf) >= 2:
                    ln, off = self.buf[1] & 0x7F, 2
                    ext = {126: 2, 127: 8}.get(ln, 0)
                    if len(self.buf) >= off + ext:
                        if ext:
                            ln, off = int.from_bytes(self.buf[2:2 + ext], "big"), 2 + ext
                        if len(self.buf) >= off + ln:
                            break
                self._recv()
            fin, op, data = self.buf[0] & 0x80, self.buf[0] & 0x0F, self.buf[off:off + ln]
            self.buf = self.buf[off + ln:]
            if op in (0, 1):
                msg += data
                if fin:
                    return json.loads(msg)

    def send(self, method, params=None, sid=None):
        self.n += 1
        m = {"id": self.n, "method": method, "params": params or {}}
        if sid:
            m["sessionId"] = sid
        p = json.dumps(m).encode()
        head = bytes([0x81, 0x80 | len(p)]) if len(p) < 126 else b"\x81\xfe" + struct.pack(">H", len(p))
        mask = os.urandom(4)
        self.s.sendall(head + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(p)))
        return self.n

    def call(self, method, params=None, sid=None, timeout=30):
        i = self.send(method, params, sid)
        end = time.perf_counter() + timeout
        while True:
            self.s.settimeout(max(end - time.perf_counter(), 0.01))
            r = self._message()
            if r.get("id") == i:
                if "error" in r:
                    raise RuntimeError(f"{method}: {r['error'].get('message')}")
                return r.get("result", {})
            if "method" in r:
                self.events.append(r)

    def wait(self, pred, timeout):
        end = time.perf_counter() + timeout
        while True:
            for e in self.events:
                if pred(e):
                    return e
            left = end - time.perf_counter()
            if left <= 0:
                return None
            self.s.settimeout(left)
            try:
                r = self._message()
            except socket.timeout:
                return None
            if "method" in r:
                self.events.append(r)


def chrome_args(cfg, prof):
    """UA — из профиля, как у untra (без --user-agent сайты видят HeadlessChrome); размер окна — fit_window."""
    return [cfg["chrome"], "--headless=new", "--disable-gpu", "--no-first-run", f"--user-data-dir={prof}",
            f"--user-agent={cfg['ua']}", "--window-size={},{}".format(*cfg["outer"])] + ([] if WIN else ["--no-sandbox"])


class Browser:
    """Процесс с CDP и пустой вкладкой; оба браузера ждутся по строке `ws://` в stderr."""

    def __init__(self, cfg, kind):
        self.prof = Path(cfg["work"]) / "tmp-profile"
        shutil.rmtree(self.prof, ignore_errors=True)
        if kind == "untra":
            args = [cfg["untra"], "cdp", "--profile", cfg["profile"], "--port", "0"]
        else:
            args = chrome_args(cfg, self.prof) + ["--no-default-browser-check", "--remote-debugging-port=0", "about:blank"]
        self.proc = Proc(args, err=subprocess.PIPE)
        try:
            lines = queue.Queue()

            def drain():
                for raw in self.proc.p.stderr:
                    if b"ws://" in raw:
                        lines.put(raw.decode("utf-8", "replace"))
                lines.put(None)

            threading.Thread(target=drain, daemon=True).start()
            try:
                line = lines.get(timeout=30)
            except queue.Empty:
                line = None
            if not line:
                raise RuntimeError(f"{kind}: нет строки ws:// в stderr (код {self.proc.p.poll()})")
            url = "ws://" + line.split("ws://", 1)[1].split()[0]
            if "…" in url:
                base = url[len("ws://"):].split("/", 1)[0]
                url = json.load(urllib.request.urlopen(f"http://{base}/json/version", timeout=10))["webSocketDebuggerUrl"]
            self.c = CDP(url)
            tid = None
            if kind == "chrome":
                for _ in range(2000):
                    tid = next((t["targetId"] for t in self.c.call("Target.getTargets")["targetInfos"] if t["type"] == "page"), None)
                    if tid:
                        break
                    time.sleep(0.002)
            tid = tid or self.c.call("Target.createTarget", {"url": "about:blank"})["targetId"]
            self.sid = self.c.call("Target.attachToTarget", {"targetId": tid, "flatten": True})["sessionId"]
            self.c.call("Runtime.evaluate", {"expression": "1", "returnByValue": True}, self.sid)
            self.ready_ms = ms(self.proc.t0)
        except BaseException:
            self.close()
            raise

    def evaluate(self, expr, timeout=30):
        r = self.c.call("Runtime.evaluate", {"expression": expr, "returnByValue": True, "awaitPromise": True}, self.sid, timeout)
        if "exceptionDetails" in r:
            raise RuntimeError("исключение в странице: " + str(r["exceptionDetails"].get("text")))
        return r["result"].get("value")

    def about(self):
        """После снятия метрик: размер области страницы и версия."""
        return dict(viewport=self.evaluate("[innerWidth,innerHeight]"), product=self.c.call("Browser.getVersion").get("product"))

    def close(self):
        self.proc.close()
        shutil.rmtree(self.prof, ignore_errors=True)


# ---- сценарии: каждый заход возвращает словарь метрик или бросает исключение ----
def one_shot(args):
    """Разовый запуск: CreateProcess/spawn, первая строка stdout, выход."""
    proc = Proc(args, out=subprocess.PIPE)
    watchdog = threading.Timer(30, proc.p.kill)
    watchdog.start()
    try:
        first = proc.p.stdout.readline()
        first_ms = ms(proc.t0)
        proc.p.stdout.read()
        code = proc.p.wait()
        total = ms(proc.t0)
        if code:
            raise RuntimeError(f"код {code}: {Path(args[0]).name} {args[1]}")
        return dict(spawn_ms=proc.spawn_ms, first_ms=first_ms if first else None, total_ms=total)
    finally:
        watchdog.cancel()
        proc.close()


def startup_run(cfg, kind):
    empty = Path(cfg["work"]) / "empty.html"
    if kind == "untra":
        r = one_shot([cfg["untra"], "run", str(empty), "--idle-ms", "0", "--eval", "1", "--profile", cfg["profile"]])
        h = one_shot([cfg["untra"], "--help"])
        r.update(help_spawn_ms=h["spawn_ms"], help_total_ms=h["total_ms"])
    else:
        prof = Path(cfg["work"]) / "tmp-profile"
        shutil.rmtree(prof, ignore_errors=True)
        r = one_shot(chrome_args(cfg, prof) + ["--dump-dom", empty.as_uri()])
    noop = one_shot([r"C:\Windows\System32\cmd.exe", "/c", "exit"] if WIN else ["/bin/true", "-"])
    r.update(noop_spawn_ms=noop["spawn_ms"], noop_total_ms=noop["total_ms"])
    b = Browser(cfg, kind)
    try:
        r.update(cdp_spawn_ms=b.proc.spawn_ms, cdp_ready_ms=b.ready_ms, **b.about())
    finally:
        b.close()
    return r


def page_run(cfg, kind, name):
    b = Browser(cfg, kind)
    peak = Peak(b.proc)
    try:
        url = (Path(cfg["work"]) / f"{name}.html").as_uri()
        nav = b.c.call("Page.navigate", {"url": url}, b.sid)
        if nav.get("errorText"):
            raise RuntimeError("навигация: " + nav["errorText"])
        expr = (f"new Promise((ok,no)=>{{const end=Date.now()+20000;const t=()=>{{if(location.href==={json.dumps(url)}&&window.__ready)"
                "ok(document.querySelectorAll('li').length);else if(Date.now()>end)no(new Error('not ready'));else setTimeout(t,2)};t()})")
        items = None
        for attempt in range(50):
            try:
                items = b.evaluate(expr)
                break
            except RuntimeError as e:  # контекст старого документа уничтожен навигацией
                if attempt == 49 or "исключение в странице" in str(e):
                    raise
                time.sleep(0.005)
        ready = ms(b.proc.t0)
        if items != 100:
            raise RuntimeError(f"на странице {items} элементов вместо 100")
        time.sleep(0.4)
        cpu = b.proc.cpu_ms()
        return dict(ready_ms=ready, mem=peak.done(), mem_lost=peak.lost, cpu_ms=cpu, **b.about())
    finally:
        peak.halt()
        b.close()


def site_run(cfg, kind, url):
    b = Browser(cfg, kind)
    peak = Peak(b.proc)
    try:
        b.c.call("Page.enable", sid=b.sid)
        b.c.call("Network.enable", sid=b.sid)
        b.c.call("Page.setLifecycleEventsEnabled", {"enabled": True}, b.sid)
        b.c.events.clear()
        nav = b.c.call("Page.navigate", {"url": url}, b.sid, NAV_TIMEOUT)
        if nav.get("errorText"):
            raise RuntimeError("навигация: " + nav["errorText"])
        loader, frame = nav.get("loaderId"), nav["frameId"]
        loaded = b.c.wait(lambda e: e["method"] == "Page.lifecycleEvent" and e["params"]["name"] == "load"
                          and e["params"]["loaderId"] == loader and e["params"]["frameId"] == frame, NAV_TIMEOUT)
        if loaded:
            time.sleep(SETTLE)
        v = json.loads(b.evaluate(
            "JSON.stringify((()=>{const n=performance.getEntriesByType('navigation')[0]||{};return {dcl:n.domContentLoadedEventEnd||0,"
            "load:n.loadEventEnd||0,title:document.title,nodes:document.getElementsByTagName('*').length,"
            "text:(document.body?document.body.innerText:'').slice(0,600)}})())", 20))
        status = None
        for e in b.c.events:
            p = e.get("params", {})
            if e["method"] == "Network.responseReceived" and p.get("type") == "Document" and p.get("frameId") == frame:
                status = p["response"].get("status")
        hay = (v["title"] + " " + v["text"]).lower()
        guard = status in GUARD_STATUS or (v["nodes"] < 400 and any(w in hay for w in GUARD_WORDS))
        cpu = b.proc.cpu_ms()
        r = dict(dcl_ms=v["dcl"], load_ms=v["load"], cpu_ms=cpu, mem=peak.done(), mem_lost=peak.lost, status=status,
                 nodes=v["nodes"], title=v["title"][:60], guard=guard, **b.about())
        if not guard and v["nodes"] < 50:
            raise RuntimeError(f"пустая страница: узлов {v['nodes']}, статус {status}")
        if not guard and (not loaded or not v["load"] or not v["dcl"]):
            raise RuntimeError(f"нет load за {NAV_TIMEOUT} с (статус {status}, узлов {v['nodes']})")
        return r
    finally:
        peak.halt()
        b.close()


# ---- прогон ----
def attempt(records, fn, **tag):
    LIVE.clear()
    expired = threading.Event()

    def expire():
        expired.set()
        for proc in list(LIVE):  # обрыв процесса рвёт CDP и stdout: заход кончается ошибкой, уборка — в close()
            proc.p.kill()

    watchdog = threading.Timer(ATTEMPT_LIMIT, expire)
    watchdog.start()
    try:
        r = fn()
        if expired.is_set():
            raise RuntimeError("истёк")
        records.append(dict(tag, ok=True, **r))
    except (Exception, SystemExit) as e:
        why = f"предел захода {ATTEMPT_LIMIT} с; " if expired.is_set() else ""
        records.append(dict(tag, ok=False, error=f"{why}{type(e).__name__}: {e}"[:200]))
    finally:
        watchdog.cancel()
    r = records[-1]
    print(" ".join(str(x) for x in tag.values()), "ok" if r["ok"] else r["error"], "GUARD" if r.get("guard") else "",
          file=sys.stderr, flush=True)


def order(i):
    """ABBA: untra, chrome, chrome, untra, …"""
    return ("untra", "chrome") if i % 2 == 0 else ("chrome", "untra")


def binary(path):
    """Хеши исполняемого файла и библиотеки рядом: untra.exe — оболочка untra.dll."""
    files = [Path(path)] + [x for x in [Path(path).with_suffix(".dll")] if x.is_file() and x != Path(path)]
    return {f.name: hashlib.sha256(f.read_bytes()).hexdigest() for f in files}


def host_load():
    """Linux — loadavg1; Windows — доля занятости процессоров за 0,3 с (числа loadavg там нет)."""
    if not WIN:
        return dict(load1=os.getloadavg()[0])
    i0, t0 = W["sys_times"]()
    time.sleep(0.3)
    i1, t1 = W["sys_times"]()
    return dict(cpu_busy=round(1 - (i1 - i0) / max(t1 - t0, 1.0), 3))


def fit_window(cfg, win):
    """Внешний размер, при котором область страницы Chrome равна профильной: рамка headless своя у каждой платформы."""
    want = (win["inner_width"], win["inner_height"])
    cfg["outer"] = (win["outer_width"], win["outer_height"])
    b = Browser(cfg, "chrome")
    try:
        got = b.about()["viewport"]
    finally:
        b.close()
    cfg["outer"] = tuple(o + w - g for o, w, g in zip(cfg["outer"], want, got))


def run(untra, chrome, profile, work, outp, rounds, limit, scenarios="startup,pages,sites"):
    if WIN and os.path.normcase(os.path.normpath(chrome)) != os.path.normcase(CHROME_ALLOWED_WIN):
        sys.exit(f"разрешён только {CHROME_ALLOWED_WIN}")
    rounds, deadline = int(rounds), time.perf_counter() + float(limit)
    work = Path(work)
    work.mkdir(parents=True, exist_ok=True)
    (work / "empty.html").write_text("<!doctype html><meta charset=utf-8><title>e</title>", encoding="utf-8")
    shutil.copy(profile, work / "profile.json")
    prof = json.loads(Path(profile).read_text(encoding="utf-8"))
    cfg = dict(untra=untra, chrome=chrome, profile=str(work / "profile.json"), work=str(work), ua=prof["net"]["user_agent"])
    res = dict(platform="windows" if WIN else "linux", complete=False, untra=untra, chrome=chrome,
               sha256=dict(untra=binary(untra), chrome=binary(chrome)), rounds=rounds, load=[], plan={},
               startup=[], pages=[], sites=[], skipped=[])

    def save():
        Path(outp).write_text(json.dumps(res, ensure_ascii=False, indent=1), encoding="utf-8")

    pages = []
    for name, libs in PAGES:
        miss = [x for x in libs if not (HERE / "lib" / x).is_file()]
        if miss:
            res["skipped"].append(f"{name}: нет lib/{', lib/'.join(miss)} — в репозитории библиотек нет, сценарий их не качает")
            continue
        pages.append(name)
        shutil.copy(HERE / "pages" / f"{name}.html", work)
        for x in libs:
            shutil.copy(HERE / "lib" / x, work)
    plan = {"startup": [("empty", lambda k: startup_run(cfg, k))],
            "pages": [(n, lambda k, n=n: page_run(cfg, k, n)) for n in pages],
            "sites": [(n, lambda k, u=u: site_run(cfg, k, u)) for n, u in SITES]}
    res["plan"] = {sc: [n for n, _ in plan[sc]] for sc in scenarios.split(",")}
    save()
    fit_window(cfg, prof["screen"]["window"])
    res["chrome_outer"] = cfg["outer"]
    for sc in res["plan"]:
        for i in range(rounds):  # круг проходит все пункты: при нехватке времени выборки остаются равными
            if time.perf_counter() > deadline:
                res["skipped"].append(f"{sc}: предел времени, кругов {i} из {rounds}")
                break
            res["load"].append(dict(scenario=sc, round=i, **host_load()))
            for item, fn in plan[sc]:
                for kind in order(i):
                    attempt(res[sc], lambda: fn(kind), item=item, kind=kind, round=i)
                    save()
    res["load"].append(host_load())
    res["complete"] = True
    save()
    bad = problems(res)
    print("\n".join(bad), file=sys.stderr)
    sys.exit(1 if bad else 0)


# ---- отчёт ----
def stat(rs, key, scale=1.0):
    v = sorted(r[key] * scale for r in rs if r.get(key) is not None)
    if not v:
        return "—"
    n = len(v)
    med = (v[(n - 1) // 2] + v[n // 2]) / 2
    f = (lambda x: f"{x:.0f}") if med >= 20 else (lambda x: f"{x:.1f}")
    return f"{f(med)}[{f(v[0])}-{f(v[-1])}]"


COLUMNS = {
    "startup": [("spawn_ms", "spawn", 1), ("first_ms", "1-я строка", 1), ("total_ms", "разовый", 1),
                ("cdp_ready_ms", "CDP готов", 1), ("noop_total_ms", "пустой процесс", 1)],
    "pages": [("ready_ms", "готово мс", 1), ("mem", "ОЗУ МБ", 2 ** -20), ("cpu_ms", "ЦП мс", 1)],
    "sites": [("dcl_ms", "DCL", 1), ("load_ms", "load", 1), ("cpu_ms", "ЦП", 1), ("mem", "ОЗУ МБ", 2 ** -20)],
}


def problems(d):
    """Чего не хватает до полного замера; пусто — снято всё намеченное."""
    bad = [] if any(d["plan"].values()) else [f"ОТКАЗ {d['platform']}: снимать было нечего"]
    for sc, items in d["plan"].items():
        for item in items:
            for kind in ("untra", "chrome"):
                rs = [r for r in d[sc] if r["item"] == item and r["kind"] == kind]
                failed, guard = [r for r in rs if not r["ok"]], [r for r in rs if r.get("guard")]
                where = f"{d['platform']} {sc}/{item} {kind}"
                if failed:
                    bad.append(f"ОТКАЗ {where} {len(failed)} из {len(rs)}: {failed[-1]['error'][:90]}")
                if len(rs) < d["rounds"] or not rs:
                    bad.append(f"НЕПОЛНО {where}: кругов {len(rs)} из {d['rounds']}")
                elif len(guard) == len(rs):
                    bad.append(f"НЕ СНЯТО {where}: страница защиты во всех заходах")
    return bad


def remarks(d):
    """Видимые оговорки: код возврата не меняют."""
    out, rs = [], [r for sc in COLUMNS for r in d[sc]]
    for sc in COLUMNS:
        for item, kind in dict.fromkeys((r["item"], r["kind"]) for r in d[sc] if r.get("guard")):
            g = [r for r in d[sc] if r["item"] == item and r["kind"] == kind and r.get("guard")]
            out.append(f"ЗАЩИТА {d['platform']} {sc}/{item} {kind} {len(g)}: статус {g[-1].get('status')}, «{g[-1].get('title')}»"[:140])
    seen = {k: sorted({"×".join(map(str, r["viewport"])) for r in rs if r["kind"] == k and r.get("viewport")}) for k in ("untra", "chrome")}
    if seen["untra"] and seen["chrome"] and seen["untra"] != seen["chrome"]:
        out.append(f"ОКНО {d['platform']} не совпало: untra {', '.join(seen['untra'])}; chrome {', '.join(seen['chrome'])}")
    for k in ("untra", "chrome"):
        n = sum(r.get("mem_lost", 0) for r in rs if r["kind"] == k)
        if n:
            out.append(f"ОЗУ {d['platform']} {k}: отброшено неполных снимков {n}, пик мог быть выше")
    return out


def report(outp, *files):
    docs, bad = [], []
    for f in files:
        try:
            d = json.loads(Path(f).read_text(encoding="utf-8"))
        except (OSError, ValueError) as e:
            bad.append(f"ОТКАЗ платформы: {f}: {type(e).__name__}")
            continue
        if d.get("complete") is True:
            docs.append(d)
        else:  # остался от прогона, убитого по пределу
            bad.append(f"ОТКАЗ платформы: {f}: прогон прерван, числа не взяты")
    lines = ["untra | Chrome 157; медиана[мин-макс], только удачные заходы без страницы защиты (n)"]
    limit, start = os.environ.get("HEAVYPERF_MAXLOAD"), os.environ.get("HEAVYPERF_LOAD")
    if limit is None or start is None:
        lines.append("нагрузка при старте не записана")
    elif float(limit) > QUIET_LOAD or float(start) >= QUIET_LOAD:
        lines.append(f"ПРОБА, числа недействительны: load {start} при допуске {limit} (тихо — ниже {QUIET_LOAD:g})")
    else:
        lines.append(f"load при старте {start}")
    for sc, cols in COLUMNS.items():
        lines.append(f"== {sc}: " + ", ".join(c[1] for c in cols))
        for d in docs:
            for item in dict.fromkeys(r["item"] for r in d[sc]):
                cells = []
                for kind in ("untra", "chrome"):
                    rs = [r for r in d[sc] if r["item"] == item and r["kind"] == kind]
                    good = [r for r in rs if r["ok"] and not r.get("guard")]
                    cells.append(f"({len(good)}) " + " ".join(stat(good, k, s) for k, _, s in cols))
                lines.append(f"{d['platform'][:3]} {item}: {cells[0]} | {cells[1]}")
    bad += [x for d in docs for x in problems(d)]
    notes = bad + [x for d in docs for x in remarks(d)]
    notes += sorted({f"ПРОПУСК {d['platform']} {s}" for d in docs for s in d["skipped"]})
    room = 40 - len(lines)
    lines += notes if len(notes) <= room else notes[:room - 1] + [f"… ещё {len(notes) - room + 1} строк — notes в JSON"]
    meta = {d["platform"]: d for d in docs}
    Path(outp).write_text(json.dumps(dict(load=start, maxload=limit, platforms=meta, table=lines, notes=notes), ensure_ascii=False, indent=1), encoding="utf-8")
    print("\n".join(lines))
    sys.exit(1 if bad or not docs else 0)  # 1 — снято не всё; отчёт написан


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    sys.stderr.reconfigure(encoding="utf-8")
    {"run": run, "report": report}[sys.argv[1]](*sys.argv[2:])
