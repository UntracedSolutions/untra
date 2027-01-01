//! `scheduler` (`postTask`, `yield`, `TaskController`, `TaskSignal`): порядок задач по
//! приоритетам среди остальных источников, наследование `yield()`, отмена, ошибки. Ответы
//! сняты в Chrome for Testing 157 теми же сценариями (по пять прогонов, окно и воркер).
//!
//! Не проверяются (долги — `crates/dom/SPEC.md`): место `setTimeout(0)` среди задач и порядок
//! отложенных задач с близкими сроками.
#![forbid(unsafe_code)]

use std::sync::Arc;
use untra_page::{LoadOptions, Page, Url};

/// Сценарии: имя — функция, исход — строка.
const SCENARIOS: &str = r##"
const inTask = f => new Promise((r, j) => setTimeout(() => { try { Promise.resolve(f()).then(r, j); } catch (e) { j(e); } }, 1));
const err = e => e && e.name ? `${e.name}: ${e.message}` : String(e);
const busy = ms => { const t = performance.now(); while (performance.now() - t < ms); };
const S = {
  shape() {
    const d = Object.getOwnPropertyDescriptor(globalThis, 'scheduler');
    return [typeof d, d && typeof d.get, d && typeof d.set, d && d.enumerable, d && d.configurable, String(scheduler),
      scheduler === scheduler, Object.getOwnPropertyNames(Scheduler.prototype).join(), Scheduler.prototype.postTask.length,
      Scheduler.prototype.yield.length, TaskController.length, TaskPriorityChangeEvent.length,
      Object.getPrototypeOf(TaskController) === AbortController, Object.getPrototypeOf(TaskSignal) === AbortSignal,
      Object.getOwnPropertyNames(TaskSignal).join(), Object.getOwnPropertyNames(TaskSignal.prototype).join(),
      Object.getOwnPropertyNames(TaskController.prototype).join()].join('|');
  },
  async prio() {
    const o = [], p = (id, priority) => scheduler.postTask(() => o.push(id), { priority });
    await Promise.all([p('B1', 'background'), p('B2', 'background'), p('V1', 'user-visible'), p('V2', 'user-visible'), p('U1', 'user-blocking'), p('U2', 'user-blocking')]);
    return o.join();
  },
  async mixed() {
    const o = [], w = [];
    const push = (id, reg) => w.push(new Promise(r => reg(() => { o.push(id); r(); })));
    await inTask(() => {
      push('bg', f => scheduler.postTask(f, { priority: 'background' }));
      push('v1', f => scheduler.postTask(f));
      push('mc', f => { const c = new MessageChannel(); c.port1.onmessage = f; c.port2.postMessage(1); });
      push('v2', f => scheduler.postTask(f));
      push('ub', f => scheduler.postTask(f, { priority: 'user-blocking' }));
      push('y', f => scheduler.yield().then(f));
      push('mt', f => queueMicrotask(f));
    });
    await Promise.all(w); return o.join();
  },
  async yieldTimers() {
    const o = []; let done; const fin = new Promise(r => done = r);
    await inTask(async () => {
      for (let i = 0; i < 4; i++) setTimeout(() => { o.push('t' + i); if (i === 3) done(); }, 0);
      for (let i = 0; i < 3; i++) { await scheduler.yield(); o.push('y' + i); }
    });
    await fin; return o.join();
  },
  async yieldPost() {
    const out = [];
    const orders = [{}, { priority: 'user-blocking' }, { priority: 'user-visible' }, { priority: 'background' },
      { signal: new TaskController({ priority: 'background' }).signal }, { signal: new TaskController({ priority: 'user-blocking' }).signal, priority: 'background' }];
    for (const opt of orders) {
      const ids = [], t = [];
      t.push(scheduler.postTask(async () => { ids.push('y0'); for (let i = 1; i < 4; i++) { await scheduler.yield(); ids.push('y' + i); } }, opt));
      for (const [k, p] of [['u', 'user-blocking'], ['v', 'user-visible'], ['b', 'background']]) for (const n of [1, 2]) t.push(scheduler.postTask(() => { ids.push(k + n); }, { priority: p }));
      await Promise.all(t); out.push(ids.join());
    }
    return out.join(' / ');
  },
  async bgVsTimerChain() {
    const o = []; let n = 0, done; const fin = new Promise(r => done = r);
    await inTask(() => {
      scheduler.postTask(() => { o.push('bg'); if (n >= 3) done(); }, { priority: 'background' });
      const step = () => { o.push('t' + n); if (++n < 3) setTimeout(step, 0); else if (o.includes('bg')) done(); };
      setTimeout(step, 0);
    });
    await fin; return o.join();
  },
  async setPrio() {
    const o = [], c = new TaskController({ priority: 'background' }), w = [];
    const p = (id, opt) => w.push(scheduler.postTask(() => o.push(id), opt));
    p('c1', { signal: c.signal }); p('v1', {}); p('c2', { signal: c.signal }); p('v2', {}); p('b', { priority: 'background' });
    c.setPriority('user-visible'); p('c3', { signal: c.signal }); p('v3', {});
    await Promise.all(w); const a = o.splice(0).join(); w.length = 0;
    p('c1', { signal: c.signal }); p('v1', {}); p('u1', { priority: 'user-blocking' }); p('c2', { signal: c.signal }); p('u2', { priority: 'user-blocking' });
    c.setPriority('user-blocking'); await Promise.all(w); return a + ' / ' + o.join();
  },
  async yieldSetPrio() {
    const o = [], c = new TaskController({ priority: 'background' }), w = [];
    const p = (id, opt) => w.push(scheduler.postTask(() => o.push(id), opt));
    w.push(scheduler.postTask(async () => { o.push('a0'); await scheduler.yield(); o.push('a1'); p('u', { priority: 'user-blocking' }); p('v', {}); const y = scheduler.yield(); c.setPriority('user-blocking'); await y; o.push('a2'); }, { signal: c.signal }));
    p('b', { priority: 'background' });
    await Promise.all(w); return o.join();
  },
  async delay() {
    const o = [], w = [];
    const push = (id, reg) => w.push(new Promise(r => reg(() => { o.push(id); r(); })));
    await inTask(() => {
      push('p20', f => scheduler.postTask(f, { delay: 20 }));
      push('p20b', f => scheduler.postTask(f, { delay: 20 }));
      push('b10', f => scheduler.postTask(f, { delay: 10, priority: 'background' }));
      push('u30', f => scheduler.postTask(f, { delay: 30, priority: 'user-blocking' }));
      push('v0', f => scheduler.postTask(f)); push('y', f => scheduler.yield().then(f));
      busy(60);
    });
    await Promise.all(w); return o.join();
  },
  async results() {
    const r = [];
    r.push(await scheduler.postTask(() => 7), await scheduler.postTask(async () => { await 0; return 'p'; }), String(await scheduler.yield()));
    r.push(await scheduler.postTask(() => { throw new TypeError('x'); }).catch(err), await scheduler.postTask(() => { throw 5; }).catch(err), await scheduler.postTask(() => Promise.reject('rej')).catch(err));
    r.push(await scheduler.postTask(function () { return String(this === undefined) + arguments.length; }));
    r.push(await scheduler.postTask(function () { 'use strict'; return String(this === undefined) + arguments.length; }));
    return r.join('|');
  },
  async abort() {
    const r = [], c = () => new TaskController();
    let k = c(), ran = false, p = scheduler.postTask(() => { ran = true; }, { signal: k.signal }); k.abort(); r.push(await p.catch(err), ran);
    k = c(); p = scheduler.postTask(() => 1, { signal: k.signal }); k.abort('why'); r.push(await p.catch(err));
    r.push(await scheduler.postTask(() => 1, { signal: k.signal }).catch(err));
    k = c(); r.push(await scheduler.postTask(() => { k.abort(); return 9; }, { signal: k.signal }).catch(err));
    k = c(); r.push(await scheduler.postTask(async () => { await scheduler.postTask(() => k.abort()); return 'async'; }, { signal: k.signal }).catch(err));
    k = c(); r.push(await scheduler.postTask(async () => { const y = scheduler.yield(); k.abort('yy'); return y.then(() => 'ok', e => 'rej ' + err(e)); }, { signal: k.signal }).catch(err));
    k = c(); r.push(await scheduler.postTask(async () => { await 0; k.abort('z1'); try { await scheduler.yield(); return 'ok'; } catch (e) { return 'rej ' + err(e); } }, { signal: k.signal }).catch(err));
    const a = new AbortController(); p = scheduler.postTask(() => 1, { signal: a.signal, delay: 50 }); a.abort(); r.push(await p.catch(err));
    r.push(await scheduler.postTask(() => 1, { signal: AbortSignal.timeout(5), delay: 2000 }).catch(err));
    return r.join('|');
  },
  async abortOrder() {
    const o = [], k = new TaskController();
    k.signal.addEventListener('abort', () => { o.push('ev'); Promise.resolve().then(() => o.push('ev-mt')); });
    const p = scheduler.postTask(() => 1, { signal: k.signal }).catch(() => o.push('rej'));
    k.abort(); o.push('after'); await p; await 0; return o.join();
  },
  async inherit() {
    // Продолжение yield с приоритетом background идёт после user-visible, унаследованный — виден порядком.
    const test = async (how) => {
      const o = []; let done; const fin = new Promise(r => done = r);
      scheduler.postTask(() => how(async () => { const y = scheduler.yield(); scheduler.postTask(() => o.push('v')); scheduler.postTask(() => o.push('u'), { priority: 'user-blocking' }); await y; o.push('y'); scheduler.postTask(() => done(), { priority: 'background' }); }), { priority: 'background' });
      await fin; return o.join('');
    };
    const r = {};
    r.sync = await test(f => f());
    r.await0 = await test(async f => { await 0; await 0; return f(); });
    r.then = await test(f => Promise.resolve().then(f));
    r.micro = await test(f => { queueMicrotask(f); });
    r.yield = await test(async f => { await scheduler.yield(); return f(); });
    r.post = await test(async f => { await scheduler.postTask(() => {}, { priority: 'user-blocking' }); return f(); });
    r.postIn = await test(f => { scheduler.postTask(f, { priority: 'user-blocking' }); });
    r.timer = await test(f => { setTimeout(f, 0); });
    r.timerP = await test(f => new Promise(r => setTimeout(r, 0)).then(f));
    r.mc = await test(f => { const c = new MessageChannel(); c.port1.onmessage = f; c.port2.postMessage(1); });
    r.event = await test(f => { const e = new EventTarget(); e.addEventListener('x', f); e.dispatchEvent(new Event('x')); });
    const settled = new Promise(r => setTimeout(r, 0)); await settled;
    r.settled = await test(f => settled.then(f));
    let res; const outer = new Promise(r => res = r);
    r.outer = await test(f => { outer.then(f); setTimeout(res, 0); });
    r.none = await (async () => { const o = []; const y = scheduler.yield(); scheduler.postTask(() => o.push('v')); const u = scheduler.postTask(() => o.push('u'), { priority: 'user-blocking' }); await y; o.push('y'); await scheduler.postTask(() => {}); return o.join(''); })();
    return Object.entries(r).map(e => e.join('=')).join(' ');
  },
  async leak() {
    // После задачи background состояние не утекает в следующую задачу.
    const o = []; let done; const fin = new Promise(r => done = r);
    scheduler.postTask(() => {}, { priority: 'background' }).then(async () => { const y = scheduler.yield(); scheduler.postTask(() => o.push('v')); await y; o.push('y'); scheduler.postTask(done, { priority: 'background' }); });
    await fin; return o.join('');
  },
  async signals() {
    const r = [], c = new TaskController({ priority: 'background' }), s = c.signal;
    r.push(String(s), s instanceof AbortSignal, s.priority, s.onprioritychange, String(c), new TaskController().signal.priority);
    const any = TaskSignal.any([], { priority: s }), any2 = TaskSignal.any([s], { priority: 'user-blocking' }), any3 = TaskSignal.any([s]);
    r.push(String(any), any.priority, any2.priority, any3.priority);
    const log = []; const L = (n, x) => x.addEventListener('prioritychange', e => log.push(`${n}:${e.constructor.name}:${e.previousPriority}>${e.target.priority}:${e.isTrusted}:${e.bubbles}:${e.cancelable}:${any.priority}`));
    L('s', s); L('any', any); L('any2', any2);
    s.onprioritychange = e => { log.push('on'); try { c.setPriority('background'); } catch (x) { log.push(err(x)); } };
    c.setPriority('user-visible'); log.push('same'); c.setPriority('user-visible');
    c.abort('q'); r.push(any.aborted, any2.aborted, any2.reason, any3.aborted);
    s.onprioritychange = null; c.setPriority('background'); r.push(s.priority, any.priority);
    const e = new TaskPriorityChangeEvent('prioritychange', { previousPriority: 'background', bubbles: true }); r.push(e.previousPriority, e.bubbles, String(e));
    return r.join('|') + ' ## ' + log.join(' ');
  },
  async errors() {
    const r = [], t = f => { try { const v = f(); r.push(v instanceof Promise ? 'promise' : String(v)); return v; } catch (e) { r.push(err(e)); } };
    const a = async f => { try { const v = f(); r.push('P:' + await v.then(x => 'ok ' + x, err)); } catch (e) { r.push('T:' + err(e)); } };
    await a(() => scheduler.postTask()); await a(() => scheduler.postTask(1)); await a(() => scheduler.postTask(() => 1, { priority: 'x' }));
    await a(() => scheduler.postTask(() => 1, { delay: -1 })); await a(() => scheduler.postTask(() => 1, { delay: NaN })); await a(() => scheduler.postTask(() => 1, { signal: 1 })); await a(() => scheduler.postTask(() => 1, { signal: null })); await a(() => scheduler.postTask(() => 1, null)); await a(() => scheduler.postTask(() => 1, { delay: 1.7 }));
    await a(() => Scheduler.prototype.yield.call({})); await a(() => Scheduler.prototype.postTask.call({}, () => 1));
    t(() => new Scheduler()); t(() => new TaskSignal()); t(() => new TaskController({ priority: 'x' })); t(() => new TaskController(1)); t(() => TaskController());
    t(() => new TaskController().setPriority()); t(() => new TaskController().setPriority('x')); t(() => TaskSignal.any()); t(() => TaskSignal.any([1])); t(() => TaskSignal.any([], { priority: 'x' })); t(() => TaskSignal.any([], { priority: new AbortController().signal })); t(() => TaskSignal.any([], { priority: undefined }).priority);
    t(() => new TaskPriorityChangeEvent('x')); t(() => new TaskPriorityChangeEvent('x', {})); t(() => new TaskPriorityChangeEvent('x', { previousPriority: 'y' }));
    t(() => TaskSignal.abort()); t(() => TaskSignal.timeout(5));
    return r.join('\n   ');
  },
  async manyYield() {
    const o = []; let n = 0; await inTask(async () => { setTimeout(() => o.push('t@' + n), 0); while (n < 200) { await scheduler.yield(); n++; } o.push('end'); }); await inTask(() => 0); return o.join();
  },
};
"##;

