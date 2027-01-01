#![forbid(unsafe_code)]
//! Сторож отбросил очередь микрозадач с первого JS (`untra-js-core` SPEC, «Сторож»): ждавшие
//! нативной микрозадачи (наблюдатели, `slotchange`, резервная очередь реакций, `finish` анимации,
//! обновление `img`, конец активности транзакции) встают в очередь снова. Записи и реакции,
//! накопленные до прерывания, не теряются: Blink `active_mutation_observers_`,
//! `active_slot_change_list_` и `backup_queue_` чистит только сама доставка.

use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, RunOutcome, Url};

fn page(body: &str) -> Page {
    crate::testfonts::setup();
    let opts = LoadOptions {
        virtual_time: true,
        script_timeout: Some(Duration::from_millis(300)),
        url: Some(Url::parse("https://example.test/").expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    let html = format!("<!DOCTYPE html><body><script>globalThis.log = [];</script>{body}");
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    p
}

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(5) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

/// Задача страницы.
fn task(p: &mut Page, src: &str) {
    p.evaluate(&format!("setTimeout(() => {{ {src} }}); 0")).expect("постановка задачи");
    idle(p);
}

/// Журнал с прошлого вызова.
fn log(p: &mut Page) -> String {
    p.evaluate("log.splice(0).join(' ')").unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// JS в очереди раньше нативной микрозадачи: сторож отбрасывает её, не исполнив.
const JS_FIRST: &str = "Promise.resolve().then(() => log.push('lost'));";

const OBSERVED: &str = "<div id=h><b id=b></b></div><script>
    const r = h.attachShadow({ mode: 'open' });
    r.innerHTML = '<slot id=s name=x></slot>';
    r.firstChild.addEventListener('slotchange', () => log.push('slotchange'));
    new MutationObserver(l => log.push('mo:' + l.map(x => x.target.id + x.attributeName))).observe(b, { attributes: true });
    </script>";

/// Доставка стоит до первого JS: начата под прерыванием и закончена, её колбэки не идут.
#[test]
fn observer_and_slotchange_after_started_delivery() {
    let mut p = page(OBSERVED);
    task(&mut p, "b.slot = 'x'; for (;;);");
    assert_eq!(log(&mut p), "");
    task(&mut p, "b.slot = ''; b.title = 't';");
    assert_eq!(log(&mut p), "mo:bslot,btitle slotchange");
}

/// Доставка стоит за JS и отброшена: прежние записи приходят вместе с новыми, `slotchange`
/// ждавшего слота — один раз. Повторное прерывание — так же.
#[test]
fn observer_and_slotchange_after_dropped_delivery() {
    let mut p = page(OBSERVED);
    task(&mut p, &format!("{JS_FIRST} b.slot = 'x'; for (;;);"));
    assert_eq!(log(&mut p), "");
    task(&mut p, &format!("{JS_FIRST} b.slot = ''; for (;;);"));
    assert_eq!(log(&mut p), "");
    task(&mut p, "b.slot = 'x';");
    assert_eq!(log(&mut p), "mo:bslot,bslot,bslot slotchange");
    task(&mut p, "b.slot = ''; Promise.resolve().then(() => log.push('then'));");
    assert_eq!(log(&mut p), "mo:bslot slotchange then");
}

/// Будит доставку и другой наблюдатель; порядок — по созданию, каждый — один раз.
#[test]
fn other_observer_resumes_delivery() {
    let mut p = page(
        "<i id=a></i><i id=b></i><script>for (const e of [a, b])
         new MutationObserver(l => { log.push(e.id + l.length); if (l.length == 2) e.lang = 'x'; }).observe(e, { attributes: true });</script>",
    );
    task(&mut p, &format!("{JS_FIRST} a.title = 1; b.title = 1; for (;;);"));
    task(&mut p, "b.title = 2;");
    assert_eq!(log(&mut p), "a1 b2 b1");
    task(&mut p, "a.title = 2;");
    assert_eq!(log(&mut p), "a1");
}

/// Прерван обработчик внутри микрозадачи, а не сама задача.
#[test]
fn observer_after_interrupted_microtask() {
    let mut p = page(OBSERVED);
    task(&mut p, "queueMicrotask(() => { for (;;); }); b.slot = 'x';");
    assert_eq!(log(&mut p), "");
    task(&mut p, "b.slot = '';");
    assert_eq!(log(&mut p), "mo:bslot,bslot slotchange");
}

/// Реакция из члена без `[CEReactions]` (`click()` по `summary`) — в резервной очереди: после
/// отброшенной микрозадачи ждавшие реакции идут перед новыми.
#[test]
fn custom_element_backup_queue() {
    let mut p = page(
        "<script>customElements.define('x-d', class extends HTMLDetailsElement {
             static observedAttributes = ['open'];
             attributeChangedCallback(n, o, v) { log.push(this.id + (v === null ? '-' : '+')); }
         }, { extends: 'details' });
         for (const id of ['a', 'b']) {
             const d = document.createElement('details', { is: 'x-d' });
             d.id = id; d.innerHTML = '<summary>s</summary>'; document.body.append(d);
         }
         globalThis.hit = id => document.getElementById(id).firstChild.click();</script>",
    );
    task(&mut p, &format!("{JS_FIRST} hit('a'); for (;;);"));
    assert_eq!(log(&mut p), "");
    task(&mut p, "hit('b'); hit('a'); log.push('sync');");
    assert_eq!(log(&mut p), "sync a+ a- b+");
    task(&mut p, "hit('b'); log.push('sync');");
    assert_eq!(log(&mut p), "sync b-");
}

/// Blink `Animation::ScheduleAsyncFinish`: `finish` ставит следующее обновление времени.
#[test]
fn animation_finish() {
    let mut p = page(
        "<i id=t></i><script>globalThis.a = t.animate([{ opacity: 0 }, { opacity: 1 }], 1000); a.pause();
         a.finished.then(() => log.push('finished'));</script>",
    );
    let end = "a.play(); a.currentTime = 1000;";
    task(&mut p, &format!("{JS_FIRST} {end} for (;;);"));
    task(&mut p, "a.currentTime = 2000;");
    assert_eq!(log(&mut p), "finished");
}

/// Отброшенное обновление `img` не держит `load` окна навсегда: изображение загружается.
#[test]
fn image_update_does_not_block_load() {
    let data = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAMAAAACCAYAAACddGYaAAAAEklEQVR4nGP8z8Dwn4EIwEhIAQBgEQMADV5pOgAAAABJRU5ErkJggg==";
    let mut p = page(&format!(
        "<img id=i><script>i.onload = () => log.push('img'); onload = () => log.push('window ' + i.naturalWidth);</script>
         <script>{JS_FIRST} i.src = '{data}'; for (;;);</script>"
    ));
    assert_eq!(log(&mut p), "img window 3");
}

/// Транзакция прерванного входа становится неактивной и фиксируется (Blink: задачи конца
/// контрольной точки идут и после прерывания) — следующая того же хранилища не ждёт вечно.
#[test]
fn idb_transaction_ends_with_interrupted_script() {
    let mut p = page("");
    task(
        &mut p,
        "const o = indexedDB.open('d', 1); o.onupgradeneeded = () => o.result.createObjectStore('s');
         o.onsuccess = () => { globalThis.db = o.result; log.push('open'); };",
    );
    assert_eq!(log(&mut p), "open");
    task(
        &mut p,
        "globalThis.t = db.transaction('s', 'readwrite'); t.oncomplete = () => log.push('first'); for (;;);",
    );
    task(
        &mut p,
        "try { t.objectStore('s').put(1, 1); } catch (e) { log.push(e.name); }
         const u = db.transaction('s', 'readwrite'); u.objectStore('s').put(2, 2).onsuccess = () => log.push('put');
         u.oncomplete = () => log.push('second');",
    );
    assert_eq!(log(&mut p), "TransactionInactiveError first put second");
}
