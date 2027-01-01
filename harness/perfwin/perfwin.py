# Замер C («легче Chrome») на Windows; вызывается из `./x perf chrome --windows` (Windows-python, только stdlib).
# perfwin.py <untra.exe> <chrome.exe> <каталог страниц> <прогонов> <выходной json> [--skip-chrome] [--cold N]
# Методика та же, что в harness/src/perfchrome.rs: ABAB, запуск = spawn → ответ скрипта в странице,
# выход отдельно, загрузка = loadEventEnd, CPU user+kernel. Память: private working set (страницы без
# бита Shared в QueryWorkingSet) и working set по всему дереву процессов. Выход 2 — замер отклонён (загрузка хоста), 3 — замер не удался (нет доступа, сбой API, неверный Chrome).
# --cold N: после тёплого замера N холодных запусков (ABAB) — перед каждым файлы поставки (untra.exe и untra.dll; весь каталог
# Chrome) вытесняются из кеша Windows без прав администратора, см. evict(). Холодны только они: системные DLL, шрифты и кеш
# самого диска остаются тёплыми. Вытеснить не вышло или жёсткие сбои страниц его не подтвердили — чисел нет, только причина.
import base64, ctypes, json, os, shutil, socket, struct, subprocess, sys, tempfile, threading, time
from ctypes import wintypes as wt
from pathlib import Path

sys.stderr.reconfigure(encoding="utf-8")
PROF_BASE = None  # временные профили Chrome — в каталоге страниц на D:, не в %TEMP%
CHROME_ALLOWED = r"E:\untra-transfer\cft-win64\chrome-win64\chrome.exe"
PAGES = ["empty", "nodes_5k", "article"]
SETTLE_MS = 400
MIN_AVAIL_BYTES = 2 * 1024 ** 3

k32 = ctypes.WinDLL("kernel32", use_last_error=True)
k32.OpenProcess.restype = wt.HANDLE
k32.OpenProcess.argtypes = [wt.DWORD, wt.BOOL, wt.DWORD]
k32.WaitForSingleObject.argtypes = [wt.HANDLE, wt.DWORD]
k32.TerminateProcess.argtypes = [wt.HANDLE, wt.UINT]
k32.CloseHandle.argtypes = [wt.HANDLE]
k32.K32QueryWorkingSet.argtypes = [wt.HANDLE, ctypes.c_void_p, wt.DWORD]
k32.GetProcessTimes.argtypes = [wt.HANDLE] + [ctypes.POINTER(wt.FILETIME)] * 4
k32.CreateToolhelp32Snapshot.restype = wt.HANDLE
k32.CreateToolhelp32Snapshot.argtypes = [wt.DWORD, wt.DWORD]
k32.Process32FirstW.argtypes = k32.Process32NextW.argtypes = [wt.HANDLE, ctypes.c_void_p]
k32.GetSystemTimes.argtypes = [ctypes.POINTER(wt.FILETIME)] * 3
k32.GlobalMemoryStatusEx.argtypes = [ctypes.c_void_p]
k32.CreateJobObjectW.restype = wt.HANDLE
k32.CreateJobObjectW.argtypes = [ctypes.c_void_p, wt.LPCWSTR]
k32.AssignProcessToJobObject.argtypes = [wt.HANDLE, wt.HANDLE]
k32.QueryInformationJobObject.argtypes = [wt.HANDLE, ctypes.c_int, ctypes.c_void_p, wt.DWORD, ctypes.c_void_p]
k32.CreateFileW.restype = wt.HANDLE
k32.CreateFileW.argtypes = [wt.LPCWSTR, wt.DWORD, wt.DWORD, ctypes.c_void_p, wt.DWORD, wt.DWORD, wt.HANDLE]
k32.GetFileTime.argtypes = k32.SetFileTime.argtypes = [wt.HANDLE] + [ctypes.POINTER(wt.FILETIME)] * 3
ntdll = ctypes.WinDLL("ntdll")
ntdll.NtQuerySystemInformation.restype = ctypes.c_uint32
ntdll.NtQuerySystemInformation.argtypes = [ctypes.c_uint32, ctypes.c_void_p, ctypes.c_uint32, ctypes.c_void_p]
QUERY_INFO, VM_READ, QUERY_LIMITED = 0x0400, 0x0010, 0x1000
PAGE = 4096


