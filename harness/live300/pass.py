#!/usr/bin/env python3
"""live300: проход по живым страницам. По каждому URL из urls.txt — один заход `untra run`, один класс исхода.

usage: pass.py [--urls urls.txt [urls-hsts.txt]] [--limit N] [--jobs 3] [--timeout 60] [--idle-ms 10000] [--tag ТЕГ] [--resume] [--reuse]
       UNTRA_BIN — бинарник (как у harness/wpt/diff.py); --profile — профиль (по умолчанию windows-x64-cft157-ref).
       --resume — пропустить URL, уже записанные в NDJSON тега; --reuse — только пересчитать сводки из NDJSON.
       LIVE300_ERR — каталог полного stderr каждого захода (для compare.py); LIVE300_NICE — nice захода (10).

Считается только исход захода, без сравнения с Chrome. Класс на URL:
  ok         документ загружен, в теле видимый текст не короче THIN_TEXT знаков
  thin       документ загружен, элементы есть, но видимого текста меньше THIN_TEXT: страница не дорисована либо
             коротка сама по себе — разбирать вручную, за ok не считать
  empty      документ загружен (200), тело пусто
  challenge  страница проверки защиты или отказ защиты: препятствие `obstacle` самого untra (challenge,
             captcha_suspected, rate_limited), коды 403/429/503, либо признаки страницы проверки в коротком тексте
  http       прочий код 4xx/5xx у документа, открытого в конце захода (страницы нет / ошибка сервера), не защита
  net        сайт недоступен: DNS, соединение, TLS, срок соединения
  timeout    зависание без признаков паники: общий предел захода (--timeout, по умолчанию 60 с) или срок загрузки документа
  panic      паника Rust, внутренняя ошибка движка (`untra internal error:`), фатальная ошибка V8, смерть по сигналу, код выхода вне 0/1
Страницы проверки только классифицируются: повторов с иными приёмами и решателей нет (запрещено).
Нереализованные члены — из stderr `--unimplemented` («Интерфейс.член<TAB>число»), по каждому URL.
Процесс по пределу останавливается только по PID своего дочернего процесса (Popen.kill).
Рядом с secs — cpu_secs (ЦП процесса untra, user+sys, os.wait4) и load / load_end (средняя нагрузка машины за минуту в начале
и в конце захода): timeout с малым ЦП при нагрузке выше числа ядер — нехватка процессора, а не обязательно поломка.
Выход: NDJSON <LIVE300_OUT>/live300-<тег>.ndjson и два отчёта в <LIVE300_LOGS>.
"""
import argparse, collections, json, os, re, subprocess, sys, tempfile, time
from concurrent.futures import ThreadPoolExecutor

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.abspath(os.path.join(HERE, '..', '..'))
OUT = os.environ.get('LIVE300_OUT', '/Volumes/Untra/tmp/live300')
LOGS = os.environ.get('LIVE300_LOGS', '/Volumes/Untra/tmp/live300/logs')
PROFILE = os.path.join(ROOT, 'crates', 'profile', 'examples', 'windows-x64-cft157-ref.json')
CLASSES = ['ok', 'thin', 'empty', 'challenge', 'http', 'net', 'timeout', 'panic']

THIN_TEXT = 150
ERR_DIR = os.environ.get('LIVE300_ERR', '')
MIN_AVAIL_KB = 8 << 20  # меньше свободной памяти — заходы не начинаются

# innerText не включает теневые деревья (так и в Blink), поэтому текст и элементы открытых shadow root добавляются.
# Проба состояния страницы после загрузки и холостого хода цикла событий (читает только DOM, ничего не меняет).
PROBE = r'''(function(){try{var b=document.body,t=b?(b.innerText||''):'',n=0,media=0;
var M='img,canvas,video,svg,iframe,input,button,a[href],textarea,select';
(function walk(root,top){var all=root.querySelectorAll('*');n+=all.length;media+=(top?(b?b.querySelectorAll(M):[]):root.querySelectorAll(M)).length;
for(var i=0;i<all.length;i++){var s=all[i].shadowRoot;if(!s)continue;
for(var j=0;j<s.children.length;j++){var c=s.children[j];if(!/^(style|script|template)$/.test(c.localName))t+='\n'+(c.innerText||'').trim();}
walk(s,false);}})(document,true);
var nav=(performance.getEntriesByType('navigation')[0]||{});
return JSON.stringify({rs:document.readyState,st:nav.responseStatus||0,tl:t.trim().length,
n:n,media:media,title:(document.title||'').slice(0,120),
head:t.trim().slice(0,400),url:location.href,
html:t.trim().length<1500?document.documentElement.outerHTML.slice(0,4000).toLowerCase():''});}catch(e){return JSON.stringify({err:String(e)});}})()'''

