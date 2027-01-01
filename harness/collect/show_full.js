// Сборщик содержимого всей страницы для `./x show-score`, вид «вся страница»: что и где должно быть нарисовано —
// слова текста, картинки, фоны, рамки, маркеры, поля. Координаты — от начала документа. Пути — как у geom_box.js, теневые
// деревья — через `s`. При `all` отдаются ещё коробки всех элементов и то, что скрыто, с причиной. Исполняется и в Chrome, и в untra.
// Отдаёт функцию-порцию `(ms) => ответ | null`: длинная страница обходится за несколько вызовов, каждый короче срока сторожа.
((all) => {
  const X = scrollX, Y = scrollY, FAR = 1e7, OPEN = [-FAR, -FAR, 2 * FAR, 2 * FAR];
  const n = (v) => Math.round(v * 100) / 100;
  const box = (r) => [n(r.left + X), n(r.top + Y), n(r.width), n(r.height)];
  const cross = (a, b) => {
    const l = Math.max(a[0], b[0]), t = Math.max(a[1], b[1]);
    return [l, t, Math.max(0, Math.min(a[0] + a[2], b[0] + b[2]) - l), Math.max(0, Math.min(a[1] + a[3], b[1] + b[3]) - t)];
  };
  const px = (v) => parseFloat(v) || 0;
  const clear = (c) => c === 'transparent' || /, 0\)$/.test(c);
  const url = (v) => (/url\("?([^")]*)/.exec(v || '') || [])[1];
  const short = (s) => (s.length > 160 ? s.slice(0, 120) + '…' + s.slice(-39) : s);
  const SKIP = new Set(['script', 'style', 'noscript', 'template', 'head', 'title', 'meta', 'link', 'br', 'source', 'track', 'param']);
  const SHOWN = new Set(['img', 'svg', 'video', 'canvas', 'iframe', 'object', 'embed']);
  const FORM = new Set(['input', 'select', 'textarea', 'progress', 'meter']);
  const items = [], boxes = [], none = [];
  const canvasOf = (() => {
    const own = (e) => { const c = e && getComputedStyle(e); return c && (!clear(c.backgroundColor) || c.backgroundImage !== 'none'); };
    return own(document.documentElement) ? document.documentElement : own(document.body) ? document.body : null;
  })();
  const d = document.documentElement, page = [Math.max(d.scrollWidth, innerWidth), Math.max(d.scrollHeight, document.body ? document.body.scrollHeight : 0)];
  const pseudoBox = (el, w, c) => {
    if (!/px$/.test(c.width) || !/px$/.test(c.height)) return null;
    const own = c.boxSizing === 'border-box', sum = (s) => px(c['padding' + s]) + px(c[`border${s}Width`]);
    const bw = px(c.width) + (own ? 0 : sum('Left') + sum('Right')), bh = px(c.height) + (own ? 0 : sum('Top') + sum('Bottom'));
    if (c.position !== 'absolute' || !/px$/.test(c.left) || !/px$/.test(c.top)) return null;
    let at = el;
    while (at.parentElement && getComputedStyle(at).position === 'static' && getComputedStyle(at).transform === 'none') at = at.parentElement;
    const r = at.getBoundingClientRect(), m = c.transform === 'none' ? { e: 0, f: 0 } : new DOMMatrix(c.transform);
    return [n(r.left + X + at.clientLeft + px(c.left) + px(c.marginLeft) + m.e), n(r.top + Y + at.clientTop + px(c.top) + px(c.marginTop) + m.f), n(bw), n(bh)];
  };
  // Фон коробки: картинка (или маска, которой вырезан сплошной цвет), градиент, цвет.
  const ground = (c, put) => {
    const mask = c.maskImage && c.maskImage !== 'none' ? url(c.maskImage) : null, im = c.backgroundImage;
    if (mask !== null && mask !== undefined) return put('bgimg', short(mask));
    if (im !== 'none' && url(im) !== undefined) put('bgimg', short(url(im)));
    else if (im !== 'none') put('grad', im.slice(0, 60));
    if (!clear(c.backgroundColor)) put('color', '');
  };
  let until = 0;
  const late = () => performance.now() >= until;
  const walk = function* (el, path, up) {
    if (late()) yield;
    const tag = el.localName;
    if (SKIP.has(tag)) return;
    const c = getComputedStyle(el);
    if (c.display === 'none') { if (all) none.push(path); return; }
    const r = box(el.getBoundingClientRect());
    const own = c.position === 'fixed' ? OPEN : c.position === 'absolute' ? up.abs : up.flow;
    const op = up.op * parseFloat(c.opacity || '1');
    const cut = /^inset\((50|100)%/.test(c.clipPath) || up.cut;
    const hide = c.visibility !== 'visible' ? 'visibility' : op < 0.02 ? 'opacity: 0' : cut ? 'clip-path' : '';
    const id = el.id ? '#' + el.id : '', cl = (el.getAttribute('class') || '').trim().split(/\s+/)[0];
    const name = (tag + id + (cl ? '.' + cl : '')).slice(0, 60);
    if (all) boxes.push([path, ...r, hide]);
    const put = (k, l, rect, more) => {
      if (hide && !all) return;
      const o = { k, p: path, n: name, l, r: rect || r, v: own === OPEN ? null : own.map(n), ...more };
      if (hide) o.h = hide;
      if (op < 0.99) o.op = n(op);
      items.push(o);
    };
    const root = el === canvasOf;
    ground(c, (k, l) => (/text/.test(c.backgroundClip) ? null : put(k, l || name, root ? [0, 0, ...page] : r, { s: c.backgroundColor, ...(root ? { root: 1, v: null } : {}) })));
    const bw = ['Top', 'Right', 'Bottom', 'Left'].map((s) => (c[`border${s}Style`] === 'none' || clear(c[`border${s}Color`]) ? 0 : px(c[`border${s}Width`])));
    if (bw.some((v) => v >= 1) && !FORM.has(tag)) put('rule', name, r, { bw });
    if (c.display === 'list-item' && (c.listStyleType !== 'none' || c.listStyleImage !== 'none')) put('marker', name, [r[0] - (c.listStylePosition === 'inside' ? 0 : 40), r[1], 40, Math.min(r[3], 32)]);
    ['::before', '::after'].forEach((w) => {
      const q = getComputedStyle(el, w);
      if (q.content === 'none' || q.content === 'normal' || q.display === 'none' || q.visibility !== 'visible' || parseFloat(q.opacity) < 0.02) return;
      const at = pseudoBox(el, w, q), more = { w, s: q.backgroundColor, ...(at ? {} : { near: 1 }) };
      ground(q, (k, l) => put(k, l || name + w, at || r, more));
      if (url(q.content) !== undefined) put('bgimg', short(url(q.content)), at || r, more);
      else if (/[^\s"]/.test(q.content)) put('ptext', q.content.slice(0, 40), at || r, { ...more, f: q.fontFamily.split(',')[0].replace(/["']/g, ''), c: q.color });
    });
    if (SHOWN.has(tag)) {
      const src = tag === 'img' ? el.currentSrc || el.src : tag === 'video' ? el.poster || el.currentSrc : tag === 'svg' ? '' : el.src || el.data || '';
      const more = tag === 'img' ? { res: [el.complete, el.naturalWidth, el.loading === 'lazy'] } : tag === 'video' ? { res: [el.readyState > 1 || !!el.poster, el.videoWidth || 1, false] } : {};
      return put('img', short(src || name), r, { t: tag, ...more });
    }
    if (FORM.has(tag)) return el.type === 'hidden' ? null : put('form', String(el.value || el.placeholder || el.type || tag).slice(0, 40), r);
    // `overflow` режет потомков; абсолютный потомок ускользает от обрезки предков ниже своего опорного блока.
    const cuts = c.overflowX !== 'visible' && c.overflowY !== 'visible' && tag !== 'html' && tag !== 'body' && c.display !== 'inline';
    const flow = cuts ? cross(own, r) : own;
    // Черта текста переходит к потомкам в потоке, но не к плавающим, абсолютным и строчным блокам.
    const lone = c.float !== 'none' || /absolute|fixed/.test(c.position) || /^inline-/.test(c.display);
    const line = /underline|line-through/.test(c.textDecorationLine) || (up.line && !lone);
    const holds = c.position !== 'static' || c.transform !== 'none';
    const down = { flow, abs: holds ? flow : up.abs, op, cut, line };
    const kids = function* (nodes, p) {
      let i = -1;
      for (const k of nodes) {
        i++;
        if (k.nodeType !== 3 || !/\S/.test(k.data) || (hide && !all)) continue;
        const g = document.createRange(), w = [];
        for (const m of k.data.matchAll(/\S+/g)) {
          if (late()) yield;
          g.setStart(k, m.index);
          g.setEnd(k, m.index + m[0].length);
          const q = [...g.getClientRects()].find((q) => q.width > 0 && q.height > 0);
          w.push(q ? [m[0].slice(0, 40), ...box(q)] : [m[0].slice(0, 40)]);
        }
        const o = { k: 'text', p, i, n: name, w, v: flow === OPEN ? null : flow.map(n), c: c.color, f: c.fontFamily.split(',')[0].replace(/["']/g, '') };
        if (hide) o.h = hide;
        if (line) o.u = 1;
        items.push(o);
      }
    };
    yield* kids(el.childNodes, path);
    for (let i = 0; i < el.children.length; i++) yield* walk(el.children[i], `${path}/${i}`, down);
    if (el.shadowRoot) {
      yield* kids(el.shadowRoot.childNodes, `${path}/s`);
      for (let i = 0; i < el.shadowRoot.children.length; i++) yield* walk(el.shadowRoot.children[i], `${path}/s${i}`, down);
    }
  };
  const work = walk(d, '0', { flow: OPEN, abs: OPEN, op: 1, cut: false });
  return (ms) => {
    until = performance.now() + ms;
    if (!work.next().done) return null;
    const fonts = [...document.fonts].filter((f) => f.status !== 'loaded').map((f) => [f.family.replace(/["']/g, ''), f.status]);
    return { page, view: [innerWidth, innerHeight], items, boxes, none, fonts };
  };
})
