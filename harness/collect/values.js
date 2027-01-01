// Сборщик значений: исполняется в настоящем Chrome на странице с локального слушателя 127.0.0.1
// (secure context, нужен storage/keyboard/userAgentData), возвращает JSON-совместимый объект.
(async () => {
  const ser = (v, d = 0) => {
    if (v === null || v === undefined) return null;
    const t = typeof v;
    if (t === 'number') return Number.isFinite(v) ? v : String(v);
    if (t === 'string' || t === 'boolean') return v;
    if (t === 'bigint') return String(v);
    if (t === 'function' || t === 'symbol') return null;
    if (d > 6) return null;
    if (ArrayBuffer.isView(v)) return Array.from(v, (x) => ser(x, d + 1));
    if (Array.isArray(v)) return v.map((x) => ser(x, d + 1));
    const o = {};
    for (const k of Object.keys(v)) o[k] = ser(v[k], d + 1);
    return o;
  };
  const sec = async (f) => {
    try { return ser(await f()); } catch (e) { return { error: String((e && e.name) || e) }; }
  };
  const withTimeout = (p, ms) =>
    Promise.race([p, new Promise((r) => setTimeout(() => r('timeout'), ms))]);
  const out = {};

  out.navigator = await sec(async () => {
    const proto = Object.getPrototypeOf(navigator);
    const protoKeys = Object.getOwnPropertyNames(proto);
    const ownKeys = Object.getOwnPropertyNames(navigator);
    const props = {}, objects = {}, methods = [];
    for (const k of new Set([...ownKeys, ...protoKeys])) {
      if (k === 'constructor') continue;
      let v;
      try { v = navigator[k]; } catch (e) { props[k] = { error: String(e.name) }; continue; }
      if (typeof v === 'function') methods.push(k);
      else if (v !== null && typeof v === 'object') objects[k] = Object.prototype.toString.call(v);
      else props[k] = v === undefined ? null : v;
    }
    methods.sort();
    const r = {
      ...props, ownKeys, protoKeys, objects, methods,
      languages: Array.from(navigator.languages),
      plugins: Array.from(navigator.plugins, (p) => ({
        name: p.name, filename: p.filename, description: p.description,
        mimeTypes: Array.from(p, (m) => m.type),
      })),
      mimeTypes: Array.from(navigator.mimeTypes, (m) => ({
        type: m.type, suffixes: m.suffixes, description: m.description,
        plugin: m.enabledPlugin ? m.enabledPlugin.name : null,
      })),
    };
    const u = navigator.userAgentData;
    if (u) {
      const hints = ['architecture', 'bitness', 'brands', 'fullVersionList', 'mobile', 'model',
        'platform', 'platformVersion', 'uaFullVersion', 'wow64', 'formFactors'];
      const hi = {};
      for (const h of hints) {
        try { hi[h] = ser(await u.getHighEntropyValues([h])); } catch (e) { hi[h] = { error: e.name }; }
      }
      r.userAgentData = { brands: ser(u.brands), mobile: u.mobile, platform: u.platform, highEntropy: hi, json: ser(u.toJSON()) };
    }
    return r;
  });

  out.screen = await sec(async () => {
    const r = {};
    for (const k of Object.getOwnPropertyNames(Screen.prototype)) {
      if (k === 'constructor') continue;
      const v = screen[k];
      if (typeof v === 'function') continue;
      if (k === 'orientation') r.orientation = { type: v.type, angle: v.angle };
      else if (v === null || typeof v !== 'object') r[k] = v;
    }
    return r;
  });

  out.window = await sec(async () => {
    const vv = window.visualViewport;
    return {
      devicePixelRatio: window.devicePixelRatio,
      innerWidth: innerWidth, innerHeight: innerHeight,
      outerWidth: outerWidth, outerHeight: outerHeight,
      screenX: screenX, screenY: screenY, screenLeft: screenLeft, screenTop: screenTop,
      clientWidth: document.documentElement.clientWidth,
      clientHeight: document.documentElement.clientHeight,
      visualViewport: vv ? { width: vv.width, height: vv.height, scale: vv.scale, offsetLeft: vv.offsetLeft, offsetTop: vv.offsetTop } : null,
      isSecureContext: window.isSecureContext,
      crossOriginIsolated: window.crossOriginIsolated,
      visibilityState: document.visibilityState,
      origin: location.protocol + '//' + location.hostname,
    };
  });

  out.intl = await sec(async () => {
    const lang = navigator.language;
    const loc = new Intl.Locale(lang);
    const sv = {};
    for (const k of ['calendar', 'collation', 'currency', 'numberingSystem', 'unit']) {
      try { sv[k] = Intl.supportedValuesOf(k); } catch (e) { sv[k] = { error: e.name }; }
    }
    let tzCount = null;
    try { tzCount = Intl.supportedValuesOf('timeZone').length; } catch (e) {}
    const d = new Date(Date.UTC(2020, 0, 2, 3, 4, 5));
    return {
      dateTimeFormat: new Intl.DateTimeFormat().resolvedOptions(),
      numberFormat: new Intl.NumberFormat().resolvedOptions(),
      collator: new Intl.Collator().resolvedOptions(),
      pluralRules: new Intl.PluralRules().resolvedOptions(),
      listFormat: new Intl.ListFormat().resolvedOptions(),
      relativeTimeFormat: new Intl.RelativeTimeFormat().resolvedOptions(),
      segmenter: new Intl.Segmenter().resolvedOptions(),
      locale: { toString: loc.toString(), maximized: loc.maximize().toString(), minimized: loc.minimize().toString() },
      language: lang,
      timeZoneCount: tzCount,
      supportedValues: sv,
      tzOffsetJan: new Date(2020, 0, 1).getTimezoneOffset(),
      tzOffsetJul: new Date(2020, 6, 1).getTimezoneOffset(),
      sample: {
        dateString: d.toString(),
        toLocaleString: d.toLocaleString(),
        toLocaleDateString: d.toLocaleDateString(),
        toLocaleTimeString: d.toLocaleTimeString(),
        number: (1234567.891).toLocaleString(),
        currency: (1234.5).toLocaleString(undefined, { style: 'currency', currency: 'USD' }),
      },
    };
  });

  out.media = await sec(async () => {
    const feats = {
      'prefers-color-scheme': ['light', 'dark'],
      'prefers-reduced-motion': ['no-preference', 'reduce'],
      'prefers-reduced-transparency': ['no-preference', 'reduce'],
      'prefers-reduced-data': ['no-preference', 'reduce'],
      'prefers-contrast': ['no-preference', 'more', 'less', 'custom'],
      'forced-colors': ['none', 'active'],
      'inverted-colors': ['none', 'inverted'],
      'pointer': ['none', 'coarse', 'fine'],
      'any-pointer': ['none', 'coarse', 'fine'],
      'hover': ['none', 'hover'],
      'any-hover': ['none', 'hover'],
      'color-gamut': ['srgb', 'p3', 'rec2020'],
      'dynamic-range': ['standard', 'high'],
      'video-dynamic-range': ['standard', 'high'],
      'display-mode': ['browser', 'standalone', 'minimal-ui', 'fullscreen', 'window-controls-overlay', 'picture-in-picture'],
      'orientation': ['portrait', 'landscape'],
      'scripting': ['none', 'initial-only', 'enabled'],
      'update': ['none', 'slow', 'fast'],
      'overflow-block': ['none', 'scroll', 'paged'],
      'overflow-inline': ['none', 'scroll'],
      'nav-controls': ['none', 'back'],
      'grid': ['0', '1'],
    };
    const r = {};
    for (const [f, vals] of Object.entries(feats)) {
      try { r[f] = vals.filter((v) => matchMedia(`(${f}: ${v})`).matches); } catch (e) { r[f] = { error: e.name }; }
    }
    const maxOf = (f, hi) => { let n = 0; for (let i = 1; i <= hi; i++) if (matchMedia(`(min-${f}: ${i})`).matches) n = i; return n; };
    r.color = maxOf('color', 16);
    r['color-index'] = maxOf('color-index', 4);
    r.monochrome = maxOf('monochrome', 16);
    let dpr = 0;
    for (let i = 1; i <= 80; i++) if (matchMedia(`(min-resolution: ${i / 4}dppx)`).matches) dpr = i / 4;
    r.resolutionDppx = dpr;
    // поддержка самой функции: у нераспознанной функции media = "not all"
    r.invertedColorsQuery = { bare: matchMedia('(inverted-colors)').media, none: matchMedia('(inverted-colors: none)').media };
    r.colorDepth = screen.colorDepth;
    return r;
  });

  const glInfo = (gl) => {
    const consts = {};
    for (const k in gl) if (typeof gl[k] === 'number' && /^[A-Z][A-Z0-9_]*$/.test(k)) consts[k] = gl[k];
    const exts = gl.getSupportedExtensions() || [];
    for (const e of exts) {
      let o = null;
      try { o = gl.getExtension(e); } catch (x) {}
      if (o) for (const k in o) if (typeof o[k] === 'number' && /^[A-Z][A-Z0-9_]*$/.test(k)) consts[k] = o[k];
    }
    const params = {};
    for (const k of Object.keys(consts).sort()) {
      let v;
      try { v = gl.getParameter(consts[k]); } catch (e) { continue; }
      let err = false;
      while (gl.getError() !== gl.NO_ERROR) err = true;
      if (err) continue;
      params[k] = (v !== null && typeof v === 'object' && !ArrayBuffer.isView(v) && !Array.isArray(v)) ? null : ser(v);
    }
    const prec = {};
    for (const [sn, st] of [['vertex', gl.VERTEX_SHADER], ['fragment', gl.FRAGMENT_SHADER]]) {
      for (const pn of ['LOW_FLOAT', 'MEDIUM_FLOAT', 'HIGH_FLOAT', 'LOW_INT', 'MEDIUM_INT', 'HIGH_INT']) {
        const p = gl.getShaderPrecisionFormat(st, gl[pn]);
        prec[`${sn}.${pn}`] = p ? { rangeMin: p.rangeMin, rangeMax: p.rangeMax, precision: p.precision } : null;
      }
    }
    const dbg = gl.getExtension('WEBGL_debug_renderer_info');
    return {
      available: true,
      contextAttributes: ser(gl.getContextAttributes()),
      drawingBufferColorSpace: gl.drawingBufferColorSpace,
      unpackColorSpace: gl.unpackColorSpace,
      extensions: exts,
      params,
      shaderPrecision: prec,
      unmasked: dbg ? { vendor: gl.getParameter(dbg.UNMASKED_VENDOR_WEBGL), renderer: gl.getParameter(dbg.UNMASKED_RENDERER_WEBGL) } : null,
    };
  };
  for (const [key, type] of [['webgl', 'webgl'], ['webgl2', 'webgl2']]) {
    out[key] = await sec(async () => {
      const gl = document.createElement('canvas').getContext(type);
      return gl ? glInfo(gl) : { available: false };
    });
  }

  out.audio = await sec(async () => {
    const ac = new AudioContext();
    const r = {
      sampleRate: ac.sampleRate, baseLatency: ac.baseLatency,
      maxChannelCount: ac.destination.maxChannelCount,
      channelCount: ac.destination.channelCount, state: ac.state, outputLatency: ac.outputLatency,
    };
    await ac.close();
    return r;
  });

  out.storage = await sec(async () => ({
    estimate: await navigator.storage.estimate(),
    persisted: await navigator.storage.persisted(),
  }));

  out.connection = await sec(async () => {
    const c = navigator.connection;
    if (!c) return null;
    const r = {};
    for (const k of ['effectiveType', 'rtt', 'downlink', 'downlinkMax', 'saveData', 'type']) r[k] = c[k] === undefined ? null : c[k];
    return r;
  });

  out.permissions = await sec(async () => {
    const names = ['accelerometer', 'ambient-light-sensor', 'background-fetch', 'background-sync', 'bluetooth',
      'camera', 'clipboard-read', 'clipboard-write', 'compute-pressure', 'device-info', 'display-capture',
      'geolocation', 'gyroscope', 'idle-detection', 'local-fonts', 'magnetometer', 'microphone', 'midi',
      'nfc', 'notifications', 'payment-handler', 'persistent-storage', 'push', 'screen-wake-lock',
      'speaker-selection', 'storage-access', 'window-management',
      // остальные имена PermissionName (permission_descriptor.idl Chromium 157)
      'captured-surface-control', 'geolocation-approximate', 'keyboard-lock', 'local-network', 'local-network-access',
      'loopback-network', 'periodic-background-sync', 'pointer-lock', 'system-wake-lock', 'web-app-installation'];
    // разрешения, до которых запрос доходит только с членами своего словаря
    const own = {
      'camera-ptz': { name: 'camera', panTiltZoom: true },
      fullscreen: { name: 'fullscreen', allowWithoutGesture: true },
      'midi-sysex': { name: 'midi', sysex: true },
      'top-level-storage-access': { name: 'top-level-storage-access', requestedOrigin: location.origin },
    };
    const r = {};
    for (const [n, d] of [...names.map((n) => [n, { name: n }]), ...Object.entries(own)]) {
      try { r[n] = (await withTimeout(navigator.permissions.query(d), 3000)); r[n] = r[n].state || r[n]; }
      catch (e) { r[n] = 'error:' + e.name; }
    }
    return r;
  });

  out.keyboard = await sec(async () => {
    if (!navigator.keyboard) return null;
    const m = await withTimeout(navigator.keyboard.getLayoutMap().then((x) => Object.fromEntries(x)), 3000);
    return m;
  });

  out.timing = await sec(async () => {
    let min = Infinity;
    for (let i = 0; i < 1000; i++) {
      const t0 = performance.now();
      let t = t0;
      while (t === t0) t = performance.now();
      if (t - t0 < min) min = t - t0;
    }
    let dmin = Infinity;
    for (let i = 0; i < 200; i++) {
      const d0 = Date.now();
      let d = d0;
      while (d === d0) d = Date.now();
      if (d - d0 < dmin) dmin = d - d0;
    }
    return { performanceNowMinStepMs: Number(min.toFixed(6)), samples: 1000, dateNowMinStepMs: dmin };
  });

  // Поддержка медиа: фиксированные списки типов; только доступность, без идентификаторов и меток.
  out.mediaSupport = await sec(async () => {
    const types = ['video/mp4; codecs="avc1.42E01E"', 'video/mp4; codecs="avc1.64001F"', 'video/mp4; codecs="hev1.1.6.L93.B0"',
      'video/mp4; codecs="av01.0.05M.08"', 'video/webm; codecs="vp8"', 'video/webm; codecs="vp9"', 'video/webm; codecs="av01.0.05M.08"',
      'video/ogg; codecs="theora"', 'audio/mpeg', 'audio/mp4; codecs="mp4a.40.2"', 'audio/aac', 'audio/flac',
      'audio/ogg; codecs="vorbis"', 'audio/ogg; codecs="opus"', 'audio/webm; codecs="opus"', 'audio/webm; codecs="vorbis"', 'audio/wav',
      // HEVC: Main, Main10, Rext (8/10/12 бит; 4:2:0, 4:2:2, 4:4:4); Dolby Vision 5/8/10; xHE-AAC
      'video/mp4; codecs="hvc1.1.6.L93.B0"', 'video/mp4; codecs="hvc1.2.4.L93.B0"', 'video/mp4; codecs="hev1.2.4.L120.B0"',
      'video/mp4; codecs="hvc1.4.10.L93.9D.08"', 'video/mp4; codecs="hvc1.4.10.L93.9D.88"', 'video/mp4; codecs="hvc1.4.10.L93.9F.08"',
      'video/mp4; codecs="hvc1.4.10.L93.9B.08"', 'video/mp4; codecs="hvc1.4.10.L93.9B.88"', 'video/mp4; codecs="hvc1.4.10.L93.99.08"',
      'video/mp4; codecs="dvh1.05.06"', 'video/mp4; codecs="dvhe.05.06"', 'video/mp4; codecs="dvh1.08.06"', 'video/mp4; codecs="dvhe.08.06"',
      'video/mp4; codecs="dav1.10.06"', 'audio/mp4; codecs="mp4a.40.42"', 'audio/mp4; codecs="mp4a.40.5"', 'audio/mp4; codecs="mp4a.40.29"'];
    const el = document.createElement('video');
    const r = { canPlayType: {}, mediaSource: {}, decoding: {}, keySystems: {}, devices: null };
    for (const t of types) {
      r.canPlayType[t] = el.canPlayType(t);
      r.mediaSource[t] = typeof MediaSource === 'undefined' ? null : MediaSource.isTypeSupported(t);
    }
    for (const t of ['video/mp4; codecs="avc1.42E01E"', 'video/mp4; codecs="hev1.1.6.L93.B0"', 'video/mp4; codecs="hvc1.2.4.L93.B0"', 'video/mp4; codecs="dvh1.08.06"', 'audio/mp4; codecs="mp4a.40.42"', 'video/webm; codecs="vp9"', 'video/mp4; codecs="av01.0.05M.08"']) {
      try {
        const d = await withTimeout(navigator.mediaCapabilities.decodingInfo({
          type: 'media-source', ...(t.startsWith('audio/') ? { audio: { contentType: t } }
            : { video: { contentType: t, width: 1920, height: 1080, bitrate: 4000000, framerate: 30 } }) }), 5000);
        r.decoding[t] = d === 'timeout' ? 'timeout' : { supported: d.supported, smooth: d.smooth, powerEfficient: d.powerEfficient };
      } catch (e) { r.decoding[t] = 'error:' + e.name; }
    }
    for (const ks of ['com.widevine.alpha', 'com.microsoft.playready', 'com.apple.fps', 'com.apple.fps.1_0', 'org.w3.clearkey']) {
      try {
        await withTimeout(navigator.requestMediaKeySystemAccess(ks, [{ initDataTypes: ['cenc'],
          videoCapabilities: [{ contentType: 'video/mp4; codecs="avc1.42E01E"' }] }]), 5000)
          .then((a) => { r.keySystems[ks] = a === 'timeout' ? 'timeout' : true; });
      } catch (e) { r.keySystems[ks] = false; }
    }
    const devs = await withTimeout(navigator.mediaDevices.enumerateDevices(), 5000);
    if (devs !== 'timeout') {
      r.devices = { audioinput: 0, audiooutput: 0, videoinput: 0 };
      for (const d of devs) r.devices[d.kind] = (r.devices[d.kind] || 0) + 1;
    }
    return r;
  });

  // Голоса приходят асинхронно: ждём voiceschanged, не дольше 5 с; порядок — как отдаёт Chrome.
  out.speech = await sec(async () => {
    if (typeof speechSynthesis === 'undefined') return null;
    if (!speechSynthesis.getVoices().length) {
      await withTimeout(new Promise((done) => speechSynthesis.addEventListener('voiceschanged', done, { once: true })), 5000);
    }
    return {
      voices: speechSynthesis.getVoices().map((v) => ({
        name: v.name, lang: v.lang, voiceURI: v.voiceURI, localService: v.localService, default: v.default,
      })),
    };
  });

  out.webgpu = await sec(async () => {
    if (!navigator.gpu) return null;
    // свойства GPUSupportedLimits и GPUAdapterInfo — аксессоры прототипа, Object.keys их не видит
    const props = (o) => {
      const r = {};
      for (const k in o) if (typeof o[k] !== 'function' && typeof o[k] !== 'object') r[k] = o[k];
      return r;
    };
    const r = {
      preferredCanvasFormat: navigator.gpu.getPreferredCanvasFormat(),
      wgslLanguageFeatures: [...navigator.gpu.wgslLanguageFeatures].sort(),
      adapters: {},
    };
    for (const [name, o] of [['default', {}], ['low-power', { powerPreference: 'low-power' }],
      ['high-performance', { powerPreference: 'high-performance' }], ['compatibility', { featureLevel: 'compatibility' }],
      ['fallback', { forceFallbackAdapter: true }]]) {
      const a = await withTimeout(navigator.gpu.requestAdapter(o), 10000);
      if (!a || a === 'timeout') { r.adapters[name] = a; continue; }
      r.adapters[name] = { info: props(a.info), features: [...a.features].sort(), limits: props(a.limits) };
    }
    return r;
  });

  return out;
})()
