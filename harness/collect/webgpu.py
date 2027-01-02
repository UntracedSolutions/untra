"""Эталон WebGPU: webgpu.json (карта) и gpu/nogpu/webgpu.json (--disable-gpu), страница — harness/collect/webgpu/.

  webgpu.py shoot <каталог> <заход> — снять оба вида CfT под Windows через мост winbridge.ps1 (только из WSL), сырые
      записи в <каталог>/<вид>-<заход>.json. UNTRA_WEBGPU_CFT — каталог с chrome-win64/, в нём же создаётся prof/.
  webgpu.py norm <каталог> [--variants <путь>,…] [--by <чем снято>] — привести заходы 1 и 2 к виду эталона (harness/SPEC.md, «Эталоны»),
      сравнить и записать в reference вместе с суммой и строкой edits в meta.json. Расхождение заходов вне --variants —
      ошибка без записи; в --variants (console/10) текст записи заменяется на text_variants: оба текста по алфавиту.
      --by — происхождение заходов для edits, если их снимал не этот сценарий.
  webgpu.py norm … --check — то же без записи: код 1, если в reference лежит другое.
"""
import hashlib, http.server, json, os, queue, re, subprocess, sys, threading, time, tomllib

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(os.path.dirname(HERE))
with open(f'{REPO}/versions.toml', 'rb') as f:
    VERSION = tomllib.load(f)['chrome']['version']
REF = f'{REPO}/reference/windows-x64/chrome-{VERSION}'
BASE = ['--headless=new', '--no-first-run', '--no-default-browser-check', '--disable-background-networking',
        '--disable-component-update', '--disable-sync', '--host-resolver-rules=MAP insecure.test 127.0.0.1']
BRIDGE = '--disable-features=NetworkServiceSandbox'  # добавляет сам мост winbridge.ps1
BY = 'снято сценарием harness/collect/webgpu.py'
# вид → (дополнительные ключи Chrome, каталог эталона)
KINDS = {'card': ([], REF), 'nogpu': (['--disable-gpu'], f'{REF}/gpu/nogpu')}

# ---------- съёмка ----------


class Srv(http.server.SimpleHTTPRequestHandler):
    def __init__(self, *a):
        super().__init__(*a, directory=f'{HERE}/webgpu')

    def end_headers(self):
        self.send_header('Cache-Control', 'no-store')
        super().end_headers()

    def log_message(self, *a):
        pass


def winpath(p):
    return subprocess.check_output(['wslpath', '-w', p]).decode().strip()


