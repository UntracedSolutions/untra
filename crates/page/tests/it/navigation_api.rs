#![forbid(unsafe_code)]
//! Navigation API (Blink `core/navigation_api`): записи `navigation` и их согласованность с
//! `history`, `navigate()` с `intercept()` (порядок событий и промисов — по WPT
//! `navigation-api/ordering-and-transition`), `precommitHandler` с `redirect()`, обход по
//! ключу, `back()`/`forward()`, прерывание по `signal`, отклонение обработчика.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};
use untra_profile::Profile;

fn profile() -> Profile {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    untra_profile::load(text).expect("пример профиля")
}

/// Пустой документ по `url` после загрузки (навигации после `load` — не замены).
fn load(url: &str) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse(url).expect("URL теста")),
        profile: Some(Arc::new(profile())),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html>", opts).expect("загрузка");
    idle(&mut p);
    p
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
}

/// Выполняет `src`, ждёт тишины и отдаёт `log.join(' ')`.
fn logged(p: &mut Page, src: &str) -> String {
    ev(p, &format!("globalThis.log = []; {src}; 0"));
    idle(p);
    ev(p, "log.join(' ')")
}

const UUID: &str = "/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/";

#[test]
fn current_entry() {
    let mut p = load("https://a.test/p");
    assert_eq!(
        ev(
            &mut p,
            &format!(
                "const e = navigation.currentEntry;
                 [navigation instanceof EventTarget, {UUID}.test(e.key), {UUID}.test(e.id), e.key !== e.id,
                  e.index, e.url, e.sameDocument, e.getState(), navigation.entries().length,
                  navigation.entries()[0] === e, e === navigation.currentEntry, navigation.canGoBack,
                  navigation.canGoForward, navigation.transition, navigation.activation.entry === e,
                  typeof NavigationPrecommitController].join('|')"
            )
        ),
        "true|true|true|true|0|https://a.test/p|true||1|true|true|false|false||true|function"
    );
}

/// `pushState`/`replaceState` — записи `navigation`: новая запись — новый ключ, замена —
/// тот же ключ и новый id; заменённая запись выбывает (`index` −1, `dispose`).
#[test]
fn history_api_entries() {
    let mut p = load("https://a.test/p");
    assert_eq!(
        ev(
            &mut p,
            "const a = navigation.currentEntry; history.pushState(1, '', '/q'); const b = navigation.currentEntry;
             let disposed = 0; b.ondispose = () => disposed++;
             history.replaceState(2, '', '/r'); const c = navigation.currentEntry;
             [navigation.entries().length, b !== a, b.url, c.key === b.key, c.id !== b.id, c.url, b.index,
              c.index, a.index, navigation.canGoBack, disposed].join('|')"
        ),
        "2|true|https://a.test/q|true|true|https://a.test/r|-1|1|0|true|1"
    );
}

/// WPT `ordering-and-transition/navigate-intercept.html` (с `currententrychange`).
#[test]
fn navigate_intercept_order() {
    let mut p = load("https://a.test/p");
    let got = logged(
        &mut p,
        "const from = navigation.currentEntry;
         navigation.onnavigate = e => {
           log.push(['navigate', e.navigationType, e.canIntercept, e.hashChange, e.cancelable, e.userInitiated,
                     e.destination.url, e.destination.sameDocument, e.destination.getState().s, e.info].join(':'));
           e.intercept({ handler() { log.push('handler' + location.hash); } });
         };
         navigation.oncurrententrychange = e => log.push('cec:' + e.navigationType + ':' + (e.from === from)
           + ':' + (navigation.transition.from === from));
         navigation.onnavigatesuccess = () => log.push('success');
         const r = navigation.navigate('#1', { state: { s: 7 }, info: 'i' });
         r.committed.then(e => log.push('committed:' + (e === navigation.currentEntry) + ':' + e.getState().s));
         Promise.resolve().then(() => log.push('microtask'));
         r.finished.then(e => log.push('finished:' + (navigation.transition === null) + ':' + e.index))",
    );
    assert_eq!(
        got,
        "navigate:push:true:true:true:false:https://a.test/p#1:true:7:i cec:push:true:true handler#1 success \
         committed:true:7 microtask finished:true:1"
    );
}

