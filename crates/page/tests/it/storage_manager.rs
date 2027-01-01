//! `navigator.storage`, `webkitTemporaryStorage`/`webkitPersistentStorage` (`untra-dom`,
//! `storage_manager.rs`, ADR 131): числа — из профиля, ответы — задачей, не в вызове.
//! Ожидания сняты с Chrome for Testing 157.
#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};
use untra_profile::Profile;

const QUOTA: u64 = 10_737_418_240;

fn profile() -> Profile {
    untra_profile::load(include_str!("../../../profile/examples/windows-x64-cft157-ref-amd-graphite.json")).expect("профиль")
}

fn load(html: &str, profile: Profile) -> Page {
    load_at("https://example.test/", html, profile)
}

fn load_at(url: &str, html: &str, profile: Profile) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse(url).expect("URL")),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    p
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
}

/// Выполняет `src` (кладёт итог в `window.r`), ждёт задачи и читает `r`.
fn run(p: &mut Page, src: &str) -> String {
    p.evaluate(&format!("window.r = 'нет ответа'; {src}; 0")).unwrap_or_else(|e| panic!("{e}"));
    idle(p);
    p.evaluate("String(window.r)").expect("чтение")
}

#[test]
fn estimate_comes_from_profile() {
    let mut prof = profile();
    prof.storage.usage_bytes = 1000;
    prof.storage.quota_bytes = 1000 + QUOTA;
    let mut p = load("<!DOCTYPE html>", prof);
    let got = run(&mut p, "navigator.storage.estimate().then(e => r = JSON.stringify(e) + Object.keys(e))");
    assert_eq!(got, format!("{{\"quota\":{},\"usage\":1000,\"usageDetails\":{{}}}}quota,usage,usageDetails", 1000 + QUOTA));
}

#[test]
fn estimate_of_reference_profile() {
    let mut p = load("<!DOCTYPE html>", profile());
    let got = run(&mut p, "navigator.storage.estimate().then(e => r = JSON.stringify(e))");
    assert_eq!(got, format!("{{\"quota\":{QUOTA},\"usage\":0,\"usageDetails\":{{}}}}"));
}

#[test]
fn quota_follows_usage() {
    let mut prof = profile();
    prof.storage.usage_bytes = 5;
    prof.storage.quota_bytes = QUOTA + 5;
    let mut p = load("<!DOCTYPE html>", prof);
    let got = run(&mut p, "navigator.webkitTemporaryStorage.queryUsageAndQuota((u, q) => r = u + '/' + q)");
    assert_eq!(got, format!("5/{}", QUOTA + 5));
}

#[test]
fn persisted_prompt() {
    let mut p = load("<!DOCTYPE html>", profile());
    assert_eq!(run(&mut p, "Promise.all([navigator.storage.persisted(), navigator.storage.persist(), navigator.storage.persisted()]).then(v => r = v)"), "false,false,false");
}

#[test]
fn persisted_granted() {
    let mut prof = profile();
    for e in &mut prof.features.permissions {
        if e.name == "persistent-storage" {
            e.state = untra_profile::types::PermissionState::Granted;
        }
    }
    let mut p = load("<!DOCTYPE html>", prof);
    assert_eq!(run(&mut p, "Promise.all([navigator.storage.persisted(), navigator.storage.persist()]).then(v => r = v)"), "true,true");
}

#[test]
fn answers_come_in_later_tasks() {
    let mut p = load("<!DOCTYPE html>", profile());
    let got = run(
        &mut p,
        "const o = []; const e = navigator.storage.estimate().then(() => o.push('promise'));
         queueMicrotask(() => o.push('micro'));
         navigator.webkitTemporaryStorage.queryUsageAndQuota((u, q) => o.push('cb' + u + '/' + q), () => o.push('err'));
         const x = navigator.webkitPersistentStorage.requestQuota(5, g => o.push('rq' + g));
         navigator.webkitPersistentStorage.requestQuota(99999999999999, g => o.push('big' + g));
         o.push('sync:' + x);
         e.then(() => setTimeout(() => r = o.join(' '), 0))",
    );
    assert_eq!(got, format!("sync:undefined micro promise cb0/{QUOTA} rq5 big{QUOTA}"));
}

