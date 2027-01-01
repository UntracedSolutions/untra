#!/usr/bin/env python3
"""Сравнение проходов: compare.py <untra.ndjson> <chrome.ndjson> <каталог stderr untra> [<повтор untra.ndjson> <повтор chrome.ndjson>]

Класс Chrome считается тем же classify из pass.py. Графа сайта: одинаково / проверка / проверка только у Untra (Chrome получил страницу; входит в «Расхождения») /
недоступен у обоих / load не дождались оба (входит в «Расхождения») / хуже у Untra (по классу) /
хуже у Chrome / мало текста (у Untra < 50 % текста Chrome и разница > 300 знаков). Таймаут под нагрузкой выше 24 — «под вопросом».
Расхождение ещё не дефект: платформа профиля разная (Windows и Linux), UA Chrome — HeadlessChrome, страницы меняются.
"""
import collections, importlib.util, json, os, re, sys
HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location('live300_pass', os.path.join(HERE, 'pass.py'))
P = importlib.util.module_from_spec(spec)
spec.loader.exec_module(P)
BAD = {'thin': 1, 'empty': 2, 'http': 2, 'net': 3, 'timeout': 3, 'panic': 4}


def rows(path):
    try:
        r = {r['url']: r for r in map(json.loads, open(path))}
    except OSError as e:
        sys.exit('compare.py: проход не прочитан: %s' % e)
    return r or sys.exit('compare.py: %s: в проходе нет строк' % path)


def check_version(*paths):
    """Проход Chrome другой сборки (или без записи о версии) сравнивать нельзя — отказ, как у chrome.mjs."""
    want = re.search(r'^\[chrome\]\r?\nversion = "([^"]+)"', open(os.path.join(HERE, '../../versions.toml'), encoding='utf-8').read(), re.M).group(1)
    for p in paths:
        alien = collections.Counter(r.get('chrome_version') or 'не записана' for r in rows(p).values() if r.get('chrome_version') != want)
        if alien:
            sys.exit('compare.py: %s снят не версией %s: %s' % (p, want, ', '.join('%s — %d' % x for x in alien.most_common())))


def chrome_cls(c):
    if c.get('crashed'):
        return 'panic', 'вкладка упала'
    if 'HTTP_RESPONSE_CODE_FAILURE' in (c.get('net_error') or ''):
        return 'http', c['net_error']  # код ошибки с пустым телом
    if c.get('net_error'):
        return ('timeout' if 'TIMED_OUT' in c['net_error'] or 'срок' in c['net_error'] else 'net'), c['net_error']
    if not c.get('probe'):
        return 'timeout', c.get('probe_error', '')
    return P.classify(0, '', '', c['probe'], False)


def verdict(u, c):
    cc = chrome_cls(c)[0]
    uc = u['cls']
    if uc == 'panic':
        return 'паника'
    if uc == 'challenge' and cc in ('ok', 'thin'):
        return 'проверка только у Untra'
    if uc == 'challenge' or cc == 'challenge':
        return 'проверка'
    if uc == 'timeout' and c.get('timed_out'):
        return 'load не дождались оба'
    if uc == 'timeout' and max(u['load'], u['load_end']) > 24 and cc != 'timeout':
        return 'таймаут под вопросом'
    if uc in ('net', 'timeout') and cc in ('net', 'timeout'):
        return 'недоступен у обоих'
    a, b = BAD.get(uc, 0), BAD.get(cc, 0)
    if a > b:
        return 'хуже у Untra: ' + uc
    if a < b:
        return 'хуже у Chrome: ' + cc
    ut, ct = u.get('text_len') or 0, (c.get('probe') or {}).get('tl') or 0
    if ut < ct * .5 and ct - ut > 300:
        return 'мало текста против Chrome'
    return 'одинаково'


def norm(m):
    m = re.sub(r'https?://\S+', '<url>', m)
    m = re.sub(r"\b[0-9a-f]{8,}\b|\b\d+\b", '<n>', m)
    return m[:170]


