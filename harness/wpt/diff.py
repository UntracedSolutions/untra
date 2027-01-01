#!/usr/bin/env python3
"""./x wpt diff: подтесты WPT в Untra против итогов Chrome 157 с wpt.fyi (цель — совпасть с Chrome, не со стандартом).

usage: diff.py [каталог ...] [--reuse] [--resume] [--limit N]
       каталоги по умолчанию — CATALOGS; --reuse — только пересчёт снятых результатов Untra;
       --resume — дозапуск недоснятого (прерванный прогон); --limit N — первые N тестов каталога (отладка).

Тесты: testharness-тесты каталога из отчёта Chrome (report.json.gz, ревизия WPT wpt.fyi), исходник которых есть
в импорте WPT Chromium 157 (refs/wpt-157). Тесты только в отчёте и только в импорте отбрасываются и считаются
отдельно. Прогон в Untra — `runner.run_untra` (как у `./x wpt`), профиль linux-x64 с частотой экрана 60 Гц
(ADR 042, только во временном профиле измерения). Сервер WPT поднимается из refs/wpt-157 на своих портах.
Полный список расхождений — <WPT_DIFF_OUT>/<каталог>.tsv: вид, тест, подтест, Chrome, Untra, testdriver, сообщение.
Виды: `chrome` — Chrome проходит, Untra нет (работа); `untra` — Untra проходит, Chrome нет (подозрение на отличие
от Chrome); `untra_extra` — подтест, которого нет у Chrome, Untra проходит; `only_chrome`/`only_import` — тест вне
пересечения ревизий; `only_chrome_sub` — подтест есть только у Chrome, а тест у Untra завершился (OK).
Столбец `C+нет` — сколько из `п.Chr` у Chrome PASS: Chrome проходит, у Untra подтеста нет (в `C+U-` не входит, это тоже
работа). Он последний: сценарии читают прежние столбцы по номеру.
chrome/untra в сводке — PASS среди общих подтестов.
"""
import collections, gzip, json, os, re, signal, socket, ssl, subprocess, sys, time, urllib.request
from concurrent.futures import ThreadPoolExecutor, as_completed

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.abspath(os.path.join(HERE, '..', '..'))
WPT = os.environ.get('WPT_DIFF_ROOT', '/Volumes/Untra/refs/wpt-157')
REPORT = os.environ.get('WPT_DIFF_REPORT', '/Volumes/Untra/refs/wpt-results/chrome-157/report.json.gz')
OUT = os.environ.get('WPT_DIFF_OUT', os.path.join(os.environ.get('TMPDIR', '/Volumes/Untra/tmp'), 'wpt-diff'))
PROFILE_SRC = os.path.join(ROOT, 'crates', 'profile', 'examples', 'linux-x64-cft157-ref.json')
# WPT_DIFF_PORT_SHIFT — сдвиг всех портов (второй сервер рядом с чужим прогоном на 8900–8906).
SHIFT = int(os.environ.get('WPT_DIFF_PORT_SHIFT', '0'))
PORTS = {k: [p + SHIFT for p in v] for k, v in {'http': [8900, 8903], 'https': [8901, 8904], 'ws': [8902],
                                                  'wss': [8905], 'h2': [8906]}.items()}
# testdriver (click, send_keys, action_sequence через CDP Input, runner/testdriver.py); WPT_TESTDRIVER=0 — выключить.
TD = os.environ.get('WPT_TESTDRIVER', '1') != '0'
# Хосты настоящей конфигурации WPT (tools/serve/serve.py: browser_host, alternate_hosts, _subdomains): страница и
# перекрёстные адреса теста — те же, что на wpt.fyi, где снят эталон Chrome.
HOST = 'web-platform.test'
ALT_HOST = 'not-web-platform.test'
SUBDOMAINS = ['www', 'www1', 'www2', '天気の良い日', 'élève']
HTTP = 'http://%s:%d' % (HOST, PORTS['http'][0])
HTTPS = 'https://%s:%d' % (HOST, PORTS['https'][0])
H2 = 'https://%s:%d' % (HOST, PORTS['h2'][0])
# Проверки самого измерителя (Python без DNS) ходят на loopback; wptserve отвечает на любой Host.
PROBE = 'http://localhost:%d' % PORTS['http'][0]
CERTS = os.path.join(OUT, 'certs-hosts')
JOBS = int(os.environ.get('WPT_DIFF_JOBS', '3'))
CATALOGS = ['dom', 'html/dom', 'html/semantics', 'css/cssom', 'css/css-fonts', 'css/selectors', 'fetch/api',
            'uievents', 'custom-elements', 'shadow-dom', 'encoding', 'url', 'webidl', 'xhr']