class PE32(ctypes.Structure):
    _fields_ = [("dwSize", wt.DWORD), ("cntUsage", wt.DWORD), ("th32ProcessID", wt.DWORD),
                ("th32DefaultHeapID", ctypes.c_size_t), ("th32ModuleID", wt.DWORD), ("cntThreads", wt.DWORD),
                ("th32ParentProcessID", wt.DWORD), ("pcPriClassBase", wt.LONG), ("dwFlags", wt.DWORD),
                ("szExeFile", wt.WCHAR * 260)]


class MEMSTAT(ctypes.Structure):
    _fields_ = [("dwLength", wt.DWORD), ("dwMemoryLoad", wt.DWORD)] + [(n, ctypes.c_uint64) for n in
                ("ullTotalPhys", "ullAvailPhys", "ullTotalPageFile", "ullAvailPageFile", "ullTotalVirtual", "ullAvailVirtual", "ullAvailExtendedVirtual")]


def fail(msg):
    """Измерение недостоверно: ошибка (код 3), результат не пишется."""
    print(f"замер не удался: {msg}", file=sys.stderr, flush=True)
    sys.exit(3)


ERROR_INVALID_PARAMETER = 87  # процесс уже завершился


def open_proc(access, pid):
    """Handle процесса; None — процесс уже исчез. Любая другая ошибка (в т.ч. отказ в доступе) — отказ замера."""
    h = k32.OpenProcess(access, False, pid)
    if h:
        return h
    err = ctypes.get_last_error()
    if err == ERROR_INVALID_PARAMETER:
        return None
    fail(f"OpenProcess({pid}, {access:#x}): ошибка Windows {err}")


def times_raw(h):
    """(создан, kernel+user) процесса: создание — FILETIME целым, CPU — мс."""
    c, x, k, u = (wt.FILETIME() for _ in range(4))
    if not k32.GetProcessTimes(h, ctypes.byref(c), ctypes.byref(x), ctypes.byref(k), ctypes.byref(u)):
        fail(f"GetProcessTimes: ошибка Windows {ctypes.get_last_error()}")
    return (c.dwHighDateTime << 32 | c.dwLowDateTime), ft(k) + ft(u)


def creation(pid):
    h = open_proc(QUERY_LIMITED, pid)
    if h is None:
        return None
    try:
        return times_raw(h)[0]
    finally:
        k32.CloseHandle(h)


def tree(root):
    """{pid: время создания} корня и потомков; потомок — только если создан не раньше родителя (защита от PID, занятых заново)."""
    snap = k32.CreateToolhelp32Snapshot(2, 0)
    parent = {}
    e = PE32(); e.dwSize = ctypes.sizeof(PE32)
    ok = k32.Process32FirstW(snap, ctypes.byref(e))
    while ok:
        parent[e.th32ProcessID] = e.th32ParentProcessID
        ok = k32.Process32NextW(snap, ctypes.byref(e))
    k32.CloseHandle(snap)
    rc = creation(root)
    if rc is None:
        return {}
    res = {root: rc}; seen = {}
    while True:
        grew = False
        for pid, pp in parent.items():
            if pp in res and pid not in res and pid != pp:
                if pid not in seen:
                    seen[pid] = creation(pid)
                if seen[pid] is not None and seen[pid] >= res[pp]:
                    res[pid] = seen[pid]; grew = True
        if not grew:
            return res


