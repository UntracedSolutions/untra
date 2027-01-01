//! `PerformanceObserver` (Blink `core/timing/performance_observer.cc`): форма, ошибки `observe`,
//! очередь, доставка, запись навигации после `load`, `visibility-state`, воркер. Ожидания сняты
//! с Chrome for Testing 157 теми же страницами.

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, Url};

/// Ответы подресурсов — за тестом.
#[derive(Default)]
struct Held(Mutex<Vec<(Request, Reply)>>);

impl ResourceLoader for Held {
    fn start(&self, request: Request, reply: Reply) {
        self.0.lock().unwrap().push((request, reply));
    }
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
}

fn load(html: &str) -> Page {
    load_with(html, None)
}

fn load_with(html: &str, loader: Option<Arc<dyn ResourceLoader>>) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let opts = LoadOptions {
        url: Some(Url::parse("https://a.test/").expect("URL теста")),
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
        loader,
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    p
}

/// Страница `html` кладёт итог в `window.out`.
fn check(html: &str, want: &str) -> Page {
    let mut p = load(html);
    let got = p.evaluate("String(window.out)").unwrap_or_else(|e| format!("ошибка: {e}"));
    assert_eq!(got, want);
    p
}

/// Предупреждения консоли страницы и её воркеров.
fn warnings(p: &Page) -> Vec<String> {
    p.console_log().into_iter().filter(|m| m.level == "warning").map(|m| m.text).collect()
}

const SHAPE: &str = r#"<!DOCTYPE html><iframe id=f></iframe><script>
const PO = PerformanceObserver, d = Object.getOwnPropertyDescriptor(PO, 'supportedEntryTypes');
const t = g => { try { return String(g()); } catch (e) { return e.name + ': ' + e.message; } };
window.out = [
  PO.supportedEntryTypes.join(),
  [PO.supportedEntryTypes === PO.supportedEntryTypes, Object.isFrozen(PO.supportedEntryTypes),
   d.enumerable, d.configurable, typeof d.set, d.get.name, PO.length, PO.prototype.observe.length].join(),
  [f.contentWindow.PerformanceObserver.supportedEntryTypes instanceof f.contentWindow.Array,
   f.contentWindow.PerformanceObserver.supportedEntryTypes !== PO.supportedEntryTypes].join(),
  t(() => new PO()), t(() => new PO({})), t(() => PO(() => {})), t(() => new PerformanceObserverEntryList()),
  t(() => new PO(() => {})),
].join('\n');
</script>"#;

#[test]
fn shape_and_constructor() {
    check(
        SHAPE,
        "element,event,first-input,interaction-contentful-paint,largest-contentful-paint,layout-shift,long-animation-frame,longtask,mark,measure,navigation,paint,resource,soft-navigation,visibility-state
true,true,true,true,undefined,get supportedEntryTypes,1,0
true,true
TypeError: Failed to construct 'PerformanceObserver': 1 argument required, but only 0 present.
TypeError: Failed to construct 'PerformanceObserver': parameter 1 is not of type 'Function'.
TypeError: Failed to construct 'PerformanceObserver': Please use the 'new' operator, this DOM object constructor cannot be called as a function.
TypeError: Failed to construct 'PerformanceObserverEntryList': Illegal constructor
[object PerformanceObserver]",
    );
}

const ERRORS: &str = r#"<!DOCTYPE html><script>
const t = (...list) => { const o = new PerformanceObserver(() => {}); try { for (const i of list) i === 0 ? o.disconnect() : o.observe(i); return 'ok'; }
  catch (e) { return [e.name, e.code, e.message].join('|'); } };
window.out = [
  t(undefined), t({buffered: true}), t({entryTypes: ['mark'], type: 'mark'}),
  t({type: 'mark'}, {entryTypes: ['mark']}), t({entryTypes: ['mark']}, {type: 'mark'}),
  t({type: 'mark'}, 0, {entryTypes: ['mark']}), t({type: 'zzz1'}, {entryTypes: ['mark']}),
  t({entryTypes: []}), t({entryTypes: ['zzz2', 'Mark'], buffered: true}), t({entryTypes: ['zzz3', 'mark']}),
  t({entryTypes: ['mark'], buffered: true}), t({entryTypes: ['mark'], durationThreshold: 20}),
  t({entryTypes: ['mark'], buffered: false}),
].join('\n');
</script>"#;