# Общие признаки страницы проверки / отказа защиты в заголовке и коротком тексте (нижний регистр). Страница с такими
# словами и большим текстом (> SHORT_TEXT знаков) — обычная страница, а не проверка.
CHALLENGE_MARKERS = ['just a moment', 'attention required', 'checking your browser', 'verify you are human',
                     'verify that you are not a robot', 'are you a robot', 'are you a human', 'captcha',
                     'access denied', 'request blocked', 'pardon our interruption', 'unusual traffic',
                     'ddos protection', 'enable javascript and cookies', 'security check', 'bot verification',
                     'please wait while we verify', 'не робот', 'проверка безопасности', 'доступ ограничен',
                     'подтвердите, что вы не робот', 'проверяем ваш браузер', 'access to this page has been denied']
# То же по разметке короткой страницы (нижний регистр): контейнеры и скрипты известных проверок.
CHALLENGE_HTML = ['challenge-container', 'awswafintegration', 'challenge-platform', '__cf_chl', 'cf-chl', 'g-recaptcha',
                  'h-captcha', 'hcaptcha', 'px-captcha', 'captcha-delivery', 'ddos-guard', 'sucuri', 'incapsula',
                  'checking your browser', 'anti-bot', 'sec-if-cpt-container']
SHORT_TEXT = 1500
IDLE_MS = 10000  # предел цикла событий после загрузки; --idle-ms (при 1500 половина «пустых» — страницы, не успевшие отрисоваться)
PROTECT_STATUS = {403, 429, 503}
OBSTACLE_CHALLENGE = {'challenge', 'captcha_suspected', 'rate_limited'}
NET_MARKERS = ['dns error', 'соединение:', 'connect', 'tls', 'certificate', 'handshake', 'connection refused',
               'connection reset', 'no route', 'unreachable', 'proxy', 'resolve']
LOAD_TIMEOUT_MARKERS = ['timed out', 'timeout', 'срок', 'истёк', 'истек', 'deadline']
# Ищутся во всём stderr вместе с консолью страницы: сборка мусора (--stats) и разбор страницы идут после вывода консоли,
# паника там настоящая. Цена — ложная паника, если страница сама напишет такую фразу в консоль.
PANIC_MARKERS = ['panicked at', '# fatal error in', 'fatal process out of memory', 'has overflowed its stack',
                 'thread caused non-unwinding panic']
# Внутренняя ошибка движка (паника, пойманная на границе с V8): `untra run` пишет её строкой с этой меткой с нулевой колонки.
# До слияния d/panic-text она печатается как `Uncaught Error: untra internal error: …` — так же, как исключение страницы с этим
# текстом, поэтому та форма не ловится (сама паника Rust видна и там: `panicked at` пишет обработчик паники).
# Консоль страницы идёт в тот же stderr, но единым блоком в конце захода, каждое сообщение — с приставкой CONSOLE_LINE.
INTERNAL_LABEL = 'untra internal error:'
CONSOLE_LINE = re.compile(r'(?:console|browser)\.\w+: ')
UNIMPL = re.compile(r'^([A-Za-z_][\w$]*\.[^\t\n]+)\t(\d+)$')


def tag_of(binary):
    m = re.search(r'untra-([0-9a-f]{6,})', os.path.basename(binary))
    return m.group(1) if m else (os.environ.get('LIVE300_TAG') or 'local')


def internal_error(err):
    """Первая строка движка с INTERNAL_LABEL или ''. После первой строки консоли не ищем: многострочное сообщение
    страницы может поставить ту же фразу в начало строки."""
    for l in err.split('\n'):
        if CONSOLE_LINE.match(l):
            break
        if l.startswith(INTERNAL_LABEL):
            return l.strip()
    return ''