#[test]
fn deprecated_shape_and_errors() {
    let mut p = load("<!DOCTYPE html>", profile());
    let got = run(
        &mut p,
        "const t = navigator.webkitTemporaryStorage;
         const a = [t === navigator.webkitPersistentStorage, navigator.storage === navigator.storage, String(t), String(navigator.storage),
                    Object.getOwnPropertyNames(Object.getPrototypeOf(t)).join('+'), typeof DeprecatedStorageQuota, typeof DOMError];
         for (const f of [() => t.queryUsageAndQuota(), () => t.queryUsageAndQuota(1), () => t.requestQuota()]) {
           try { f() } catch (e) { a.push(e.name + ': ' + e.message) }
         }
         t.requestQuota(-1, g => { a.push('neg' + g); r = a.join('|') })",
    );
    let want = format!(
        "true|true|[object DeprecatedStorageQuota]|[object StorageManager]|queryUsageAndQuota+requestQuota|undefined|function|\
TypeError: Failed to execute 'queryUsageAndQuota' on 'DeprecatedStorageQuota': 1 argument required, but only 0 present.|\
TypeError: Failed to execute 'queryUsageAndQuota' on 'DeprecatedStorageQuota': parameter 1 is not of type 'Function'.|\
TypeError: Failed to execute 'requestQuota' on 'DeprecatedStorageQuota': 1 argument required, but only 0 present.|neg{QUOTA}"
    );
    assert_eq!(got, want);
}

#[test]
fn opaque_origin_is_refused() {
    let mut p = load("<!DOCTYPE html><iframe sandbox='allow-scripts' name=f></iframe>", profile());
    let src = "<script>(async()=>{const r=[];
      for (const m of ['estimate','persisted','persist']) { try { await navigator.storage[m]() } catch (e) { r.push(e.name+':'+e.message) } }
      navigator.webkitTemporaryStorage.requestQuota(1, () => r.push('ok'), e => r.push('sync:'+e.name+':'+e.message));
      navigator.webkitTemporaryStorage.queryUsageAndQuota(() => r.push('ok'), e => r.push('cb:'+e.name+':'+e.message+':'+(e instanceof DOMError)+':'+Object.prototype.toString.call(e)));
      await new Promise(res => setTimeout(res, 10));
      parent.postMessage(r.join('|'), '*')})()</script>";
    let got = run(
        &mut p,
        &format!("onmessage = e => r = e.data; document.querySelector('iframe').srcdoc = {}", serde_json_string(src)),
    );
    let t = "The operation is not supported in this context.";
    let want = format!(
        "TypeError:Failed to execute 'estimate' on 'StorageManager': {t}|TypeError:Failed to execute 'persisted' on 'StorageManager': {t}|\
TypeError:Failed to execute 'persist' on 'StorageManager': {t}|sync:AbortError:The user aborted a request.|\
cb:NotSupportedError:The implementation did not support the requested type of object or operation.:true:[object DOMError]"
    );
    assert_eq!(got, want);
}

fn serde_json_string(s: &str) -> String {
    let mut o = String::from("'");
    for c in s.chars() {
        match c {
            '\\' => o.push_str("\\\\"),
            '\'' => o.push_str("\\'"),
            '\n' => o.push_str("\\n"),
            c => o.push(c),
        }
    }
    o.push('\'');
    o
}

#[test]
fn worker_has_storage_only() {
    let mut p = load("<!DOCTYPE html>", profile());
    let got = run(
        &mut p,
        "const w = new Worker('data:text/javascript,' + encodeURIComponent(`(async () => { const a = [typeof navigator.storage, typeof navigator.storage.persist, typeof navigator.webkitTemporaryStorage];
           try { await navigator.storage.estimate() } catch (e) { a.push(e.name + ': ' + e.message) } postMessage(a.join('|')) })()`));
         w.onmessage = e => r = e.data",
    );
    assert_eq!(got, "object|undefined|undefined|TypeError: Failed to execute 'estimate' on 'StorageManager': The operation is not supported in this context.");
}

/// Chrome 157: на небезопасной странице `[SecureContext]` `storage` и `StorageManager` нет, а
/// `webkitTemporaryStorage` (без `[SecureContext]`) есть.
#[test]
fn insecure_page_has_no_storage() {
    let mut p = load_at("http://example.test/", "<!DOCTYPE html>", profile());
    let got = run(&mut p, "r = [isSecureContext, typeof navigator.storage, typeof StorageManager, typeof navigator.webkitTemporaryStorage, typeof DeprecatedStorageQuota].join(' ')");
    assert_eq!(got, "false undefined undefined object undefined");
}

/// Chrome 157: `persist()` разрешение не меняет (`prompt` остаётся), а запросы снятого
/// `iframe` не отвечают: ни промис, ни колбэк. Снимок — `t2-secure.txt`.
#[test]
fn persist_keeps_prompt_and_detached_frame_stays_silent() {
    let mut p = load("<!DOCTYPE html>", profile());
    let got = run(
        &mut p,
        "navigator.storage.persist().then(v => navigator.permissions.query({name: 'persistent-storage'}).then(s => {
           const f = document.createElement('iframe'); document.body.append(f);
           const nav = f.contentWindow.navigator, res = [];
           nav.storage.estimate().then(x => res.push('est'), x => res.push('rej'));
           nav.webkitTemporaryStorage.queryUsageAndQuota(() => res.push('cb'), () => res.push('err'));
           f.remove();
           setTimeout(() => r = [v, s.state, res.join(' ') || 'none'].join('|'), 50);
         }))",
    );
    assert_eq!(got, "false|prompt|none");
}