/// WPT `ordering-and-transition/navigate-intercept-precommitHandler-redirect.html`: фиксация
/// (URL и запись) — после промиса `precommitHandler`, по URL из `redirect()`.
#[test]
fn precommit_redirect_order() {
    let mut p = load("https://a.test/p");
    let got = logged(
        &mut p,
        "navigation.onnavigate = e => e.intercept({
           async precommitHandler(c) {
             log.push('pre' + location.hash + ':' + (this === e) + ':' + (c instanceof NavigationPrecommitController));
             await new Promise(r => setTimeout(r, 0));
             log.push('pre1a');
             c.redirect('#2', { state: 5 });
             log.push('pre1b' + location.hash);
           },
           async handler() {
             log.push('handler' + location.hash);
             await new Promise(r => setTimeout(r, 0));
             log.push('handler1');
           }
         });
         navigation.oncurrententrychange = () => log.push('cec' + location.hash);
         navigation.onnavigatesuccess = () => log.push('success');
         const r = navigation.navigate('#1');
         navigation.transition.committed.then(() => log.push('tcommitted'));
         navigation.transition.finished.then(() => log.push('tfinished'));
         r.committed.then(e => log.push('committed' + location.hash + ':' + e.getState()));
         r.finished.then(() => log.push('finished'));
         Promise.resolve().then(() => log.push('microtask'))",
    );
    assert_eq!(
        got,
        "pre:true:true microtask pre1a pre1b cec#2 handler#2 committed#2:5 tcommitted handler1 success finished \
         tfinished"
    );
    assert_eq!(ev(&mut p, "[location.hash, navigation.entries().length, navigation.currentEntry.getState()].join()"), "#2,2,5");
}

/// Ошибки `redirect()` (Blink `NavigateEvent::Redirect`: другое происхождение у `push`, вид
/// `traverse`) и `addHandler()` после фиксации.
#[test]
fn precommit_errors() {
    let mut p = load("https://a.test/p");
    let got = logged(
        &mut p,
        "history.pushState(null, '', '/q');
         let saved;
         navigation.onnavigate = e => e.intercept({ precommitHandler(c) {
           saved = c;
           const to = e.navigationType === 'traverse' ? '#x' : 'https://b.test/';
           try { c.redirect(to); } catch (x) { log.push(e.navigationType + ':' + x.name); }
         }});
         navigation.navigate('#y').finished.then(() => navigation.back().finished).then(() => {
           log.push(location.pathname + location.hash);
           try { saved.addHandler(() => {}); } catch (x) { log.push(x.name + ':' + x.message); }
         })",
    );
    assert_eq!(
        got,
        "push:SecurityError traverse:InvalidStateError /q InvalidStateError:Failed to execute 'addHandler' on \
         'NavigationPrecommitController': navigation has already committed."
    );
}

/// `traverseTo(key)`, `back()`, `forward()` и согласованность с `history`.
/// Реакции `committed`/`finished` обхода — до `popstate`: Blink `DocumentLoader::
/// CommitSameDocumentNavigationInternal` зовёт `UpdateForNavigation` (document_loader.cc:1234),
/// чья `V8RunMicrotasksScope` (navigation_api.cc:287) исполняет микрозадачи при выходе, и только
/// затем `DispatchPopstateEvent` (document_loader.cc:1256).
#[test]
fn traverse() {
    let mut p = load("https://a.test/p");
    let got = logged(
        &mut p,
        "const k0 = navigation.currentEntry.key;
         history.pushState(null, '', '/q'); history.pushState(null, '', '/r');
         navigation.onnavigate = e => log.push('nav:' + e.navigationType + ':' + e.destination.index + ':'
           + e.destination.url + ':' + e.cancelable);
         onpopstate = () => log.push('pop');
         navigation.traverseTo(k0).finished.then(e => {
           log.push([location.pathname, e.index, navigation.currentEntry.index, navigation.canGoBack,
                     navigation.canGoForward, history.length].join());
           return navigation.forward().committed;
         }).then(e => {
           log.push('fwd:' + location.pathname + ':' + e.index);
           return navigation.traverseTo('nope').finished;
         }).catch(x => {
           log.push(x.name + ':' + x.message);
           history.back();
         })",
    );
    assert_eq!(
        got,
        "nav:traverse:0:https://a.test/p:true /p,0,0,false,true,3 pop nav:traverse:1:https://a.test/q:true fwd:/q:1 \
         InvalidStateError:Invalid key pop nav:traverse:0:https://a.test/p:true pop"
    );
}

