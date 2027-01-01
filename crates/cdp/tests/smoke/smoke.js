// Смоук Playwright: connectOverCDP + goto + evaluate + close. Без сети: playwright-core берётся по пути
// из PLAYWRIGHT_CORE (каталог пакета), сервер — по UNTRA_CDP_URL (например http://127.0.0.1:9222), страница —
// по UNTRA_SMOKE_URL (локальный сервер). Запуск: см. README.md.
const core = process.env.PLAYWRIGHT_CORE;
const endpoint = process.env.UNTRA_CDP_URL;
const target = process.env.UNTRA_SMOKE_URL;
if (!core || !endpoint || !target) {
  console.error('нужны PLAYWRIGHT_CORE, UNTRA_CDP_URL, UNTRA_SMOKE_URL');
  process.exit(2);
}
const { chromium } = require(core);

(async () => {
  const browser = await chromium.connectOverCDP(endpoint);
  const ctx = browser.contexts()[0] || (await browser.newContext());
  const page = ctx.pages()[0] || (await ctx.newPage());
  await page.goto(target, { waitUntil: 'load' });
  const sum = await page.evaluate(() => 1 + 1);
  if (sum !== 2) throw new Error(`evaluate: ${sum}`);
  console.log('title:', JSON.stringify(await page.title()));
  console.log('ua:', await page.evaluate(() => navigator.userAgent));
  await browser.close();
  console.log('ok');
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