def kill_family(fam):
    """Добить остатки дерева по PID (с проверкой времени создания); сначала дать 3 с выйти самим."""
    for pid, cre in fam.items():
        h = k32.OpenProcess(0x0001 | 0x00100000 | QUERY_LIMITED, False, pid)  # TERMINATE | SYNCHRONIZE | QUERY_LIMITED
        if not h:
            continue
        try:
            if times_raw(h)[0] == cre and k32.WaitForSingleObject(h, 3000) != 0:
                k32.TerminateProcess(h, 1)
        finally:
            k32.CloseHandle(h)


def ft(f):
    return (f.dwHighDateTime << 32 | f.dwLowDateTime) / 10_000.0  # 100 нс → мс


def mem_of(pid):
    """(private WS, WS) в байтах; None — процесс исчез. Нет доступа — отказ замера."""
    h = open_proc(QUERY_INFO | VM_READ | 0x00100000, pid)  # + SYNCHRONIZE: отличить завершившийся процесс
    if h is None:
        return None
    try:
        n = 1 << 16; tries = 0
        while True:
            buf = (ctypes.c_size_t * n)()
            if k32.K32QueryWorkingSet(h, buf, ctypes.sizeof(buf)):
                cnt = buf[0]
                priv = sum(1 for i in range(1, cnt + 1) if not (buf[i] >> 8) & 1)
                return priv * PAGE, cnt * PAGE
            err = ctypes.get_last_error()
            if err == 24:  # ERROR_BAD_LENGTH
                n = max(n * 2, buf[0] + 4096)
                continue
            if k32.WaitForSingleObject(h, 0) == 0:  # процесс завершился во время запроса
                return None
            tries += 1
            if tries > 20:  # процесс при создании/завершении ещё не отдаёт рабочий набор; живой и 200 мс — отказ
                fail(f"K32QueryWorkingSet({pid}): ошибка Windows {err}")
            time.sleep(0.01)
    finally:
        k32.CloseHandle(h)


def tree_sample(root):
    priv = ws = 0
    for pid in tree(root):
        m = mem_of(pid)
        if m is not None:
            priv += m[0]; ws += m[1]
    return priv, ws


def tree_cpu_ms(root):
    s = 0.0
    for pid in tree(root):
        h = open_proc(QUERY_LIMITED, pid)
        if h is not None:
            s += times_raw(h)[1]; k32.CloseHandle(h)
    return s


class Job:
    """Job object: учёт CPU (user+kernel) процесса и всех его потомков, в том числе уже завершённых."""

    def __init__(self, proc):
        self.h = k32.CreateJobObjectW(None, None)
        if not self.h or not k32.AssignProcessToJobObject(self.h, int(proc._handle)):
            fail(f"job object: ошибка Windows {ctypes.get_last_error()}")

    def cpu_ms(self):
        buf = (ctypes.c_int64 * 6)()  # BASIC_ACCOUNTING: TotalUser, TotalKernel, ThisPeriod ×2, затем DWORD-счётчики
        if not k32.QueryInformationJobObject(self.h, 1, buf, ctypes.sizeof(buf), None):
            fail(f"QueryInformationJobObject: ошибка Windows {ctypes.get_last_error()}")
        return (buf[0] + buf[1]) / 10_000.0

    def close(self):
        k32.CloseHandle(self.h)


# ---- загрузка хоста ----
def sys_times():
    i, k, u = wt.FILETIME(), wt.FILETIME(), wt.FILETIME()
    k32.GetSystemTimes(ctypes.byref(i), ctypes.byref(k), ctypes.byref(u))
    return ft(i), ft(k) + ft(u)  # ядро включает простой