TOP = 12

# Измеритель ./x wpt: параметры — через окружение до импорта.
os.environ['WPT_ROOT'] = WPT
os.environ['WPT_OUT'] = OUT
os.environ['WPT_BASE'] = PROBE
# Свой файл на прогон: общий profile-wpt.json перезаписывали прогоны из веток с другой схемой профиля.
os.environ['WPT_PROFILE'] = os.path.join(OUT, 'profile-wpt-%d.json' % os.getpid())
os.environ.setdefault('UNTRA_BIN', os.path.join(os.environ.get('CARGO_TARGET_DIR') or os.path.join(ROOT, 'target'),
                                                'release', 'untra'))
os.environ['UNTRA_BIN'] = os.path.abspath(os.environ['UNTRA_BIN'])  # runner.py запускает движок из OUT
# Профиль прогона — linux-x64: со шрифтами Windows (UNTRA_FONTS_DIR ворот) страница осталась бы без текста, как в input.rs.
os.environ.pop('UNTRA_FONTS_DIR', None)
os.environ['UNTRA_ARGS'] = ''  # задаётся в set_args() после выбора корневого сертификата
os.environ.setdefault('RETRY_LIMIT_S', '60')
os.environ.setdefault('RETRY_SCRIPT_TIMEOUT_MS', '60000')
sys.path.insert(0, HERE)
import runner  # noqa: E402

ANY = re.compile(r'\.any\.(?:[a-z-]+\.)?html$')


def source(test):
    """Путь исходника в WPT по id теста wpt.fyi (`/dom/x.any.worker.html?v` → `dom/x.any.js`)."""
    p = test.split('?')[0].split('#')[0].lstrip('/')
    if ANY.search(p):
        return ANY.sub('.any.js', p)
    for k in ('.window', '.worker', '.extension'):
        if p.endswith(k + '.html'):
            return p[:-5] + '.js'
    return p


def text(rel):
    try:
        with open(os.path.join(WPT, rel), errors='replace') as f:
            return f.read()
    except OSError:
        return None


def testharness(rel):
    if rel.endswith('.js'):
        return True
    s = text(rel)
    return s is not None and 'testharness.js' in s


def url(test):
    flags = os.path.basename(test.split('?')[0]).split('.')[1:]
    if 'h2' in flags:  # как server_protocol() в wptrunner: флаг h2 — HTTP/2 по TLS на порту h2
        return H2 + test
    https = 'https' in flags or 'serviceworker' in flags or 'serviceworker-module' in flags
    return (HTTPS if https else HTTP) + test


def chrome_tests(catalogs):
    """{каталог: {тест: {'status', 'subs': {имя: статус}}}} — только testharness; отчёт читается потоково."""
    pres = [(c, '/' + c + '/') for c in catalogs]
    res = {c: {} for c in catalogs}
    with gzip.open(REPORT, 'rt', encoding='utf-8') as f:
        s = f.read()
    dec = json.JSONDecoder()
    i = s.index('[', s.index('"results"')) + 1
    while True:
        while s[i] in ' \n\r\t,':
            i += 1
        if s[i] == ']':
            break
        o, i = dec.raw_decode(s, i)
        t = o['test']
        for c, pre in pres:
            if t.startswith(pre) and (o.get('subtests') or o['status'] in ('OK', 'ERROR', 'TIMEOUT', 'CRASH')):
                subs = {}
                for st in o.get('subtests') or []:
                    k, n = st['name'].strip(), 2
                    while k in subs:
                        k, n = '%s #%d' % (st['name'].strip(), n), n + 1
                    subs[k] = st['status']
                res[c][t] = {'status': o['status'], 'subs': subs}
    return res


