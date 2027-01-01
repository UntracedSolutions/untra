// Смоук ввода через Playwright: открыть -> прокрутить -> навести -> кликнуть -> ввести текст.
// Печатает JSON журнала страницы-регистратора. Эталон: UNTRA_CHROME_BIN (CfT, headless); наш сервер: UNTRA_CDP_URL.
const { chromium } = require(process.env.PLAYWRIGHT_CORE);
(async () => {
  let b, ctx;
  if (process.env.UNTRA_CDP_URL) {
    b = await chromium.connectOverCDP(process.env.UNTRA_CDP_URL);
    ctx = b.contexts()[0] || await b.newContext();
  } else {
    b = await chromium.launch({ executablePath: process.env.UNTRA_CHROME_BIN, headless: true });
    ctx = await b.newContext({ viewport: { width: 800, height: 600 } });
  }
  const p = ctx.pages()[0] || await ctx.newPage();
  p.setDefaultTimeout(15000);
  await p.goto(process.env.UNTRA_SMOKE_URL);
  await p.mouse.move(40, 40);
  await p.mouse.wheel(0, 900);
  await p.waitForTimeout(300);
  // Свойства траектории, удержания и формы событий — сырыми page.mouse.* по boundingBox: actionability-проверка
  // locator.hover/click видит первый mousemove траектории вне цели (ADR 016, «Ограничение»).
  const center = async sel => {
    const r = await p.locator(sel).boundingBox();
    return [r.x + r.width / 2, r.y + r.height / 2];
  };
  // Один и тот же сценарий для Chrome и Untra: перемещения между целями — шагами (равный вход).
  const STEPS = 40;
  let [x, y] = await center('#go');
  await p.mouse.move(x, y, { steps: STEPS });
  await p.mouse.down();
  await p.mouse.up();
  [x, y] = await center('#name');
  await p.mouse.move(x, y, { steps: STEPS });
  await p.mouse.down();
  await p.mouse.up();
  await p.keyboard.type('hello');
  const dump = JSON.parse(await p.evaluate(() => window.__dump()));
  // Отдельный шаг: locator.click() без force; журнал выше уже снят и от него не зависит.
  await p.evaluate(() => {
    window.__clicks = 0;
    window.__downs = 0;
    const g = document.getElementById('go');
    g.addEventListener('click', () => { window.__clicks++; });
    g.addEventListener('pointerdown', () => { window.__downs++; });
  });
  const t0 = Date.now();
  let err = null;
  try { await p.locator('#go').click({ timeout: 10000 }); } catch (e) { err = String(e.message).split('\n')[0]; }
  const ms = Date.now() - t0;
  await p.waitForTimeout(200);
  dump.locatorClick = await p.evaluate(() => ({ clicks: window.__clicks, downs: window.__downs }));
  Object.assign(dump.locatorClick, { ms, error: err });
  console.log(JSON.stringify(dump));
  await b.close();
})().catch(e => { console.error('FATAL', e.message); process.exit(1); });