def guard():
    i0, t0 = sys_times(); time.sleep(0.3); i1, t1 = sys_times()
    util = 1.0 - (i1 - i0) / max(t1 - t0, 1.0)  # доля занятости всех логических процессоров
    ms = MEMSTAT(); ms.dwLength = ctypes.sizeof(MEMSTAT); k32.GlobalMemoryStatusEx(ctypes.byref(ms))
    if util > 0.5:
        refuse(f"загрузка CPU Windows {util * 100:.0f}% > 50% (половина ядер)")
    if ms.ullAvailPhys < MIN_AVAIL_BYTES:
        refuse(f"свободно {ms.ullAvailPhys >> 20} МБ < 2048 МБ")
    try:  # loadavg1 WSL: тот же критерий, что у Linux-замера; не проверить — отказ
        r = subprocess.run(["wsl.exe", "-e", "sh", "-c", "cat /proc/loadavg; nproc"], capture_output=True, timeout=10)
        a = r.stdout.decode().split()
        load1, cores = float(a[0]), int(a[-1])
    except (OSError, ValueError, IndexError, subprocess.TimeoutExpired) as ex:
        refuse(f"loadavg1 WSL не проверить ({type(ex).__name__}: {ex})")
    if load1 > cores / 2:
        refuse(f"loadavg1 WSL {load1:.1f} > {cores / 2:.1f} (половина ядер)")


def refuse(msg):
    print(f"результат недействителен, замер отклонён: {msg}", file=sys.stderr)
    sys.exit(2)


# ---- минимальный WebSocket-клиент CDP ----
class CDP:
    def __init__(self, port, path):
        self.s = socket.create_connection(("127.0.0.1", port), timeout=30)
        key = base64.b64encode(os.urandom(16)).decode()
        self.s.sendall((f"GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
                        f"Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n").encode())
        self.buf = b""
        while b"\r\n\r\n" not in self.buf:
            d = self.s.recv(4096)
            if not d:
                raise RuntimeError("WebSocket: закрыто при рукопожатии")
            self.buf += d
        self.buf = self.buf.split(b"\r\n\r\n", 1)[1]
        self.n = 0

    def _need(self, k):
        while len(self.buf) < k:
            d = self.s.recv(65536)
            if not d:
                raise RuntimeError("WebSocket закрыт")
            self.buf += d

    def _frame(self):
        self._need(2)
        ln = self.buf[1] & 0x7F; off = 2
        if ln == 126:
            self._need(4); ln = struct.unpack(">H", self.buf[2:4])[0]; off = 4
        elif ln == 127:
            self._need(10); ln = struct.unpack(">Q", self.buf[2:10])[0]; off = 10
        self._need(off + ln)
        op = self.buf[0] & 0x0F; data = self.buf[off:off + ln]; self.buf = self.buf[off + ln:]
        return op, data

    def call(self, method, params=None, sid=None, timeout=30):
        self.n += 1; i = self.n
        m = {"id": i, "method": method, "params": params or {}}
        if sid:
            m["sessionId"] = sid
        p = json.dumps(m).encode(); mask = os.urandom(4)
        h = b"\x81"
        h += bytes([0x80 | len(p)]) if len(p) < 126 else (b"\xfe" + struct.pack(">H", len(p)) if len(p) < 65536 else b"\xff" + struct.pack(">Q", len(p)))
        self.s.sendall(h + mask + bytes(b ^ mask[j % 4] for j, b in enumerate(p)))
        self.s.settimeout(timeout)
        while True:
            op, data = self._frame()
            if op != 1:
                continue
            r = json.loads(data)
            if r.get("id") == i:
                if "error" in r:
                    raise RuntimeError(f"{method}: {r['error']}")
                return r.get("result", {})


