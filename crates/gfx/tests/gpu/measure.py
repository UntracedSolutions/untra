#!/usr/bin/env python3
# Измеритель растра canvas против Chrome 157 Windows (решение №49, вариант D).
# Сцены — canvas-часть harness/collect/fp.js (только чтение: в копию вставляется сбор data-URL).
# Эталоны — crates/gfx/tests/data/gpu/<класс GPU>/*.png (toDataURL Chrome 157 Windows): классы
# nvidia-graphite (Graphite/Dawn D3D11, NVIDIA), amd-graphite (то же, AMD, --force_low_power_gpu),
# nogpu (--disable-gpu); renderer.txt в каждом каталоге.
#
#   measure.py js  <fp.js> <out.js>       — скрипт сцен для `untra run --eval`
#   measure.py cmp <вывод untra> [метка]  — по сценам: отличающиеся пиксели и макс. отклонение
# Запуск целиком — measure.sh. Только stdlib (zlib), запуск `python3 -I`.
import base64, json, os, struct, sys, zlib

HERE = os.path.dirname(os.path.abspath(__file__))
DATA = os.path.join(HERE, '..', 'data', 'gpu')
NAMES = ['fpjs_text1', 'fpjs_text2', 'fpjs_geometry', 'canvas_text'] + ['blind%02d' % i for i in range(12)]
REFS = ['nvidia-graphite', 'amd-graphite', 'nogpu']


def make_js(src):
    shot = 'const url = c.toDataURL();'
    tail = '  // WebGL 1/2'
    end = 'return JSON.stringify(wantPixels ? { components: out, pixels } : { components: out });'
    for m in (shot, tail, end):
        if src.count(m) != 1:
            sys.exit('measure: в fp.js не найдено ровно одно «%s» — обнови measure.py' % m)
    src = src.replace(shot, shot + ' (globalThis.__urls ||= []).push(url);')
    head, rest = src.split(tail)
    return head + '  return JSON.stringify({ urls: globalThis.__urls });' + rest.split(end)[1]


def unfilter(w, h, raw):
    st = w * 4
    rows = []
    prev = bytearray(st)
    o = 0
    for _ in range(h):
        f = raw[o]
        line = bytearray(raw[o + 1:o + 1 + st])
        o += 1 + st
        for i in range(st):
            a = line[i - 4] if i >= 4 else 0
            b = prev[i]
            c = prev[i - 4] if i >= 4 else 0
            if f == 1:
                line[i] = (line[i] + a) & 255
            elif f == 2:
                line[i] = (line[i] + b) & 255
            elif f == 3:
                line[i] = (line[i] + (a + b) // 2) & 255
            elif f == 4:
                pa, pb, pc = abs(b - c), abs(a - c), abs(a + b - 2 * c)
                line[i] = (line[i] + (a if pa <= pb and pa <= pc else b if pb <= pc else c)) & 255
        rows.append(bytes(line))
        prev = line
    return rows


def png(data):
    p = 8
    idat = b''
    w = h = 0
    while p < len(data):
        n, = struct.unpack('>I', data[p:p + 4])
        t = data[p + 4:p + 8]
        body = data[p + 8:p + 8 + n]
        p += 12 + n
        if t == b'IHDR':
            w, h, bd, ct = struct.unpack('>IIBB', body[:10])
            assert bd == 8 and ct == 6, 'только RGBA8'
        elif t == b'IDAT':
            idat += body
    return w, h, unfilter(w, h, zlib.decompress(idat))


def diff(a, b):
    (w, h, A), (w2, h2, B) = a, b
    if (w, h) != (w2, h2):
        return None
    n = mx = 0
    for y in range(h):
        ra, rb = A[y], B[y]
        if ra == rb:
            continue
        for x in range(0, w * 4, 4):
            if ra[x:x + 4] != rb[x:x + 4]:
                n += 1
                mx = max(mx, max(abs(ra[x + k] - rb[x + k]) for k in range(4)))
    return n, mx


def cmp(path, label):
    t = open(path, encoding='utf8').read()
    urls = json.loads(t[t.index('{'):t.rindex('}') + 1])['urls']
    if len(urls) != len(NAMES):
        sys.exit('measure: %d картинок вместо %d' % (len(urls), len(NAMES)))
    tot = {r: 0 for r in REFS}
    print('%-14s %s' % (label, '  '.join('%15s' % r for r in REFS)))
    keep = os.environ.get('MEASURE_KEEP')
    for n, u in zip(NAMES, urls):
        raw = base64.b64decode(u.split(',', 1)[1])
        if keep:
            os.makedirs(os.path.join(keep, label), exist_ok=True)
            open(os.path.join(keep, label, n + '.png'), 'wb').write(raw)
        ours = png(raw)
        cells = []
        for r in REFS:
            d = diff(ours, png(open(os.path.join(DATA, r, n + '.png'), 'rb').read()))
            if d is None:
                cells.append('%15s' % 'размер')
                continue
            tot[r] += d[0]
            cells.append('%9d (%3d)' % d)
        print('%-14s %s' % (n, '  '.join(cells)))
    print('%-14s %s' % ('итого', '  '.join('%15d' % tot[r] for r in REFS)))


if __name__ == '__main__':
    if len(sys.argv) >= 4 and sys.argv[1] == 'js':
        open(sys.argv[3], 'w', encoding='utf8').write(make_js(open(sys.argv[2], encoding='utf8').read()))
    elif len(sys.argv) >= 3 and sys.argv[1] == 'cmp':
        cmp(sys.argv[2], sys.argv[3] if len(sys.argv) > 3 else 'сцена')
    else:
        sys.exit(__doc__ or 'measure.py js <fp.js> <out.js> | cmp <вывод> [метка]')
