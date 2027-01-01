#!/usr/bin/env python3
"""Ворота ./x wpt (этап 3): доля подтестов WPT, которые проходит Chrome 157, пройденных движком.

usage: gate.py [область ...] [--reuse]          области по умолчанию — AREAS
       --reuse — пересчёт уже снятых результатов движка (отладка, не приёмка: свежесть не проверяется)
       gate.py --import <область> <файл.chrome.json>   эталон из прогона Chrome (runner.py chrome)

Эталон: reference/wpt/chrome-<версия>/<область>.json = {"tests": {тест: [sha256(имя подтеста)[:12], ...]}}
— только подтесты со статусом PASS у Chrome; имена хешируются (encoding: десятки МБ имён).
Порог — 70 % по каждой области (PLAN.md §6, этап 3). Код 0 — все области не ниже порога.
"""
import hashlib, json, os, re, subprocess, sys, urllib.request

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.abspath(os.path.join(HERE, '..', '..'))
AREAS = ['dom', 'html/dom', 'url', 'encoding', 'streams', 'fetch', 'eventsource']
THRESHOLD = 70.0
OUT = os.environ.get('WPT_OUT', os.path.join(os.environ.get('TMPDIR', '/Volumes/Untra/tmp'), 'wpt-gate'))
BASE = os.environ.get('WPT_BASE', 'http://localhost:8800')
sys.path.insert(0, HERE)
import runner  # единый корень тестов с сервером :8800: runner.ROOT (WPT_ROOT переопределяет)
WPT_ROOT = runner.ROOT


def version():
    s = open(os.path.join(ROOT, 'versions.toml')).read()
    m = re.search(r'\[tools\.chrome_for_testing\][^\[]*?version\s*=\s*"([^"]+)"', s)
    return m.group(1)


def ref_path(area):
    return os.path.join(ROOT, 'reference', 'wpt', 'chrome-' + version(), area.replace('/', '_') + '.json')


def h(name):
    return hashlib.sha256(name.encode('utf-8')).hexdigest()[:12]


def import_ref(area, src):
    # Эталон — только прогон Chrome (`runner.py chrome`, файл `*.chrome.json`); правит reference/ сопровождающий.
    if not src.endswith('.chrome.json'):
        print('эталон берётся только из прогона Chrome (*.chrome.json): %s' % src)
        return False
    raw = open(src, 'rb').read()
    c = json.loads(raw)['tests']
    tests = {}
    for t, r in sorted(c.items()):
        ok = sorted({h(k) for k, s in r['subs'].items() if s['status'] == 'PASS'})
        if ok:
            tests[t] = ok
    p = ref_path(area)
    os.makedirs(os.path.dirname(p), exist_ok=True)
    with open(p, 'w') as f:
        json.dump({'area': area, 'chrome': version(), 'source_sha256': hashlib.sha256(raw).hexdigest(), 'tests': tests}, f, separators=(',', ':'), sort_keys=True)
        f.write('\n')
    print('%s: тестов %d, подтестов PASS %d → %s' % (area, len(tests), sum(map(len, tests.values())), os.path.relpath(p, ROOT)))
    return True


PLATFORMS = ('linux-x64', 'windows-x64')


def gate_platform():
    v = os.environ.get('UNTRA_GATE_PLATFORM')
    if v:
        return v
    import platform
    if platform.system() == 'Darwin':
        return 'windows-x64'  # профиля macOS нет: Mac проверяет то же, что видит сайт (ADR 148)
    osn = {'Linux': 'linux', 'Windows': 'windows'}.get(platform.system(), platform.system().lower())
    arch = {'x86_64': 'x64', 'AMD64': 'x64', 'arm64': 'arm64', 'aarch64': 'arm64'}.get(platform.machine(), platform.machine())
    return '%s-%s' % (osn, arch)


def untra_bin():
    if os.environ.get('UNTRA_BIN'):
        return os.environ['UNTRA_BIN']
    t = os.environ.get('CARGO_TARGET_DIR')
    if t:
        return os.path.join(t, 'release', 'untra')
    return os.path.join(ROOT, 'target', 'release', 'untra')