def chrome_run(chrome, page, faults=False):
    family = {}
    prof = tempfile.mkdtemp(prefix="perfwin-chrome-", dir=str(PROF_BASE))
    t0 = time.perf_counter()
    p = subprocess.Popen([chrome, "--headless=new", "--disable-gpu", "--no-first-run", "--no-default-browser-check",
                          "--remote-debugging-port=0", f"--user-data-dir={prof}", "about:blank"],
                         stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        family.update(tree(p.pid))
        port_file = Path(prof) / "DevToolsActivePort"
        while True:
            try:
                lines = port_file.read_text().split("\n")
                if len(lines) >= 2 and lines[1]:
                    break
            except OSError:  # файла ещё нет или Chrome его пишет
                pass
            if time.perf_counter() - t0 > 30:
                raise RuntimeError("Chrome: нет DevToolsActivePort")
            time.sleep(0.002)
        family.update(tree(p.pid))
        c = CDP(int(lines[0]), lines[1])
        target = None
        for _ in range(2000):
            ti = c.call("Target.getTargets")["targetInfos"]
            target = next((i["targetId"] for i in ti if i["type"] == "page"), None)
            if target:
                break
            time.sleep(0.002)
        if not target:
            raise RuntimeError("Chrome: нет страницы about:blank")
        sid = c.call("Target.attachToTarget", {"targetId": target, "flatten": True})["sessionId"]
        c.call("Runtime.evaluate", {"expression": "1", "returnByValue": True}, sid)
        startup = (time.perf_counter() - t0) * 1000
        url = Path(page).as_uri()
        c.call("Page.navigate", {"url": url}, sid)
        expr = ("new Promise(r=>{const d=()=>{const n=performance.getEntriesByType('navigation')[0];"
                f"r(location.href==={json.dumps(url)}&&n&&n.loadEventEnd>0?n.loadEventEnd:0)}};"
                "if(document.readyState==='complete')setTimeout(d,0);else addEventListener('load',()=>setTimeout(d,0))})")
        load = 0.0; dl = time.perf_counter() + 30
        while time.perf_counter() < dl:
            r = c.call("Runtime.evaluate", {"expression": expr, "awaitPromise": True, "returnByValue": True}, sid)
            load = r["result"].get("value") or 0.0
            if load > 0:
                break
            time.sleep(0.05)
        if load <= 0:
            raise RuntimeError("Chrome: страница не загрузилась за 30 с")
        family.update(tree(p.pid))
        cpu = tree_cpu_ms(p.pid)
        end = time.perf_counter() + SETTLE_MS / 1000
        priv = ws = 0
        while time.perf_counter() < end:
            a, b = tree_sample(p.pid); priv = max(priv, a); ws = max(ws, b)
            time.sleep(0.03)
        family.update(tree(p.pid))
        extra = {"faults": tree_faults(p.pid)} if faults else {}
        t1 = time.perf_counter()
        try:
            c.call("Browser.close", timeout=5)
        except (RuntimeError, OSError):
            pass
        p.wait(10)
        exit_ms = (time.perf_counter() - t1) * 1000
        return dict(pss=priv, rss=ws, startup_ms=startup, exit_ms=exit_ms, load_ms=load, cpu_ms=cpu, **extra)
    finally:
        if p.poll() is None:
            family.update(tree(p.pid))
            p.kill(); p.wait()
        kill_family(family)
        shutil.rmtree(prof, ignore_errors=True)


def untra_probe(untra, page, expr):
    t0 = time.perf_counter()
    p = subprocess.Popen([untra, "run", str(page), "--idle-ms", "0", "--eval", expr],
                         stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    job = Job(p)  # CPU по всему дереву untra, включая уже завершённые процессы
    line = p.stdout.readline().decode().strip()
    t1 = time.perf_counter()
    p.wait()
    t2 = time.perf_counter()
    cpu = max(job.cpu_ms(), times_raw(int(p._handle))[1]); job.close()  # job считает с момента привязки — не меньше счёта самого процесса
    if not line:
        raise RuntimeError("untra не вернул результат --eval")
    return dict(ready=(t1 - t0) * 1000, exit=(t2 - t1) * 1000, cpu=cpu, value=line)


def untra_mem(untra, page):
    """ОЗУ untra в окне простоя SETTLE_MS сразу после загрузки страницы (как у Chrome: окно открывается по load).
    `--eval` стартует после загрузки, держит промис HOLD мс и печатает результат; момент строки в stdout = конец
    промиса, значит начало окна (= конец загрузки) = момент строки − HOLD. Снимки идут всё время процесса,
    берутся попавшие в окно: так окно не зависит от медленного старта exe на Windows."""
    hold = SETTLE_MS + 100
    p = subprocess.Popen([untra, "run", str(page), "--idle-ms", "0", "--eval", f"new Promise(r=>setTimeout(()=>r('ok'),{hold}))"],
                         stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    line_at = []
    threading.Thread(target=lambda: (p.stdout.readline(), line_at.append(time.perf_counter())), daemon=True).start()
    samples = []
    while p.poll() is None:
        t = time.perf_counter(); a, b = tree_sample(p.pid)
        samples.append((t, a, b))
        time.sleep(0.03)
    if not line_at:
        raise RuntimeError("untra не вернул результат --eval")
    start = line_at[0] - hold / 1000
    win = [(a, b) for t, a, b in samples if start <= t < start + SETTLE_MS / 1000 and a > 0]
    if len(win) < 5:
        raise RuntimeError(f"untra: в окне простоя только {len(win)} снимков ОЗУ")
    return max(a for a, _ in win), max(b for _, b in win)


def untra_run(untra, d, page):
    start = untra_probe(untra, d / "empty.html", "1")
    load = untra_probe(untra, page, "String(performance.getEntriesByType('navigation')[0].loadEventEnd)")
    lm = float(load["value"])
    if lm <= 0:
        raise RuntimeError("untra: loadEventEnd не выставлен")
    priv, ws = untra_mem(untra, page)
    return dict(pss=priv, rss=ws, startup_ms=start["ready"], exit_ms=start["exit"], load_ms=lm, cpu_ms=load["cpu"])


# ---- холодный запуск ----
class ColdError(Exception):
    """Холодный запуск честно не измерить: причина уходит в отчёт вместо чисел."""


def evict(path):
    """Вытеснить файл из кеша Windows: base::EvictFileFromSystemCache (Chromium, base/test/test_file_util_win.cc) —
    монопольное открытие без буферизации и запись тех же времён файла; содержимое и времена не меняются."""
    for _ in range(20):  # антивирус или уходящий процесс ещё держат файл
        h = k32.CreateFileW(path, 0xC0000000, 0, None, 3, 0x20000000, None)  # READ|WRITE, OPEN_EXISTING, NO_BUFFERING
        if h != ctypes.c_void_p(-1).value:
            break
        err = ctypes.get_last_error()
        time.sleep(0.1)
    else:
        raise ColdError(f"{path}: не открыть монопольно, ошибка Windows {err}")
    try:
        t = [ctypes.byref(wt.FILETIME()) for _ in range(3)]
        if not k32.GetFileTime(h, *t) or not k32.SetFileTime(h, *t):
            raise ColdError(f"{path}: времена файла, ошибка Windows {ctypes.get_last_error()}")
    finally:
        k32.CloseHandle(h)


def parse_faults(raw):
    """{pid: HardFaultCount} из SYSTEM_PROCESS_INFORMATION (x64: смещение 16; UniqueProcessId — 80)."""
    res = {}; off = 0
    while True:
        res[struct.unpack_from("<Q", raw, off + 80)[0]] = struct.unpack_from("<I", raw, off + 16)[0]
        nxt = struct.unpack_from("<I", raw, off)[0]
        if not nxt:
            return res
        off += nxt


def tree_faults(root):
    """Жёсткие сбои страниц (чтения с диска) живых процессов дерева."""
    n = 1 << 20
    while True:
        buf = ctypes.create_string_buffer(n)
        st = ntdll.NtQuerySystemInformation(5, buf, n, None)
        if st == 0:
            break
        if st != 0xC0000004:  # STATUS_INFO_LENGTH_MISMATCH
            raise ColdError(f"NtQuerySystemInformation: {st:#x}")
        n *= 2
    got = parse_faults(buf.raw)
    return sum(got.get(pid, 0) for pid in tree(root))


def untra_faults(untra, page):
    p = subprocess.Popen([untra, "run", str(page), "--idle-ms", "0", "--eval", "new Promise(r=>setTimeout(()=>r('ok'),500))"],
                         stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    top = 0
    try:
        while p.poll() is None:
            top = max(top, tree_faults(p.pid))
            time.sleep(0.03)
    finally:
        if p.poll() is None:
            p.kill(); p.wait()
    return top


def cold_starts(untra, chrome, page, runs, skip_chrome):
    """{"untra": [мс], "chrome": [мс], "hard_faults": {сторона: [холодный, тёплый]}} на пустой странице."""
    dll = os.path.join(os.path.dirname(untra), "untra.dll")
    sides = {"untra": ([untra] + ([dll] if os.path.exists(dll) else []),
                       lambda: untra_probe(untra, page, "1")["ready"], lambda: untra_faults(untra, page))}
    if not skip_chrome:
        files = [os.path.join(r, f) for r, _, fs in os.walk(os.path.dirname(chrome)) for f in fs]
        sides = {"chrome": (files, lambda: chrome_run(chrome, page)["startup_ms"],
                            lambda: chrome_run(chrome, page, faults=True)["faults"]), **sides}
    res = {"hard_faults": {}}
    for side, (files, _, faults) in sides.items():
        guard()
        for f in files:
            evict(f)
        cold, warm = faults(), faults()
        if cold <= warm:
            raise ColdError(f"{side}: вытеснение не подтверждено, жёстких сбоев страниц {cold} после него и {warm} без него")
        res["hard_faults"][side] = [cold, warm]
        res[side] = []
    for i in range(runs):
        for side, (files, start, _) in sides.items():
            guard()
            for f in files:
                evict(f)
            res[side].append(start())
        print(f"cold {i + 1}/{runs}", file=sys.stderr, flush=True)
    return res


def main():
    untra, chrome, d, runs, outp = sys.argv[1], sys.argv[2], Path(sys.argv[3]), int(sys.argv[4]), sys.argv[5]
    skip_chrome = "--skip-chrome" in sys.argv
    cold_runs = int(sys.argv[sys.argv.index("--cold") + 1]) if "--cold" in sys.argv else 0
    if os.path.normcase(os.path.normpath(chrome)) != os.path.normcase(os.path.normpath(CHROME_ALLOWED)):
        fail(f"разрешён только {CHROME_ALLOWED}, получено {chrome}")
    vers = [f[:-9] for f in os.listdir(os.path.dirname(chrome)) if f.endswith(".manifest")]
    if not vers or not all(v.startswith("157.") for v in vers):
        fail(f"нужен Chrome 157.*, манифесты рядом с chrome.exe: {vers}")
    global PROF_BASE
    PROF_BASE = d
    pages = {}
    guard()
    untra_run(untra, d, d / "empty.html")  # прогрев кэша файлов, в статистику не входит
    if not skip_chrome:
        chrome_run(chrome, d / "empty.html")
    for name in PAGES:
        page = d / f"{name}.html"
        cr, ur = [], []
        for i in range(runs * 2):
            guard()
            if i % 2 == 0 and not skip_chrome:
                cr.append(chrome_run(chrome, page))
            elif i % 2 == 1:
                ur.append(untra_run(untra, d, page))
            print(f"{name} {i + 1}/{runs * 2}", file=sys.stderr, flush=True)
        pages[name] = {"untra": ur, "chrome": cr}
    doc = {"pages": pages}
    if cold_runs:
        try:
            doc["cold"] = cold_starts(untra, chrome, d / "empty.html", cold_runs, skip_chrome)
        except ColdError as ex:
            doc["cold"] = {"error": str(ex)}
    json.dump(doc, open(outp, "w"))


main()