def import_sources(cat):
    """Исходники testharness-тестов каталога в импорте (как `./x wpt`, плюс `.worker.js`)."""
    out = set()
    for t in runner.list_tests(cat):
        out.add(source('/' + t))
    for dp, dns, fns in os.walk(os.path.join(WPT, cat)):
        dns[:] = [d for d in dns if d not in ('resources', 'support', 'tools', 'support-files')]
        out.update(os.path.relpath(os.path.join(dp, f), WPT) for f in fns if f.endswith('.worker.js'))
    return out


def server_up():
    try:
        got = urllib.request.urlopen(PROBE + '/resources/testharness.js', timeout=10).read()
    except Exception:
        return None
    return got == open(os.path.join(WPT, 'resources', 'testharness.js'), 'rb').read()


def running_ca():
    """Корневой сертификат уже поднятого сервера: свой каталог, затем каталог по умолчанию; годен тот,
    которым проверяется соединение с портом https."""
    default = os.path.join(os.environ.get('TMPDIR', '/Volumes/Untra/tmp'), 'wpt-diff', 'certs-hosts')
    for d in dict.fromkeys([CERTS, default]):
        ca = os.path.join(d, 'cacert.pem')
        if not os.path.exists(ca):
            continue
        try:
            ctx = ssl.create_default_context(cafile=ca)
            # Корневой сертификат wptserve без critical у Basic Constraints: строгий режим его отвергает.
            ctx.verify_flags &= ~ssl.VERIFY_X509_STRICT
            with socket.create_connection(('127.0.0.1', PORTS['https'][0]), timeout=10) as s:
                with ctx.wrap_socket(s, server_hostname=HOST):
                    return ca
        except (OSError, ssl.SSLError):
            continue
    return None


def wpt_hosts():
    """Имена, которые wptserve считает своими (domains_set для browser_host и alt): базовые и поддомены глубиной 1–2,
    в punycode, как их видит сеть."""
    subs = [s.encode('idna').decode() for s in SUBDOMAINS]
    subs = subs + ['%s.%s' % (a, b) for a in subs for b in subs]
    return [h for base in (HOST, ALT_HOST) for h in [base] + ['%s.%s' % (s, base) for s in subs]]


def set_args(ca):
    """Аргументы `untra run`: корень сертификатов и `--resolve` всех имён WPT на loopback по каждому порту
    (имена из .test не резолвятся, как и в wptrunner без записей hosts)."""
    ports = sorted({p for ps in PORTS.values() for p in ps})
    args = ['--ca-file', ca]
    for h in wpt_hosts():
        for p in ports:
            args += ['--resolve', '%s:%d:127.0.0.1' % (h, p)]
    os.environ['UNTRA_ARGS'] = ' '.join(args)


def td_routes():
    """Сервер отдаёт testdriver.js в сборке wptrunner (с очередью сообщений и testdriver-extra.js)."""
    try:
        return b'__wptrunner_message_queue' in urllib.request.urlopen(PROBE + '/resources/testdriver.js', timeout=10).read()
    except Exception:
        return False


def uses_td(test):
    return TD and 'testdriver' in (text(source(test)) or '')


# Маршрут /resources/testdriver.js как в tools/wptrunner/environment.py: testdriver.js + message-queue.js +
# testdriver-extra.js (+ признак главного контекста теста, который wptrunner ставит из testharnessreport.js).
SERVE_TD = '''
def rb(logger, aliases, config):
    b = serve.get_route_builder(logger, aliases, config)
    wr = os.path.join(%r, 'tools', 'wptrunner', 'wptrunner')
    b.add_static([os.path.join(%r, 'resources', 'testdriver.js'), os.path.join(wr, 'executors', 'message-queue.js'),
                  %r, os.path.join(wr, 'testdriver-extra.js')], {}, 'text/javascript', '/resources/testdriver.js',
                 headers={'Cache-Control': 'max-age=3600'})
    return b
'''


