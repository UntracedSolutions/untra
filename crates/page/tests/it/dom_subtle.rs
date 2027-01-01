//! `crypto.subtle` (`untra-dom`, `subtle.rs` → `untra_web::SubtleCrypto`): тот же объект,
//! `digest` — известные хеши (FIPS 180-4, «abc»), `generateKey`/`sign`/`verify` HMAC,
//! отклонение неизвестного алгоритма, `importKey` raw AES и `exportKey` jwk/raw.
#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};

fn load() -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL")),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    Page::load_with(b"<!DOCTYPE html>", opts).expect("загрузка")
}

/// Исполняет `src` (устанавливает `globalThis.out`), крутит цикл и читает `out`.
fn run(p: &mut Page, src: &str) -> String {
    p.evaluate(src).expect("сценарий");
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
    p.evaluate("String(globalThis.out)").expect("out")
}

#[test]
fn digest_known_hashes() {
    let mut p = load();
    let got = run(
        &mut p,
        "const hex = b => [...new Uint8Array(b)].map(x => x.toString(16).padStart(2, '0')).join('');
         const abc = new TextEncoder().encode('abc');
         Promise.all([crypto.subtle.digest('SHA-256', abc), crypto.subtle.digest({name: 'SHA-1'}, abc)])
           .then(r => { globalThis.out = r.map(hex).join(' ') + ' ' + (crypto.subtle === crypto.subtle); },
                 e => { globalThis.out = 'ошибка ' + e; });",
    );
    assert_eq!(
        got,
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad a9993e364706816aba3e25717850c26c9cd0d89d true"
    );
}

#[test]
fn hmac_sign_verify_and_rejection() {
    let mut p = load();
    let got = run(
        &mut p,
        "(async () => {
           const k = await crypto.subtle.generateKey({name: 'HMAC', hash: 'SHA-256'}, false, ['sign', 'verify']);
           const data = new Uint8Array([1, 2, 3]);
           const sig = await crypto.subtle.sign('HMAC', k, data);
           const ok = await crypto.subtle.verify('HMAC', k, sig, data);
           let bad;
           try { await crypto.subtle.digest('MD5', data); } catch (e) { bad = e.name; }
           return [String(k), k.type, k.extractable, k.algorithm.name, k.usages.join('+'), sig.byteLength, ok, bad].join();
         })().then(r => { globalThis.out = r; }, e => { globalThis.out = 'ошибка ' + e; });",
    );
    assert_eq!(got, "[object CryptoKey],secret,false,HMAC,sign+verify,32,true,NotSupportedError");
}

#[test]
fn import_raw_aes_export_jwk() {
    let mut p = load();
    let got = run(
        &mut p,
        "(async () => {
           const raw = new Uint8Array(16).map((_, i) => i);
           const k = await crypto.subtle.importKey('raw', raw, {name: 'AES-GCM'}, true, ['encrypt', 'decrypt']);
           const j = await crypto.subtle.exportKey('jwk', k);
           const back = new Uint8Array(await crypto.subtle.exportKey('raw', k));
           return [k.algorithm.name, k.algorithm.length, Object.keys(j).join('+'), j.kty, j.alg, j.k, j.ext, j.key_ops.join('+'), back.join('.')].join();
         })().then(r => { globalThis.out = r; }, e => { globalThis.out = 'ошибка ' + e; });",
    );
    assert_eq!(
        got,
        "AES-GCM,128,alg+ext+k+key_ops+kty,oct,A128GCM,AAECAwQFBgcICQoLDA0ODw,true,encrypt+decrypt,0.1.2.3.4.5.6.7.8.9.10.11.12.13.14.15"
    );
}
