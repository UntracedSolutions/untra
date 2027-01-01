// Сборщик формы JS-окружения. Один и тот же текст исполняется в Chrome (режим 'async') и в untra
// (режим 'sync'): только стандартный JS. Обход — по дескрипторам, без вызовов на пути; формат —
// harness/SPEC.md, раздел «Форма». Вызывается как (<этот текст>)('sync' | 'async').
(function (mode) {
  'use strict';
  const G = globalThis;
  const ownKeys = Reflect.ownKeys, rApply = Reflect.apply, rConstruct = Reflect.construct;
  const gopd = Object.getOwnPropertyDescriptor, gpo = Object.getPrototypeOf;
  const isExt = Object.isExtensible, is = Object.is;
  const ots = Object.prototype.toString, fts = Function.prototype.toString;
  const fnProto = Function.prototype, thenFn = Promise.prototype.then, P = Promise;
  const stringify = JSON.stringify, Str = String, M = Map, imul = Math.imul;
  // Усечение длинных строк: начало, длина и FNV-1a всей строки — отличие в хвосте не теряется.
  const cut = (s, n) => {
    if (s.length <= n) return s;
    let h = 0x811c9dc5;
    for (let i = 0; i < s.length; i++) h = imul(h ^ s.charCodeAt(i), 0x01000193) >>> 0;
    return s.slice(0, n) + '…' + s.length + '#' + h.toString(16);
  };

  // Вызовы, которые `this = {}` не останавливает и которые показывают интерфейс пользователю
  // или запускают загрузку: в эталоне помечаются `skipped`.
  const SKIP = {
    'Notification.requestPermission': 'запрос разрешения у пользователя',
    'IdleDetector.requestPermission': 'запрос разрешения у пользователя',
    'LanguageModel.create': 'загрузка модели',
    'Summarizer.create': 'загрузка модели',
    'Translator.create': 'загрузка модели',
    'LanguageDetector.create': 'загрузка модели',
    'Writer.create': 'загрузка модели',
    'Rewriter.create': 'загрузка модели',
    'Proofreader.create': 'загрузка модели',
  };

  // Встроенные объекты, не достижимые по дескрипторам. `%web:…%` — не ECMAScript.
  const ROOTS = [
    ['%TypedArray%', () => gpo(Int8Array)],
    ['%ThrowTypeError%', () => gopd(fnProto, 'caller').get],
    ['%ArrayIteratorPrototype%', () => gpo([][Symbol.iterator]())],
    ['%MapIteratorPrototype%', () => gpo(new Map()[Symbol.iterator]())],
    ['%SetIteratorPrototype%', () => gpo(new Set()[Symbol.iterator]())],
    ['%StringIteratorPrototype%', () => gpo(''[Symbol.iterator]())],
    ['%RegExpStringIteratorPrototype%', () => gpo(/a/[Symbol.matchAll](''))],
    ['%IteratorHelperPrototype%', () => gpo(Iterator.from({ next() {} }).map((x) => x))],
    ['%WrapForValidIteratorPrototype%', () => gpo(Iterator.from({ next() {} }))],
    ['%GeneratorFunction%', () => gpo(function* () {}).constructor],
    ['%AsyncGeneratorFunction%', () => gpo(async function* () {}).constructor],
    ['%AsyncFunction%', () => gpo(async function () {}).constructor],
    ['%AsyncIteratorPrototype%', () => gpo(gpo((async function* () {}).prototype))],
    ['%SegmentsPrototype%', () => gpo(new Intl.Segmenter().segment(''))],
    ['%SegmentIteratorPrototype%', () => gpo(new Intl.Segmenter().segment('')[Symbol.iterator]())],
    ['%StrictArguments%', () => (function () { return arguments; })()],
    ['%web:HeadersIteratorPrototype%', () => gpo(new Headers().entries())],
    ['%web:URLSearchParamsIteratorPrototype%', () => gpo(new URLSearchParams().entries())],
    ['%web:FormDataIteratorPrototype%', () => gpo(new FormData().entries())],
    ['%web:ReadableStreamAsyncIteratorPrototype%', () => gpo(new ReadableStream().values())],
    ['%web:HighlightIteratorPrototype%', () => gpo(new Highlight().entries())],
  ];

  const wellKnown = new M();
  for (const k of ownKeys(Symbol)) {
    if (typeof k !== 'string') continue;
    const d = gopd(Symbol, k);
    if (d && typeof d.value === 'symbol') wellKnown.set(d.value, '@@' + k);
  }
  const symName = (s) => wellKnown.get(s) || '@@' + Str(s);
  const isObj = (v) => {
    if (v === null || v === undefined) return false;
    const t = typeof v;
    return t === 'object' || t === 'function' || t === 'undefined';
  };
  const prim = (v) => {
    if (v === undefined) return 'u';
    if (v === null) return 'n';
    const t = typeof v;
    if (t === 'boolean') return v ? 'b:1' : 'b:0';
    if (t === 'number') return 'd:' + (is(v, -0) ? '-0' : Str(v));
    if (t === 'string') return 's:' + cut(v, 120);
    if (t === 'bigint') return 'i:' + Str(v);
    return 'y:' + symName(v);
  };
  const tag = (o) => {
    try { return ots.call(o).slice(8, -1); } catch (e) { return '?'; }
  };
  const errDesc = (e) => {
    try {
      if (!isObj(e)) return 'thrown ' + prim(e);
      const t = tag(e);
      const s = (t === 'Error' ? '' : t + '/') + Str(e.name) + ': ' + Str(e.message);
      return cut(s, 300);
    } catch (e2) {
      return '?';
    }
  };

  const names = new M(); // объект → путь
  const recs = [];       // [путь, запись с объектами вместо ссылок]
  let level = [];
  const addRoot = (name, v) => {
    if (isObj(v) && !names.has(v)) {
      names.set(v, name);
      level.push([v, name]);
    }
  };
  addRoot('globalThis', G);
  // скрытые объекты встают на один уровень с глобалами: `Iterator.prototype` выигрывает у
  // `%ArrayIteratorPrototype%<proto>`
  let roots = [];
  for (const [name, f] of ROOTS) {
    let v;
    try { v = f(); } catch (e) { continue; }
    if (isObj(v)) roots.push([v, name]);
  }

  // Ребро к потомку: ранг 0 — свойство-данные, 2 — функция аксессора, 3 — прототип. Имя объекта —
  // кратчайший путь, при равной длине — меньший ранг, затем меньшая строка: не зависит от порядка
  // ключей. Значения геттеров глобального объекта (экземпляры) обходятся последними: всё, что
  // достижимо через интерфейсы, именуется через них (`Object.prototype.valueOf`, а не
  // `location<value>.valueOf`).
  const deferred = new M();
  const defer = (o, path) => {
    const c = deferred.get(o);
    if (c === undefined || path < c) deferred.set(o, path);
  };
  const describe = (o, p, edge) => {
    const isG = p === 'globalThis';
    const base = isG ? '' : p + '.';
    const r = { f: typeof o === 'function', c: tag(o), x: true, p: null, n: false, s: null, k: [] };
    try { r.x = isExt(o); } catch (e) { r.x = '?'; }
    if (r.f) {
      try { r.s = fts.call(o); } catch (e) { r.s = '!' + errDesc(e); }
      try { rConstruct(Object, [], o); r.n = true; } catch (e) { r.n = false; }
    }
    let proto = null;
    try { proto = gpo(o); } catch (e) { proto = null; }
    r.p = proto;
    // прототип глобального объекта именуется через свой интерфейс, если он достижим иначе
    if (isObj(proto) && !isG) edge(proto, 3, p + '<proto>');
    let keys = [];
    try { keys = ownKeys(o); } catch (e) { keys = []; }
    for (const key of keys) {
      const kn = typeof key === 'symbol' ? symName(key) : key;
      let d;
      try { d = gopd(o, key); } catch (e) { r.k.push([kn, '!', errDesc(e)]); continue; }
      if (!d) { r.k.push([kn, '!', 'нет дескриптора']); continue; }
      const ec = (d.enumerable ? 'e' : '') + (d.configurable ? 'c' : '');
      if ('value' in d) {
        const fl = (d.writable ? 'w' : '') + ec;
        if (isObj(d.value)) { edge(d.value, 0, base + kn); r.k.push([kn, fl, d.value]); }
        else r.k.push([kn, fl, prim(d.value)]);
        continue;
      }
      const ent = [kn, ec, 'a', null, null];
      if (isObj(d.get)) { edge(d.get, 2, base + kn + '<get>'); ent[3] = d.get; }
      if (isObj(d.set)) { edge(d.set, 2, base + kn + '<set>'); ent[4] = d.set; }
      if (isG && isObj(d.get)) {
        let v, ok = true;
        try { v = rApply(d.get, G, []); } catch (e) { ok = false; ent.push('!' + errDesc(e)); }
        if (ok) {
          if (isObj(v)) { defer(v, kn + '<value>'); ent.push(v); }
          else ent.push('T:' + (v === null ? 'null' : typeof v));
        }
      }
      r.k.push(ent);
    }
    return r;
  };

  const walk = () => {
    while (level.length) {
      const cand = new M();
      const edge = (child, rank, path) => {
        if (names.has(child)) return;
        const c = cand.get(child);
        if (!c || rank < c[0] || (rank === c[0] && path < c[1])) cand.set(child, [rank, path]);
      };
      for (const [o, p] of level) recs.push([p, o, describe(o, p, edge)]);
      for (const [v, name] of roots) edge(v, 0, name);
      roots = [];
      level = [];
      for (const [o, c] of cand) { names.set(o, c[1]); level.push([o, c[1]]); }
      level.sort((a, b) => (a[1] < b[1] ? -1 : a[1] > b[1] ? 1 : 0));
    }
  };
  walk();
  for (const [o, p] of deferred) if (!names.has(o)) { names.set(o, p); level.push([o, p]); }
  level.sort((a, b) => (a[1] < b[1] ? -1 : a[1] > b[1] ? 1 : 0));
  walk();
  const gp = gpo(G);
  if (isObj(gp) && !names.has(gp)) { addRoot('globalThis<proto>', gp); walk(); }

  const ref = (o) => 'r:' + names.get(o);
  const val = (v) => (typeof v === 'string' ? v : ref(v));
  const objects = {};
  for (const [p, o, r] of recs) {
    const k = r.k.map((e) => {
      if (e[2] !== 'a' || e.length < 4) return [e[0], e[1], val(e[2])];
      const a = [e[0], e[1], 'a', e[3] ? ref(e[3]) : null, e[4] ? ref(e[4]) : null];
      if (e.length > 5) a.push(val(e[5]));
      return a;
    });
    let nm = '';
    for (const e of k) if (e[0] === 'name' && typeof e[2] === 'string' && e[2].slice(0, 2) === 's:') nm = e[2].slice(2);
    const native = r.f && r.s === 'function ' + nm + '() { [native code] }';
    if (native && !r.n && r.x === true && r.c === 'Function' && r.p === fnProto && k.length === 2 &&
        k[0][0] === 'length' && k[0][1] === 'c' && k[0][2].slice(0, 2) === 'd:' &&
        k[1][0] === 'name' && k[1][1] === 'c' && k[1][2].slice(0, 2) === 's:') {
      objects[p] = 'f' + k[0][2].slice(2) + ' ' + nm; // обычная встроенная функция
      continue;
    }
    const rec = { t: r.f ? 'f' : 'o', c: r.c, p: isObj(r.p) ? names.get(r.p) : null, k };
    if (r.x !== true) rec.x = r.x;
    if (r.n) rec.n = 1;
    if (r.f && !native) rec.s = cut(r.s, 200);
    objects[p] = rec;
  }

  // Неверный вызов: this = {} без аргументов (сеттер — с undefined); конструктор — ещё и new без аргументов.
  const calls = {};
  const pending = [];
  const valDesc = (v, path) => {
    if (!isObj(v)) return v === null ? 'null' : typeof v;
    const t = tag(v);
    if (t === 'Promise' && path !== null) {
      try { rApply(thenFn, v, [undefined, () => {}]); pending.push([path, v]); } catch (e) { /* не промис */ }
    }
    return typeof v + ':' + t;
  };
  const outcome = (path, thunk) => {
    let s;
    try { s = '=' + valDesc(thunk(), path); } catch (e) { s = '!' + errDesc(e); }
    calls[path] = s === '!TypeError: Illegal invocation' ? '~' : s;
  };
  const fns = recs.filter((e) => e[2].f).map((e) => [e[0], e[1], e[2].n]);
  fns.sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0));
  for (const [p, f, ctor] of fns) {
    if (SKIP[p]) { calls[p] = 'skipped'; if (ctor) calls[p + '<new>'] = 'skipped'; continue; }
    const args = p.slice(-5) === '<set>' ? [undefined] : [];
    outcome(p, () => rApply(f, {}, args));
    if (ctor) outcome(p + '<new>', () => rConstruct(f, []));
  }

  const out = { format: 1, fnProto: names.get(fnProto) || null, objects, calls };
  if (mode !== 'async') return stringify(out);
  // Причины отклонения промисов, решённых без выхода из очереди микрозадач; остальные — pending.
  const ticks = (n) => {
    let q = P.resolve();
    for (let i = 0; i < n; i++) q = q.then(() => {});
    return q.then(() => 'pending');
  };
  const settle = (p) => new P((res) => {
    rApply(thenFn, p, [(v) => res('=' + valDesc(v, null)), (e) => res('!' + errDesc(e))]);
  });
  return (async () => {
    out.async = {};
    for (const [path, p] of pending) out.async[path] = await P.race([settle(p), ticks(20)]);
    return stringify(out);
  })();
})