def errors(errdir, url):
    try:
        t = open(os.path.join(errdir, url + '.err')).read()
    except OSError:
        return set()
    out = set()
    for l in t.splitlines():
        m = re.match(r'(?:console\.error: )?(Uncaught .*|.*(?:TypeError|ReferenceError|SyntaxError|RangeError|NotSupportedError|InvalidStateError|DOMException).*)', l)
        if m and not l.startswith(('console.log', 'console.debug')):
            out.add(norm(re.sub(r'^(console\.\w+: |browser\.\w+: )', '', m.group(0))))
    return out


def median(v):
    v = sorted(x for x in v if x is not None)
    return v[len(v) // 2] if v else 0


def main():
    a = sys.argv
    check_version(*a[2:3], *a[5:6])
    U, C, errdir = rows(a[1]), rows(a[2]), a[3]
    U.update(rows(a[4]) if len(a) > 4 else {})
    C.update(rows(a[5]) if len(a) > 5 else {})
    lost = sum(not os.path.exists(os.path.join(errdir, u + '.err')) for u in U)
    both = [u for u in U if u in C]
    print('untra %d, chrome %d, оба %d' % (len(U), len(C), len(both)))
    print('| класс | untra | chrome |\n|---|---|---|')
    cu, cc = collections.Counter(r['cls'] for r in U.values()), collections.Counter(chrome_cls(r)[0] for r in C.values())
    for k in P.CLASSES:
        print('| %s | %d | %d |' % (k, cu[k], cc[k]))
    print('\nПаник: %d; заходов без сохранённого stderr: %d' % (cu['panic'], lost))
    for u, r in U.items():
        if r['cls'] == 'panic':
            print('- ПАНИКА | %s | %s' % (u, r['why']))
    V = {u: verdict(U[u], C[u]) for u in both}
    print('\n| графа | сайтов |\n|---|---|')
    for k, n in collections.Counter(V.values()).most_common():
        print('| %s | %d |' % (k, n))
    ok = [u for u in both if U[u]['cls'] == 'ok' and chrome_cls(C[u])[0] == 'ok']
    print('\nОба ok (%d), медианы: untra %.1f с, ЦП %.1f с, пик RSS %d МБ; chrome %.1f с, задачи главного потока %.1f с, PSS всего браузера %d МБ' % (
        len(ok), median(U[u]['secs'] for u in ok), median(U[u]['cpu_secs'] for u in ok), median(U[u].get('rss_mb') for u in ok),
        median(C[u]['secs'] for u in ok), median(C[u].get('main_task_secs') for u in ok), median(C[u].get('browser_pss_mb') for u in ok)))
    print('\n## Расхождения')
    for u in sorted(both, key=lambda u: V[u]):
        if V[u] in ('одинаково', 'проверка', 'недоступен у обоих'):
            continue
        r, c = U[u], C[u]
        print('- %s | %s | %s | текст %s/%s узлы %s/%s | %.0f с ЦП %.0f RSS %s нагр %.0f | chrome %s %s %.0f с' % (
            V[u], u, r['why'][:140], r.get('text_len'), (c.get('probe') or {}).get('tl'), r.get('nodes'), (c.get('probe') or {}).get('n'),
            r['secs'], r['cpu_secs'], r.get('rss_mb'), r['load_end'], chrome_cls(c)[0], chrome_cls(c)[1][:60], c['secs']))
    sites = collections.defaultdict(list)
    for u in both:
        if V[u] == 'проверка':
            continue
        seen = {norm(re.sub(r'^Uncaught (\(in promise\) )?', '', e.split('\n')[0])) for e in C[u].get('errors', [])}
        for e in errors(errdir, u):
            if re.sub(r'^Uncaught (\(in promise\) )?', '', e) not in seen:
                sites[e].append(u)
    print('\n## Ошибки скриптов только у Untra')
    for e, l in sorted(sites.items(), key=lambda x: -len(x[1]))[:60]:
        print('- %d | %s | %s' % (len(l), e, ', '.join(l[:4])))


if __name__ == '__main__':
    main()
