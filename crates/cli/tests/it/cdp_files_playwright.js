// Съёмка для cdp_files_playwright.json: setInputFiles Playwright содержимым против Chrome for Testing — отправленные команды CDP и вид поля.
// node cdp_files_playwright.js <каталог пакета playwright-core> <chrome> <рабочий каталог> > съёмка.json
// Рабочий каталог создаётся и стирается; библиотеки Chrome берутся из LD_LIBRARY_PATH.
const fs = require('fs'), path = require('path'), cp = require('child_process'), http = require('http');
const [PW, CHROME, W] = process.argv.slice(2).map(p => path.resolve(p));
if (!W || fs.existsSync(W)) { console.error('нужны три пути, рабочего каталога быть не должно'); process.exit(2); }
const ws = require(PW + '/lib/utilsBundle.js').ws, sent = [], send = ws.prototype.send; let on = false;
ws.prototype.send = function (m, ...a) { if (on) sent.push(JSON.parse(m)); return send.call(this, m, ...a); };
const { chromium } = require(PW);
const HTML = '<!doctype html><input type=file id=f><input type=file id=m multiple>';
const srv = http.createServer((q, r) => { r.setHeader('Content-Type', 'text/html'); r.end(q.url === '/' ? HTML : ''); });
const file = (name, mimeType, text) => ({ name, mimeType, buffer: Buffer.from(text) });
const cases = {
  one: ['#f', file('note.txt', 'text/plain', 'hello')],
  replace: ['#f', [file('other.bin', 'Application/X-Test', '\u0000\u00ff\u044f')]],
  many: ['#m', [file('a.txt', 'text/plain', 'a'), file('\u0444\u0430\u0439\u043b b.json', 'application/json', '{"k":1}'), file('a.txt', '', '')]],
  clear: ['#m', []],
};
(async () => {
  fs.mkdirSync(W + '/home', { recursive: true });
  await new Promise(r => srv.listen(0, '127.0.0.1', r));
  const env = { ...process.env, HOME: W + '/home', XDG_CONFIG_HOME: W + '/home', XDG_CACHE_HOME: W + '/home', TMPDIR: W };
  const c = cp.spawn(CHROME, ['--headless=new', '--no-sandbox', '--remote-debugging-port=0', `--user-data-dir=${W}/profile`, '--no-first-run', '--disable-background-networking', '--disable-component-update', '--disable-sync', '--host-resolver-rules=MAP * ~NOTFOUND , EXCLUDE 127.0.0.1', 'about:blank'], { env, stdio: 'ignore' });
  let code = 1;
  try {
    const pf = W + '/profile/DevToolsActivePort';
    for (let i = 0; i < 300 && !(fs.existsSync(pf) && fs.readFileSync(pf, 'utf8').includes('\n')); i++) await new Promise(r => setTimeout(r, 100));
    const b = await chromium.connectOverCDP('http://127.0.0.1:' + fs.readFileSync(pf, 'utf8').split('\n')[0]);
    const x = await b.newContext(), p = await x.newPage(), out = { version: b.version(), cases: {} };
    await p.goto(`http://127.0.0.1:${srv.address().port}/`);
    await p.evaluate(() => { globalThis.log = []; for (const t of ['input', 'change', 'cancel']) document.addEventListener(t, e => log.push([e.type, e.target.id, e.target.files.length, e.constructor.name, e.isTrusted, e.bubbles, e.composed, e.cancelable].join()), true); });
    for (const [n, [sel, files]] of Object.entries(cases)) {
      sent.length = 0; on = true; let err = null;
      try { await p.setInputFiles(sel, files, { timeout: 10000 }); } catch (e) { err = String(e.message); }
      on = false;
      const got = await p.evaluate(async id => { const i = document.getElementById(id), l = log; log = []; return { log: l, value: i.value, fresh: [...i.files].every(f => Math.abs(Date.now() - f.lastModified) < 60000),
        files: await Promise.all([...i.files].map(async f => [f.constructor.name, f.name, f.size, f.type, f.webkitRelativePath, [...new Uint8Array(await f.arrayBuffer())].join(' ')])) }; }, sel.slice(1));
      out.cases[n] = { err, got, sent: sent.slice() };
    }
    fs.writeSync(1, JSON.stringify(out, null, 1)); code = 0;
  } catch (e) { console.error(e.stack); } finally {
    const closed = new Promise(r => c.once('exit', r)); c.kill(); await closed; srv.close();
    fs.rmSync(W, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
  }
  process.exit(code);
})();
