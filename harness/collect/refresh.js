// Метки 121 кадра подряд: частоты экрана страница не сообщает (ADR 042), её считает сборщик
// (`refresh_rate` в collect.rs, ADR 083). Окно свёрнуто или перекрыто — кадров нет: через 10 с
// возвращается то, что успело прийти.
(async () => {
  const ts = [];
  await Promise.race([
    new Promise((done) => { const f = (t) => { ts.push(t); if (ts.length > 120) done(); else requestAnimationFrame(f); }; requestAnimationFrame(f); }),
    new Promise((done) => setTimeout(done, 10000)),
  ]);
  return ts;
})()
