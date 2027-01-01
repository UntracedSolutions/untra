//! View Transitions одного документа (`dom/src/view_transition.rs`, перенос Blink 157) на
//! виртуальных часах: порядок колбэка и промисов, пропуск, новый переход, таймаут колбэка,
//! исключение колбэка, переходы элементов, пауза кадров на время колбэка. Сценарии — из WPT
//! `css/css-view-transitions`, которые проходит Chrome 157. Кадры идут с периодом
//! `screen.refresh_rate` профиля (без профиля кадров нет — переход не продвинется).
#![forbid(unsafe_code)]

use std::sync::Arc;
use untra_page::{LoadOptions, Page, Url};

fn load(body: &str) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://example.test/").expect("URL теста")),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    let html = format!("<!DOCTYPE html><body>{body}");
    Page::load_with(html.as_bytes(), opts).expect("загрузка")
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Порядок: колбэк, `updateCallbackDone`, `ready`, `finished`; `activeViewTransition` — до
/// `finished`, после — `null` (WPT `document-active-view-transition`).
#[test]
fn callback_then_promises_in_order() {
    let mut page = load("<div id=t></div>");
    let out = ev(
        &mut page,
        "(async () => {
            const log = [];
            const vt = document.startViewTransition(() => { log.push('cb'); t.textContent = 'x'; });
            log.push(document.activeViewTransition === vt, vt.transitionRoot === document.documentElement);
            vt.updateCallbackDone.then(() => log.push('updated'));
            vt.ready.then(() => log.push('ready'));
            await vt.finished;
            log.push('finished', document.activeViewTransition === null, vt.finished === vt.finished);
            return log.join();
        })()",
    );
    assert_eq!(out, "true,true,cb,updated,ready,finished,true,true");
}

/// Колбэк вызывается асинхронно (после захвата), не в `startViewTransition`.
#[test]
fn callback_is_async() {
    let mut page = load("");
    let out = ev(
        &mut page,
        "(async () => {
            let called = false;
            const vt = document.startViewTransition(() => { called = true; });
            const sync = called;
            await vt.updateCallbackDone;
            return [sync, called].join();
        })()",
    );
    assert_eq!(out, "false,true");
}

/// `skipTransition` до колбэка: `ready` — `AbortError`, колбэк всё равно вызван, `finished`
/// разрешён (WPT `synchronous-callback-skipped-before-run`).
#[test]
fn skip_before_callback() {
    let mut page = load("");
    let out = ev(
        &mut page,
        "(async () => {
            let called = false;
            const vt = document.startViewTransition(() => { called = true; });
            vt.skipTransition();
            const r = await vt.ready.then(() => 'resolved', e => e.name + ':' + e.message);
            await vt.finished;
            return [r, called, document.activeViewTransition].join('|');
        })()",
    );
    assert_eq!(out, "AbortError:Transition was skipped. skipTransition() called|true|");
}

/// Новый переход пропускает активный (WPT `start-view-transtion-skips-active`), и колбэк
/// пропущенного идёт раньше колбэка нового.
#[test]
fn new_transition_skips_active() {
    let mut page = load("");
    let out = ev(
        &mut page,
        "(async () => {
            const log = [];
            const vt1 = document.startViewTransition(() => log.push('cb1'));
            const vt2 = document.startViewTransition(() => log.push('cb2'));
            const r = await vt1.ready.then(() => 'ok', e => e.name + ':' + e.message);
            await vt2.finished;
            log.push(r);
            return log.join();
        })()",
    );
    assert_eq!(out, "cb1,cb2,AbortError:Transition was skipped. New ViewTransition started");
}

/// Исключение колбэка отклоняет все три промиса им самим (WPT
/// `transition-skipped-from-invalid-callback`).
#[test]
fn callback_exception_rejects() {
    let mut page = load("");
    let out = ev(
        &mut page,
        "(async () => {
            const err = new Error('boom');
            const vt = document.startViewTransition(() => { throw err; });
            const r = await Promise.allSettled([vt.updateCallbackDone, vt.ready, vt.finished]);
            return r.map(x => x.status + ':' + (x.reason === err)).join();
        })()",
    );
    assert_eq!(out, "rejected:true,rejected:true,rejected:true");
}

/// Колбэк, который не завершается, — `TimeoutError` у `ready` через 4 s (WPT
/// `update-callback-timeout`).
#[test]
fn callback_timeout() {
    let mut page = load("");
    let out = ev(
        &mut page,
        "(async () => {
            const t0 = performance.now();
            const vt = document.startViewTransition(() => new Promise(() => {}));
            const r = await vt.ready.then(() => 'ok', e => e.name);
            return [r, performance.now() - t0 >= 4000].join();
        })()",
    );
    assert_eq!(out, "TimeoutError,true");
}

