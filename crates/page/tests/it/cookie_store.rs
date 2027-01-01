//! Cookie Store API (`untra-dom`, `cookie_store.rs`): промисы, проверки, событие `change` и
//! подписка на хранилище. Ожидания — по исходнику Blink 157 (`modules/cookie_store`), с Chrome ещё
//! не сверены.
#![forbid(unsafe_code)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_dom::{CookieChange, CookieChangeCause, ScriptCookie, ScriptCookies, ScriptSetCookie};
use untra_page::{CookieStore, LoadOptions, Page, RunLimits, Url};

type OnChange = Arc<dyn Fn(CookieChange) + Send + Sync>;

/// Хранилище одного хоста: замена — по имени, прошедший срок — удаление, `bad` не записывается.
#[derive(Default)]
struct Jar {
    cookies: Mutex<Vec<ScriptCookie>>,
    writes: Mutex<Vec<ScriptSetCookie>>,
    listeners: Arc<Mutex<Vec<(usize, OnChange)>>>,
    next: AtomicUsize,
    /// Хранилище без Cookie Store API.
    plain: bool,
}

struct Subscription {
    listeners: Arc<Mutex<Vec<(usize, OnChange)>>>,
    id: usize,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.listeners.lock().unwrap().retain(|(id, _)| *id != self.id);
    }
}

impl Jar {
    fn notify(&self, cookie: ScriptCookie, cause: CookieChangeCause) {
        let listeners: Vec<OnChange> = self.listeners.lock().unwrap().iter().map(|(_, l)| l.clone()).collect();
        for l in listeners {
            l(CookieChange { cookie: cookie.clone(), cause });
        }
    }

    fn subscribers(&self) -> usize {
        self.listeners.lock().unwrap().len()
    }
}

impl CookieStore for Jar {
    fn cookies_for_document(&self, _: &Url) -> String {
        String::new()
    }
    fn set_from_document(&self, _: &Url, _: &str) {}
    fn registrable_domain(&self, host: &str) -> Option<String> {
        let l: Vec<&str> = host.split('.').collect();
        (l.len() >= 2).then(|| l[l.len() - 2..].join("."))
    }
    fn script_cookies(&self) -> Option<&dyn ScriptCookies> {
        (!self.plain).then_some(self as &dyn ScriptCookies)
    }
}

impl ScriptCookies for Jar {
    fn list(&self, _: &Url, name: Option<String>, done: Box<dyn FnOnce(Vec<ScriptCookie>) + Send>) {
        let all = self.cookies.lock().unwrap().clone();
        done(all.into_iter().filter(|c| name.as_ref().is_none_or(|n| *n == c.name)).collect());
    }

    fn set(&self, url: &Url, c: ScriptSetCookie, done: Box<dyn FnOnce(bool) + Send>) {
        self.writes.lock().unwrap().push(c.clone());
        if c.name == "bad" {
            return done(false);
        }
        let cookie = ScriptCookie {
            name: c.name,
            value: c.value,
            domain: if c.domain.is_empty() { url.host_str().unwrap().to_owned() } else { c.domain },
            path: if c.path.is_empty() { "/".into() } else { c.path },
            expires: c.expires,
            secure: true,
            same_site: Some(c.same_site),
            effective_same_site: Some(c.same_site),
            partitioned: c.partitioned,
        };
        let expired = cookie.expires.is_some_and(|t| t <= 0);
        let old = {
            let mut all = self.cookies.lock().unwrap();
            let old = all.iter().position(|o| o.name == cookie.name).map(|i| all.remove(i));
            if !expired {
                all.push(cookie.clone());
            }
            old
        };
        done(true);
        match (old, expired) {
            (Some(old), true) => self.notify(old, CookieChangeCause::ExpiredOverwrite),
            (Some(old), false) => {
                self.notify(old, CookieChangeCause::Overwrite);
                self.notify(cookie, CookieChangeCause::Inserted);
            }
            (None, true) => {}
            (None, false) => self.notify(cookie, CookieChangeCause::Inserted),
        }
    }

    fn subscribe(&self, _: &Url, on_change: Box<dyn Fn(CookieChange) + Send + Sync>) -> Box<dyn Send> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        self.listeners.lock().unwrap().push((id, Arc::from(on_change)));
        Box::new(Subscription { listeners: self.listeners.clone(), id })
    }
}

fn page(jar: Option<Arc<Jar>>, html: &str) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://www.a.test/dir/page").unwrap()),
        cookies: jar.map(|j| j as Arc<dyn CookieStore>),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(format!("<!DOCTYPE html>{html}").as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    p
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
}