/// Сценарии с кадрами и простоем — только у окна.
const WINDOW_SCENARIOS: &str = r##"
Object.assign(S, {
  async idle() {
    const o = [], w = []; const push = (id, reg) => w.push(new Promise(r => reg(() => { o.push(id); r(); })));
    await inTask(() => { push('i', f => requestIdleCallback(f)); push('b', f => scheduler.postTask(f, { priority: 'background' })); push('bd', f => scheduler.postTask(f, { priority: 'background', delay: 1 })); });
    await Promise.all(w); return o[0] + ',' + o.length;
  },
  async frames() {
    const f = document.createElement('iframe'); document.body.append(f); const w = f.contentWindow, o = [];
    await Promise.all([scheduler.postTask(() => o.push('out')), w.scheduler.postTask(() => o.push('in')), w.scheduler.postTask(() => o.push('inU'), { priority: 'user-blocking' })]);
    // Наследование чужим окном: у yield вложенного окна — приоритет по умолчанию.
    let done; const fin = new Promise(r => done = r);
    scheduler.postTask(async () => { const y = w.scheduler.yield(); scheduler.postTask(() => o.push('v')); await y; o.push('wy'); scheduler.postTask(done, { priority: 'background' }); }, { priority: 'background' });
    await fin;
    const sch = w.scheduler, DE = w.DOMException; const pend = sch.postTask(() => o.push('never')), py = sch.yield().then(() => o.push('neverY'));
    f.remove();
    for (const m of ['postTask', 'yield']) { let p; try { p = sch[m](() => 1); o.push('ret', p && p.constructor === Promise, await Promise.race([p.then(() => 'ok', e => err(e) + (e instanceof DE)), new Promise(r => setTimeout(r, 50, 'pending'))])); } catch (e) { o.push('throw ' + err(e) + (e instanceof DE) + (e instanceof DOMException)); } }
    await new Promise(r => setTimeout(r, 50)); return o.join();
  },
  async selfDetach() { // колбэк снимает окно своего `scheduler`
    const out = [], later = ms => new Promise(r => setTimeout(r, ms));
    const run = async (name, make, opt) => {
      const f = document.createElement('iframe'); document.body.append(f);
      let seen = 'pending';
      f.contentWindow.scheduler.postTask(() => make(f), opt).then(v => seen = 'ok ' + v, e => seen = 'rej ' + err(e));
      await later(40); if (f.isConnected) { f.remove(); await later(40); }
      out.push(name + ':' + seen);
    };
    await run('return', f => { f.remove(); return 1; });
    await run('throw', f => { f.remove(); throw new Error('x'); });
    await run('resolved', f => { f.remove(); return Promise.resolve(2); });
    await run('rejected', f => { f.remove(); return Promise.reject(new Error('y')); });
    await run('pending', f => { f.remove(); return later(5).then(() => 3); });
    await run('laterGone', f => later(5).then(() => { f.remove(); return 4; }));
    await run('asyncGone', async f => { await null; f.remove(); return 5; });
    await run('kept', f => 6);
    const c = new TaskController();
    await run('abort', f => { f.remove(); c.abort('z'); return 7; }, { signal: c.signal });
    return out.join();
  },
  async raf() { // цепочки postTask по 5 мс: через сколько мс и задач прошёл кадр
    const out = [];
    for (const priority of ['user-blocking', 'user-visible', 'background']) {
      await new Promise(r => requestAnimationFrame(() => setTimeout(r, 0)));
      let n = 0, raf = -1; const t0 = performance.now(); requestAnimationFrame(() => { raf = n; });
      while (n < 60) { await scheduler.postTask(() => { busy(5); n++; }, { priority }); if (raf >= 0) break; }
      out.push(`${priority}:${raf}`);
    }
    return out.join(' ');
  },
  async attrs() { const s = scheduler; globalThis.scheduler = 5; const r = [globalThis.scheduler]; delete globalThis.scheduler; r.push(typeof globalThis.scheduler, s === globalThis.scheduler); return r.join(); },
});
"##;

