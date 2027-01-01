//! `URL.createObjectURL`/`revokeObjectURL` и `fetch` по `blob:` URL (Fetch «scheme fetch»,
//! Chrome 157): статус, заголовки, `Range`, методы, отзыв.
#![forbid(unsafe_code)]

use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};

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
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
}

fn settle(p: &mut Page, src: &str) -> String {
    let r = p.evaluate(&format!("globalThis.out = []; {src}; 'ok'")).unwrap_or_else(|e| format!("ошибка: {e}"));
    assert_eq!(r, "ok");
    run(p);
    p.evaluate("JSON.stringify(out)").unwrap_or_else(|e| format!("ошибка: {e}"))
}

const HELPER: &str = "const get = (u, init) => fetch(u, init).then(async r => [r.status, r.type, r.headers.get('content-type'), \
    r.headers.get('content-length'), r.headers.get('content-range'), await r.text()], e => e.name);";

#[test]
fn url_shape() {
    let mut p = load();
    let r = p.evaluate("const u = URL.createObjectURL(new Blob(['x'])); /^blob:https:\\/\\/a\\.test\\/[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(u)");
    assert_eq!(r.unwrap(), "true");
}

#[test]
fn plain_and_revoked() {
    let mut p = load();
    let out = settle(
        &mut p,
        &format!(
            "{HELPER} const u = URL.createObjectURL(new Blob(['Blob\\'s data'], {{type: 'text/plain'}})); \
             const e = URL.createObjectURL(new Blob([])); const i = URL.createObjectURL(new Blob([], {{type: 'invalid'}})); \
             get(u).then(v => out.push(v)).then(() => get(e)).then(v => out.push(v)) \
             .then(() => get(i)).then(v => out.push(v)).then(() => get(u, {{method: 'POST'}})).then(v => out.push(v)) \
             .then(() => get(u, {{method: 'HEAD'}})).then(v => out.push(v)) \
             .then(() => {{ URL.revokeObjectURL(u); return get(u); }}).then(v => out.push(v)) \
             .then(() => get('blob:not-backed-by-a-blob/')).then(v => out.push(v))"
        ),
    );
    assert_eq!(
        out,
        r#"[[200,"basic","text/plain","11",null,"Blob's data"],[200,"basic","","0",null,""],[200,"basic","","0",null,""],"TypeError","TypeError","TypeError","TypeError"]"#
    );
}

#[test]
fn ranges() {
    let mut p = load();
    let out = settle(
        &mut p,
        &format!(
            "{HELPER} const u = URL.createObjectURL(new Blob(['A simple Hello, World! example'], {{type: 'text/plain'}})); \
             const rs = ['bytes=9-21', 'bytes=-8', 'bytes=11-', 'bytes= \\t9-21', 'bytes=4-100000000000', 'BYTES=0-5', \
             'bytes=0-5,15-', 'bytes=10-5', 'bytes=30-', 'bytes=-', 'bytes 5-', 'bytes=+0-5']; \
             (async () => {{ for (const r of rs) out.push(await get(u, {{headers: {{Range: r}}}})); }})()"
        ),
    );
    assert_eq!(
        out,
        r#"[[206,"basic","text/plain","13","bytes 9-21/30","Hello, World!"],[206,"basic","text/plain","8","bytes 22-29/30"," example"],[206,"basic","text/plain","19","bytes 11-29/30","llo, World! example"],[206,"basic","text/plain","13","bytes 9-21/30","Hello, World!"],[206,"basic","text/plain","26","bytes 4-29/30","mple Hello, World! example"],"TypeError","TypeError","TypeError","TypeError","TypeError","TypeError","TypeError"]"#
    );
}

#[test]
fn empty_blob_range_and_revoke_rules() {
    let mut p = load();
    let out = settle(
        &mut p,
        &format!(
            "{HELPER} const e = URL.createObjectURL(new Blob([])); const u = URL.createObjectURL(new Blob(['abc'])); \
             get(e, {{headers: {{Range: 'bytes=-5'}}}}).then(v => out.push(v)) \
             .then(() => {{ URL.revokeObjectURL(u + '#x'); URL.revokeObjectURL('blob:https://b.test/' + u.split('/').pop()); return get(u); }}) \
             .then(v => out.push(v[0])).then(() => {{ URL.revokeObjectURL(u); return get(u); }}).then(v => out.push(v))"
        ),
    );
    assert_eq!(out, r#"["TypeError",200,"TypeError"]"#);
}
