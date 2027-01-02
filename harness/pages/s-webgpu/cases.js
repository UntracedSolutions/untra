// Общие случаи окна и воркера. Каждый случай — запись в `steps` в порядке завершения.
'use strict';
const steps = [];
const str = (v) => { try { return Object.prototype.toString.call(v); } catch (e) { return `throws ${e.name}`; } };
function err(e) {
  const o = { class: str(e), name: e && e.name, message: e && e.message, code: e && e.code };
  o.ctor = e && e.constructor && e.constructor.name;
  return o;
}
function sync(name, f) {
  let r;
  try { r = { value: f() }; } catch (e) { r = { throws: err(e) }; }
  steps.push([name, r]);
}
async function settle(name, f) {
  let p, r;
  try { p = f(); } catch (e) { steps.push([name, { throwsSync: err(e) }]); return undefined; }
  const isPromise = p instanceof Promise;
  const late = new Promise((done) => setTimeout(() => done({ timeout: true }), 15000));
  let v;
  r = await Promise.race([p.then((x) => { v = x; return { resolved: str(x) }; }, (e) => ({ rejected: err(e) })), late]);
  steps.push([name, { isPromise, ...r }]);
  return v;
}

const NAMES = Object.getOwnPropertyNames(globalThis).filter((n) => /^(GPU|WGSL)/.test(n)).sort();
function describe(o) {
  return Reflect.ownKeys(o).map((k) => {
    const d = Object.getOwnPropertyDescriptor(o, k);
    const flags = (d.writable ? 'w' : '-') + (d.enumerable ? 'e' : '-') + (d.configurable ? 'c' : '-');
    const kind = d.get || d.set ? `${d.get ? 'get' : ''}${d.set ? 'set' : ''}` : typeof d.value;
    const f = d.get || (typeof d.value === 'function' ? d.value : null);
    // Объект (`prototype`) — только видом: его геттеры под копированием и JSON бросают `Illegal invocation`.
    const v = typeof d.value === 'object' && d.value !== null ? str(d.value) : d.value;
    return [String(k), kind, flags, f ? f.length : v, f ? Function.prototype.toString.call(f) : null];
  });
}
function interfaces() {
  sync('isSecureContext', () => isSecureContext);
  sync('names', () => NAMES);
  sync('navigator.gpu', () => ['gpu' in navigator, typeof navigator.gpu, str(navigator.gpu)]);
  sync('preferred format', () => navigator.gpu && navigator.gpu.getPreferredCanvasFormat());
  sync('same gpu', () => navigator.gpu === navigator.gpu);
  for (const n of NAMES) {
    sync(`interface ${n}`, () => {
      const d = Object.getOwnPropertyDescriptor(globalThis, n), v = globalThis[n];
      const o = { flags: [d.writable, d.enumerable, d.configurable], own: describe(v), type: typeof v };
      if (typeof v === 'function') o.proto = describe(v.prototype).filter((x) => x[0] !== 'constructor');
      return o;
    });
    if (typeof globalThis[n] === 'function' && n !== 'GPUPipelineError' && !/^GPU(Validation|Internal|OutOfMemory)Error$|^GPUUncapturedErrorEvent$/.test(n)) sync(`new ${n}`, () => str(new globalThis[n]()));
  }
}

async function fresh(o) { return navigator.gpu.requestAdapter(o); }
// Имена из перечисления GPUFeatureName: первое, которого у адаптера нет.
const FEATURES = ['texture-compression-astc', 'texture-compression-etc2', 'shader-f16', 'texture-compression-bc', 'subgroups'];

