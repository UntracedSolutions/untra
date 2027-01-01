#!/usr/bin/env python3
# Измеритель WPT для ворот ./x wpt.
"""usage: runner.py <untra|chrome> <area> [--limit N] [--tag T]
area: каталог WPT (dom, html/dom, url, encoding, streams, fetch, eventsource).  Output: <area>.<who>.json"""
import os, sys, re, html, json, time, base64, socket, struct, subprocess, threading, urllib.request, urllib.parse
from concurrent.futures import ThreadPoolExecutor

# Один корень с сервером :8800 и diff.py (импорт WPT Chromium 157); WPT_ROOT переопределяет.
ROOT = os.environ.get('WPT_ROOT', '/Volumes/Untra/refs/wpt-157')
OUT = os.environ.get('WPT_OUT', '/Volumes/Untra/tmp/wpt-spike')
BASE = os.environ.get('WPT_BASE', 'http://localhost:8800')
UNTRA = os.environ.get('UNTRA_BIN', OUT + '/bin/untra')
PROFILE = os.environ.get('WPT_PROFILE', OUT + '/profile-wpt.json')  # ref + screen.refresh_rate=60 (ADR 042)
LIMIT_S = int(os.environ.get("LIMIT_S", "25"))
SCRIPT_MS = int(os.environ.get("SCRIPT_TIMEOUT_MS", "60000"))
RETRY_MS = int(os.environ.get("RETRY_SCRIPT_TIMEOUT_MS", "150000"))
RETRY_LIMIT_S = int(os.environ.get("RETRY_LIMIT_S", "180"))

EXTRACT = r'''(function(){const L=document.getElementById("log");if(!L)return null;const t=L.textContent;const m=t.match(/Harness status: (OK|Error|Timeout|Not Run)/);if(!m)return null;const tb=L.querySelector("table#results");const subs=[];if(tb){const tbody=tb.querySelector("tbody");if(tbody)for(const tr of tbody.children){const td=tr.children;const c0=td[1].childNodes[0];subs.push([td[0].textContent.trim(),td[1].textContent.trim(),td[2]&&td[2].childNodes[0]?td[2].childNodes[0].textContent.slice(0,300):""])}}const cn={};const fm=t.match(/Found (\d+) tests?/);if(fm)cn.found=+fm[1];for(const k of ["Pass","Fail","Timeout","Not Run","Optional Feature Unsupported"]){const mm=t.match(new RegExp("(\\d+) "+k+"\\b"));if(mm)cn[k]=+mm[1]}let hm="";if(m[1]!=="OK"){hm=t.slice(t.indexOf(m[0]),t.indexOf(m[0])+300)}return JSON.stringify({harness:m[1],hmsg:hm,subs:subs,counts:cn})})()'''


META_JS = re.compile(r'//\s*META:\s*(\w*)=(.*)$')
META_TAG = re.compile(r'<meta\b[^>]*>', re.I)
META_ATTR = re.compile(r"""([\w:-]+)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'>]+))""")


def valid_variant(v):
    # tools/manifest/sourcefile.py test_variants: непустой вариант начинается с ? или #, пустых частей нет.
    return v == '' or (v[0] in '#?' and len(v) > 1 and not v.startswith('?#'))


def js_variants(src):
    # `// META: variant=…` в подряд идущих строках с начала файла (read_script_metadata); без вариантов — [''].
    rv = []
    for line in src.splitlines():
        m = META_JS.match(line)
        if not m:
            break
        if m.group(1) == 'variant':
            rv.append(m.group(2).rstrip())
    return [v for v in rv if valid_variant(v)] or ['']


def html_variants(src):
    # `<meta name="variant" content="?…">` в любом месте документа.
    rv = []
    for tag in META_TAG.findall(src):
        a = {m[0].lower(): html.unescape(m[1] or m[2] or m[3]) for m in META_ATTR.findall(tag)}
        if a.get('name') == 'variant' and 'content' in a:
            rv.append(a['content'])
    return [v for v in rv if valid_variant(v)] or ['']


def list_tests(area):
    out = []
    for dp, dns, fns in os.walk(os.path.join(ROOT, area)):
        dns[:] = sorted(d for d in dns if d not in ('resources', 'support', 'tools', 'support-files'))
        for fn in sorted(fns):
            p = os.path.join(dp, fn)
            rel = os.path.relpath(p, ROOT)
            if re.search(r'-ref\d*\.html?$|-manual\.html?$', fn):
                continue
            if fn.endswith(('.any.js', '.window.js', '.worker.js')):
                try:
                    s = open(p, errors='replace').read()
                except Exception:
                    continue
                url = rel[:-3] + '.html'
                out.extend(url + v for v in js_variants(s))
            elif fn.endswith(('.html', '.htm')):
                try:
                    s = open(p, errors='replace').read()
                except Exception:
                    continue
                if 'testharness.js' in s:
                    out.extend(rel + v for v in html_variants(s))
    return out