def shoot_kind(kind, rep, out, port, cft):
    chrome, udd = f'{cft}/chrome-win64/chrome.exe', f'{cft}/prof/ref-chrome-{os.getpid()}-{time.time_ns()}'
    os.makedirs(udd)
    flags = BASE + KINDS[kind][0]
    cmd = ['powershell.exe', '-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File',
           winpath(f'{HERE}/winbridge.ps1'), winpath(chrome), winpath(udd)]
    p = subprocess.Popen(cmd + flags + ['about:blank'], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    got, console, n = queue.Queue(), [], [0]

    def reader():
        b = b''
        while c := p.stdout.read1(65536):
            b += c
            while b'\0' in b:
                m, b = b.split(b'\0', 1)
                m = json.loads(m.decode())
                if m.get('method') in ('Log.entryAdded', 'Runtime.consoleAPICalled'):
                    console.append(m['params'])
                got.put(m)
        got.put(None)

    threading.Thread(target=reader, daemon=True).start()

    def call(method, params=None, sid=None, t=60):
        n[0] += 1
        o = {'id': n[0], 'method': method, 'params': params or {}}
        if sid:
            o['sessionId'] = sid
        p.stdin.write(json.dumps(o).encode() + b'\0')
        p.stdin.flush()
        end = time.time() + t
        while time.time() < end:
            try:
                r = got.get(timeout=1)
            except queue.Empty:
                continue
            if r is None:
                raise SystemExit('Chrome закрыл связь')
            if r.get('id') == o['id']:
                return r.get('result', r)
        raise SystemExit('срок ' + method)

    def ev(sid, e, t=60):
        r = call('Runtime.evaluate', {'expression': e, 'returnByValue': True, 'awaitPromise': True}, sid, t)
        return r.get('result', {}).get('value')

    def page(url):
        tid = call('Target.createTarget', {'url': 'about:blank'})['targetId']
        sid = call('Target.attachToTarget', {'targetId': tid, 'flatten': True})['sessionId']
        call('Log.enable', None, sid)
        call('Runtime.enable', None, sid)
        call('Page.navigate', {'url': url}, sid)
        end = time.time() + 180
        while time.time() < end and not ev(sid, "document.title === 'done'"):
            time.sleep(.5)
        txt = ev(sid, "document.getElementById('o').textContent")
        return sid, json.loads(txt) if txt else None

    try:
        ver = call('Browser.getVersion')['product']
        if ver != f'Chrome/{VERSION}':
            raise SystemExit(f'{ver} не совпадает с versions.toml {VERSION}')
        sid, d = page(f'http://127.0.0.1:{port}/index.html')
        res = {'browser': ver, 'flags': flags, 'kind': kind, 'result': d, 'console': console[:]}
        k = len(console)
        print(kind, rep, 'шагов', len((d or {}).get('steps', [])), 'воркер', len((d or {}).get('worker', {}).get('steps', [])),
              'fatal', (d or {}).get('fatal'), flush=True)
        if kind == 'card':
            if ev(sid, 'hold()'):
                call('Browser.crashGpuProcess')
                time.sleep(2)
                res['lost'] = ev(sid, 'afterLoss()', 120)
            ev(sid, 'inFlight().then(()=>1)')
            call('Browser.crashGpuProcess')
            ev(sid, 'Promise.all(flight).then(()=>1)', 60)
            res['flight'] = ev(sid, 'steps.slice(-1)')
            res['console_lost'] = console[k:]
            _, res['insecure'] = page(f'http://insecure.test:{port}/index.html')
        with open(f'{out}/{kind}-{rep}.json', 'w') as f:
            json.dump(res, f, ensure_ascii=False, indent=1)
        return bool(d) and not d.get('fatal')
    finally:
        try:
            call('Browser.close', t=10)
        except (SystemExit, OSError):
            pass
        try:
            p.stdin.close()
        except OSError:
            pass
        try:
            p.wait(40)
        except subprocess.TimeoutExpired:
            p.kill()
        sweep = subprocess.run(cmd + ['-Sweep'], timeout=90, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL)
        print('уборка rc', sweep.returncode, flush=True)


def shoot(out, rep):
    cft = os.environ.get('UNTRA_WEBGPU_CFT')
    if not cft or not os.path.isfile(f'{cft}/chrome-win64/chrome.exe'):
        raise SystemExit('UNTRA_WEBGPU_CFT: нужен каталог с chrome-win64/chrome.exe')
    srv = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Srv)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    return all([shoot_kind(k, rep, out, srv.server_address[1], cft) for k in KINDS])


# ---------- приведение ----------

DROP = {'timestamp', 'networkRequestId', 'scriptId', 'workerId'}
# остаться в эталоне не должны: пути диска и пользователя, адреса blob:, GUID, идентификаторы CDP, порт
LEFT = re.compile(r'\b[A-Za-z]:[\\/](?!/)|/mnt/|/home/|/Volumes/|\\Users\\|blob:|[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-|\b[0-9A-F]{32}\b'
                  r'|(?:127\.0\.0\.1|insecure\.test):\d')


def clean(v, port):
    if isinstance(v, dict):
        return {k: clean(x, port) for k, x in v.items() if k not in DROP}
    if isinstance(v, list):
        return [clean(x, port) for x in v]
    if isinstance(v, str):
        v = re.sub(rf'(127\.0\.0\.1|insecure\.test):{port}\b', r'\1:PORT', v)
        if m := LEFT.search(v):
            raise SystemExit(f'меняющееся или личное значение в эталоне: {m.group()} в {v[:200]!r}')
    return v


def load(path):
    with open(path) as f:
        raw = json.load(f)
    # порт — из адреса страницы в первой записи консоли: его знает только заход
    ports = {m for e in raw['console'] for m in re.findall(r'^http://127\.0\.0\.1:(\d+)/', e.get('entry', {}).get('url', ''))}
    if len(ports) != 1:
        raise SystemExit(f'{path}: порт страницы не определён: {sorted(ports)}')
    return clean(raw, ports.pop())