/// Исполняет тело асинхронной функции, ждёт задачи, отдаёт её исход строкой.
fn run(p: &mut Page, body: &str) -> String {
    p.evaluate(&format!(
        "window.r = 'нет ответа'; (async () => {{ {body} }})().then(v => r = String(v), e => r = e.name + ': ' + e.message); 0"
    ))
    .unwrap_or_else(|e| panic!("{e}"));
    idle(p);
    p.evaluate("r").expect("чтение")
}

fn eval(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| panic!("{e}"))
}

#[test]
fn reads_and_writes() {
    let jar = Arc::new(Jar::default());
    let mut p = page(Some(jar), "");
    assert_eq!(eval(&mut p, "[cookieStore === cookieStore, String(cookieStore), cookieStore instanceof EventTarget].join()"), "true,[object CookieStore],true");
    assert_eq!(
        run(&mut p, "const s = await cookieStore.set(' a ', '1'); return s + JSON.stringify(await cookieStore.get('a'))"),
        r#"undefined{"domain":null,"expires":null,"name":"a","partitioned":false,"path":"/","sameSite":"strict","secure":true,"value":"1"}"#
    );
    assert_eq!(
        run(
            &mut p,
            "await cookieStore.set({name: 'b', value: '2', domain: 'a.test', path: '/dir', expires: 4e12, sameSite: 'lax'}); \
             return JSON.stringify(await cookieStore.get({name: 'b'}))"
        ),
        r#"{"domain":"a.test","expires":4000000000000,"name":"b","partitioned":false,"path":"/dir/","sameSite":"lax","secure":true,"value":"2"}"#
    );
    assert_eq!(
        run(
            &mut p,
            "const n = async (...a) => (await cookieStore.getAll(...a)).map(c => c.name).join('+'); \
             return [await n(), await n('b'), await n({}), await n({url: location.href}), await cookieStore.get('x')].join()"
        ),
        "a+b,b,a+b,a+b,"
    );
    assert_eq!(run(&mut p, "await cookieStore.delete('a'); await cookieStore.delete({name: 'b', domain: 'a.test'}); return (await cookieStore.getAll()).length"), "0");
}

/// URL хранилища — URL создания документа, даже если `pushState` был до первого обращения.
#[test]
fn uses_the_creation_url() {
    let mut p = page(Some(Arc::new(Jar::default())), "");
    eval(&mut p, "window.created = location.href; history.pushState({}, '', '/different/path'); 0");
    assert_eq!(run(&mut p, "return (await cookieStore.getAll({url: created + '#x'})).length"), "0");
    assert_eq!(
        run(&mut p, "return cookieStore.getAll({url: location.href})"),
        "TypeError: Failed to execute 'getAll' on 'CookieStore': URL must match the document URL"
    );
}

/// Ответ хранилища — задача, а не микрозадача вызова.
#[test]
fn answers_in_a_task() {
    let mut p = page(Some(Arc::new(Jar::default())), "");
    eval(&mut p, "window.log = []; cookieStore.get('a').then(() => log.push('get')); Promise.resolve().then(() => log.push('micro')); log.push('sync'); 0");
    assert_eq!(eval(&mut p, "log.join()"), "sync,micro");
    idle(&mut p);
    assert_eq!(eval(&mut p, "log.join()"), "sync,micro,get");
}

#[test]
fn rejects() {
    let jar = Arc::new(Jar::default());
    let mut p = page(Some(jar.clone()), "");
    for (src, want) in [
        ("get()", "TypeError: Failed to execute 'get' on 'CookieStore': CookieStoreGetOptions must not be empty"),
        ("get({url: '/other'})", "TypeError: Failed to execute 'get' on 'CookieStore': URL must match the document URL"),
        ("getAll({url: '/other'})", "TypeError: Failed to execute 'getAll' on 'CookieStore': URL must match the document URL"),
        ("set('', 'a=b')", "TypeError: Failed to execute 'set' on 'CookieStore': Cookie value cannot contain '=' if the name is empty"),
        (
            "set({name: 'a', value: 'b', domain: 'b.test'})",
            "TypeError: Failed to execute 'set' on 'CookieStore': Cookie domain must domain-match current host",
        ),
    ] {
        assert_eq!(run(&mut p, &format!("return cookieStore.{src}")), want, "{src}");
    }
    assert!(jar.writes.lock().unwrap().is_empty());
    let malformed = "Cookie was malformed and could not be stored, due to problem(s) while parsing.";
    assert_eq!(run(&mut p, "return cookieStore.set('bad', 'x')"), format!("TypeError: Failed to execute 'set' on 'CookieStore': {malformed}"));
    assert_eq!(run(&mut p, "return cookieStore.delete('bad')"), format!("TypeError: Failed to execute 'delete' on 'CookieStore': {malformed}"));
}