def exists(path):
    try:
        r = urllib.request.urlopen(BASE + '/' + path, timeout=15)
        return r.status == 200
    except Exception:
        return False


def parse(js):
    if js is None:
        return {'harness': 'NORESULT', 'hmsg': '', 'subs': {}}
    d = json.loads(js)
    subs = {}
    for st, name, msg in d['subs']:
        k = name
        i = 2
        while k in subs:
            k = '%s #%d' % (name, i)
            i += 1
        subs[k] = {'status': st.upper(), 'msg': msg}
    return {'harness': d['harness'], 'hmsg': d['hmsg'], 'subs': subs, 'counts': d.get('counts', {})}


LONG_MULT = int(os.environ.get('WPT_LONG_MULT', '6'))  # tools/wptrunner: timeout=long — 60 с против 10 с обычного


def is_long(path):
    # `<meta name=timeout content=long>` в .html, `// META: timeout=long` в .any.js/.window.js/.worker.js (как manifest WPT).
    f = os.path.join(ROOT, re.split(r'[?#]', path, maxsplit=1)[0])
    cands = [f] + ([f[:-5] + '.js'] if f.endswith('.html') else [])
    for c in cands:
        try:
            with open(c, errors='replace') as fh:
                src = fh.read()
        except OSError:
            continue
        if c.endswith('.js'):
            for line in src.splitlines():
                m = META_JS.match(line)
                if not m:
                    break
                if m.group(1) == 'timeout' and m.group(2).strip() == 'long':
                    return True
        else:
            for tag in META_TAG.findall(src):
                a = {m[0].lower(): html.unescape(m[1] or m[2] or m[3]) for m in META_ATTR.findall(tag)}
                if a.get('name') == 'timeout' and a.get('content') == 'long':
                    return True
    return False


def run_untra(path, driver=False):
    # driver — тест с testdriver: идёт через `untra cdp` и testdriver.py (только ./x wpt diff; ворота ./x wpt — без него).
    k = LONG_MULT if '://' not in path and is_long(path) else 1
    r = run_untra1(path, SCRIPT_MS * k, LIMIT_S * k, driver)
    if r['harness'] not in ('OK', 'Error') or (not r['subs'] and r.get('counts', {}).get('found', 1)):
        r2 = run_untra1(path, RETRY_MS * k, RETRY_LIMIT_S * k, driver)
        r2['retried'] = True
        r2['secs'] = round(r['secs'] + r2['secs'], 1)
        return r2
    return r


def run_untra1(path, script_ms, limit_s, driver=False):
    if driver:
        import testdriver
        return testdriver.run(path if '://' in path else BASE + '/' + path, script_ms, limit_s)
    expr = ('new Promise(r=>{const t0=Date.now();const f=%s;(function p(){const v=f;'
            'const x=(function(){const q=%s;return q===null?null:encodeURIComponent(q)})();if(x!==null)r(x);else if(Date.now()-t0>%d)r(null);else setTimeout(p,100)})()})') % ('0', EXTRACT.strip(), (limit_s - 3) * 1000)
    # EXTRACT is an IIFE expression; reuse as-is
    t0 = time.time()
    try:
        url = path if '://' in path else BASE + '/' + path  # ./x wpt diff передаёт полный адрес (http/https)
        p = subprocess.run([UNTRA, 'run', url] + os.environ.get('UNTRA_ARGS', '').split() + ['--profile', PROFILE, '--allow-private', '--idle-ms', os.environ.get('IDLE_MS', '1000'), '--script-timeout-ms', str(script_ms), '--eval', expr],
                           capture_output=True, text=True, timeout=limit_s + 30, cwd=OUT)
    except subprocess.TimeoutExpired:
        return {'harness': 'PROC_TIMEOUT', 'hmsg': '', 'subs': {}, 'secs': time.time() - t0}
    res = None
    out = p.stdout.strip()
    if out.startswith('"') and out.endswith('"'):
        out = out[1:-1]
    if re.fullmatch(r'[A-Za-z0-9%\-_.!~*\'()]+', out or '-'):
        dec = urllib.parse.unquote(out)
        if dec.startswith('{'):
            res = dec
    d = parse(res)
    d['secs'] = round(time.time() - t0, 1)
    if res is None:
        err = [l for l in (p.stdout + p.stderr).splitlines() if 'цикл событий' not in l and l.strip()]
        d['hmsg'] = ' | '.join(err[:3])[:300]
        d['rc'] = p.returncode
    return d