async function device() {
  if (!navigator.gpu) { steps.push(['no navigator.gpu', null]); return; }
  const a = await settle('requestAdapter', () => fresh());
  const first = a === undefined ? null : await fresh();
  if (!first) { steps.push(['no adapter', null]); return; }
  const L = first.limits, absent = FEATURES.find((f) => !first.features.has(f));
  steps.push(['adapter', { vendor: first.info.vendor, architecture: first.info.architecture, absent, maxBufferSize: L.maxBufferSize, maxBindGroups: L.maxBindGroups, minUniform: L.minUniformBufferOffsetAlignment }]);
  const one = async (name, d, before) => {
    const x = await fresh();
    if (before) await before(x);
    const v = await settle(name, () => x.requestDevice(...d));
    if (v) v.destroy();
  };
  const U32 = 4294967295;
  // Привязки: разбор словаря.
  await one('descriptor number', [5]);
  await one('descriptor null', [null]);
  await one('feature not in enum', [{ requiredFeatures: ['bogus'] }]);
  await one('requiredFeatures not iterable', [{ requiredFeatures: 5 }]);
  await one('requiredLimits not object', [{ requiredLimits: 5 }]);
  await one('limit NaN', [{ requiredLimits: { maxBindGroups: NaN } }]);
  await one('limit negative', [{ requiredLimits: { maxBindGroups: -1 } }]);
  await one('limit 2^53', [{ requiredLimits: { maxBufferSize: 2 ** 53 } }]);
  await one('limit null', [{ requiredLimits: { maxBindGroups: null } }]);
  // Проверки Blink.
  await one('limit unknown', [{ requiredLimits: { nope: 1 } }]);
  await one('limit unknown undefined', [{ requiredLimits: { nope: undefined } }]);
  await one('limit undefined', [{ requiredLimits: { maxBindGroups: undefined } }]);
  await one('limit u32 overflow', [{ requiredLimits: { maxBindGroups: U32 + 1 } }]);
  await one('limit u32 max', [{ requiredLimits: { maxBindGroups: U32 } }]);
  await one('limits: unknown, overflow', [{ requiredLimits: { nope: 1, maxBindGroups: U32 } }]);
  await one('limits: overflow, unknown', [{ requiredLimits: { maxBindGroups: U32, nope: 1 } }]);
  await one('feature absent', [{ requiredFeatures: [absent] }]);
  await one('feature absent, limit unknown', [{ requiredFeatures: [absent], requiredLimits: { nope: 1 } }]);
  // Проверки Dawn.
  await one('limit over', [{ requiredLimits: { maxBindGroups: L.maxBindGroups + 1 } }]);
  await one('limit64 over', [{ requiredLimits: { maxBufferSize: L.maxBufferSize + 1 } }]);
  await one('compat limit over', [{ requiredLimits: { maxStorageBuffersInVertexStage: L.maxStorageBuffersInVertexStage + 1 } }]);
  await one('feature absent, limit over', [{ requiredFeatures: [absent], requiredLimits: { maxBindGroups: L.maxBindGroups + 1 } }]);
  await one('limits over: maxTextureDimension1D, maxBindGroups, maxBufferSize', [{ requiredLimits: { maxTextureDimension1D: L.maxTextureDimension1D + 1, maxBindGroups: L.maxBindGroups + 1, maxBufferSize: L.maxBufferSize + 1 } }]);
  await one('alignment lower', [{ requiredLimits: { minUniformBufferOffsetAlignment: L.minUniformBufferOffsetAlignment / 2 } }]);
  await one('alignment not power of two', [{ requiredLimits: { minUniformBufferOffsetAlignment: L.minUniformBufferOffsetAlignment + 1 } }]);
  await one('alignment zero', [{ requiredLimits: { minStorageBufferOffsetAlignment: 0 } }]);
  await one('limit zero', [{ requiredLimits: { maxBindGroups: 0 } }]);
  await one('limits all equal', [{ requiredLimits: Object.fromEntries(Object.keys(Object.getPrototypeOf(L)).filter((k) => typeof L[k] === 'number').map((k) => [k, L[k]])) }]);
  // Повторы у одного адаптера.
  const failed = await fresh();
  await settle('same adapter: limit over', () => failed.requestDevice({ requiredLimits: { maxBindGroups: L.maxBindGroups + 1 } }));
  await settle('same adapter: after failure', () => failed.requestDevice());
  await settle('same adapter: consumed', () => failed.requestDevice());
  await settle('same adapter: consumed, limit over', () => failed.requestDevice({ requiredLimits: { maxBindGroups: L.maxBindGroups + 1 } }));
  await settle('same adapter: consumed, feature absent', () => failed.requestDevice({ requiredFeatures: [absent] }));
  // Получатель.
  await settle('receiver', () => GPUAdapter.prototype.requestDevice.call({}));
  // Порядок завершения.
  const x = await fresh(), order = [];
  const ps = [
    x.requestDevice({ requiredLimits: { maxBindGroups: L.maxBindGroups + 1 } }).then(() => order.push('native ok'), () => order.push('native')),
    x.requestDevice({ requiredFeatures: [absent] }).then(() => order.push('feature ok'), () => order.push('feature')),
    x.requestDevice({ requiredLimits: { nope: 1 } }).then(() => order.push('blink limit ok'), () => order.push('blink limit')),
  ];
  Promise.resolve().then(() => order.push('microtask'));
  order.push('sync end');
  await Promise.all(ps);
  steps.push(['settle order', order]);
}

function colour(bmp) { return bmp && [bmp.width, bmp.height, str(bmp)]; }
function contextCases(make, label) {
  const S = (n, f) => sync(`${label}: ${n}`, f);
  const c = make(20, 10), g = c.getContext('webgpu');
  S('getContext', () => str(g));
  if (!g) return;
  S('same object', () => g === c.getContext('webgpu') && g === c.getContext('webgpu', { alpha: false }));
  S('canvas', () => g.canvas === c);
  for (const t of ['2d', 'webgl', 'webgl2', 'bitmaprenderer', 'experimental-webgl', 'nope', 'WebGPU']) S(`after webgpu ${t}`, () => str(c.getContext(t)));
  for (const t of ['2d', 'webgl', 'webgl2', 'bitmaprenderer']) S(`webgpu after ${t}`, () => { const d = make(4, 4); const k = d.getContext(t); const r = str(d.getContext('webgpu')); const l = k && k.getExtension && k.getExtension('WEBGL_lose_context'); if (l) l.loseContext(); return [str(k), r]; });
  S('getConfiguration', () => g.getConfiguration());
  S('unconfigure', () => String(g.unconfigure()));
  S('getCurrentTexture', () => str(g.getCurrentTexture()));
  S('configure()', () => g.configure());
  S('configure(null)', () => g.configure(null));
  S('configure(5)', () => g.configure(5));
  S('configure({})', () => g.configure({}));
  S('configure device {}', () => g.configure({ device: {}, format: 'bgra8unorm' }));
  S('configure device undefined', () => g.configure({ device: undefined, format: 'bgra8unorm' }));
  S('configure bad format first', () => g.configure({ format: 'nope' }));
  S('configure bad alphaMode, no device', () => g.configure({ alphaMode: 'nope' }));
  S('getters order', () => { const log = []; const d = new Proxy({}, { get(_, k) { log.push(String(k)); return undefined; } }); try { g.configure(d); } catch (e) { log.push(e.message); } return log; });
  S('receiver configure', () => GPUCanvasContext.prototype.configure.call({}, {}));
  S('receiver canvas', () => Object.getOwnPropertyDescriptor(GPUCanvasContext.prototype, 'canvas').get.call({}));
  S('canvas is readonly', () => { g.canvas = 1; return g.canvas === c; });
  S('getCurrentTexture after unconfigure', () => str(g.getCurrentTexture()));
  return [c, g];
}
