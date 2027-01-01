// Сценарий сети: по одному случаю за раз, чтобы состав запросов не зависел от гонок.
const steps = {};
function limit(p, ms) {
  return Promise.race([p, new Promise((_, no) => setTimeout(no, ms, 'timeout'))]);
}
async function step(name, f) {
  try {
    steps[name] = await limit(f(), 10000);
  } catch (e) {
    steps[name] = 'err: ' + e;
  }
}
const text = (r) => r.text().then((t) => r.status + ':' + t.length);
const bytes = (r) => r.arrayBuffer().then((b) => r.status + ':' + b.byteLength);
const loaded = new Promise((ok) => addEventListener('load', ok));

function socket() {
  return new Promise((ok, no) => {
    const w = new WebSocket('ws://' + location.host + '/ws');
    let n = 0;
    w.binaryType = 'arraybuffer';
    const send = (i) => {
      if (i % 2 === 0) w.send(i === 8 ? 'д'.repeat(35000) : 'page-text-' + i + ' ✓');
      else w.send(new Uint8Array(i === 9 ? 300 : 16).map((_, k) => 255 - ((k * 7 + i) & 255)));
    };
    w.onopen = () => send(0);
    w.onmessage = () => {
      n += 1;
      if (n < 10) send(n);
      else w.close(1000);
    };
    w.onclose = (e) => ok(n + ':' + e.code);
    w.onerror = () => no('ws');
  });
}

function events() {
  return new Promise((ok, no) => {
    const s = new EventSource('/sse');
    let n = 0;
    const got = () => {
      n += 1;
      if (n === 4) {
        s.close();
        ok(n);
      }
    };
    s.onmessage = got;
    s.addEventListener('tick', got);
    s.onerror = () => no('sse');
  });
}

window.__done = (async () => {
  await loaded;
  await step('xhr', () => new Promise((ok) => {
    const x = new XMLHttpRequest();
    x.open('GET', '/xhr?q=1&w=%D0%B4');
    x.setRequestHeader('X-Xhr', 'yes');
    x.onloadend = () => ok(x.status + ':' + x.responseText.length);
    x.send();
  }));
  await step('echo', () => fetch('/echo', { method: 'POST', headers: { 'Content-Type': 'application/json', 'X-Test': 'a, b' }, body: JSON.stringify({ q: 'тело', n: 42 }) }).then(text));
  await step('missing', () => fetch('/missing').then(text));
  await step('unread', () => fetch('/unread').then((r) => r.status));
  await step('bin', () => fetch('/bin', { method: 'POST', body: new Uint8Array(1024).map((_, k) => k & 255) }).then(bytes));
  await step('gzip', () => fetch('/gzip').then(text));
  await step('br', () => fetch('/br').then(text));
  await step('zstd', () => fetch('/zstd').then(text));
  await step('r302', () => fetch('/r302', { method: 'POST', body: 'body-302' }).then(text));
  await step('r307', () => fetch('/r307', { method: 'POST', body: 'body-307' }).then(text));
  await step('worker', () => new Promise((ok, no) => {
    const w = new Worker('/w.js');
    w.onmessage = (m) => ok(m.data);
    w.onerror = () => no('worker');
  }));
  await step('ws', socket);
  await step('sse', events);
  await step('abort', () => {
    const c = new AbortController();
    setTimeout(() => c.abort(), 300);
    return fetch('/hang', { signal: c.signal }).then(() => 'answered', (e) => e.name);
  });
  // без ухода со страницы это обычные запросы
  await step('beacon', async () => navigator.sendBeacon('/beacon-now', 'now-beacon'));
  await step('keepalive', () => fetch('/keepalive-now', { method: 'POST', body: 'now-keepalive', keepalive: true }).then((r) => r.status));
  await step('big', () => fetch('/big').then(bytes));
  // тело непрочитанного ответа дочитывает сам браузер
  await new Promise((ok) => setTimeout(ok, 500));
  if (location.search === '?auto') leave();
  return JSON.stringify(steps);
})();

function leave() {
  addEventListener('pagehide', () => {
    navigator.sendBeacon('/beacon', 'bye-beacon');
    fetch('/keepalive', { method: 'POST', body: 'bye-keepalive', keepalive: true }).catch(() => {});
  });
  location.href = '/bye';
}