/// Ответы, одинаковые у окна и воркера.
const COMMON: &[(&str, &str)] = &[
    ("prio", r#"U1,U2,V1,V2,B1,B2"#),
    ("mixed", r#"mt,ub,y,v1,mc,v2,bg"#),
    ("yieldTimers", r#"y0,y1,y2,t0,t1,t2,t3"#),
    ("yieldPost", r#"u1,u2,y0,y1,y2,y3,v1,v2,b1,b2 / y0,y1,y2,y3,u1,u2,v1,v2,b1,b2 / u1,u2,y0,y1,y2,y3,v1,v2,b1,b2 / u1,u2,v1,v2,y0,y1,y2,y3,b1,b2 / u1,u2,v1,v2,y0,y1,y2,y3,b1,b2 / u1,u2,v1,v2,y0,y1,y2,y3,b1,b2"#),
    ("bgVsTimerChain", r#"t0,t1,t2,bg"#),
    ("setPrio", r#"c1,v1,c2,v2,c3,v3,b / c1,u1,c2,u2,v1"#),
    ("yieldSetPrio", r#"a0,a1,a2,u,v,b"#),
    ("delay", r#"u30,y,v0,p20,p20b,b10"#),
    ("results", r#"7|p|undefined|TypeError: x|5|rej|false0|true0"#),
    ("abort", r#"AbortError: signal is aborted without reason|false|why|why|AbortError: signal is aborted without reason|async|yy|z1|AbortError: signal is aborted without reason|TimeoutError: signal timed out"#),
    ("abortOrder", r#"ev,after,rej,ev-mt"#),
    ("inherit", r#"sync=uvy await0=uvy then=uvy micro=uvy yield=uvy post=uvy postIn=yuv timer=uyv timerP=uvy mc=uyv event=uvy settled=uvy outer=uvy none=uyv"#),
    ("leak", r#"yv"#),
    ("signals", r#"[object TaskSignal]|true|background||[object TaskController]|user-visible|[object TaskSignal]|background|user-blocking|user-visible|false|true|q|true|background|background|background|true|[object TaskPriorityChangeEvent] ## s:TaskPriorityChangeEvent:background>user-visible:true:false:false:background on NotAllowedError: Failed to execute 'setPriority' on 'TaskController': Cannot change priority when a prioritychange event is in progress. any:TaskPriorityChangeEvent:background>user-visible:true:false:false:user-visible same s:TaskPriorityChangeEvent:user-visible>background:true:false:false:user-visible any:TaskPriorityChangeEvent:user-visible>background:true:false:false:background"#),
    ("errors", r#"P:TypeError: Failed to execute 'postTask' on 'Scheduler': 1 argument required, but only 0 present.
   P:TypeError: Failed to execute 'postTask' on 'Scheduler': parameter 1 is not of type 'Function'.
   P:TypeError: Failed to execute 'postTask' on 'Scheduler': Failed to read the 'priority' property from 'SchedulerPostTaskOptions': The provided value 'x' is not a valid enum value of type TaskPriority.
   P:TypeError: Failed to execute 'postTask' on 'Scheduler': Failed to read the 'delay' property from 'SchedulerPostTaskOptions': Value is outside the 'unsigned long long' value range.
   P:TypeError: Failed to execute 'postTask' on 'Scheduler': Failed to read the 'delay' property from 'SchedulerPostTaskOptions': Value is not of type 'unsigned long long'.
   P:TypeError: Failed to execute 'postTask' on 'Scheduler': Failed to read the 'signal' property from 'SchedulerPostTaskOptions': Failed to convert value to 'AbortSignal'.
   P:TypeError: Failed to execute 'postTask' on 'Scheduler': Failed to read the 'signal' property from 'SchedulerPostTaskOptions': Failed to convert value to 'AbortSignal'.
   P:ok 1
   P:ok 1
   P:TypeError: Failed to execute 'yield' on 'Scheduler': Illegal invocation
   P:TypeError: Failed to execute 'postTask' on 'Scheduler': Illegal invocation
   TypeError: Failed to construct 'Scheduler': Illegal constructor
   TypeError: Failed to construct 'TaskSignal': Illegal constructor
   TypeError: Failed to construct 'TaskController': Failed to read the 'priority' property from 'TaskControllerInit': The provided value 'x' is not a valid enum value of type TaskPriority.
   TypeError: Failed to construct 'TaskController': The provided value is not of type 'TaskControllerInit'.
   TypeError: Failed to construct 'TaskController': Please use the 'new' operator, this DOM object constructor cannot be called as a function.
   TypeError: Failed to execute 'setPriority' on 'TaskController': 1 argument required, but only 0 present.
   TypeError: Failed to execute 'setPriority' on 'TaskController': The provided value 'x' is not a valid enum value of type TaskPriority.
   TypeError: Failed to execute 'any' on 'TaskSignal': 1 argument required, but only 0 present.
   TypeError: Failed to execute 'any' on 'TaskSignal': Failed to convert value to 'AbortSignal'.
   TypeError: Failed to execute 'any' on 'TaskSignal': Failed to read the 'priority' property from 'TaskSignalAnyInit': The provided value 'x' is not a valid enum value of type TaskPriority.
   TypeError: Failed to execute 'any' on 'TaskSignal': Failed to read the 'priority' property from 'TaskSignalAnyInit': The provided value '[object AbortSignal]' is not a valid enum value of type TaskPriority.
   user-visible
   TypeError: Failed to construct 'TaskPriorityChangeEvent': 2 arguments required, but only 1 present.
   TypeError: Failed to construct 'TaskPriorityChangeEvent': Failed to read the 'previousPriority' property from 'TaskPriorityChangeEventInit': Required member is undefined.
   TypeError: Failed to construct 'TaskPriorityChangeEvent': Failed to read the 'previousPriority' property from 'TaskPriorityChangeEventInit': The provided value 'y' is not a valid enum value of type TaskPriority.
   [object AbortSignal]
   [object AbortSignal]"#),
    ("manyYield", r#"end,t@200"#),
];

const WINDOW: &[(&str, &str)] = &[
    ("shape", r#"object|function|function|true|true|[object Scheduler]|true|postTask,yield,constructor|1|0|0|2|true|true|length,name,prototype,any|priority,onprioritychange,constructor|setPriority,constructor"#),
    ("idle", r#"b,3"#),
    ("frames", r#"inU,out,in,wy,v,ret,false,NotSupportedError: Failed to execute 'postTask' on 'Scheduler': Current window is detachedtrue,ret,false,NotSupportedError: Failed to execute 'yield' on 'Scheduler': Current window is detachedtrue"#),
    ("selfDetach", r#"return:pending,throw:pending,resolved:pending,rejected:pending,pending:pending,laterGone:ok 4,asyncGone:pending,kept:ok 6,abort:pending"#),
    ("attrs", r#"5,undefined,false"#),
];

/// Сценарий `raf`: через сколько задач по 5 мс проходит кадр. Исход Chrome зависит от фазы
/// кадра, поэтому здесь крайние значения 45 прогонов, а не одно число.
const RAF: &[(&str, std::ops::RangeInclusive<i32>)] =
    &[("user-blocking", 3..=20), ("user-visible", 0..=4), ("background", 1..=4)];

/// У воркера `scheduler` — аксессор прототипа, собственного свойства нет.
const WORKER_SHAPE: &str = r#"undefined|||||[object Scheduler]|true|postTask,yield,constructor|1|0|0|2|true|true|length,name,prototype,any|priority,onprioritychange,constructor|setPriority,constructor"#;

/// Частота экрана — как у Chrome, снявшего ответы: 60 Гц (без неё кадров нет).
fn load() -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let mut profile = untra_profile::load(text).expect("пример профиля");
    profile.screen.refresh_rate = Some(60.0);
    let opts = LoadOptions {
        url: Some(Url::parse("https://a.test/").expect("URL")),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    Page::load_with(b"<!DOCTYPE html><body>", opts).expect("загрузка")
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Все расхождения разом: `call` — выражение по имени сценария.
fn check(p: &mut Page, cases: &[(&str, &str)], call: impl Fn(&str) -> String) {
    let mut bad = Vec::new();
    for (name, want) in cases {
        let got = ev(p, &call(name));
        if got != *want {
            bad.push(format!("{name}\n  Chrome: {want}\n  Untra:  {got}"));
        }
    }
    assert!(bad.is_empty(), "расхождения:\n{}", bad.join("\n"));
}

#[test]
fn window_scenarios() {
    let mut p = load();
    ev(&mut p, &format!("(0, eval)({:?} + '; globalThis.S = S'); 0", format!("{SCENARIOS}{WINDOW_SCENARIOS}")));
    check(&mut p, COMMON, |name| format!("S.{name}()"));
    check(&mut p, WINDOW, |name| format!("S.{name}()"));
}

#[test]
fn frame_among_task_chains() {
    let mut p = load();
    ev(&mut p, &format!("(0, eval)({:?} + '; globalThis.S = S'); 0", format!("{SCENARIOS}{WINDOW_SCENARIOS}")));
    let got = ev(&mut p, "S.raf()");
    let counts: Vec<(&str, i32)> =
        got.split(' ').filter_map(|s| s.split_once(':')).filter_map(|(k, v)| Some((k, v.parse().ok()?))).collect();
    assert_eq!(counts.len(), RAF.len(), "исход: {got}");
    for ((name, n), (want, range)) in counts.iter().zip(RAF) {
        assert!(name == want && range.contains(n), "{want}: Chrome {range:?}, Untra {got}");
    }
}

#[test]
fn worker_scenarios() {
    let mut p = load();
    let script = format!("{SCENARIOS}onmessage = async e => {{ try {{ postMessage(await S[e.data]()); }} catch (x) {{ postMessage(String(x)); }} }};");
    ev(
        &mut p,
        &format!(
            "globalThis.w = new Worker(URL.createObjectURL(new Blob([{script:?}])));
             globalThis.ask = name => new Promise(r => {{ w.onmessage = e => r(e.data); w.onerror = e => r('onerror ' + e.message); w.postMessage(name); }}); 0"
        ),
    );
    check(&mut p, COMMON, |name| format!("ask('{name}')"));
    check(&mut p, &[("shape", WORKER_SHAPE)], |name| format!("ask('{name}')"));
}
