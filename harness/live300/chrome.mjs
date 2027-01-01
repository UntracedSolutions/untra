// Тот же проход настоящим Chrome (CfT 157 linux): node chrome.mjs <urls.txt[,urls-hsts.txt]> <выход.ndjson> <каталог профиля> [вкладок=2]
// Один браузер на запуск (до 40 минут), на сайт — свой BrowserContext и одна вкладка 929x861 (как в профиле untra). Ничего не
// маскируется: UA — честный HeadlessChrome. Срок загрузки 30 с, затем до 10 с ожидания тишины сети. Повторный запуск продолжает, но только той же сборкой Chrome.
import { execFileSync, spawn } from 'node:child_process';
import fs from 'node:fs';
const [, , urlsFiles, outFile, userDir, tabsArg] = process.argv;
// проба и списки — те же, что у pass.py
const PROBE = /^PROBE = r'''([\s\S]*?)'''/m.exec(fs.readFileSync(new URL('pass.py', import.meta.url), 'utf8'))[1];
const TABS = Number(tabsArg || 2), LOAD_MS = 30000, IDLE_MS = 10000, MIN_AVAIL_KB = 8 << 20;
const STOP = Date.now() + 40 * 60e3; // лёгкий слот даёт 45 минут; остаток — следующим запуском
// сравнивать можно только с той сборкой, под которую снят профиль: иная — отказ до запуска
const WANT = /^\[chrome\]\r?\nversion = "([^"]+)"/m.exec(fs.readFileSync(new URL('../../versions.toml', import.meta.url), 'utf8'))[1];
const VERSION = /\d+(\.\d+){3}/.exec(execFileSync(process.env.CHROME, ['--version'], { encoding: 'utf8', timeout: 30000 }))?.[0];
if (VERSION !== WANT) {
  console.error(`chrome.mjs: версия CHROME — ${VERSION || 'не распознана'}, нужна ${WANT} (versions.toml, [chrome]); проход не начат`);
  process.exit(2);
}
const past = fs.existsSync(outFile) ? fs.readFileSync(outFile, 'utf8').split('\n').filter(Boolean).map(l => JSON.parse(l)) : [];
const alien = past.find(r => r.chrome_version !== VERSION);
if (alien) {
  console.error(`chrome.mjs: в ${outFile} есть строки версии ${alien.chrome_version || 'без записи о версии'}, сейчас ${VERSION}; продолжать нельзя, нужен новый файл`);
  process.exit(2);
}
const sleep = ms => new Promise(r => setTimeout(r, ms));
const load = () => Number(fs.readFileSync('/proc/loadavg', 'utf8').split(' ')[0]);
const avail = () => Number(/MemAvailable:\s+(\d+)/.exec(fs.readFileSync('/proc/meminfo', 'utf8'))[1]);

const proc = spawn(process.env.CHROME, ['--headless=new', '--remote-debugging-port=0', '--user-data-dir=' + userDir,
  '--window-size=945,1012', '--lang=ru', '--accept-lang=ru-RU,ru,en-US,en', '--no-first-run', '--mute-audio', 'about:blank'],
  { stdio: ['ignore', 'ignore', 'pipe'] });
console.log('chrome pid', proc.pid);
let gone = false;
proc.on('exit', c => { gone = true; console.log('chrome вышел', c); });
const wsUrl = await new Promise((res, rej) => {
  let b = '';
  proc.stderr.on('data', d => { b = (b + d).slice(-20000); const m = /DevTools listening on (\S+)/.exec(b); if (m) res(m[1]); });
  proc.on('exit', () => rej(new Error(b.slice(0, 1500))));
});
const ws = new WebSocket(wsUrl);
await new Promise(r => { ws.onopen = r; });
let seq = 0;
const pend = new Map(), sess = new Map();
ws.onmessage = e => {
  const m = JSON.parse(e.data);
  if (m.id) { const p = pend.get(m.id); pend.delete(m.id); if (p) p(m); } else if (m.sessionId && sess.has(m.sessionId)) sess.get(m.sessionId)(m);
};
const send = (method, params = {}, sessionId, ms = 20000) => new Promise(res => {
  const id = ++seq, t = setTimeout(() => { pend.delete(id); res({ error: { message: 'срок ответа CDP: ' + method } }); }, ms);
  pend.set(id, m => { clearTimeout(t); res(m); });
  ws.send(JSON.stringify({ id, method, params, sessionId }));
});

// PSS всех процессов браузера, МБ: при двух вкладках это общая величина, а не память одной страницы.
function treePss() {
  const kids = new Map();
  for (const p of fs.readdirSync('/proc')) if (/^\d+$/.test(p)) try {
    const pp = fs.readFileSync(`/proc/${p}/stat`, 'utf8').replace(/^.*\) /s, '').split(' ')[1];
    kids.set(pp, [...(kids.get(pp) || []), p]);
  } catch {}
  let kb = 0;
  (function walk(p) {
    try { kb += Number(/^Pss:\s+(\d+)/m.exec(fs.readFileSync(`/proc/${p}/smaps_rollup`, 'utf8'))[1]); } catch {}
    for (const c of kids.get(p) || []) walk(c);
  })(String(proc.pid));
  return Math.round(kb / 1024);
}