/// Пока ждём колбэк, отрисовка документа на паузе: `requestAnimationFrame`, заказанный в
/// кадре старта, приходит только после исполнения колбэка (WPT
/// `no-raf-while-render-blocked`).
#[test]
fn no_raf_while_paused() {
    let mut page = load("<div id=t style='width:100px;height:100px;contain:paint;view-transition-name:target'></div>");
    let out = ev(
        &mut page,
        "(async () => {
            await new Promise(r => requestAnimationFrame(r));
            let blocked = true;
            const t0 = performance.now();
            const out = await new Promise(resolve => requestAnimationFrame(() => {
                document.startViewTransition(() => new Promise(r => setTimeout(() => { blocked = false; r(); }, 1000)));
                requestAnimationFrame(() => resolve([blocked, performance.now() - t0 >= 1000].join()));
            }));
            return out;
        })()",
    );
    assert_eq!(out, "false,true");
}

/// Переход элемента: корень — элемент, `activeViewTransition` элемента; отключённый элемент
/// — `InvalidStateError` (WPT `scoped/start-view-transition*`, `element-active-view-transition`).
#[test]
fn element_scoped() {
    let mut page = load("<div id=s style='width:10px;height:10px;contain:layout'></div>");
    let out = ev(
        &mut page,
        "(async () => {
            const vt = s.startViewTransition(() => {});
            const a = [vt.transitionRoot === s, s.activeViewTransition === vt, document.activeViewTransition];
            await vt.finished;
            a.push(s.activeViewTransition);
            const d = document.createElement('div');
            const vt2 = d.startViewTransition();
            a.push(await vt2.ready.then(() => 'ok', e => e.name + ':' + e.message));
            const vt3 = document.documentElement.startViewTransition();
            a.push(document.activeViewTransition === vt3);
            await vt3.finished;
            return a.join('|');
        })()",
    );
    assert_eq!(out, "true|true|||InvalidStateError:Transition was aborted because of invalid state. Unsupported layout or style|true");
}

/// `display: contents` у корня — несовместимый стиль (WPT
/// `scoped/element-scoped-containment-invalid-state`).
#[test]
fn element_display_contents_invalid() {
    let mut page = load("<div id=s style='display:contents'><p>x</p></div>");
    let out = ev(
        &mut page,
        "s.startViewTransition().ready.then(() => 'ok', e => e.name)",
    );
    assert_eq!(out, "InvalidStateError");
}

/// Типы из опций (повтор — один раз) и setlike `ViewTransitionTypeSet`: `add` (`undefined`, как
/// у Blink), `has`, `size`, `delete`, `clear`, обход в порядке добавления.
#[test]
fn options_types() {
    let mut page = load("");
    let out = ev(
        &mut page,
        "(async () => {
            const vt = document.startViewTransition({ update: () => {}, types: ['a', 'b', 'a'] });
            const t = vt.types;
            const r = [t instanceof ViewTransitionTypeSet, t.size, [...t].join(' ')];
            r.push(String(t.add('c')), t.add('b'), t.size, t.has('c'), t.has('x'));
            r.push(t.delete('a'), t.delete('a'), [...t.values()].join(' '));
            r.push([...t.entries()].map(e => e.join('=')).join(' '));
            const seen = [];
            t.forEach((v, k, s) => seen.push(v === k && s === t ? v : '?'));
            r.push(seen.join(' '));
            t.clear();
            r.push(t.size, [...t].length);
            await vt.finished;
            return r.join('|');
        })()",
    );
    assert_eq!(out, "true|2|a b|undefined||3|true|false|true|false|b c|b=b c=c|b c|0|0");
}

/// Конечное время: переход завершается за несколько кадров, а не таймаутом.
#[test]
fn finishes_quickly() {
    let mut page = load("<div style='view-transition-name: a; width: 10px; height: 10px'></div>");
    let out = ev(
        &mut page,
        "(async () => {
            const t0 = performance.now();
            await document.startViewTransition(() => {}).finished;
            return String(performance.now() - t0 < 1000);
        })()",
    );
    assert_eq!(out, "true");
}

/// Объект перехода — экземпляр `ViewTransition` (Angular router `withViewTransitions` читает
/// `updateCallbackDone`/`finished` у результата `startViewTransition`).
#[test]
fn interface_objects() {
    let mut page = load("");
    let out = ev(
        &mut page,
        "(async () => {
            const vt = document.startViewTransition(() => {});
            const a = [String(vt), vt instanceof ViewTransition, vt.types instanceof ViewTransitionTypeSet,
                vt.updateCallbackDone instanceof Promise, vt.finished === vt.finished];
            await vt.finished;
            return a.join();
        })()",
    );
    assert_eq!(out, "[object ViewTransition],true,true,true,true");
}