def start_server():
    up = server_up()
    # Порты общие на машину: чужой сервер (другой WPT_DIFF_OUT) — ждём, пока его прогон кончится, а не падаем.
    wait = int(os.environ.get('WPT_DIFF_WAIT', '1800'))
    while up and not running_ca() and wait > 0:
        time.sleep(15)
        wait -= 15
        up = server_up()
    global TD
    if up and TD and not td_routes():
        print('предупреждение: на %s сервер без маршрутов testdriver (запущен без него), testdriver выключен' % PROBE)
        TD = False
    if up:
        ca = running_ca()
        if not ca:
            return None, ('на %s уже работает сервер WPT, но его корневой сертификат не найден (%s); '
                          'задайте тот же WPT_DIFF_OUT, что у запустившего' % (PROBE, CERTS))
        set_args(ca)
        return None, ''
    if up is False:
        return None, 'на %s отвечает сервер не из %s' % (PROBE, WPT)
    os.makedirs(CERTS, exist_ok=True)
    cfg = os.path.join(OUT, 'config.json')
    json.dump({'browser_host': HOST, 'alternate_hosts': {'alt': ALT_HOST}, 'server_host': '127.0.0.1',
               # check_subdomains обходит DNS через реальные имена; сертификат со всеми поддоменами wptserve
               # выпускает по domains_set независимо от этой проверки.
               'check_subdomains': False, 'ports': PORTS,
               'ssl': {'type': 'openssl', 'openssl': {'base_path': CERTS, 'force_regenerate': False,
                                                      'base_conf_path': None}}}, open(cfg, 'w'))
    code = ('import os, sys; sys.path.insert(0, %r); import localpaths\n'
            'sys.argv = ["serve", "--config", %r]\n'
            'from serve import serve\n') % (os.path.join(WPT, 'tools'), cfg)
    if TD:
        ctx = os.path.join(OUT, 'testdriver-context.js')
        with open(ctx, 'w') as f:
            f.write('window.__wptrunner_is_test_context = true;\n')
        code += SERVE_TD % (WPT, WPT, ctx) + 'sys.exit(serve.run(route_builder=rb, **vars(serve.get_parser().parse_args())))'
    else:
        code += 'sys.exit(serve.main())'
    log = open(os.path.join(OUT, 'serve.log'), 'w')
    p = subprocess.Popen([sys.executable, '-c', code], cwd=WPT, stdout=log, stderr=subprocess.STDOUT,
                         env=dict(os.environ, PYTHONDONTWRITEBYTECODE='1'), start_new_session=True)
    for _ in range(120):
        if server_up():
            set_args(os.path.join(CERTS, 'cacert.pem'))
            return p, ''
        if p.poll() is not None:
            break
        time.sleep(0.5)
    stop_server(p)
    return None, 'сервер WPT не поднялся (%s)' % os.path.join(OUT, 'serve.log')


def stop_server(p):
    if p and p.poll() is None:
        os.killpg(p.pid, 15)
        try:
            p.wait(20)
        except subprocess.TimeoutExpired:
            os.killpg(p.pid, 9)


def profile():
    p = json.load(open(PROFILE_SRC))
    p.setdefault('screen', {})['refresh_rate'] = 60
    json.dump(p, open(os.environ['WPT_PROFILE'], 'w'))


def engine_error():
    """Пробный запуск движка с профилем прогона: причина отказа или None."""
    exe = os.environ['UNTRA_BIN']
    try:
        p = subprocess.run([exe, 'run', 'about:blank', '--profile', os.environ['WPT_PROFILE'], '--idle-ms', '0', '--eval', '40+2'],
                           capture_output=True, text=True, timeout=120, cwd=OUT)
    except (OSError, subprocess.TimeoutExpired) as e:
        return 'движок не запускается: %s: %s' % (exe, e)
    if p.returncode or p.stdout.strip() != '42':
        return 'движок не отвечает: %s: код %s: %s' % (exe, p.returncode, (p.stderr or p.stdout).strip()[:300])
    return None


