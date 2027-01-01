// Сборщик отпечатка (ADR 066, `./x fp`): вычисляемые результаты, которые читают FPJS v4, CreepJS и
// BotD, — пиксели canvas 2D и WebGL, офлайн-рендер аудио, замеры текста, обнаружение шрифтов.
// Параметры (getParameter, расширения, sampleRate…) снимает values.js. Исполняется и в Chrome, и в
// untra; страница не важна, всё строится здесь. Каждый компонент — отдельно: ошибка одного не
// мешает остальным и попадает в результат как `{error}`.
// `__FP_SEED` (если задан до скрипта) меняет набор «слепых» рисунков; по умолчанию — константа.
(async () => {
  const hex = (buf) => Array.from(new Uint8Array(buf), (b) => b.toString(16).padStart(2, '0')).join('');
  const sha = async (data) => {
    const bytes = typeof data === 'string' ? new TextEncoder().encode(data) : data;
    return hex(await crypto.subtle.digest('SHA-256', bytes));
  };
  const sec = async (f) => {
    try { return await f(); } catch (e) { return { error: `${(e && e.name) || 'Error'}: ${(e && e.message) || e}` }; }
  };
  const canvas = (w, h) => {
    const c = document.createElement('canvas');
    c.width = w;
    c.height = h;
    return c;
  };
  // Опциональная выгрузка пикселей сцен (`__FP_PIXELS` до скрипта): отдельный ключ `pixels`, хеши и
  // состав `components` не меняются; читается после toDataURL, чтобы не влиять на хеш.
  const wantPixels = typeof __FP_PIXELS !== 'undefined' && !!__FP_PIXELS;
  const pixels = {};
  const b64 = (u8) => {
    let s = '';
    for (let i = 0; i < u8.length; i += 0x8000) s += String.fromCharCode.apply(null, u8.subarray(i, i + 0x8000));
    return btoa(s);
  };
  const shot = async (c, scene) => {
    const url = c.toDataURL();
    if (wantPixels && scene) {
      const d = c.getContext('2d').getImageData(0, 0, c.width, c.height);
      pixels[scene] = { w: c.width, h: c.height, rgba: b64(new Uint8Array(d.data.buffer)) };
    }
    return { len: url.length, sha256: await sha(url) };
  };
  const out = {};

  // FPJS v4 `canvas`: две картинки (текст и геометрия), устойчивость, winding.
  out.canvas_fpjs = await sec(async () => {
    const text = () => {
      const c = canvas(240, 60);
      const x = c.getContext('2d');
      x.textBaseline = 'alphabetic';
      x.fillStyle = '#f60';
      x.fillRect(100, 1, 62, 20);
      x.fillStyle = '#069';
      x.font = '11pt "Times New Roman"';
      const s = `Cwm fjordbank gly ${String.fromCharCode(55357, 56835)}`;
      x.fillText(s, 2, 15);
      x.fillStyle = 'rgba(102, 204, 0, 0.2)';
      x.font = '18pt Arial';
      x.fillText(s, 4, 45);
      return c;
    };
    const c = canvas(122, 110);
    const x = c.getContext('2d');
    x.globalCompositeOperation = 'multiply';
    for (const [color, cx, cy] of [['#f2f', 40, 40], ['#2ff', 80, 40], ['#ff2', 60, 80]]) {
      x.fillStyle = color;
      x.beginPath();
      x.arc(cx, cy, 40, 0, Math.PI * 2, true);
      x.closePath();
      x.fill();
    }
    x.fillStyle = '#f9c';
    x.arc(60, 60, 60, 0, Math.PI * 2, true);
    x.arc(60, 60, 20, 0, Math.PI * 2, true);
    x.fill('evenodd');
    const w = canvas(1, 1).getContext('2d');
    w.rect(0, 0, 10, 10);
    w.rect(2, 2, 6, 6);
    const t1 = await shot(text(), 'canvas_fpjs/text');
    const t2 = await shot(text());
    return { winding: w.isPointInPath(5, 5, 'evenodd') === false, text: t1, stable: t1.sha256 === t2.sha256, geometry: await shot(c, 'canvas_fpjs/geometry') };
  });

  // CreepJS: эмодзи, замеры measureText, повторное чтение getImageData (признак шума).
  out.canvas_text = await sec(async () => {
    const c = canvas(300, 80);
    const x = c.getContext('2d');
    x.font = '32px sans-serif';
    x.fillText('😀👍🏽🇺🇸👨‍👩‍👧', 4, 40);
    x.font = '14px serif';
    x.fillText('mmMwWLliI0fiflO&1 ÆØÅ ж', 4, 70);
    const a = hex(x.getImageData(0, 0, 300, 80).data.buffer);
    const b = hex(x.getImageData(0, 0, 300, 80).data.buffer);
    const metrics = {};
    for (const font of ['16px Arial', '16px sans-serif', '16px serif', '16px monospace', '16px "DejaVu Sans"']) {
      for (const s of ['mmMwWLliI0fiflO&1', '😀👍🏽', 'Cwm fjordbank gly']) {
        x.font = font;
        const m = x.measureText(s);
        metrics[`${font}|${s}`] = ['width', 'actualBoundingBoxAscent', 'actualBoundingBoxDescent', 'actualBoundingBoxLeft',
          'actualBoundingBoxRight', 'fontBoundingBoxAscent', 'fontBoundingBoxDescent'].map((k) => m[k]);
      }
    }
    return { image: await shot(c, 'canvas_text/image'), reread_equal: a === b, metrics };
  });

  // «Слепые» рисунки: генератор с зерном, тот же код в Chrome и untra (против подгонки под известные хеши).
  out.canvas_blind = await sec(async () => {
    let s = (typeof __FP_SEED === 'number' ? __FP_SEED : 20261130) >>> 0;
    const rnd = () => {
      s = (s + 0x6d2b79f5) >>> 0;
      let t = s;
      t = Math.imul(t ^ (t >>> 15), t | 1);
      t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
      return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
    };
    const pick = (a) => a[Math.floor(rnd() * a.length)];
    const col = () => `rgba(${Math.floor(rnd() * 256)},${Math.floor(rnd() * 256)},${Math.floor(rnd() * 256)},${(rnd()).toFixed(2)})`;
    const ops = ['source-over', 'multiply', 'screen', 'overlay', 'darken', 'lighten', 'color-dodge', 'color-burn', 'hard-light',
      'soft-light', 'difference', 'exclusion', 'hue', 'saturation', 'color', 'luminosity', 'xor', 'destination-over', 'lighter'];
    const fonts = ['Arial', '"Times New Roman"', '"DejaVu Sans"', 'sans-serif', 'serif', 'monospace'];
    const res = [];
    for (let i = 0; i < 12; i++) {
      const c = canvas(200, 100);
      const x = c.getContext('2d');
      for (let k = 0; k < 8; k++) {
        x.globalCompositeOperation = pick(ops);
        x.globalAlpha = 0.3 + rnd() * 0.7;
        const kind = Math.floor(rnd() * 5);
        if (kind === 0) {
          const g = x.createLinearGradient(rnd() * 200, rnd() * 100, rnd() * 200, rnd() * 100);
          g.addColorStop(0, col());
          g.addColorStop(1, col());
          x.fillStyle = g;
          x.fillRect(rnd() * 150, rnd() * 70, 10 + rnd() * 100, 10 + rnd() * 60);
        } else if (kind === 1) {
          const g = x.createRadialGradient(100, 50, rnd() * 10, 100, 50, 20 + rnd() * 60);
          g.addColorStop(0, col());
          g.addColorStop(1, col());
          x.fillStyle = g;
          x.beginPath();
          x.arc(rnd() * 200, rnd() * 100, 5 + rnd() * 50, 0, Math.PI * 2 * rnd());
          x.fill();
        } else if (kind === 2) {
          x.strokeStyle = col();
          x.lineWidth = 0.5 + rnd() * 8;
          x.lineCap = pick(['butt', 'round', 'square']);
          x.lineJoin = pick(['miter', 'round', 'bevel']);
          x.setLineDash(rnd() < 0.5 ? [] : [rnd() * 10, rnd() * 10]);
          x.beginPath();
          x.moveTo(rnd() * 200, rnd() * 100);
          x.bezierCurveTo(rnd() * 200, rnd() * 100, rnd() * 200, rnd() * 100, rnd() * 200, rnd() * 100);
          x.quadraticCurveTo(rnd() * 200, rnd() * 100, rnd() * 200, rnd() * 100);
          x.stroke();
        } else if (kind === 3) {
          x.shadowColor = col();
          x.shadowBlur = rnd() * 10;
          x.shadowOffsetX = rnd() * 6 - 3;
          x.shadowOffsetY = rnd() * 6 - 3;
          x.fillStyle = col();
          x.save();
          x.translate(100, 50);
          x.rotate(rnd() * Math.PI);
          x.scale(0.5 + rnd(), 0.5 + rnd());
          x.fillRect(-30, -20, 60, 40);
          x.restore();
          x.shadowBlur = 0;
          x.shadowColor = 'rgba(0,0,0,0)';
        } else {
          x.fillStyle = col();
          x.font = `${pick(['', 'italic ', 'bold '])}${8 + Math.floor(rnd() * 30)}px ${pick(fonts)}`;
          x.fillText(pick(['Untra 0123', 'Съешь ещё', 'ffi fl Wa', '½€™—«»', '😀 ok']), rnd() * 120, 20 + rnd() * 80);
        }
      }
      res.push((await shot(c, `canvas_blind/${i}`)).sha256);
    }
    return res;
  });

  // WebGL 1/2: сцена с градиентом, readPixels и toDataURL (CreepJS); параметры — в values.js.
  const gl = async (type, vs, fs) => {
    const c = canvas(64, 64);
    const g = c.getContext(type, { preserveDrawingBuffer: true });
    if (!g) return { error: 'getContext вернул null' };
    const sh = (t, src) => {
      const s = g.createShader(t);
      g.shaderSource(s, src);
      g.compileShader(s);
      if (!g.getShaderParameter(s, g.COMPILE_STATUS)) throw new Error(g.getShaderInfoLog(s));
      return s;
    };
    const p = g.createProgram();
    g.attachShader(p, sh(g.VERTEX_SHADER, vs));
    g.attachShader(p, sh(g.FRAGMENT_SHADER, fs));
    g.linkProgram(p);
    if (!g.getProgramParameter(p, g.LINK_STATUS)) throw new Error(g.getProgramInfoLog(p));
    g.useProgram(p);
    const b = g.createBuffer();
    g.bindBuffer(g.ARRAY_BUFFER, b);
    g.bufferData(g.ARRAY_BUFFER, new Float32Array([-0.9, -0.7, 1, 0, 0, 0.8, -0.9, 0, 1, 0, 0.1, 0.95, 0, 0, 1]), g.STATIC_DRAW);
    const pos = g.getAttribLocation(p, 'pos');
    const col = g.getAttribLocation(p, 'col');
    g.enableVertexAttribArray(pos);
    g.enableVertexAttribArray(col);
    g.vertexAttribPointer(pos, 2, g.FLOAT, false, 20, 0);
    g.vertexAttribPointer(col, 3, g.FLOAT, false, 20, 8);
    g.clearColor(0.2, 0.3, 0.4, 1);
    g.clear(g.COLOR_BUFFER_BIT);
    g.drawArrays(g.TRIANGLES, 0, 3);
    const px = new Uint8Array(64 * 64 * 4);
    g.readPixels(0, 0, 64, 64, g.RGBA, g.UNSIGNED_BYTE, px);
    return { readPixels: await sha(px), image: await shot(c) };
  };
  out.webgl = await sec(() => gl('webgl',
    'attribute vec2 pos; attribute vec3 col; varying vec3 v; void main(){ v = col; gl_Position = vec4(pos, 0.0, 1.0); }',
    'precision mediump float; varying vec3 v; void main(){ gl_FragColor = vec4(v * 0.97 + 0.013, 1.0); }'));
  out.webgl2 = await sec(() => gl('webgl2',
    '#version 300 es\nin vec2 pos; in vec3 col; out vec3 v; void main(){ v = col; gl_Position = vec4(pos, 0.0, 1.0); }',
    '#version 300 es\nprecision highp float; in vec3 v; out vec4 o; void main(){ o = vec4(sin(v * 3.1) * 0.5 + 0.5, 1.0); }'));

  // FPJS v4 и CreepJS `audio`: треугольник 10 кГц -> компрессор, 5000 кадров, сумма |x| по 4500..5000.
  out.audio = await sec(async () => {
    const Ctx = globalThis.OfflineAudioContext || globalThis.webkitOfflineAudioContext;
    const ctx = new Ctx(1, 5000, 44100);
    const osc = ctx.createOscillator();
    osc.type = 'triangle';
    osc.frequency.value = 10000;
    const comp = ctx.createDynamicsCompressor();
    comp.threshold.value = -50;
    comp.knee.value = 40;
    comp.ratio.value = 12;
    comp.attack.value = 0;
    comp.release.value = 0.25;
    osc.connect(comp);
    comp.connect(ctx.destination);
    osc.start(0);
    const buf = await ctx.startRendering();
    const data = buf.getChannelData(0);
    let sum = 0;
    for (let i = 4500; i < 5000; i++) sum += Math.abs(data[i]);
    return { sum, reduction: comp.reduction, samples: await sha(new Uint8Array(data.buffer.slice(0))) };
  });

  // Аналайзер (CreepJS): синус 440 Гц -> AnalyserNode в офлайн-контексте, частотные данные после рендера.
  out.audio_analyser = await sec(async () => {
    const ctx = new OfflineAudioContext(1, 4096, 44100);
    const osc = ctx.createOscillator();
    osc.frequency.value = 440;
    const an = ctx.createAnalyser();
    an.fftSize = 2048;
    osc.connect(an);
    an.connect(ctx.destination);
    osc.start(0);
    await ctx.startRendering();
    const f = new Float32Array(an.frequencyBinCount);
    an.getFloatFrequencyData(f);
    return { frequency: await sha(new Uint8Array(f.buffer)) };
  });

  // FPJS v4 `fonts`: ширина и высота строки в кандидате против трёх базовых семейств; плюс document.fonts.check.
  out.fonts = await sec(async () => {
    const names = ['sans-serif-thin', 'ARNO PRO', 'Agency FB', 'Arabic Typesetting', 'Arial Unicode MS', 'AvantGarde Bk BT',
      'BankGothic Md BT', 'Batang', 'Bitstream Vera Sans Mono', 'Calibri', 'Century', 'Century Gothic', 'Clarendon', 'EUROSTILE',
      'Franklin Gothic', 'Futura Bk BT', 'Futura Md BT', 'GOTHAM', 'Gill Sans', 'HELV', 'Haettenschweiler', 'Helvetica Neue',
      'Humanst521 BT', 'Leelawadee', 'Letter Gothic', 'Levenim MT', 'Lucida Bright', 'Lucida Sans', 'Menlo', 'MS Mincho',
      'MS Outlook', 'MS Reference Specialty', 'MS UI Gothic', 'MT Extra', 'MYRIAD PRO', 'Marlett', 'Meiryo UI', 'Microsoft Uighur',
      'Minion Pro', 'Monotype Corsiva', 'PMingLiU', 'Pristina', 'SCRIPTINA', 'Segoe UI Light', 'Serifa', 'SimHei', 'Small Fonts',
      'Staccato222 BT', 'TRAJAN PRO', 'Univers CE 55 Medium', 'Vrinda', 'ZWAdobeF',
      'Arial', 'Times New Roman', 'Courier New', 'Helvetica', 'DejaVu Sans', 'DejaVu Serif', 'Liberation Sans', 'Ubuntu',
      'Noto Sans', 'Noto Color Emoji', 'Cantarell', 'Droid Sans', 'Segoe UI', 'SF Pro Text', 'Roboto'];
    const bases = ['monospace', 'sans-serif', 'serif'];
    const root = document.createElement('div');
    root.style.cssText = 'position:absolute;left:-9999px;top:0;visibility:hidden';
    document.body.appendChild(root);
    const span = (family) => {
      const s = document.createElement('span');
      s.style.cssText = `position:absolute;left:0;top:0;font-size:48px;font-style:normal;font-weight:normal;letter-spacing:normal;line-height:normal;white-space:nowrap;font-family:${family}`;
      s.textContent = 'mmMwWLliI0fiflO&1';
      root.appendChild(s);
      return s;
    };
    const base = bases.map((b) => span(b));
    const cand = names.map((n) => bases.map((b) => span(`'${n}',${b}`)));
    const bw = base.map((s) => [s.offsetWidth, s.offsetHeight]);
    const found = names.filter((_, i) => cand[i].some((s, j) => s.offsetWidth !== bw[j][0] || s.offsetHeight !== bw[j][1]));
    root.remove();
    const check = names.filter((n) => document.fonts.check(`12px "${n}"`));
    return { found, check };
  });

  return JSON.stringify(wantPixels ? { components: out, pixels } : { components: out });
})()
