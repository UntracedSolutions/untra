// Что видит страница: одинаковое со сбором и без него. Времена не сравниваются, адрес сервера заменён.
(() => {
  const P = {};
  const order = [];
  const show = (f) => {
    try {
      return String(f()).split(location.origin).join('ORIGIN').split(location.host).join('HOST');
    } catch (e) {
      return 'throws ' + e;
    }
  };
  const names = (o) => show(() => Reflect.ownKeys(o).map(String).sort().join(' '));
  P['window'] = names(window);
  for (const n of ['Window', 'Document', 'Navigator', 'Performance', 'XMLHttpRequest', 'WebSocket', 'EventSource', 'Worker', 'Request', 'Response', 'Event', 'Function', 'Error', 'Promise']) {
    P['свойства ' + n] = names(window[n]) + ' | ' + names(window[n].prototype);
  }
  P['свойства экземпляров'] = [document, navigator, performance, console, location].map(names).join(' | ');
  const fn = [fetch, XMLHttpRequest, XMLHttpRequest.prototype.send, WebSocket, WebSocket.prototype.send, EventSource, Worker, navigator.sendBeacon, setTimeout, console.log, console.error, performance.getEntries, Promise, Function.prototype.toString];
  P['исходники функций'] = fn.map((f) => show(() => Function.prototype.toString.call(f) + names(f))).join(' | ');
  P['стек'] = show(() => new Error('s').stack) + ' ' + Error.stackTraceLimit + ' ' + typeof Error.prepareStackTrace;
  P['webdriver'] = show(() => navigator.webdriver + ' ' + document.hidden + ' ' + document.hasFocus() + ' ' + document.visibilityState);

  // Консоль, которую читают, выдаёт себя обращением к объектам страницы.
  const touched = [];
  const bait = {};
  Object.defineProperty(bait, 'id', { enumerable: true, get() { touched.push('id'); return 1; } });
  const err = new Error('bait');
  Object.defineProperty(err, 'stack', { get() { touched.push('stack'); return 'x'; } });
  Object.defineProperty(err, 'message', { get() { touched.push('message'); return 'x'; } });
  const handler = {};
  for (const t of ['get', 'has', 'ownKeys', 'getPrototypeOf', 'getOwnPropertyDescriptor']) {
    handler[t] = (...a) => { touched.push('proxy ' + t); return Reflect[t](...a); };
  }
  const f = () => 1;
  f.toString = () => { touched.push('toString'); return ''; };
  const d = new Date(0);
  d.toString = () => { touched.push('date'); return ''; };
  for (const x of [bait, err, new Proxy({ a: 1 }, handler), f, d]) {
    console.log(x);
    console.error(x);
  }
  Promise.reject(err);

  document.addEventListener('readystatechange', () => order.push('readyState ' + document.readyState));
  document.addEventListener('DOMContentLoaded', () => order.push('DOMContentLoaded'));
  addEventListener('unhandledrejection', (e) => { order.push('unhandledrejection ' + (e.reason === err)); e.preventDefault(); });
  addEventListener('error', () => order.push('window error'));
  const loaded = new Promise((ok) => addEventListener('load', () => { order.push('load'); ok(); }));

  const wait = (ms) => new Promise((ok) => setTimeout(ok, ms));
  const run = async () => {
    await loaded;
    await wait(50);
    Promise.resolve().then(() => order.push('micro 1'));
    queueMicrotask(() => order.push('micro 2'));
    order.push('sync');
    await wait(50);
    await new Promise((ok) => {
      const x = new XMLHttpRequest();
      for (const t of ['readystatechange', 'loadstart', 'progress', 'load', 'loadend']) x.addEventListener(t, () => order.push('xhr ' + t + ' ' + x.readyState));
      for (const t of ['loadstart', 'progress', 'load', 'loadend']) x.upload.addEventListener(t, () => order.push('upload ' + t));
      x.addEventListener('loadend', () => ok());
      x.open('POST', '/echo');
      x.send('{"probe":1}');
    });
    const r = await fetch('/gzip');
    const c = r.clone();
    order.push('fetch ' + [r.status, r.type, r.bodyUsed, [...r.headers].join(';')].join(' '));
    order.push('text ' + (await r.text()).length + ' ' + (await c.arrayBuffer()).byteLength + ' ' + r.bodyUsed);
    await fetch('/missing').then((x) => order.push('fetch ' + x.status));
    const a = new AbortController();
    setTimeout(() => a.abort(), 200);
    await fetch('/hang', { signal: a.signal }).catch((e) => order.push('abort ' + e.name));
    await new Promise((ok) => {
      const w = new WebSocket('ws://' + location.host + '/ws');
      w.onopen = () => { order.push('ws open'); w.send('probe'); };
      w.onmessage = (m) => { order.push('ws message ' + m.data); w.close(1000); };
      w.onclose = (e) => { order.push('ws close ' + e.code + ' ' + e.wasClean); ok(); };
    });
    await new Promise((ok) => {
      const w = new Worker('/w.js');
      w.onmessage = (m) => { order.push('worker ' + m.data); ok(); };
      w.onerror = () => { order.push('worker error'); ok(); };
    });
    await wait(300);
    P['порядок событий'] = show(() => order.join(', '));
    P['performance entries'] = show(() => performance.getEntries().map((e) => [e.entryType, e.name, e.initiatorType, e.nextHopProtocol, e.responseStatus, e.transferSize, e.encodedBodySize, e.decodedBodySize].join(' ')).sort().join(', '));
    P['обращения консоли'] = touched.join(', ') || 'нет';
    P['window после'] = names(window);
    await fetch('/report', { method: 'POST', body: JSON.stringify(P) });
  };
  window.__done = run();
})();
