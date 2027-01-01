// Отложенные сцены canvas 2D для приёмки правил класса GPU (решение №50 п.4). Исполняется и в
// Chrome, и в untra; Rust-обвязка (`fp_holdout.rs`) подставляет `__HOLDOUT_SEED` и `__HOLDOUT_COUNT`.
// Сцены строятся из зерна собственным ГПСЧ (mulberry32) и не связаны с fp.js. Зерно живёт только здесь,
// в харнесе: продукт случайности не получает. Результат — JSON {scenes: [{i, cls, w, h, px}]}, px — base64
// байтов getImageData целиком.
(() => {
  const SEED = typeof __HOLDOUT_SEED === 'number' ? __HOLDOUT_SEED : 1;
  const COUNT = typeof __HOLDOUT_COUNT === 'number' ? __HOLDOUT_COUNT : 60;
  const W = 72;
  const H = 72;
  const mulberry = (a) => () => {
    a = (a + 0x6d2b79f5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
  // Зерно сцены зависит от зерна набора и номера: набор из K сцен — префикс набора из K+1.
  const sceneRng = (i) => mulberry((SEED * 0x9e3779b1 + i * 0x85ebca6b + 0x1234567) | 0);
  const f = (r, lo, hi) => lo + (hi - lo) * r();
  const pick = (r, a) => a[Math.floor(r() * a.length) % a.length];
  const rgba = (r, alpha) => `rgba(${Math.floor(f(r, 0, 256))},${Math.floor(f(r, 0, 256))},${Math.floor(f(r, 0, 256))},${alpha === undefined ? f(r, 0.2, 1).toFixed(3) : alpha})`;
  const bg = (x, r) => {
    x.fillStyle = rgba(r, 1);
    x.fillRect(0, 0, W, H);
  };
  const stops = (g, r) => {
    const n = 2 + Math.floor(r() * 3);
    for (let k = 0; k < n; k++) g.addColorStop(k / (n - 1), rgba(r));
  };
  const BLENDS = ['source-over', 'multiply', 'screen', 'overlay', 'darken', 'lighten', 'color-dodge', 'color-burn',
    'hard-light', 'soft-light', 'difference', 'exclusion', 'hue', 'saturation', 'color', 'luminosity',
    'lighter', 'xor', 'source-atop', 'destination-over', 'copy'];
  const SHAPES = [
    ['rect-frac', (x, r) => {
      for (let k = 0; k < 5; k++) { x.fillStyle = rgba(r); x.fillRect(f(r, 0, 50), f(r, 0, 50), f(r, 3, 30), f(r, 3, 30)); }
    }],
    ['circle-fill', (x, r) => {
      for (let k = 0; k < 4; k++) { x.fillStyle = rgba(r); x.beginPath(); x.arc(f(r, 10, 62), f(r, 10, 62), f(r, 2, 26), 0, 7); x.fill(); }
    }],
    ['ellipse-fill', (x, r) => {
      for (let k = 0; k < 3; k++) { x.fillStyle = rgba(r); x.beginPath(); x.ellipse(f(r, 14, 58), f(r, 14, 58), f(r, 3, 24), f(r, 3, 24), f(r, 0, 3.14), 0, 6.2832); x.fill(); }
    }],
    ['arc-evenodd', (x, r) => {
      x.fillStyle = rgba(r, 0.9); x.beginPath();
      x.arc(f(r, 20, 50), f(r, 20, 50), f(r, 10, 24), 0, 6.2832); x.arc(f(r, 20, 50), f(r, 20, 50), f(r, 4, 18), 0, 6.2832);
      x.fill('evenodd');
    }],
    ['arc-sector', (x, r) => {
      x.fillStyle = rgba(r, 0.9); x.beginPath(); const cx = f(r, 25, 47), cy = f(r, 25, 47);
      x.moveTo(cx, cy); x.arc(cx, cy, f(r, 12, 28), f(r, 0, 3), f(r, 3.2, 6.2)); x.closePath(); x.fill();
    }],
    ['bezier-fill', (x, r) => {
      x.fillStyle = rgba(r); x.beginPath(); x.moveTo(f(r, 0, 72), f(r, 0, 72));
      x.bezierCurveTo(f(r, 0, 72), f(r, 0, 72), f(r, 0, 72), f(r, 0, 72), f(r, 0, 72), f(r, 0, 72));
      x.quadraticCurveTo(f(r, 0, 72), f(r, 0, 72), f(r, 0, 72), f(r, 0, 72)); x.closePath(); x.fill();
    }],
    ['stroke-width', (x, r) => {
      x.lineCap = pick(r, ['butt', 'round', 'square']); x.lineJoin = pick(r, ['miter', 'round', 'bevel']);
      for (let k = 0; k < 4; k++) {
        x.strokeStyle = rgba(r); x.lineWidth = f(r, 0.3, 9); x.beginPath();
        x.moveTo(f(r, 4, 68), f(r, 4, 68)); x.lineTo(f(r, 4, 68), f(r, 4, 68)); x.lineTo(f(r, 4, 68), f(r, 4, 68)); x.stroke();
      }
    }],
    ['stroke-curve', (x, r) => {
      x.strokeStyle = rgba(r); x.lineWidth = f(r, 0.5, 6); x.beginPath(); x.moveTo(f(r, 0, 72), f(r, 0, 72));
      x.bezierCurveTo(f(r, 0, 72), f(r, 0, 72), f(r, 0, 72), f(r, 0, 72), f(r, 0, 72), f(r, 0, 72)); x.stroke();
      x.beginPath(); x.arc(f(r, 20, 52), f(r, 20, 52), f(r, 5, 20), 0, f(r, 2, 6.2)); x.lineWidth = f(r, 0.5, 5); x.stroke();
    }],
    ['stroke-dash', (x, r) => {
      x.setLineDash([f(r, 1, 8), f(r, 1, 8)]); x.lineDashOffset = f(r, 0, 9); x.lineWidth = f(r, 0.8, 5); x.strokeStyle = rgba(r);
      x.beginPath(); x.moveTo(f(r, 2, 20), f(r, 2, 70)); x.lineTo(f(r, 50, 70), f(r, 2, 70)); x.stroke();
      x.beginPath(); x.arc(36, 36, f(r, 8, 28), 0, 6.2832); x.stroke();
    }],
    ['linear-gradient', (x, r) => {
      const g = x.createLinearGradient(f(r, 0, 72), f(r, 0, 72), f(r, 0, 72), f(r, 0, 72)); stops(g, r);
      x.fillStyle = g; x.fillRect(0, 0, W, H);
    }],
    ['radial-gradient', (x, r) => {
      const g = x.createRadialGradient(f(r, 10, 62), f(r, 10, 62), f(r, 0, 10), f(r, 10, 62), f(r, 10, 62), f(r, 12, 60)); stops(g, r);
      x.fillStyle = g; x.fillRect(0, 0, W, H);
    }],
    ['conic-gradient', (x, r) => {
      const g = x.createConicGradient(f(r, 0, 6.28), f(r, 16, 56), f(r, 16, 56)); stops(g, r);
      x.fillStyle = g; x.beginPath(); x.arc(36, 36, f(r, 20, 36), 0, 6.2832); x.fill();
    }],
    ['gradient-stroke', (x, r) => {
      const g = x.createLinearGradient(0, 0, 72, 72); stops(g, r); x.strokeStyle = g; x.lineWidth = f(r, 2, 10);
      x.beginPath(); x.arc(36, 36, f(r, 10, 28), 0, 6.2832); x.stroke();
    }],
    ['alpha-overlap', (x, r) => {
      for (let k = 0; k < 6; k++) { x.fillStyle = rgba(r, f(r, 0.02, 0.6).toFixed(3)); x.beginPath(); x.arc(f(r, 15, 57), f(r, 15, 57), f(r, 8, 24), 0, 7); x.fill(); }
    }],
    ['global-alpha', (x, r) => {
      for (let k = 0; k < 4; k++) { x.globalAlpha = f(r, 0.05, 0.9); x.fillStyle = rgba(r, 1); x.fillRect(f(r, 0, 40), f(r, 0, 40), f(r, 10, 40), f(r, 10, 40)); }
    }],
    ['blend-mode', (x, r) => {
      for (let k = 0; k < 4; k++) {
        x.globalCompositeOperation = pick(r, BLENDS); x.globalAlpha = f(r, 0.3, 1); x.fillStyle = rgba(r, 1);
        x.beginPath(); x.arc(f(r, 15, 57), f(r, 15, 57), f(r, 8, 26), 0, 7); x.fill();
      }
    }],
    ['blend-gradient', (x, r) => {
      const g = x.createLinearGradient(0, 0, 72, f(r, 0, 72)); stops(g, r);
      x.globalCompositeOperation = pick(r, BLENDS.slice(1, 16)); x.fillStyle = g; x.fillRect(f(r, 0, 20), f(r, 0, 20), 60, 60);
    }],
    ['shadow', (x, r) => {
      x.shadowColor = rgba(r); x.shadowBlur = f(r, 1, 16); x.shadowOffsetX = f(r, -8, 8); x.shadowOffsetY = f(r, -8, 8);
      x.fillStyle = rgba(r, 1); x.fillRect(f(r, 8, 30), f(r, 8, 30), f(r, 10, 30), f(r, 10, 30));
      x.beginPath(); x.arc(f(r, 20, 52), f(r, 20, 52), f(r, 4, 14), 0, 7); x.fill();
    }],
    ['rotate-rect', (x, r) => {
      for (let k = 0; k < 3; k++) {
        x.save(); x.translate(f(r, 15, 57), f(r, 15, 57)); x.rotate(f(r, 0, 6.28)); x.fillStyle = rgba(r);
        x.fillRect(-f(r, 4, 16), -f(r, 4, 16), f(r, 8, 30), f(r, 8, 30)); x.restore();
      }
    }],
    ['transform-skew', (x, r) => {
      x.save(); x.transform(f(r, 0.6, 1.4), f(r, -0.5, 0.5), f(r, -0.5, 0.5), f(r, 0.6, 1.4), f(r, 0, 20), f(r, 0, 20));
      x.fillStyle = rgba(r); x.beginPath(); x.arc(30, 30, f(r, 8, 22), 0, 7); x.fill();
      x.strokeStyle = rgba(r); x.lineWidth = f(r, 1, 4); x.strokeRect(f(r, 5, 25), f(r, 5, 25), f(r, 10, 30), f(r, 10, 30)); x.restore();
    }],
    ['clip', (x, r) => {
      x.beginPath(); x.arc(f(r, 25, 47), f(r, 25, 47), f(r, 14, 28), 0, 6.2832); x.clip();
      const g = x.createLinearGradient(0, 0, 72, 72); stops(g, r); x.fillStyle = g; x.fillRect(0, 0, W, H);
    }],
    ['text-fill', (x, r) => {
      x.font = `${Math.floor(f(r, 10, 26))}px ${pick(r, ['Arial', 'sans-serif', 'serif', 'monospace', 'Times New Roman'])}`; x.textBaseline = 'top';
      x.fillStyle = rgba(r, 1); x.fillText(pick(r, ['Hamburgefonts', 'Qwxyz 0123', 'Wjgpq fi', 'AVAW Te']), f(r, 0, 8), f(r, 0, 40));
    }],
    ['text-stroke', (x, r) => {
      x.font = `bold ${Math.floor(f(r, 16, 34))}px ${pick(r, ['Arial', 'serif', 'sans-serif'])}`; x.textBaseline = 'alphabetic';
      x.lineWidth = f(r, 0.5, 2.5); x.strokeStyle = rgba(r, 1); x.strokeText(pick(r, ['Rg', 'Ab12', 'wM@']), f(r, 0, 20), f(r, 30, 60));
    }],
    ['text-rotated', (x, r) => {
      x.save(); x.translate(f(r, 15, 50), f(r, 20, 55)); x.rotate(f(r, -1.5, 1.5)); x.font = `${Math.floor(f(r, 12, 24))}px Arial`;
      x.fillStyle = rgba(r, 1); x.fillText(pick(r, ['Rotate', 'Skia 157', 'abc']), 0, 0); x.restore();
    }],
    ['text-gradient', (x, r) => {
      const g = x.createLinearGradient(0, 0, 72, 0); stops(g, r); x.fillStyle = g;
      x.font = `${Math.floor(f(r, 18, 30))}px Arial`; x.textBaseline = 'middle'; x.fillText(pick(r, ['Gradient', 'Mix', 'Fp']), f(r, 0, 10), 36);
    }],
  ];
  const b64 = (u8) => {
    let s = '';
    for (let k = 0; k < u8.length; k += 0x8000) s += String.fromCharCode.apply(null, u8.subarray(k, k + 0x8000));
    return btoa(s);
  };
  const scenes = [];
  for (let i = 0; i < COUNT; i++) {
    const r = sceneRng(i);
    const [cls, draw] = SHAPES[i % SHAPES.length];
    try {
      const c = document.createElement('canvas');
      c.width = W; c.height = H;
      const x = c.getContext('2d', { willReadFrequently: false });
      if (r() < 0.6) bg(x, r);
      draw(x, r);
      const d = x.getImageData(0, 0, W, H).data;
      scenes.push({ i, cls, w: W, h: H, px: b64(new Uint8Array(d.buffer, d.byteOffset, d.byteLength)) });
    } catch (e) {
      scenes.push({ i, cls, error: String(e) });
    }
  }
  let gpu = null;
  try {
    const gl = document.createElement('canvas').getContext('webgl');
    const e = gl && gl.getExtension('WEBGL_debug_renderer_info');
    gpu = e ? gl.getParameter(e.UNMASKED_RENDERER_WEBGL) : null;
  } catch (e) { gpu = null; }
  return JSON.stringify({ seed: SEED, gpu, scenes });
})()
