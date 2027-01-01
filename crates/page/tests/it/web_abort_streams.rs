//! Связь Streams с настоящим `AbortSignal` (`untra_dom::StreamSignals`, ставится окном):
//! `pipeTo({signal})`, сигнал контроллера `WritableStream`, снятие алгоритма прерывания.
//! Ожидания сверены с Chrome 157.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;
use untra_dom::{AbortSignal, StreamSignals};
use untra_js::{AnyGc, JsFunction, JsValue, Scope};
use untra_page::{LoadOptions, Page, RunLimits, Url};
use untra_web::{AbortSignals, set_abort_signals};

fn load() -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html>", opts).expect("загрузка");
    run(&mut p);
    p
}

fn run(p: &mut Page) {
    p.run_until_idle(RunLimits {
        max_tasks: 1000,
        max_time: Duration::from_millis(0),
    });
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn settle(p: &mut Page, src: &str) -> String {
    let started = ev(p, &format!("globalThis.out = []; {src}; 'ok'"));
    assert_eq!(started, "ok");
    run(p);
    ev(p, "JSON.stringify(out)")
}

/// Срыв сигнала во время перекачки: события сигналов, `abort` приёмника и `cancel` источника
/// с той же причиной, отказ перекачки — ею же, потоки отпущены.
#[test]
fn pipe_to_aborted_by_controller() {
    let mut p = load();
    let r = settle(
        &mut p,
        "const c = new AbortController(); let wctl;
         const rs = new ReadableStream({ cancel(r) { out.push(['cancel', r === c.signal.reason]); } });
         const ws = new WritableStream({ start(ctl) { wctl = ctl; },
             abort(r) { out.push(['abort', r.name, wctl.signal.aborted, wctl.signal.reason === r, r === c.signal.reason]); } });
         out.push([String(wctl.signal), wctl.signal.aborted]);
         wctl.signal.onabort = () => out.push('wevent');
         c.signal.addEventListener('abort', () => out.push('event'));
         rs.pipeTo(ws, { signal: c.signal }).then(() => out.push('done'),
             e => out.push(['fail', e.name, e === c.signal.reason, rs.locked, ws.locked]));
         c.abort();
         out.push('sync')",
    );
    assert_eq!(
        r,
        r#"[["[object AbortSignal]",false],"event","sync","wevent",["abort","AbortError",true,true,true],["cancel",true],["fail","AbortError",true,false,false]]"#
    );
}

/// Уже прерванный сигнал — отказ его причиной; `ws.abort(reason)` прерывает сигнал контроллера
/// (порядок реакций — как в Chrome 157).
#[test]
fn pipe_to_pre_aborted_and_controller_signal() {
    let mut p = load();
    let r = settle(
        &mut p,
        "const c = new AbortController(); c.abort('pre');
         new ReadableStream().pipeTo(new WritableStream(), { signal: c.signal }).catch(e => out.push(['pre', e]));
         let wctl; const ws = new WritableStream({ start(ctl) { wctl = ctl; } });
         ws.abort('why').then(() => out.push(['ws', wctl.signal.aborted, wctl.signal.reason]))",
    );
    assert_eq!(r, r#"[["ws",true,"why"],["pre","pre"]]"#);
}

type Log = Rc<RefCell<Vec<String>>>;

/// Настоящая связь, к каждому алгоритму перекачки добавляющая «зонд» — функцию `probe` из
/// свойства сигнала; снятие алгоритма снимает и зонд. Так снятие видно из JS.
struct Spy {
    log: Log,
    probes: RefCell<Vec<(u64, u64)>>,
}

impl AbortSignals for Spy {
    fn create<'s>(&self, cx: &mut Scope<'s, '_>) -> Option<JsValue<'s>> {
        StreamSignals.create(cx)
    }

    fn abort<'s>(&self, cx: &mut Scope<'s, '_>, signal: JsValue<'s>, reason: JsValue<'s>) {
        StreamSignals.abort(cx, signal, reason);
    }

    fn aborted<'s>(&self, cx: &mut Scope<'s, '_>, signal: AnyGc<'s>) -> Option<JsValue<'s>> {
        StreamSignals.aborted(cx, signal)
    }

    fn on_abort<'s>(&self, cx: &mut Scope<'s, '_>, signal: AnyGc<'s>, algorithm: JsFunction<'s>) -> u64 {
        let id = StreamSignals.on_abort(cx, signal, algorithm);
        let s = signal.downcast::<AbortSignal>().expect("сигнал");
        let probe = untra_js::to_js(cx, s).get(cx, "probe").ok().and_then(JsValue::as_function);
        if let Some(probe) = probe {
            let pid = StreamSignals.on_abort(cx, signal, probe);
            self.probes.borrow_mut().push((id, pid));
        }
        self.log.borrow_mut().push(format!("add {id}"));
        id
    }

    fn signal_value<'s>(&self, cx: &mut Scope<'s, '_>, signal: AnyGc<'s>) -> Option<JsValue<'s>> {
        StreamSignals.signal_value(cx, signal)
    }

    fn dependent<'s>(&self, cx: &mut Scope<'s, '_>, sources: Vec<AnyGc<'s>>) -> Option<JsValue<'s>> {
        StreamSignals.dependent(cx, sources)
    }

    fn remove_abort<'s>(&self, cx: &mut Scope<'s, '_>, signal: JsValue<'s>, id: u64) {
        StreamSignals.remove_abort(cx, signal, id);
        for &(_, pid) in self.probes.borrow().iter().filter(|(a, _)| *a == id) {
            StreamSignals.remove_abort(cx, signal, pid);
        }
        self.log.borrow_mut().push(format!("remove {id}"));
    }
}

/// Завершённая перекачка снимает свой алгоритм: поздний срыв его не вызывает; у незавершённой
/// алгоритм вызывается с причиной сигнала (вне зонда порядок — как в Chrome 157).
#[test]
fn pipe_to_finish_removes_real_algorithm() {
    let mut p = load();
    let log = Log::default();
    set_abort_signals(Rc::new(Spy { log: log.clone(), probes: RefCell::default() }));
    let r = settle(
        &mut p,
        "const c1 = new AbortController(), c2 = new AbortController();
         c1.signal.probe = r => out.push(['probe1', r]);
         c2.signal.probe = r => out.push(['probe2', r]);
         const rs = new ReadableStream({ start(k) { k.enqueue('x'); k.close(); } });
         rs.pipeTo(new WritableStream({ write(x) { out.push(['w', x]); } }), { signal: c1.signal })
             .then(() => { out.push('done'); c1.abort('late'); out.push([c1.signal.aborted, rs.locked]); });
         new ReadableStream().pipeTo(new WritableStream(), { signal: c2.signal }).catch(e => out.push(['fail2', e]));
         Promise.resolve().then(() => c2.abort('now'))",
    );
    assert_eq!(r, r#"[["w","x"],["probe2","now"],["fail2","now"],"done",[true,false]]"#);
    // Каждая перекачка добавила алгоритм и сняла его, завершившись.
    let log = log.borrow();
    let ids = |k: &str| {
        let mut v: Vec<&str> = log.iter().filter_map(|l| l.strip_prefix(k)).collect();
        v.sort_unstable();
        v
    };
    assert_eq!(log.len(), 4, "{log:?}");
    assert_eq!(ids("add "), ids("remove "), "{log:?}");
}
