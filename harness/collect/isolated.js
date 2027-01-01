// Исполняется на странице с COOP/COEP (/isolated): шаг performance.now в изолированном от других источников контексте.
(() => {
  let min = Infinity;
  for (let i = 0; i < 1000; i++) {
    const t0 = performance.now();
    let t = t0;
    while (t === t0) t = performance.now();
    if (t - t0 < min) min = t - t0;
  }
  return { crossOriginIsolated: self.crossOriginIsolated, performanceNowMinStepMs: Number(min.toFixed(6)), samples: 1000 };
})()
