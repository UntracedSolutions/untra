//! `window.chrome` обычной страницы: `loadTimes`, `csi` (расширение `LoadTimes` Chrome) и
//! `chrome.app` (привязки расширений). Форма — эталон Chrome 157
//! (`./x ref windows-x64/chrome-157.0.8103.78/shape/objects/chrome…`).
#![forbid(unsafe_code)]

use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};

fn load(html: &str) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/page.html").expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
    p
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Ключи с флагами дескриптора (`w`, `e`, `c`) — как в эталоне формы.
const KEYS: &str = "var keys = (o) => Reflect.ownKeys(o).map((k) => {
    const d = Object.getOwnPropertyDescriptor(o, k);
    return String(k) + ':' + (d.writable ? 'w' : '') + (d.enumerable ? 'e' : '') + (d.configurable ? 'c' : '');
  }).join(',');";

#[test]
fn chrome_shape() {
    let mut p = load("<!DOCTYPE html><body>");
    let src = format!(
        "{KEYS}
         var lt = chrome.loadTimes, a = chrome.app;
         [keys(chrome), Object.getPrototypeOf(chrome) === Object.prototype,
          JSON.stringify(Object.getOwnPropertyDescriptor(window, 'chrome'), ['writable', 'enumerable', 'configurable']),
          keys(lt), lt.name === '', String(lt), String(chrome.csi), keys(lt.prototype),
          lt.prototype.constructor === lt, typeof new lt(), 'runtime' in chrome,
          keys(a), keys(a.InstallState), keys(a.RunningState), String(a.getDetails),
          keys(a.getDetails), a.getDetails(), a.getIsInstalled(), a.runningState(),
          (() => {{ try {{ new a.getDetails(); return 'new'; }} catch (e) {{ return e.name; }} }})(),
          delete window.chrome && !('chrome' in window)
         ].join('\\n')"
    );
    let want = [
        "loadTimes:wec,csi:wec,app:wec",
        "true",
        r#"{"writable":true,"enumerable":true,"configurable":true}"#,
        "length:c,name:c,prototype:w",
        "true",
        "function () { [native code] }",
        "function () { [native code] }",
        "constructor:wc",
        "true",
        "object",
        "false",
        "isInstalled:wec,getDetails:wec,getIsInstalled:wec,installState:wec,runningState:wec,\
         InstallState:wec,RunningState:wec",
        "DISABLED:wec,INSTALLED:wec,NOT_INSTALLED:wec",
        "CANNOT_RUN:wec,READY_TO_RUN:wec,RUNNING:wec",
        "function getDetails() { [native code] }",
        "length:c,name:c",
        "",
        "false",
        "cannot_run",
        "TypeError",
        "true",
    ];
    assert_eq!(ev(&mut p, &src), want.join("\n"));
}

#[test]
fn load_times_and_csi_values() {
    let mut p = load("<!DOCTYPE html><body>");
    let got = ev(
        &mut p,
        "var t = chrome.loadTimes(), c = chrome.csi();
         [Object.keys(t).join(), Object.keys(c).join(), t.navigationType, c.tran,
          t.wasAlternateProtocolAvailable, t.firstPaintTime, typeof t.requestTime,
          t.requestTime === t.startLoadTime, t.requestTime * 1000 === performance.timing.navigationStart,
          c.startE === performance.timing.navigationStart, c.onloadT === performance.timing.domContentLoadedEventEnd,
          c.pageT >= 0, chrome.loadTimes() !== t].join('|')",
    );
    assert_eq!(
        got,
        "requestTime,startLoadTime,commitLoadTime,finishDocumentLoadTime,finishLoadTime,firstPaintTime,\
         firstPaintAfterLoadTime,navigationType,wasFetchedViaSpdy,wasNpnNegotiated,npnNegotiatedProtocol,\
         wasAlternateProtocolAvailable,connectionInfo|startE,onloadT,pageT,tran|Other|15|false|0|number|\
         true|true|true|true|true|true"
    );
}

#[test]
fn app_install_state_callback() {
    let mut p = load("<!DOCTYPE html><body>");
    ev(&mut p, "var got = []; chrome.app.installState((s) => got.push(s)); got.push('sync');");
    p.run_until_idle(RunLimits { max_tasks: 100, max_time: Duration::from_secs(1) });
    assert_eq!(
        ev(
            &mut p,
            "[got.join(), (() => { try { chrome.app.getDetails(1); } catch (e) { return e.name + ':' + e.message; } })(),
              (() => { try { chrome.app.installState(1); } catch (e) { return e.name + ':' + e.message; } })()].join('|')"
        ),
        concat!(
            "sync,not_installed|TypeError:Error in invocation of app.getDetails(): Too many arguments.|",
            "TypeError:Error in invocation of app.installState(optional function callback): ",
            "Error at parameter 'callback': Invalid type: expected function, found integer."
        )
    );
}

#[test]
fn chrome_in_iframe() {
    let mut p = load("<!DOCTYPE html><body><iframe></iframe>");
    assert_eq!(
        ev(
            &mut p,
            "var w = frames[0];
             [typeof w.chrome, w.chrome !== chrome, Object.keys(w.chrome).join(),
              w.chrome.loadTimes !== chrome.loadTimes,
              Object.getPrototypeOf(w.chrome) === w.Object.prototype,
              Object.getPrototypeOf(w.chrome.app.getDetails) === w.Function.prototype].join('|')"
        ),
        "object|true|loadTimes,csi,app|true|true|true"
    );
}