# ---- minimal websocket client (stdlib) ----
class WS:
    def __init__(self, url):
        u = urllib.parse.urlparse(url)
        self.s = socket.create_connection((u.hostname, u.port), timeout=10)
        key = base64.b64encode(os.urandom(16)).decode()
        self.s.sendall(('GET %s HTTP/1.1\r\nHost: %s:%d\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: %s\r\nSec-WebSocket-Version: 13\r\n\r\n' % (u.path, u.hostname, u.port, key)).encode())
        buf = b''
        while b'\r\n\r\n' not in buf:
            buf += self.s.recv(1)
        assert b' 101 ' in buf.split(b'\r\n')[0]
        self.n = 0

    def send(self, obj):
        data = json.dumps(obj).encode()
        h = bytearray([0x81])
        L = len(data)
        if L < 126:
            h.append(0x80 | L)
        elif L < 65536:
            h.append(0x80 | 126); h += struct.pack('>H', L)
        else:
            h.append(0x80 | 127); h += struct.pack('>Q', L)
        mask = os.urandom(4)
        h += mask
        h += bytes(b ^ mask[i % 4] for i, b in enumerate(data))
        self.s.sendall(bytes(h))

    def _read(self, n):
        b = b''
        while len(b) < n:
            c = self.s.recv(n - len(b))
            if not c:
                raise EOFError
            b += c
        return b

    def recv(self):
        msg = b''
        while True:
            h = self._read(2)
            fin = h[0] & 0x80
            L = h[1] & 0x7f
            if L == 126:
                L = struct.unpack('>H', self._read(2))[0]
            elif L == 127:
                L = struct.unpack('>Q', self._read(8))[0]
            msg += self._read(L)
            if fin:
                return json.loads(msg)

    def call(self, method, params=None):
        self.n += 1
        i = self.n
        self.send({'id': i, 'method': method, 'params': params or {}})
        t0 = time.time()
        while True:
            if time.time() - t0 > 20:
                raise TimeoutError(method)
            m = self.recv()
            if m.get('method') == 'Page.javascriptDialogOpening':
                self.n += 1
                self.send({'id': self.n, 'method': 'Page.handleJavaScriptDialog', 'params': {'accept': True}})
            if m.get('id') == i:
                return m

    def close(self):
        try:
            self.s.close()
        except Exception:
            pass


CPORT = 9333


def run_chrome(path):
    t0 = time.time()
    try:
        req = urllib.request.Request('http://127.0.0.1:%d/json/new?about:blank' % CPORT, method='PUT')
        tab = json.load(urllib.request.urlopen(req, timeout=30))
        ws = WS(tab['webSocketDebuggerUrl'])
        ws.call('Page.enable')
        ws.call('Page.navigate', {'url': BASE + '/' + path})
        res = None
        while time.time() - t0 < LIMIT_S:
            time.sleep(0.25)
            r = ws.call('Runtime.evaluate', {'expression': EXTRACT, 'returnByValue': True})
            v = r.get('result', {}).get('result', {}).get('value')
            if isinstance(v, str):
                res = v
                break
        ws.close()
        urllib.request.urlopen('http://127.0.0.1:%d/json/close/%s' % (CPORT, tab['id']), timeout=15).read()
    except Exception as e:
        return {'harness': 'RUNNER_ERROR', 'hmsg': repr(e)[:200], 'subs': {}}
    d = parse(res)
    d['secs'] = round(time.time() - t0, 1)
    return d


def main():
    who, area = sys.argv[1], sys.argv[2]
    limit = int(sys.argv[sys.argv.index('--limit') + 1]) if '--limit' in sys.argv else None
    tag = sys.argv[sys.argv.index('--tag') + 1] if '--tag' in sys.argv else ''
    tests = list_tests(area)
    if os.environ.get('TEST_EXCLUDE'):
        tests = [t for t in tests if not re.search(os.environ['TEST_EXCLUDE'], t)]
    if os.environ.get('TEST_INCLUDE'):
        tests = [t for t in tests if re.search(os.environ['TEST_INCLUDE'], t)]
    tests = [t for t in tests if exists(t)]
    if limit:
        tests = tests[:limit]
    fn = run_untra if who == 'untra' else run_chrome
    results = {}
    t0 = time.time()
    done = [0]
    lock = threading.Lock()

    def job(t):
        r = fn(t)
        with lock:
            results[t] = r
            done[0] += 1
            if done[0] % 5 == 0 and os.environ.get('PARTIAL'):
                json.dump({'partial': True, 'n': len(tests), 'tests': dict(sorted(results.items()))}, open('%s/%s.untra%s.json' % (OUT, area.replace('/', '_'), tag), 'w'))
            if done[0] % 20 == 0:
                print('%s %s %d/%d %.0fs' % (who, area, done[0], len(tests), time.time() - t0), flush=True)
        return r

    with ThreadPoolExecutor(3) as ex:
        list(ex.map(job, tests))
    name = '%s/%s.%s%s.json' % (OUT, area.replace('/', '_'), who if who == 'untra' else 'chrome', tag)
    json.dump({'elapsed': time.time() - t0, 'n': len(tests), 'tests': dict(sorted(results.items()))}, open(name, 'w'))
    print('done', name, '%.0fs' % (time.time() - t0))


if __name__ == '__main__':
    main()