def profile():
    # ADR 042: в эталонном профиле screen.refresh_rate = null до замера; без частоты rAF-тесты не дают результата.
    # Для измерения WPT частота 60 Гц задаётся только в этом временном профиле, не в продукте.
    # Платформа — как у ворот fp/net (ADR 044): UNTRA_GATE_PLATFORM, иначе платформа хоста (на Mac — windows-x64, ADR 148).
    plat = gate_platform()
    src = os.path.join(ROOT, 'crates', 'profile', 'examples', plat + '-cft157-ref.json')
    if plat not in PLATFORMS or not os.path.exists(src):
        sys.exit('wpt: неизвестная платформа ворот %r (ждём одну из %s)' % (plat, ', '.join(PLATFORMS)))
    p = json.load(open(src))
    p.setdefault('screen', {})['refresh_rate'] = 60
    dst = os.path.join(OUT, 'profile-wpt.json')
    json.dump(p, open(dst, 'w'))
    return dst


def score(area):
    ref = json.load(open(ref_path(area)))['tests']
    u = json.load(open(os.path.join(OUT, area.replace('/', '_') + '.untra.json')))['tests']
    # Эталонный id без варианта (прогон Chrome до разворачивания вариантов) сопоставляется с объединением
    # его вариантов `t?…`/`t#…`: PASS подтеста засчитан, если он PASS хотя бы в одном варианте.
    byfile = {}
    for k in u:
        if '?' in k or '#' in k:
            byfile.setdefault(re.split(r'[?#]', k, maxsplit=1)[0], []).append(k)
    m = n = 0
    for t, hs in ref.items():
        m += len(hs)
        rs = [u[t]] if u.get(t) else [u[k] for k in byfile.get(t, ()) if u.get(k)]
        passed = {h(k) for r in rs for k, s in r['subs'].items() if s['status'] == 'PASS'}
        n += sum(1 for x in hs if x in passed)
    return m, n


def empty_run(area):
    # Область без каталога в корне или с 0 исполненных файлов — не «0/N», а пустой прогон.
    if not os.path.isdir(os.path.join(WPT_ROOT, area)):
        print('область %s: прогон пустой (нет тестов в %s)' % (area, WPT_ROOT))
        return True
    try:
        n = json.load(open(os.path.join(OUT, area.replace('/', '_') + '.untra.json'))).get('n', 1)
    except (OSError, ValueError):
        return False  # нет результата — как раньше, упадёт score
    if n == 0:
        print('область %s: прогон пустой (нет тестов в %s)' % (area, WPT_ROOT))
        return True
    return False


def main(argv):
    if argv[:1] == ['--import']:
        return import_ref(argv[1], argv[2])
    reuse = '--reuse' in argv
    if reuse:
        print('--reuse: результаты движка не перемерены — не для приёмки')
    areas = [a for a in argv if not a.startswith('--')] or AREAS
    os.makedirs(OUT, exist_ok=True)
    missing = [a for a in areas if not os.path.exists(ref_path(a))]
    if missing:
        print('нет эталона Chrome для: %s (gate.py --import)' % ' '.join(missing))
        return False
    if not reuse:
        try:
            urllib.request.urlopen(BASE + '/resources/testharness.js', timeout=10)
        except Exception as e:
            print('сервер WPT не отвечает на %s: %s' % (BASE, e))
            return False
        env = dict(os.environ, WPT_OUT=OUT, WPT_PROFILE=profile(),
                   UNTRA_BIN=untra_bin())
        for a in areas:
            if not os.path.isdir(os.path.join(WPT_ROOT, a)):
                continue  # пустую область объявит проверка ниже
            r = subprocess.run([sys.executable, os.path.join(HERE, 'runner.py'), 'untra', a],
                               env=env, capture_output=True, text=True)
            if r.returncode != 0:
                print('%s: измеритель упал: %s' % (a, (r.stderr.strip().splitlines() or ['?'])[-1][:200]))
                return False
    ok = True
    for a in areas:
        if empty_run(a):
            ok = False
            continue
        m, n = score(a)
        pct = 100.0 * n / max(m, 1)
        good = pct >= THRESHOLD
        ok &= good
        print('%-9s %6d/%-6d %5.1f%% %s' % (a, n, m, pct, 'ок' if good else 'ниже %d%%' % THRESHOLD))
    return ok


if __name__ == '__main__':
    sys.exit(0 if main(sys.argv[1:]) else 1)