#[test]
fn observe_errors_and_warnings() {
    const PRE: &str = "Failed to execute 'observe' on 'PerformanceObserver': ";
    let to_entry_types = format!("InvalidModificationError|13|{PRE}This PerformanceObserver has performed observe({{type:...}}, therefore it cannot perform observe({{entryTypes:...}})");
    let want = [
        format!("TypeError||{PRE}An observe() call must include either entryTypes or type arguments."),
        format!("TypeError||{PRE}An observe() call must include either entryTypes or type arguments."),
        format!("TypeError||{PRE}An observe() call must not include both entryTypes and type arguments."),
        to_entry_types.clone(),
        format!("InvalidModificationError|13|{PRE}This observer has performed observe({{entryTypes:...}}, therefore it cannot perform observe({{type:...}})"),
        to_entry_types.clone(),
        to_entry_types,
        ["ok"; 6].join("\n"),
    ];
    let p = check(ERRORS, &want.join("\n"));
    let unsupported = |t: &str| format!("The entry type '{t}' does not exist or isn't supported.");
    let buffered = "The PerformanceObserver does not support buffered flag with the entryTypes argument.";
    assert_eq!(
        warnings(&p),
        [unsupported("zzz1"), unsupported("zzz2"), unsupported("Mark"), unsupported("zzz3"), buffered.into(), buffered.into()]
    );
}

const QUEUE: &str = r#"<!DOCTYPE html><script>
const o = () => new PerformanceObserver(() => {}), names = x => x.takeRecords().map(e => e.name).join();
const a = o(), b = o(), c = o(), d = o(), r = [];
a.observe({type: 'mark'}); b.observe({entryTypes: ['mark']}); b.observe({entryTypes: ['measure']});
c.observe({type: 'mark'}); c.observe({type: 'measure'});
performance.mark('x', {startTime: 5}); performance.mark('y', {startTime: 3}); performance.measure('m');
r.push(names(a), names(a), names(b), names(c));
performance.mark('z', {startTime: 4}); c.disconnect(); r.push(names(c));
d.observe({type: 'mark'}); performance.mark('w', {startTime: 3}); d.observe({type: 'mark', buffered: true}); r.push(names(d));
d.observe({type: 'visibility-state', buffered: true}); d.observe({type: 'navigation', buffered: true}); r.push(names(d).replace(location.href, 'url'));
window.out = r.join('|');
</script>"#;

/// `takeRecords` — в порядке поступления; `buffered` добавляет записи буфера и сортирует очередь;
/// `entryTypes` фильтр заменяет, `type` — дополняет.
#[test]
fn take_records_and_filters() {
    check(QUEUE, "x,y||m|x,y,m||y,w,w,z,x|url,visible");
}

const DELIVERY: &str = r#"<!DOCTYPE html><script>
const ev = [], brief = l => l.getEntries().map(e => e.name).join();
const a = new PerformanceObserver(function (l, ob, opt) {
  ev.push(['A', this === a && ob === a, arguments.length, JSON.stringify(opt), brief(l), l.getEntriesByType('mark').length,
    l.getEntriesByName('y').length, l.getEntriesByName('y', 'measure').length, l.getEntries() !== l.getEntries(),
    l.getEntries()[0] === l.getEntries()[0]].join());
  if (brief(l) === 'z') performance.mark('again');
});
const b = new PerformanceObserver((l, ob, opt) => ev.push(['B', JSON.stringify(opt), brief(l)].join()));
const thrower = new PerformanceObserver(() => { throw new Error('boom'); });
const taken = new PerformanceObserver(() => ev.push('taken')), dropped = new PerformanceObserver(l => ev.push('dropped ' + brief(l)));
addEventListener('error', e => ev.push(e.message));
b.observe({entryTypes: ['measure', 'mark']}); a.observe({type: 'mark'});
thrower.observe({type: 'mark'}); taken.observe({type: 'mark'}); dropped.observe({type: 'mark'});
performance.mark('x', {startTime: 9}); performance.mark('y', {startTime: 2});
taken.takeRecords(); dropped.disconnect(); dropped.observe({type: 'mark'});
Promise.resolve().then(() => ev.push('micro')); ev.push('sync');
setTimeout(() => { thrower.disconnect(); taken.disconnect(); dropped.disconnect(); performance.mark('z'); }, 50);
setTimeout(() => { a.disconnect(); performance.mark('last'); }, 100);
setTimeout(() => { window.out = ev.join('\n'); }, 200);
</script>"#;