def run(cat, tests, resume):
    fn = os.path.join(OUT, cat.replace('/', '_') + '.untra.json')
    done = {}
    if resume and os.path.exists(fn):
        done = json.load(open(fn))['tests']
    todo = [t for t in tests if t not in done]
    t0 = time.time()
    last = t0
    log = open(os.path.join(OUT, cat.replace('/', '_') + '.log'), 'a')

    def dump(partial):
        json.dump({'partial': partial, 'n': len(tests), 'elapsed': time.time() - t0, 'tests': done}, open(fn, 'w'))

    with ThreadPoolExecutor(JOBS) as ex:
        fs = {ex.submit(runner.run_untra, url(t), uses_td(t)): t for t in todo}
        for k, f in enumerate(as_completed(fs), 1):
            done[fs[f]] = f.result()
            if time.time() - last > 60:
                last = time.time()
                dump(True)
                print('%s %d/%d %.0fs' % (cat, k, len(todo), last - t0), file=log, flush=True)
    dump(False)
    return time.time() - t0


def clean(s):
    return re.sub(r'\s+', ' ', s or '')[:200]


def compare(cat, chrome, untra, only_chrome, only_import):
    st = collections.Counter()
    rows = []
    for t in sorted(chrome):
        c, u = chrome[t], untra.get(t)
        src = source(t)
        td = 'testdriver' if 'testdriver.js' in (text(src) or '') else ''
        st['tests'] += 1
        if u is None:
            st['not_run'] += 1
            u = {'harness': 'NOT_RUN', 'subs': {}, 'hmsg': ''}
        if u['harness'] in ('NORESULT', 'PROC_TIMEOUT', 'NOT_RUN') or (not u['subs'] and u['harness'] != 'OK'):
            st['noresult'] += 1
        for name, cs in c['subs'].items():
            us = u['subs'].get(name)
            ust = us['status'] if us else 'MISSING:' + u['harness']
            cp, up = cs == 'PASS', ust == 'PASS'
            if us is None and u['harness'] == 'OK':
                # Тест у Untra завершился, а подтеста нет: другая ревизия файла либо Untra его не создал.
                st['only_chrome_sub'] += 1
                st['chrome_pass_missing'] += cp
                rows.append(('only_chrome_sub', t, name, cs, '-', td, ''))
                continue
            st['chrome_pass'] += cp
            st['untra_pass'] += up
            if cp and not up:
                st['cu'] += 1
                rows.append(('chrome', t, name, cs, ust, td, clean(us['msg'] if us else u.get('hmsg'))))
            elif up and not cp:
                st['uc'] += 1
                rows.append(('untra', t, name, cs, ust, td, ''))
        for name, us in u['subs'].items():
            if name not in c['subs'] and us['status'] == 'PASS':
                st['untra_extra'] += 1
                rows.append(('untra_extra', t, name, '-', 'PASS', td, ''))
    st['only_chrome'] = len(only_chrome)
    st['only_import'] = len(only_import)
    rows += [('only_chrome', t, '', chrome_all_status, '-', '', '') for t, chrome_all_status in only_chrome]
    rows += [('only_import', t, '', '-', '-', '', '') for t in only_import]
    with open(os.path.join(OUT, cat.replace('/', '_') + '.tsv'), 'w') as f:
        f.write('kind\ttest\tsubtest\tchrome\tuntra\ttestdriver\tmessage\n')
        for r in rows:
            f.write('\t'.join(x.replace('\t', ' ').replace('\n', ' ') for x in r) + '\n')
    return st, rows


def group(t):
    return '/'.join(t.lstrip('/').split('?')[0].split('/')[:-1])