/// WPT `ordering-and-transition/back-same-document-intercept.html` (`?currententrychange`):
/// обход фиксируется задачей хоста; реакция `committed` — после обработчика `intercept()`
/// (Blink `V8RunMicrotasksScope` в `NavigationApi::UpdateForNavigation`), микрозадачи
/// слушателя `currententrychange` (`queueMicrotask`, `MutationObserver`) — за ней, в порядке очереди.
#[test]
fn traverse_intercept_order() {
    let mut p = load("https://a.test/p");
    ev(&mut p, "navigation.navigate('#1'); 0");
    idle(&mut p);
    let got = logged(
        &mut p,
        "const from = navigation.currentEntry;
         new MutationObserver(() => log.push('mo')).observe(document.body, { childList: true });
         navigation.onnavigate = e => {
           log.push('navigate' + location.hash);
           e.intercept({ handler() { log.push('handler' + location.hash); } });
         };
         navigation.oncurrententrychange = e => {
           log.push('cec:' + e.navigationType + ':' + (e.from === from));
           document.body.append('x');
           queueMicrotask(() => log.push('qm'));
         };
         navigation.onnavigatesuccess = () => log.push('success');
         const r = navigation.back();
         r.committed.then(e => log.push('committed:' + (e === navigation.currentEntry) + location.hash));
         r.finished.then(() => log.push('finished'));
         Promise.resolve().then(() => log.push('microtask'))",
    );
    assert_eq!(got, "microtask navigate#1 cec:traverse:true handler committed:true mo qm success finished");
}

/// Новая навигация прерывает текущую: `signal` с `AbortError`, `navigateerror`, отклонение
/// `finished`; отменённое событие — отклонение обоих промисов.
#[test]
fn abort_and_cancel() {
    let mut p = load("https://a.test/p");
    let got = logged(
        &mut p,
        "let first = true, sig;
         navigation.onnavigate = e => {
           if (first) { first = false; sig = e.signal; e.intercept({ handler: () => new Promise(() => {}) }); }
           else e.preventDefault();
         };
         navigation.onnavigateerror = e => log.push('error:' + e.constructor.name + ':' + e.error.name + ':' + e.message);
         const r1 = navigation.navigate('#a');
         r1.committed.then(() => log.push('c1'));
         r1.finished.catch(x => log.push('f1:' + x.name + ':' + (x === sig.reason)));
         sig.onabort = () => log.push('abort:' + sig.reason.name);
         const r2 = navigation.navigate('#b');
         r2.committed.catch(x => log.push('c2:' + x.name + ':' + x.message));
         r2.finished.catch(x => log.push('f2:' + x.name));
         log.push(location.hash)",
    );
    assert_eq!(
        got,
        "abort:AbortError error:ErrorEvent:AbortError:Uncaught AbortError: Navigation was aborted \
         error:ErrorEvent:AbortError:Uncaught AbortError: Navigation was aborted #a c1 f1:AbortError:true \
         c2:AbortError:Navigation was aborted f2:AbortError"
    );
}

/// Отклонение промиса обработчика: `navigateerror` с ошибкой обработчика, `finished` отклонён
/// ею же, `committed` исполнен (порядок — WPT `navigate-same-document-intercept-reject`:
/// `navigateerror` до реакции `committed`).
#[test]
fn handler_reject() {
    let mut p = load("https://a.test/p");
    let got = logged(
        &mut p,
        "const err = new RangeError('boom');
         navigation.onnavigate = e => e.intercept({ handler: async () => { throw err; } });
         navigation.onnavigateerror = e => log.push('error:' + (e.error === err) + ':' + e.message);
         const r = navigation.navigate('?x');
         r.committed.then(e => log.push('c:' + e.url));
         r.finished.catch(x => log.push('f:' + (x === err)))",
    );
    assert_eq!(got, "error:true:Uncaught RangeError: boom c:https://a.test/p?x f:true");
}

/// `updateCurrentEntry`: состояние записи и `currententrychange` без вида навигации.
#[test]
fn update_current_entry() {
    let mut p = load("https://a.test/p");
    assert_eq!(
        ev(
            &mut p,
            "let t = 'none'; navigation.oncurrententrychange = e => t = String(e.navigationType) + ':' + (e.from === navigation.currentEntry);
             navigation.updateCurrentEntry({ state: { a: 1 } });
             [navigation.currentEntry.getState().a, navigation.currentEntry.getState() !== navigation.currentEntry.getState(), t].join('|')"
        ),
        "1|true|null:true"
    );
}

/// Переход по ссылке: `sourceElement` — ссылка, `userInitiated` — только у доверенного щелчка
/// (`click()` скрипта — нет); к фрагменту — `hashChange`, перехват — без `hashchange`
/// окна (Blink `CommitNow`: обычная навигация к фрагменту не идёт).
#[test]
fn link_source_element() {
    let mut p = load("https://a.test/p");
    let got = logged(
        &mut p,
        "const a = document.body.appendChild(document.createElement('a')); a.href = '#f';
         onhashchange = () => log.push('hashchange');
         navigation.onnavigate = e => {
           log.push([e.sourceElement === a, e.userInitiated, e.hashChange, e.navigationType].join());
           e.intercept();
         };
         a.click();
         log.push(location.hash)",
    );
    assert_eq!(got, "true,false,true,push #f");
}