/// Доставка задачей после микрозадач, наблюдатели — в порядке активации (у записи — порядка
/// регистрации); `droppedEntriesCount` — только после `observe`.
#[test]
fn delivery() {
    check(
        DELIVERY,
        r#"sync
micro
B,{"droppedEntriesCount":0},y,x
A,true,3,{"droppedEntriesCount":0},y,x,2,1,0,true,true
Uncaught Error: boom
B,{},z
A,true,3,{},z,1,0,0,true,true
B,{},again
A,true,3,{},again,1,0,0,true,true
B,{},last"#,
    );
}

const LOAD: &str = r#"<!DOCTYPE html><img src="/held.png"><script>
const ev = [], nav = l => l.getEntries().map(e => e.entryType + (e.loadEventEnd > 0 && e.duration === e.loadEventEnd)).join();
new PerformanceObserver(l => ev.push('plain ' + nav(l))).observe({type: 'navigation'});
new PerformanceObserver(l => ev.push('buffered ' + nav(l))).observe({type: 'navigation', buffered: true});
addEventListener('load', () => { ev.push('load'); Promise.resolve().then(() => ev.push('micro')); });
addEventListener('load', () => setTimeout(() => { window.out = ev.join('\n'); }, 100));
</script>"#;

/// Запись навигации — наблюдателям после `loadEventEnd`; буферному — ещё и во время загрузки
/// (`load` ждёт картинку), пока `loadEventEnd` = 0.
#[test]
fn navigation_after_load() {
    let held = Arc::new(Held::default());
    let mut p = load_with(LOAD, Some(held.clone()));
    assert_eq!(p.evaluate("ev.join()").expect("журнал"), "buffered navigationfalse");
    let replies: Vec<_> = held.0.lock().unwrap().drain(..).collect();
    assert_eq!(replies.len(), 1, "запрос картинки");
    for (request, reply) in replies {
        reply.send(Ok(Response {
            nav: None,
            status: 404,
            status_text: String::new(),
            headers: vec![],
            body: vec![],
            url: request.url,
            redirects: vec![],
            tainting: Default::default(),
        }));
    }
    idle(&mut p);
    assert_eq!(
        p.evaluate("out").expect("итог"),
        "buffered navigationfalse\nload\nmicro\nplain navigationtrue\nbuffered navigationtrue"
    );
}

const VISIBILITY: &str = r#"<!DOCTYPE html><script>
onload = () => {
  const f = document.createElement('iframe'); document.body.append(f); const w = f.contentWindow;
  const show = w => w.performance.getEntriesByType('visibility-state').map(e => [e, e.name, e.startTime, e.duration,
    e instanceof w.VisibilityStateEntry, e instanceof w.PerformanceEntry].join()).join();
  const r = [show(window), show(w), performance.getEntries().map(e => e.entryType).filter(t => t === 'navigation' || t === 'visibility-state').join()];
  const o = new w.PerformanceObserver(() => r.push('gone')); o.observe({type: 'mark'}); w.performance.mark('q'); f.remove();
  o.observe({type: 'mark'}); r.push(o.takeRecords().length);
  const s = new PerformanceObserver(l => { r.push(l.getEntries().map(e => e.name).join()); });
  s.observe({type: 'visibility-state', buffered: true});
  setTimeout(() => { window.out = r.join('\n'); }, 100);
};
</script>"#;

#[test]
fn visibility_state_and_removed_frame() {
    check(
        VISIBILITY,
        "[object VisibilityStateEntry],visible,0,0,true,true
[object VisibilityStateEntry],visible,0,0,true,true
navigation,visibility-state
1
visible",
    );
}

const WORKER: &str = r#"<!DOCTYPE html><script>
const src = `const r = [PerformanceObserver.supportedEntryTypes.join(), typeof VisibilityStateEntry];
performance.mark('old');
const o = new PerformanceObserver((l, ob, opt) => {
  r.push([ob === o, JSON.stringify(opt), l.getEntries().map(e => e.name)].join()); postMessage(r.join('|'));
});
o.observe({type: 'navigation'}); o.observe({type: 'mark', buffered: true}); performance.mark('new');`;
const w = new Worker(URL.createObjectURL(new Blob([src], {type: 'text/javascript'})));
w.onmessage = e => { window.out = e.data; };
</script>"#;

#[test]
fn worker_observer() {
    let p = check(WORKER, "mark,measure,resource|undefined|true,{\"droppedEntriesCount\":0},old,new");
    assert_eq!(warnings(&p), ["The entry type 'navigation' does not exist or isn't supported."]);
}
