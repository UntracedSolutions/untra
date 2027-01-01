// Сборщик признаков отрисовки для `./x show-score`: элементы, видимые в окне (пути — как у geom_box.js), что у них
// нарисовано и чем, а при `hits` — какой элемент сверху в середине каждой плитки 8×8. Исполняется и в Chrome, и в untra.
((hits) => {
  const W = innerWidth, H = innerHeight, T = 8;
  const n = (v) => Math.round(v * 100) / 100;
  const box = (r) => [n(r.left), n(r.top), n(r.width), n(r.height)];
  const seen = (r) => r.width > 0 && r.height > 0 && r.right > 0 && r.bottom > 0 && r.left < W && r.top < H;
  const clear = (c) => c === 'transparent' || /, 0\)$/.test(c);
  const kind = (v) => (!v || v === 'none' ? null : /url\(/.test(v) ? 'url ' + (/url\("?([^")]{0,120})/.exec(v) || [])[1] : 'gradient');
  const ext = (u) => {
    if (!u) return '';
    const d = /^data:([^;,]+)/.exec(u);
    return d ? d[1] : ((/\.([a-z0-9]{2,5})$/i.exec(u.split(/[?#]/)[0]) || [])[1] || '?').toLowerCase();
  };
  const px = (v) => parseFloat(v) || 0;
  // Коробка псевдоэлемента в окне: страница её не отдаёт, для абсолютных и блочных она выводится из вычисленных стилей.
  const pseudoBox = (el, w, c) => {
    const sum = (k, s) => px(c['padding' + s]) + px(c[`border${s}Width`]) + (k ? px(c['margin' + s]) : 0);
    const own = c.boxSizing === 'border-box';
    const bw = px(c.width) + (own ? 0 : sum(0, 'Left') + sum(0, 'Right')), bh = px(c.height) + (own ? 0 : sum(0, 'Top') + sum(0, 'Bottom'));
    if (!/px$/.test(c.width) || !/px$/.test(c.height)) return null;
    let x, y;
    if (c.position === 'absolute') {
      let at = el;
      while (at.parentElement && getComputedStyle(at).position === 'static' && getComputedStyle(at).transform === 'none') at = at.parentElement;
      const r = at.getBoundingClientRect();
      if (!/px$/.test(c.left) || !/px$/.test(c.top)) return null;
      x = r.left + at.clientLeft + px(c.left) + px(c.marginLeft);
      y = r.top + at.clientTop + px(c.top) + px(c.marginTop);
    } else {
      const e = getComputedStyle(el), r = el.getBoundingClientRect();
      if (c.position === 'fixed' || c.display !== 'block' || c.float !== 'none' || !/^(block|inline-block|list-item|flow-root)$/.test(e.display)) return null;
      x = r.left + px(e.borderLeftWidth) + px(e.paddingLeft) + px(c.marginLeft);
      y = w === '::before' ? r.top + px(e.borderTopWidth) + px(e.paddingTop) + px(c.marginTop) : r.bottom - px(e.borderBottomWidth) - px(e.paddingBottom) - px(c.marginBottom) - bh;
    }
    const m = c.transform === 'none' ? null : new DOMMatrix(c.transform);
    return m ? [n(x + m.e), n(y + m.f), n(bw), n(bh)] : [n(x), n(y), n(bw), n(bh)];
  };
  const pseudo = (el) => ['::before', '::after'].map((w) => {
    const c = getComputedStyle(el, w);
    if (c.content === 'none' || c.content === 'normal' || c.display === 'none' || c.visibility !== 'visible') return null;
    const paint = [];
    if (!clear(c.backgroundColor)) paint.push('фон');
    if (c.backgroundImage !== 'none') paint.push(kind(c.backgroundImage) === 'gradient' ? 'градиент' : 'картинка фона');
    if (['Top', 'Right', 'Bottom', 'Left'].some((d) => px(c[`border${d}Width`]) && !clear(c[`border${d}Color`]))) paint.push('рамка');
    if (c.boxShadow !== 'none') paint.push('тень');
    if (c.opacity !== '1') paint.push('opacity');
    if (/^url\(/.test(c.content)) paint.push('content: url');
    return { w, paint, text: !/^("\s*"|url\()/.test(c.content), box: pseudoBox(el, w, c) };
  }).filter((p) => p && (p.paint.length || p.text));
  const els = [], index = new Map();
  const add = (el, path) => {
    const r = el.getBoundingClientRect(), c = getComputedStyle(el);
    if (c.visibility !== 'visible') return;
    const text = [];
    for (const k of el.childNodes) {
      if (k.nodeType !== 3 || !k.data.trim() || text.length > 200) continue;
      const g = document.createRange();
      g.selectNodeContents(k);
      for (const q of g.getClientRects()) if (seen(q)) text.push(box(q));
    }
    if (!seen(r) && !text.length) return;
    const o = { p: path, t: el.localName, r: box(r) };
    const id = el.id ? '#' + el.id : '', cl = (el.getAttribute('class') || '').trim().split(/\s+/)[0];
    o.n = (el.localName + id + (cl ? '.' + cl : '')).slice(0, 60);
    if (text.length) { o.text = text; o.font = [c.fontFamily, c.fontSize, c.fontWeight, c.fontStyle].join(' | '); o.color = c.color; }
    if (c.textDecorationLine !== 'none') o.line = c.textDecorationLine;
    const rad = [c.borderTopLeftRadius, c.borderTopRightRadius, c.borderBottomRightRadius, c.borderBottomLeftRadius].map((v) => {
      const [h, w = h] = v.split(' ');
      return [[h, r.width], [w, r.height]].map(([q, of]) => (/%$/.test(q) ? px(q) / 100 * of : px(q)));
    });
    if (rad.some((v) => v[0] > 0 && v[1] > 0)) {
      // Радиусы, которым не хватает стороны, уменьшаются все сразу (CSS Backgrounds, 5.5).
      const [lt, rt, rb, lb] = rad;
      const f = Math.min(1, r.width / (lt[0] + rt[0]), r.width / (lb[0] + rb[0]), r.height / (lt[1] + lb[1]), r.height / (rt[1] + rb[1]));
      o.rad = rad.map((v) => v.map((q) => n(q * f)));
    }
    const bw = ['Top', 'Right', 'Bottom', 'Left'].map((s) => (c[`border${s}Style`] === 'none' || clear(c[`border${s}Color`]) ? 0 : parseFloat(c[`border${s}Width`]) || 0));
    if (bw.some((v) => v > 0)) o.bw = bw;
    if (!clear(c.backgroundColor)) o.bg = c.backgroundColor;
    const im = kind(c.backgroundImage);
    if (im) o.im = im;
    if (c.boxShadow !== 'none') o.shadow = c.boxShadow.slice(0, 120);
    if (c.textShadow !== 'none') o.tshadow = 1;
    if (c.outlineStyle !== 'none' && parseFloat(c.outlineWidth) > 0) o.outline = 1;
    const fx = [];
    if (c.opacity !== '1') { fx.push('opacity'); o.op = c.opacity; }
    for (const [k, v] of [['filter', c.filter], ['backdrop-filter', c.backdropFilter], ['clip-path', el.ownerSVGElement ? '' : c.clipPath], ['mask', c.maskImage], ['transform', c.transform]]) if (v && v !== 'none') fx.push(k);
    if (c.mixBlendMode && c.mixBlendMode !== 'normal') fx.push('mix-blend-mode');
    if (/text/.test(c.backgroundClip)) fx.push('background-clip: text');
    if (fx.length) o.fx = fx;
    if (c.display === 'list-item' && (c.listStyleType !== 'none' || c.listStyleImage !== 'none')) o.mark = c.listStylePosition;
    if (/(auto|scroll)/.test(c.overflowX + c.overflowY) && (el.scrollHeight > el.clientHeight || el.scrollWidth > el.clientWidth)) o.scroll = [el.scrollLeft, el.scrollTop, el.offsetWidth - el.clientWidth, el.offsetHeight - el.clientHeight].map(n);
    const ps = pseudo(el);
    if (ps.length) o.ps = ps;
    if (el.localName === 'img') o.res = [el.complete, el.naturalWidth, ext(el.currentSrc)];
    if (el.localName === 'video') o.res = [el.readyState, el.videoWidth, el.poster ? 'poster' : ''];
    if (el.localName === 'iframe') o.res = [true, 0, (el.src || 'srcdoc').slice(0, 80)];
    index.set(el, els.push(o) - 1);
  };
  const walk = (el, path) => {
    add(el, path);
    for (let i = 0; i < el.children.length; i++) walk(el.children[i], `${path}/${i}`);
  };
  walk(document.documentElement, '0');
  const at = [];
  if (hits) {
    // Крайние плитки неполные: точка — в пределах окна, чтобы строк и столбцов было столько же, сколько плиток.
    for (let y = 0; y < H; y += T) for (let x = 0; x < W; x += T) {
      let e = document.elementFromPoint(Math.min(x + T / 2, W - 1), Math.min(y + T / 2, H - 1));
      while (e && !index.has(e)) e = e.parentElement;
      at.push(e ? index.get(e) : -1);
    }
  }
  const d = document.documentElement;
  const scheme = [matchMedia('(prefers-color-scheme: dark)').matches, getComputedStyle(d).colorScheme];
  return { els, at, scheme, scroll: [n(scrollX), n(scrollY)], bar: [W - d.clientWidth, H - d.clientHeight], page: [d.scrollWidth, d.scrollHeight] };
})
