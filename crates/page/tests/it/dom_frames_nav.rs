#![forbid(unsafe_code)]
//! Интерфейс навигации кадров для page (T3) с поддельным `FrameHost`: «process the iframe
//! attributes» (вставка и смена `src`/`srcdoc`), фиксация документа с переиспользованием окна
//! или новым окном, `load` владельца после `load` окна кадра, `load` родителя после кадров.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use untra_bindings::{ContextInfo, Platform};
use untra_dom::{FrameCommit, FrameHost, FrameRequest, FrameTarget, Node, Window};
use untra_js::{Gc, Root, Runtime, Scope};
use untra_js_core::glue::{self, GlobalRef};
use untra_js_core::v8;
use url::Url;

/// Поддельный создатель кадров: контексты — как у страницы (без прокси между окнами),
/// навигации записываются, ответ `navigate` задаёт тест.
struct Fake {
    template: Option<GlobalRef<v8::ObjectTemplate>>,
    navs: RefCell<Vec<String>>,
    start: Cell<bool>,
    replaced: Cell<usize>,
}

fn context_of<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, Window>) -> Option<v8::Local<'s, v8::Context>> {
    let global = untra_js::to_js(cx, window);
    let pin = glue::pin(cx);
    glue::object_local(global).get_creation_context(pin)
}

impl Fake {
    fn context<'s>(&self, cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, parent: Gc<'s, Window>, same: bool) -> bool {
        let Some(template) = &self.template else { return false };
        let token = match same {
            true => match context_of(cx, parent) {
                Some(p) => Some(p.get_security_token(glue::pin(cx))),
                None => return false,
            },
            false => None,
        };
        let pin = glue::pin(cx);
        let template = template.get(pin);
        let context = glue::new_context(pin, Some(template));
        if let Some(token) = token {
            context.set_security_token(token);
        }
        let scope = &mut v8::ContextScope::new(pin, context);
        let global = context.global(scope);
        untra_bindings::glue::expose(scope, global, ContextInfo { secure: true });
        glue::bind_global(scope, context, window);
        // Обёртка документа и кэш `document` — как у страницы.
        untra_page::cache_document(scope, context, window);
        true
    }
}

impl FrameHost for Fake {
    fn create<'s>(&self, cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, parent: Gc<'s, Window>, _secure: bool, same: bool) -> bool {
        self.context(cx, window, parent, same)
    }

    fn destroy<'s>(&self, cx: &mut Scope<'s, '_>, window: Gc<'s, Window>) {
        if let Some(context) = context_of(cx, window) {
            glue::detach_context(glue::pin(cx), context);
        }
    }

    fn navigate<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        _frame: Gc<'s, Window>,
        owner: Gc<'s, Node>,
        target: FrameTarget,
        _request: Option<FrameRequest<'s>>,
    ) -> bool {
        let id = owner.attribute(cx, "id").unwrap_or_default();
        let t = match target {
            FrameTarget::Url(u) => format!("{id}:url:{u}"),
            FrameTarget::Srcdoc(d) => format!("{id}:srcdoc:{d}"),
        };
        self.navs.borrow_mut().push(t);
        self.start.get()
    }

    fn replace<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        old: Gc<'s, Window>,
        window: Gc<'s, Window>,
        parent: Gc<'s, Window>,
        _secure: bool,
        same: bool,
    ) -> bool {
        self.replaced.set(self.replaced.get() + 1);
        self.destroy(cx, old);
        self.context(cx, window, parent, same)
    }
}

struct Env {
    rt: Runtime,
    ctx: GlobalRef<v8::Context>,
    window: Root<Window>,
    fake: Rc<Fake>,
    _host: Rc<dyn FrameHost>,
}

fn env(url: &str) -> Env {
    untra_page::init(untra_page::InitOptions::default());
    let mut rt = Runtime::new();
    let url = Url::parse(url).expect("URL");
    let (ctx, window, fake, host) = rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let template = untra_glue::install(hs, Platform::host(), untra_bindings::GlobalKind::Window)
            .expect("новый изолят");
        let fake = Rc::new(Fake {
            template: Some(GlobalRef::new(hs, template)),
            navs: RefCell::new(Vec::new()),
            start: Cell::new(false),
            replaced: Cell::new(0),
        });
        let host: Rc<dyn FrameHost> = fake.clone();
        untra_dom::set_frame_host(Some(&host));
        let context = glue::new_context(hs, Some(template));
        let scope = &mut v8::ContextScope::new(hs, context);
        let global = context.global(scope);
        untra_bindings::glue::expose(scope, global, ContextInfo { secure: true });
        let document = untra_dom::new_document(glue::cx(scope));
        let window = untra_dom::new_window(glue::cx(scope), document, url, None);
        glue::bind_global(scope, context, window);
        untra_page::cache_document(scope, context, window);
        (GlobalRef::new(scope, context), Root::new(window), fake, host)
    });
    let mut e = Env { rt, ctx, window, fake, _host: host };
    e.eval(
        "globalThis.log = []; globalThis.$ = id => document.getElementById(id); document.appendChild(document.createElement('html')).appendChild(document.createElement('body')); 0",
    );
    e
}