def classify(rc, out, err, probe, timed_out):
    """-> (класс, причина одной строкой). Только по исходу захода, без имён сайтов."""
    lines = [l.strip() for l in err.splitlines() if l.strip()]
    low = err.lower()
    internal = internal_error(err)
    if rc is not None and (rc < 0 or rc not in (0, 1)) or internal or any(m in low for m in PANIC_MARKERS):
        first = internal or next((l for l in lines if any(m in l.lower() for m in PANIC_MARKERS)), lines[-1] if lines else '')
        where = ''
        for i, l in enumerate(lines):
            if 'panicked at' in l.lower():
                where = l
                if i + 1 < len(lines):
                    where += ' | ' + lines[i + 1]
                break
        head = 'затем зависание, нет завершения за предел захода' if timed_out else 'rc=%s' % rc
        return 'panic', '%s: %s' % (head, (where or first)[:300])
    if timed_out:
        return 'timeout', 'нет завершения за предел захода; последняя строка: ' + (lines[-1][:160] if lines else '(тихо)')
    obstacle = next((l for l in lines if l.startswith('untra: obstacle:')), '')
    m = re.search(r'obstacle:\s*(\w+)(?:.*status\s+(\d+))?', obstacle)
    kind, ost = (m.group(1), int(m.group(2) or 0)) if m else ('', 0)
    final = int(probe.get('st') or 0)  # код документа, который открыт в конце захода
    status = final or ost
    if not status:
        m = re.search(r'(?:статус документа|document status) (\d+)', err)
        status = int(m.group(1)) if m else 0
    if kind in OBSTACLE_CHALLENGE or status in PROTECT_STATUS:
        return 'challenge', 'obstacle=%s status=%s' % (kind or '-', status or '-')
    if rc == 1 and not probe:
        first = next((l for l in lines if l.startswith('untra:')), lines[0] if lines else 'rc=1')
        fl = first.lower()
        if any(m in fl for m in LOAD_TIMEOUT_MARKERS):
            return 'timeout', 'срок загрузки: ' + first[:200]
        if any(m in fl for m in NET_MARKERS):
            return 'net', first[:200]
        return 'net', first[:200]
    # Первый ответ 4xx, после которого страница сама перешла на документ с кодом 2xx/3xx, — не ошибка: судим по итогу.
    if status >= 400 or (kind == 'http_error' and not final):
        return 'http', 'status=%s' % status
    if not probe or 'err' in probe:
        return 'empty', 'проба не вернулась: ' + (probe.get('err', '') if probe else (lines[-1][:160] if lines else '-'))
    text_len, media = probe.get('tl', 0), probe.get('media', 0)
    blob = ((probe.get('title') or '') + ' ' + (probe.get('head') or '')).lower()
    if text_len <= SHORT_TEXT and any(mk in blob for mk in CHALLENGE_MARKERS):
        return 'challenge', 'признак страницы проверки в тексте (title=%r)' % probe.get('title', '')[:60]
    if text_len <= SHORT_TEXT and any(mk in (probe.get('html') or '') for mk in CHALLENGE_HTML):
        return 'challenge', 'признак страницы проверки в разметке (title=%r)' % probe.get('title', '')[:60]
    if text_len == 0 and media == 0:
        return 'empty', 'тело пусто (элементов %s)' % probe.get('n')
    return split_thin('ok', '', text_len, probe.get('n'))


def split_thin(cls, why, text_len, nodes):
    """Отделить от ok страницы почти без текста (и в строках, записанных до появления класса thin)."""
    if cls == 'ok' and (text_len or 0) < THIN_TEXT:
        return 'thin', 'текста %s знаков (элементов %s)' % (text_len or 0, nodes)
    return cls, why


def run_child(cmd, timeout):
    """-> (код или None, вышел ли предел, ЦП процесса в секундах, пик RSS в МБ, stdout, stderr). ЦП и RSS — из wait4 по PID этого захода."""
    with tempfile.TemporaryFile() as fo, tempfile.TemporaryFile() as fe:
        p = subprocess.Popen(cmd, stdin=subprocess.DEVNULL, stdout=fo, stderr=fe,
                             env=dict(os.environ, TMPDIR=os.environ.get('TMPDIR', '/Volumes/Untra/tmp')))
        end, timed_out = time.monotonic() + timeout, False
        while True:
            pid, st, ru = os.wait4(p.pid, 0 if timed_out else os.WNOHANG)
            if pid:
                break
            if time.monotonic() >= end:
                p.kill()
                timed_out = True
            else:
                time.sleep(0.05)
        p.returncode = os.waitstatus_to_exitcode(st)
        fo.seek(0)
        fe.seek(0)
        return None if timed_out else p.returncode, timed_out, ru.ru_utime + ru.ru_stime, ru.ru_maxrss >> (20 if sys.platform == 'darwin' else 10), fo.read(), fe.read()