def main(argv):
    reuse, resume = '--reuse' in argv, '--resume' in argv
    limit = int(argv[argv.index('--limit') + 1]) if '--limit' in argv else None
    cats = [a for i, a in enumerate(argv) if not a.startswith('--') and not (i and argv[i - 1] == '--limit')]
    cats = [c.strip('/') for c in cats] or CATALOGS
    os.makedirs(OUT, exist_ok=True)
    bad = [c for c in cats if not os.path.isdir(os.path.join(WPT, c))]
    if bad:
        print('нет каталога в %s: %s' % (WPT, ' '.join(bad)))
        return False
    if not reuse and not os.path.exists(os.environ['UNTRA_BIN']):
        print('нет движка: %s' % os.environ['UNTRA_BIN'])
        return False
    chrome = chrome_tests(cats)
    srv = None
    # timeout шлёт SIGTERM: без обработчика finally не выполняется и wptserve остаётся держать порты.
    for sig in (signal.SIGTERM, signal.SIGHUP):
        signal.signal(sig, lambda n, _f: sys.exit(128 + n))
    profile()
    if not reuse:
        err = engine_error()
        if not err:
            srv, err = start_server()
        if err:
            print(err)
            os.remove(os.environ['WPT_PROFILE'])
            return False
    print('%-15s %5s %7s %7s %6s %5s %4s %5s %5s %5s %5s %6s' % (
        'каталог', 'тестов', 'chrome', 'untra', 'C+U-', 'U+C-', 'нет', 'п.Chr', 'т.Chr', 'т.имп', 'мин', 'C+нет'))
    groups = collections.Counter()
    tdn = collections.Counter()
    empty = []
    try:
        for cat in cats:
            ch = chrome[cat]
            both = {t: c for t, c in ch.items() if testharness(source(t)) and text(source(t)) is not None}
            only_chrome = sorted((t, c['status']) for t, c in ch.items() if text(source(t)) is None)
            srcs = {source(t) for t in ch}
            only_import = sorted(s for s in import_sources(cat) if s not in srcs)
            tests = sorted(both)[:limit] if limit else sorted(both)
            both = {t: both[t] for t in tests}
            fn = os.path.join(OUT, cat.replace('/', '_') + '.untra.json')
            if reuse:
                if not os.path.exists(fn):
                    print('%s: нет снятых результатов (%s)' % (cat, fn))
                    return False
                d = json.load(open(fn))
                untra, secs = d['tests'], d.get('elapsed', 0)
            else:
                secs = run(cat, tests, resume)
                untra = json.load(open(fn))['tests']
            st, rows = compare(cat, both, untra, only_chrome, only_import)
            if st['noresult'] == st['tests']:
                empty.append(cat)
            for r in untra.values():
                if r.get('td_actions'):
                    tdn['tests'] += 1
                    tdn['actions'] += r['td_actions']
                for k, n in (r.get('td_unimplemented') or {}).items():
                    tdn['not implemented: ' + k] += n
            for r in rows:
                if r[0] == 'chrome':
                    groups[(group(r[1]), r[5])] += 1
            print('%-15s %5d %7d %7d %6d %5d %4d %5d %5d %5d %5.1f %6d' % (
                cat, st['tests'], st['chrome_pass'], st['untra_pass'], st['cu'], st['uc'], st['noresult'],
                st['only_chrome_sub'], st['only_chrome'], st['only_import'], secs / 60,
                st['chrome_pass_missing']))
    finally:
        stop_server(srv)
        if os.path.exists(os.environ['WPT_PROFILE']):
            os.remove(os.environ['WPT_PROFILE'])
    print('Chrome проходит, Untra нет — крупнейшие группы (подтестов; td — testdriver):')
    for (g, td), n in groups.most_common(TOP):
        print('  %6d  %s%s' % (n, g, '  td' if td else ''))
    if tdn:
        print('testdriver: ' + ', '.join('%s %d' % kv for kv in sorted(tdn.items())))
    print('полные списки: %s/<каталог>.tsv' % OUT)
    if empty:
        print('ни одного результата Untra: %s — прогон не засчитан' % ' '.join(empty))
    return not empty


if __name__ == '__main__':
    sys.exit(0 if main(sys.argv[1:]) else 1)