#[test]
fn without_backend() {
    let want = |op: &str| format!("InvalidStateError: Failed to execute '{op}' on 'CookieStore': CookieStore backend went away");
    for jar in [None, Some(Arc::new(Jar { plain: true, ..Jar::default() }))] {
        let mut p = page(jar, "");
        assert_eq!(run(&mut p, "cookieStore.onchange = () => {}; return cookieStore.getAll()"), want("getAll"));
        assert_eq!(run(&mut p, "return cookieStore.set('a', 'b')"), want("set"));
    }
}

#[test]
fn change_event() {
    let jar = Arc::new(Jar::default());
    let mut p = page(Some(jar.clone()), "");
    eval(
        &mut p,
        "window.log = []; cookieStore.onchange = e => log.push([e.constructor.name, e.type, e.isTrusted, e.bubbles, e.cancelable, \
         e.changed === e.changed, Object.isFrozen(e.changed), JSON.stringify(e.changed.map(c => [c.name, c.value])), \
         JSON.stringify(e.deleted.map(c => [c.name, c.value, 'expires' in c]))].join()); 0",
    );
    assert_eq!(jar.subscribers(), 1);
    run(&mut p, "await cookieStore.set('a', '1'); await cookieStore.set('a', '2'); await cookieStore.delete('a')");
    let head = "CookieChangeEvent,change,true,false,false,true,true";
    assert_eq!(
        eval(&mut p, "log.join('|')"),
        format!("{head},[[\"a\",\"1\"]],[]|{head},[[\"a\",\"2\"]],[]|{head},[],[[\"a\",null,false]]")
    );
}

#[test]
fn write_settles_before_its_event() {
    let mut p = page(Some(Arc::new(Jar::default())), "");
    eval(&mut p, "window.log = []; cookieStore.onchange = () => log.push('event'); cookieStore.set('a', '1').then(() => log.push('set')); 0");
    idle(&mut p);
    assert_eq!(eval(&mut p, "log.join()"), "set,event");
}

/// Подписка есть, пока есть слушатели любого типа; уже отправленное уведомление после снятия
/// слушателей не доставляется.
#[test]
fn subscription_follows_listeners() {
    let jar = Arc::new(Jar::default());
    let mut p = page(Some(jar.clone()), "");
    assert_eq!(jar.subscribers(), 0);
    eval(&mut p, "window.n = 0; window.f = () => n++; cookieStore.addEventListener('other', f); 0");
    assert_eq!(jar.subscribers(), 1);
    eval(&mut p, "cookieStore.removeEventListener('other', f); 0");
    assert_eq!(jar.subscribers(), 0);

    eval(&mut p, "cookieStore.addEventListener('change', f, {once: true}); 0");
    run(&mut p, "await cookieStore.set('a', '1'); await cookieStore.set('b', '1')");
    assert_eq!((eval(&mut p, "n").as_str(), jar.subscribers()), ("1", 0));

    eval(&mut p, "cookieStore.onchange = f; cookieStore.set('c', '1'); cookieStore.onchange = null; cookieStore.onchange = f; 0");
    idle(&mut p);
    assert_eq!((eval(&mut p, "n").as_str(), jar.subscribers()), ("1", 1));
}

#[test]
fn event_constructor() {
    let mut p = page(None, "");
    assert_eq!(
        eval(
            &mut p,
            "const e = new CookieChangeEvent('x', {bubbles: true, changed: [{name: 'a', value: 'b'}]}); \
             [e.type, e.bubbles, e.isTrusted, JSON.stringify(e.changed), JSON.stringify(e.deleted), e.deleted === e.deleted].join('|')"
        ),
        r#"x|true|false|[{"name":"a","value":"b"}]|[]|true"#
    );
}

/// Снятый кадр: хранилища нет, подписка снята первым же уведомлением.
#[test]
fn detached_frame() {
    let jar = Arc::new(Jar::default());
    let mut p = page(Some(jar.clone()), "<iframe></iframe>");
    eval(&mut p, "window.f = document.querySelector('iframe'); window.cs = f.contentWindow.cookieStore; cs.onchange = () => { throw 1 }; f.remove(); 0");
    assert_eq!(
        run(&mut p, "return cs.getAll().then(() => 'ok', e => e.name)"),
        "InvalidStateError"
    );
    run(&mut p, "await cookieStore.set('a', '1')");
    assert_eq!(eval(&mut p, "String(cookieStore.onchange)"), "null");
}