impl Env {
    fn with<R>(&mut self, f: impl for<'s, 'i> FnOnce(&mut Scope<'s, 'i>, Gc<'s, Window>) -> R) -> R {
        let (ctx, window) = (&self.ctx, &self.window);
        self.rt.scope(|rs| {
            let hs = glue::runtime_pin(rs);
            let c = ctx.get(hs);
            let s = &mut v8::ContextScope::new(hs, c);
            let cx = glue::cx(s);
            let w = window.get(cx);
            let r = f(cx, w);
            glue::microtask_checkpoint(glue::pin(cx));
            r
        })
    }

    fn eval(&mut self, src: &str) -> String {
        self.with(|cx, _| {
            let scope = glue::pin(cx);
            match run(scope, src) {
                Ok(v) => v.to_rust_string_lossy(scope),
                Err(e) => e,
            }
        })
    }

    fn navs(&self) -> Vec<String> {
        std::mem::take(&mut *self.fake.navs.borrow_mut())
    }

    /// Окно кадра элемента `#id`.
    fn frame(&mut self, id: &str) -> Root<Window> {
        let src = format!("$('{id}').contentWindow");
        self.with(|cx, _| {
            let v = run(glue::pin(cx), &src).expect("окно кадра");
            Root::new(glue::js_value(v).downcast::<Window>(cx).expect("окно кадра"))
        })
    }

    /// Фиксация пустого документа с URL `url` в кадре `#id`; возврат — то же ли окно.
    fn commit(&mut self, id: &str, url: &str) -> Option<bool> {
        let frame = self.frame(id);
        let url = Url::parse(url).expect("URL");
        self.with(|cx, _| {
            let f = frame.get(cx);
            let doc = untra_dom::new_document(cx);
            let commit = FrameCommit {
                url,
                encoding: "UTF-8".into(),
                content_type: "text/html".into(),
                referrer: String::new(),
            };
            let w = untra_dom::commit_frame_document(cx, f, doc, commit)?;
            // Новый документ окна — в кэш `document` его контекста, как у страницы.
            if let Some(ctx) = context_of(cx, w) {
                let scope = &mut v8::ContextScope::new(glue::pin(cx), ctx);
                untra_page::cache_document(scope, ctx, w);
            }
            Some(Gc::ptr_eq(w, f))
        })
    }

    fn finish(&mut self, frame: Option<&Root<Window>>) {
        self.with(|cx, top| {
            let w = frame.map_or(top, |f| f.get(cx));
            untra_dom::finish_parsing(cx, w);
        });
    }
}

/// Скрипт под `TryCatch`: значение или текст исключения.
fn run<'s>(scope: &mut v8::PinScope<'s, '_>, src: &str) -> Result<v8::Local<'s, v8::Value>, String> {
    v8::tc_scope!(let tc, scope);
    let src = v8::String::new(tc, src).expect("исходник");
    match v8::Script::compile(tc, src, None).and_then(|s| s.run(tc)) {
        Some(v) => Ok(v),
        None => Err(format!("ошибка: {}", tc.exception().map_or_else(String::new, |e| e.to_rust_string_lossy(tc)))),
    }
}

#[test]
fn insertion_navigates_except_about_blank() {
    let mut e = env("https://a.test/dir/page.html");
    assert_eq!(
        e.eval(
            "for (const [id, a, v] of [['a', null], ['b', 'src', ''], ['c', 'src', 'about:blank'], \
              ['d', 'src', ' f.html '], ['e', 'srcdoc', '<p>x'], ['g', 'src', 'http://[']]) { \
              const f = document.createElement('iframe'); f.id = id; if (a) f.setAttribute(a, v); \
              f.onload = () => log.push(id); document.body.append(f); } log.join()"
        ),
        "a,b,c,g"
    );
    assert_eq!(e.navs(), ["d:url:https://a.test/dir/f.html", "e:srcdoc:<p>x"]);
}

#[test]
fn attribute_changes_follow_blink() {
    let mut e = env("https://a.test/");
    e.eval("const f = document.createElement('iframe'); f.id = 'f'; document.body.append(f); \
            f.onload = () => log.push('load'); 0");
    assert!(e.navs().is_empty());
    e.eval("f.src = 'x.html'; f.src = 'about:blank'; f.setAttribute('srcdoc', 'd'); f.src = 'y.html'; f.removeAttribute('srcdoc'); \
            f.removeAttribute('src'); f.setAttribute('srcdoc', 'e'); f.removeAttribute('srcdoc'); 0");
    assert_eq!(
        e.navs(),
        [
            "f:url:https://a.test/x.html",
            "f:url:about:blank",
            "f:srcdoc:d",
            "f:url:https://a.test/y.html",
            "f:url:about:blank",
            "f:srcdoc:e",
            "f:url:about:blank",
        ]
    );
    // Смена атрибута к `about:blank` — навигация, без синхронного `load`; вне документа — ничего.
    assert_eq!(e.eval("const g = document.createElement('iframe'); g.src = 'z.html'; log.join()"), "");
    assert!(e.navs().is_empty());
}

#[test]
fn commit_reuses_initial_window_for_same_origin() {
    let mut e = env("https://a.test/");
    e.eval("const f = document.createElement('iframe'); f.id = 'f'; document.body.append(f); \
            globalThis.w0 = f.contentWindow; globalThis.d0 = f.contentDocument; w0.marker = 1; \
            w0.addEventListener('load', () => log.push('frame')); f.onload = () => log.push('owner'); 0");
    assert_eq!(e.commit("f", "https://a.test/f.html"), Some(true));
    assert_eq!(
        e.eval("[f.contentWindow === w0, w0.marker, f.contentDocument !== d0, d0.defaultView, \
                w0.location.href, f.contentDocument.referrer === ''].join()"),
        "true,1,true,,https://a.test/f.html,true"
    );
    let frame = e.frame("f");
    e.finish(Some(&frame));
    assert_eq!(e.eval("log.join()"), "frame,owner");
    // Документ уже не начальный: та же навигация — новое окно на месте прежнего.
    assert_eq!(e.commit("f", "https://a.test/g.html"), Some(false));
    assert_eq!(e.fake.replaced.get(), 1);
    assert_eq!(
        e.eval("[f.contentWindow !== w0, frames.length, frames[0] === f.contentWindow, w0.closed, \
                f.contentWindow.location.href].join()"),
        "true,1,true,true,https://a.test/g.html"
    );
}

#[test]
fn commit_new_window_for_other_origin_and_after_open() {
    let mut e = env("https://a.test/");
    e.eval("for (const id of ['x', 'y']) { const f = document.createElement('iframe'); f.id = id; document.body.append(f); } \
            globalThis.wx = $('x').contentWindow; globalThis.wy = $('y').contentWindow; $('y').contentDocument.open(); 0");
    assert_eq!(e.commit("x", "https://b.test/"), Some(false));
    assert_eq!(e.commit("y", "https://a.test/y.html"), Some(false));
    assert_eq!(e.fake.replaced.get(), 2);
    assert_eq!(e.eval("[$('x').contentWindow !== wx, $('y').contentWindow !== wy, wy.closed].join()"), "true,true,true");
    // `about:srcdoc` наследует происхождение родителя: начальное окно переиспользуется.
    e.eval("const s = document.createElement('iframe'); s.id = 's'; document.body.append(s); 0");
    assert_eq!(e.commit("s", "about:srcdoc"), Some(true));
}

#[test]
fn parent_load_waits_for_loading_frames() {
    let mut e = env("https://a.test/");
    e.fake.start.set(true);
    e.eval("addEventListener('load', () => log.push('top:' + document.readyState)); \
            const f = document.createElement('iframe'); f.id = 'f'; f.src = 'f.html'; document.body.append(f); \
            f.onload = () => log.push('owner'); f.contentWindow.addEventListener('load', () => log.push('frame')); 0");
    e.finish(None);
    assert_eq!(e.eval("[log.join(), document.readyState].join('|')"), "|interactive");
    assert_eq!(e.commit("f", "https://a.test/f.html"), Some(true));
    let frame = e.frame("f");
    e.finish(Some(&frame));
    assert_eq!(e.eval("[log.join(), document.readyState].join('|')"), "frame,owner,top:complete|complete");
}

#[test]
fn removed_or_aborted_frame_releases_parent_load() {
    let mut e = env("https://a.test/");
    e.fake.start.set(true);
    e.eval("addEventListener('load', () => log.push('top')); \
            for (const id of ['f', 'g']) { const el = document.createElement('iframe'); el.id = id; el.src = id + '.html'; \
              document.body.append(el); } 0");
    e.finish(None);
    assert_eq!(e.eval("log.join()"), "");
    e.eval("f.remove(); 0");
    assert_eq!(e.eval("log.join()"), "");
    let g = e.frame("g");
    e.with(|cx, _| untra_dom::abort_frame_navigation(cx, g.get(cx)));
    assert_eq!(e.eval("[log.join(), $('g').contentWindow !== null].join()"), "top,true");
}