def usage(r):
    """Время, ЦП и нагрузка захода одной строкой; в строках, записанных до появления полей, ЦП и нагрузки нет."""
    if r.get('cpu_secs') is None:
        return '%.1f с' % r['secs']
    return '%.1f с, ЦП %.1f с, нагрузка %.1f→%.1f' % (r['secs'], r['cpu_secs'], r['load'], r['load_end'])


def low_memory():
    """Свободной памяти меньше MIN_AVAIL_KB; где нет /proc/meminfo (macOS), не проверяется."""
    try:
        with open('/proc/meminfo') as f:
            return next(int(l.split()[1]) for l in f if l.startswith('MemAvailable')) < MIN_AVAIL_KB
    except OSError:
        return False


def run_one(url, binary, profile, timeout):
    if low_memory():
        return None
    cmd = ['nice', '-n', os.environ.get('LIVE300_NICE', '10'), binary, 'run', 'https://%s/' % url, '--profile', profile, '--unimplemented', '--stats',
           '--timeout-ms', '30000', '--idle-ms', str(IDLE_MS), '--script-timeout-ms', '10000', '--eval', PROBE]
    load, t0 = os.getloadavg()[0], time.time()
    rc, timed_out, cpu, rss, out, err = run_child(cmd, timeout)
    secs, load_end = time.time() - t0, os.getloadavg()[0]
    out, err = out.decode('utf-8', 'replace'), err.decode('utf-8', 'replace')
    if ERR_DIR:
        with open(os.path.join(ERR_DIR, url + '.err'), 'w') as f:
            f.write(err)
    probe = {}
    for l in reversed(out.splitlines()):
        if l.startswith('{'):
            try:
                probe = json.loads(l)
            except ValueError:
                pass
            break
    unimpl = {}
    for l in err.splitlines():
        m = UNIMPL.match(l.rstrip())
        if m:
            unimpl[m.group(1)] = unimpl.get(m.group(1), 0) + int(m.group(2))
    cls, why = classify(rc, out, err, probe, timed_out)
    noise = [l for l in err.splitlines() if l.strip() and not UNIMPL.match(l.rstrip()) and not l.startswith('stats ')]
    return {'url': url, 'cls': cls, 'why': why, 'rc': rc, 'secs': round(secs, 1),
            'cpu_secs': round(cpu, 1), 'rss_mb': rss, 'load': round(load, 1), 'load_end': round(load_end, 1),
            'status': probe.get('st'), 'title': probe.get('title'), 'text_len': probe.get('tl'),
            'nodes': probe.get('n'), 'media': probe.get('media'),
            'html': (probe.get('html') or '') if cls in ('thin', 'empty') else '', 'final_url': probe.get('url'), 'unimpl': unimpl,
            'stderr_head': [l[:240] for l in noise[:6]]}


def load_urls(path):
    return [l.strip() for l in open(path) if l.strip() and not l.startswith('#')]