let open = 0;
async function visit(url) {
  const r = { url, chrome_version: VERSION, load: load(), errors: [], net_error: '', timed_out: false };
  const t0 = Date.now();
  const ctx = (await send('Target.createBrowserContext')).result?.browserContextId;
  const targetId = (await send('Target.createTarget', { url: 'about:blank', browserContextId: ctx })).result?.targetId;
  const sid = (await send('Target.attachToTarget', { targetId, flatten: true })).result?.sessionId;
  open++;
  const inflight = new Set();
  let quiet = Date.now(), loaded = false;
  sess.set(sid, m => {
    const p = m.params;
    if (m.method === 'Page.loadEventFired') loaded = true;
    else if (m.method === 'Page.frameStartedNavigating') { if (p.frameId === targetId && p.navigationType !== 'sameDocument') loaded = false; }
    else if (m.method === 'Page.javascriptDialogOpening') send('Page.handleJavaScriptDialog', { accept: false }, sid);
    else if (m.method === 'Inspector.targetCrashed') r.crashed = true;
    else if (m.method === 'Network.requestWillBeSent') { inflight.add(p.requestId); quiet = Date.now(); }
    else if (m.method === 'Network.loadingFinished' || m.method === 'Network.loadingFailed') { inflight.delete(p.requestId); quiet = Date.now(); }
    else if (m.method === 'Runtime.exceptionThrown' && r.errors.length < 40) {
      const d = p.exceptionDetails;
      r.errors.push(((d.exception?.description || d.exception?.value || d.text) + '').slice(0, 300));
    }
  });
  for (const d of ['Page', 'Runtime', 'Network', 'Inspector', 'Performance']) await send(d + '.enable', {}, sid);
  await send('Emulation.setDeviceMetricsOverride', { width: 929, height: 861, deviceScaleFactor: 1, mobile: false, screenWidth: 1920, screenHeight: 1080 }, sid);
  const nav = await send('Page.navigate', { url: `https://${url}/` }, sid, LOAD_MS);
  r.net_error = nav.result?.errorText || nav.error?.message || '';
  if (!r.net_error) {
    const end = Date.now() + LOAD_MS;
    while (!loaded && !r.crashed && Date.now() < end) await sleep(100);
    r.timed_out = !loaded;
    r.load_secs = (Date.now() - t0) / 1000;
    const idleEnd = Date.now() + IDLE_MS;
    while (Date.now() < idleEnd && !r.crashed && !(inflight.size === 0 && Date.now() - quiet > 2000)) await sleep(100);
    for (let i = 0; i < 2 && !r.probe; i++) {
      const e = await send('Runtime.evaluate', { expression: PROBE, returnByValue: true }, sid, 10000);
      try { r.probe = JSON.parse(e.result.result.value); } catch { r.probe_error = JSON.stringify(e).slice(0, 200); await sleep(1500); }
    }
    const pm = Object.fromEntries(((await send('Performance.getMetrics', {}, sid, 5000)).result?.metrics || []).map(x => [x.name, x.value]));
    r.main_task_secs = pm.TaskDuration; r.js_heap_mb = Math.round((pm.JSHeapUsedSize || 0) / 1048576);
    r.browser_pss_mb = treePss(); r.tabs = open;
  }
  r.secs = (Date.now() - t0) / 1000; r.load_end = load();
  sess.delete(sid); open--;
  await send('Target.closeTarget', { targetId });
  await send('Target.disposeBrowserContext', { browserContextId: ctx });
  return r;
}

const done = new Set(past.map(r => r.url));
const todo = urlsFiles.split(',').flatMap(f => fs.readFileSync(f, 'utf8').split('\n')).map(l => l.trim()).filter(l => l && !l.startsWith('#') && !done.has(l));
await Promise.all(Array.from({ length: TABS }, async () => {
  while (todo.length && !gone && Date.now() < STOP) {
    if (avail() < MIN_AVAIL_KB) { console.log('стоп: свободной памяти меньше 8 ГБ'); return; }
    const u = todo.shift(), r = await visit(u);
    if (gone) return;
    fs.appendFileSync(outFile, JSON.stringify(r) + '\n');
    console.log(u, r.secs.toFixed(1), r.probe ? `st=${r.probe.st} tl=${r.probe.tl} n=${r.probe.n}` : r.net_error || r.probe_error, 'err=' + r.errors.length, r.timed_out ? 'timeout' : '');
  }
}));
await Promise.race([send('Browser.close'), sleep(5000)]);
process.exit(todo.length ? 3 : 0);