def diff(a, b, path=''):
    if isinstance(a, dict) and isinstance(b, dict) and a.keys() == b.keys():
        return [d for k in sorted(a) for d in diff(a[k], b[k], f'{path}/{k}')]
    if isinstance(a, list) and isinstance(b, list) and len(a) == len(b):
        return [d for i, (x, y) in enumerate(zip(a, b)) for d in diff(x, y, f'{path}/{i}')]
    return [] if type(a) is type(b) and a == b else [path[1:]]


def pretty(v):
    return json.dumps(v, ensure_ascii=False, indent=2, sort_keys=True) + '\n'


def norm(out, variants, by, check):
    ready, seen, bad = [], set(), False
    for kind, (_, dst) in KINDS.items():
        a, b = load(f'{out}/{kind}-1.json'), load(f'{out}/{kind}-2.json')
        for r in (a, b):
            if r['browser'] != f'Chrome/{VERSION}' or r['kind'] != kind or r['flags'] != BASE + KINDS[kind][0]:
                raise SystemExit(f'{kind}: заход снят другим Chrome или с другими ключами')
        two = []
        for d in diff(a, b):
            at = d.removesuffix('/entry/text')
            if at == d or at not in variants:
                print(f'{kind}: заходы расходятся: {d}')
                bad = True
                continue
            part, i = at.split('/')
            x, y = a[part][int(i)]['entry'], b[part][int(i)]['entry']
            x['text_variants'] = y['text_variants'] = sorted([x.pop('text'), y.pop('text')])
            two.append(at)
            seen.add(at)
        same = pretty(a).encode() == pretty(b).encode()
        print(f'{kind}: заходы 1 и 2 {"побайтно равны" if same else "НЕ равны"}; два текста: {", ".join(two) or "нет"}')
        bad |= not same
        ready.append((kind, dst, pretty(a), two))
    if bad:
        return False
    for v in sorted(set(variants) - seen):
        print(f'{v}: в этих заходах текст один')
    for kind, dst, txt, two in ready:
        with open(f'{dst}/meta.json') as f:
            meta = json.load(f)
        note = (f'webgpu.json — CfT {VERSION}, страница harness/collect/webgpu/; {by}; '
                f'ключи Chrome: {" ".join(BASE + KINDS[kind][0])}, мост winbridge.ps1 добавляет {BRIDGE}; '
                'два захода после приведения совпали побайтно')
        if two:
            note += (f', кроме текста {", ".join(two)}: при повторном requestDevice Chrome пишет то один текст, то другой, '
                     'в text_variants записаны оба')
        note += '; values.json не менялся'
        meta['files']['webgpu.json'] = hashlib.sha256(txt.encode()).hexdigest()
        # файл снимается целиком: прежняя запись о нём уходит вместе с прежними данными
        meta['edits'] = [e for e in meta.get('edits', []) if not e.startswith('webgpu.json — ')] + [note]
        for name, want in (('webgpu.json', txt), ('meta.json', pretty(meta))):
            path = f'{dst}/{name}'
            old = open(path).read() if os.path.exists(path) else None
            if check:
                print(f'{os.path.relpath(path, REPO)}: {"совпадает" if old == want else "ДРУГОЕ"}')
                bad |= old != want
            elif old != want:
                with open(path, 'w') as f:
                    f.write(want)
                print(f'записан {os.path.relpath(path, REPO)}')
    return not bad


def main(a):
    if len(a) == 3 and a[0] == 'shoot' and a[2] in ('1', '2'):
        return shoot(a[1], a[2])
    if len(a) >= 2 and a[0] == 'norm':
        rest, opt = a[2:], {'--variants': '', '--by': BY}
        check = '--check' in rest
        if check:
            rest.remove('--check')
        while len(rest) >= 2 and rest[0] in opt:
            opt[rest[0]], rest = rest[1], rest[2:]
        if not rest:
            return norm(a[1], [v for v in opt['--variants'].split(',') if v], opt['--by'], check)
    raise SystemExit(__doc__)


if __name__ == '__main__':
    sys.exit(0 if main(sys.argv[1:]) else 1)