def reports(rows, tag, binary):
    cnt = collections.Counter(r['cls'] for r in rows)
    L = ['# live300 %s' % tag, '', 'Бинарник `%s`, профиль windows-x64-cft157-ref, URL: %d.' % (os.path.basename(binary), len(rows)),
         'Один заход на URL, без сравнения с Chrome; страницы проверки только классифицируются.',
         'Ядер %d; нагрузка — средняя по машине за минуту в начале и в конце захода.' % (os.cpu_count() or 0), '',
         '| класс | URL |', '|---|---|'] + ['| %s | %d |' % (c, cnt.get(c, 0)) for c in CLASSES]
    for c in CLASSES:
        if c == 'ok' or not cnt.get(c):
            continue
        L += ['', '## %s (%d)' % (c, cnt[c]), '']
        for r in sorted((r for r in rows if r['cls'] == c), key=lambda r: r['url']):
            L.append('- %s%s (%s)' % (r['url'], ' — %s' % r['why'] if r['why'] else '', usage(r)))
    L += ['', '## Время', '', 'ok: медиана %.1f с; максимум по всем %.1f с.' % (
        sorted(r['secs'] for r in rows if r['cls'] == 'ok')[len([1 for r in rows if r['cls'] == 'ok']) // 2]
        if cnt.get('ok') else 0, max((r['secs'] for r in rows), default=0))]
    open(os.path.join(LOGS, 'live300-%s.md' % tag), 'w').write('\n'.join(L) + '\n')
    sites, calls = collections.Counter(), collections.Counter()
    for r in rows:
        for k, v in r['unimpl'].items():
            sites[k] += 1
            calls[k] += v
    U = ['# live300 %s: нереализованные члены' % tag, '',
         'Член API → на скольких сайтах вызван (из %d URL; верхние 80). Вызовов — сумма по всем заходам.' % len(rows), '',
         '| член | сайтов | вызовов |', '|---|---|---|']
    for k, n in sorted(sites.items(), key=lambda kv: (-kv[1], -calls[kv[0]], kv[0]))[:80]:
        U.append('| %s | %d | %d |' % (k, n, calls[k]))
    open(os.path.join(LOGS, 'live300-unimplemented-%s.md' % tag), 'w').write('\n'.join(U) + '\n')
    return cnt


def main():
    global IDLE_MS
    ap = argparse.ArgumentParser()
    ap.add_argument('--urls', nargs='+', default=[os.path.join(HERE, 'urls.txt')])
    ap.add_argument('--limit', type=int, default=0)
    ap.add_argument('--jobs', type=int, default=int(os.environ.get('LIVE300_JOBS', '3')))
    ap.add_argument('--timeout', type=int, default=60)
    ap.add_argument('--idle-ms', type=int, default=IDLE_MS)
    ap.add_argument('--tag', default='')
    ap.add_argument('--profile', default=PROFILE)
    ap.add_argument('--resume', action='store_true')
    ap.add_argument('--reuse', action='store_true')
    a = ap.parse_args()
    IDLE_MS = a.idle_ms
    binary = os.environ.get('UNTRA_BIN') or os.path.join(os.environ.get('CARGO_TARGET_DIR') or os.path.join(ROOT, 'target'), 'release', 'untra')
    tag = a.tag or tag_of(binary)
    os.makedirs(OUT, exist_ok=True)
    os.makedirs(LOGS, exist_ok=True)
    nd = os.path.join(OUT, 'live300-%s.ndjson' % tag)
    if ERR_DIR:
        os.makedirs(ERR_DIR, exist_ok=True)
    urls = [u for p in a.urls for u in load_urls(p)]
    if a.limit:
        urls = urls[:a.limit]
    rows = []
    if (a.resume or a.reuse) and os.path.exists(nd):
        rows = [json.loads(l) for l in open(nd) if l.strip()]
        for r in rows:
            r['cls'], r['why'] = split_thin(r['cls'], r['why'], r['text_len'], r['nodes'])
    elif os.path.exists(nd):
        os.rename(nd, nd + '.%d.bak' % int(time.time()))
    done = {r['url'] for r in rows}
    todo = [] if a.reuse else [u for u in urls if u not in done]
    skipped = 0
    with open(nd, 'a') as f, ThreadPoolExecutor(max_workers=a.jobs) as ex:
        for r in ex.map(lambda u: run_one(u, binary, a.profile, a.timeout), todo):
            if r is None:
                skipped += 1
                continue
            rows.append(r)
            f.write(json.dumps(r, ensure_ascii=False) + '\n')
            f.flush()
            print('%-4s %s: %s %s' % (r['cls'], usage(r), r['url'], r['why'][:80]), flush=True)
    rows = [r for r in rows if r['url'] in set(urls)]
    cnt = reports(rows, tag, binary)
    print('итого:', ' '.join('%s=%d' % (c, cnt.get(c, 0)) for c in CLASSES))
    if skipped:
        print('НЕ ПРОЙДЕНО %d: свободной памяти меньше 8 ГБ; продолжить — --resume' % skipped)
    return 1 if cnt.get('panic', 0) or skipped else 0


if __name__ == '__main__':
    sys.exit(main())
