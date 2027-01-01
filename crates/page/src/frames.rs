//! Кадры страницы (ADR 036): realm кадра — второй контекст V8 в изоляте страницы с тем же
//! шаблоном глобального объекта и теми же шагами, что у страницы; навигация кадра (HTML
//! «navigate», Blink `FrameLoader::StartNavigation`) — `about:blank`, `about:srcdoc`,
//! `javascript:` и загрузка через загрузчик страницы, как навигация верхнего уровня.

use crate::encoding;
use crate::lifecycle::{Lifecycles, Track};
use crate::loader::{
    CacheMode, Cancel, CredentialsMode, Destination, LoadResult, RedirectMode, ReferrerPolicy, Reply, Request, RequestMode,
    RequestSource, ResourceLoader, is_local, referrer_by,
};
use crate::navtiming::Load;
use crate::net_console::elided;
use crate::scripts::{self, Classic, Host};
use crate::worlds::{self, ContextId, FrameId};
use encoding_rs::{Encoding, UTF_8};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use untra_bindings::ContextInfo;
use untra_dom::{FrameCommit, FrameRequest, FrameTarget, Node, Window};
use untra_js::event_loop::{self, TaskSource};
use untra_js::{Gc, Root, Scope};
use untra_js_core::glue::{self, GlobalRef};
use untra_js_core::v8;
use url::Url;

/// Создатель и навигатор кадров страницы (`untra_dom::FrameHost`).
pub(crate) struct Frames(Rc<Inner>);

impl Frames {
    /// Кадр окна `w` (не вложенное окно — главный кадр).
    pub(crate) fn frame_of<'s>(&self, cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> FrameId {
        self.0.frame_id(cx, w)
    }

    /// `template` — шаблон глобального объекта из установки привязок; `loader` и `timeout` —
    /// как у страницы; `top_encoding` — кодировка документа верхнего уровня; `virtual_time` —
    /// у цикла виртуальные часы (замеры сети в отметки документов кадров не идут).
    pub(crate) fn new(
        template: Option<GlobalRef<v8::ObjectTemplate>>,
        loader: Option<Arc<dyn ResourceLoader>>,
        timeout: Option<Duration>,
        top_encoding: &'static Encoding,
        virtual_time: bool,
    ) -> Self {
        crate::navtiming::set_virtual_time(virtual_time);
        Frames(Rc::new(Inner {
            template,
            loader,
            timeout,
            top_encoding,
            virtual_time,
            frames: RefCell::new(Vec::new()),
            navs: RefCell::new(Vec::new()),
            next: Cell::new(0),
            next_frame: Cell::new(0),
            top: RefCell::new(None),
            worlds: RefCell::new(worlds::State::default()),
            lifecycle: Lifecycles::default(),
            journal: RefCell::new(None),
            opened: RefCell::default(),
            turns: RefCell::default(),
        }))
    }

    pub(crate) fn inner(&self) -> &Inner {
        &self.0
    }

    /// Журнал жизненного цикла документов кадров страницы.
    pub(crate) fn lifecycle(&self) -> &Lifecycles {
        &self.0.lifecycle
    }
}

pub(crate) struct Inner {
    template: Option<GlobalRef<v8::ObjectTemplate>>,
    loader: Option<Arc<dyn ResourceLoader>>,
    timeout: Option<Duration>,
    top_encoding: &'static Encoding,
    /// Часы цикла виртуальные ([`crate::LoadOptions::virtual_time`]).
    virtual_time: bool,
    /// Живые кадры страницы. Дерево кадров ведёт страница: у окна в `untra-dom` нет
    /// публичного родителя.
    frames: RefCell<Vec<Frame>>,
    /// Начатые навигации (Blink: навигация кадра и ожидающие `javascript:` URL).
    navs: RefCell<Vec<Nav>>,
    next: Cell<u64>,
    /// Последний номер вложенного кадра ([`FrameId`]).
    next_frame: Cell<u64>,
    /// Главный кадр (ставит страница после создания своего контекста).
    top: RefCell<Option<Top>>,
    /// Изолированные миры, контексты кадров и скрипты нового документа (ADR 060).
    worlds: RefCell<worlds::State>,
    /// Журнал жизненного цикла документов кадров страницы.
    pub(crate) lifecycle: Lifecycles,
    /// Журнал событий кадров ([`Page::enable_frame_events`]): событие и его место среди событий
    /// контекстов (`worlds::State::events`) на момент записи.
    journal: RefCell<Option<Vec<(usize, FrameEvent)>>>,
    /// Неразобранные открытия окна выбора файлов: поле, кадр, `multiple` ([`crate::filechooser`]).
    pub(crate) opened: RefCell<Vec<(Root<Node>, FrameId, bool)>>,
    /// Закрытые отрезки журналов ([`crate::turn`]).
    pub(crate) turns: RefCell<std::collections::VecDeque<crate::turn::Cut>>,
}

/// Главный кадр: окно, контекст главного мира, безопасность контекста.
struct Top {
    window: Root<Window>,
    context: GlobalRef<v8::Context>,
    secure: bool,
}

/// Контекст мира прежнего документа кадра: его прокси получит контекст нового.
struct Carried {
    world: usize,
    context: GlobalRef<v8::Context>,
    /// Был объявлен ([`worlds::State::announce`]).
    announced: bool,
}

/// Кадр: номер, окно, окно родителя, кодировка документа и исполнитель его скриптов (нет —
/// начальный пустой документ, скриптам которого он не понадобился: [`Inner::script_host`]).
struct Frame {
    id: u64,
    window: Root<Window>,
    parent: Root<Window>,
    encoding: &'static Encoding,
    host: Option<Rc<Host>>,
    /// Безопасность контекста окна (`ContextInfo { secure }`), для контекстов миров.
    secure: bool,
    /// Контекст окна заменён ([`untra_dom::FrameHost::replace`]), шаги нового документа
    /// ([`Inner::new_document`]) ждут фиксации: контексты миров прежнего документа (их
    /// прокси получат контексты нового).
    fresh: Option<Vec<Carried>>,
    /// MIME документа кадра (Blink `DocumentLoader::MimeType`; начальный пустой — `text/html`).
    mime: String,
    /// Номер документа кадра: 0 — начальный пустой, +1 на фиксацию ([`SubFrame::document`]).
    document: u64,
    /// Загрузка кадра атрибутами владельца без записи `resource` в документе родителя: запись —
    /// по ответу или перед `load` владельца (Blink `fallback_timing_info_`).
    load: Option<Load>,
}

/// Начатая навигация кадра окна `window`; `cancel` — отмена запроса загрузчику.
struct Nav {
    id: u64,
    window: Root<Window>,
    cancel: Option<Cancel>,
    /// `javascript:` URL: следующая навигация его отменяет, сам он прежнюю — нет.
    script: bool,
}

/// Документ, фиксируемый в кадре.
struct Doc {
    url: Url,
    html: String,
    encoding: &'static Encoding,
    content_type: String,
    referrer: String,
    /// Политика реферера документа ([`Window::set_referrer_policy`]); `None` — по умолчанию.
    policy: Option<String>,
    /// Сведения о сетевой навигации ([`untra_dom::NavigationInfo`]); `about:blank`, `srcdoc` и
    /// страница ошибки — без них.
    nav: Option<untra_dom::NavigationInfo>,
    /// Заголовок ответа `Refresh` ([`untra_dom::handle_http_refresh_header`]); без ответа — нет.
    refresh: Option<String>,
}

impl Doc {
    /// Пустой документ (Blink `DocumentLoader::InitializeEmptyResponse`: `text/html`, UTF-8).
    fn empty(url: Url, referrer: String, policy: Option<String>) -> Self {
        Doc { url, html: String::new(), encoding: UTF_8, content_type: "text/html".into(), referrer, policy, nav: None, refresh: None }
    }

    /// Страница ошибки Chrome (`chrome-error://chromewebdata/`, своё непрозрачное
    /// происхождение); её разметка — долг.
    fn error() -> Self {
        Doc::empty(Url::parse("chrome-error://chromewebdata/").expect("URL страницы ошибки"), String::new(), None)
    }
}

/// Контекст V8 окна в мире текущего контекста: контекст создания его обёртки.
fn context_of<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, Window>) -> Option<v8::Local<'s, v8::Context>> {
    let global = untra_js::to_js(cx, window);
    let pin = glue::pin(cx);
    glue::object_local(global).get_creation_context(pin)
}

/// Шаги страницы для нового контекста окна `window` (главный или изолированный мир):
/// маркер безопасности, порядок ключей встроенных, привязки, глобальный объект — окно,
/// обёртка документа — сразу в этом контексте (ADR 036 п. 6) и в кэш `document`.
fn setup<'s>(
    pin: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Context>,
    token: Option<v8::Local<'s, v8::Value>>,
    secure: bool,
    window: Gc<'s, Window>,
) {
    if let Some(token) = token {
        context.set_security_token(token);
    }
    let scope = &mut v8::ContextScope::new(pin, context);
    let global = context.global(scope);
    super::hide_shared_array_buffer(scope, global);
    super::apply_key_order(scope, global);
    super::chrome_obj::install(scope, global);
    if window.touch_detection() {
        untra_bindings::glue::enable_touch_detection(scope);
    }
    untra_bindings::glue::expose(scope, global, ContextInfo { secure });
    glue::bind_global(scope, context, window);
    super::cache_document(scope, context, window);
}

/// HTML «matches about:blank».
fn is_about_blank(u: &Url) -> bool {
    u.scheme() == "about" && u.path() == "blank" && u.host().is_none()
}

/// Лексемы атрибута `sandbox` владельца; атрибута нет — `None`.
fn sandbox<'s>(cx: &mut Scope<'s, '_>, owner: Gc<'s, Node>) -> Option<Vec<String>> {
    owner
        .attribute(cx, "sandbox")
        .map(|v| v.split_ascii_whitespace().map(|t| t.to_ascii_lowercase()).collect())
}

/// URL `javascript:` → исходник (Blink `ProcessJavaScriptUrl`: процентная раскодировка,
/// UTF-8, иначе байты как Latin-1).
fn javascript_source(url: &Url) -> String {
    let raw = &url.as_str().as_bytes()["javascript:".len()..];
    let mut bytes = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        match (raw[i], raw.get(i + 1).copied().and_then(hex), raw.get(i + 2).copied().and_then(hex)) {
            (b'%', Some(h), Some(l)) => {
                bytes.push((h * 16 + l) as u8);
                i += 3;
            }
            (c, _, _) => {
                bytes.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(bytes).unwrap_or_else(|e| e.into_bytes().iter().map(|&b| b as char).collect())
}

/// `blob:` URL происхождения `origin` (сериализация; непрозрачное — `null`).
fn own_blob(url: &Url, origin: &str) -> bool {
    if origin == "null" {
        return url.path().starts_with("null/");
    }
    url.origin().ascii_serialization() == origin
}

/// Запрос документа кадра и то, что нужно для его ответа.
struct Pending {
    /// URL документа-инициатора (родителя) для `document.referrer`.
    creator: Option<Url>,
    /// Политика реферера запроса.
    policy: ReferrerPolicy,
    /// Политика документа `data:`/`blob:` — копия инициатора (Blink `PolicyContainer`); у прочих —
    /// из ответа.
    inherited: Option<String>,
    /// Кадр без песочницы: кодировка родителя — умолчание документа того же происхождения.
    unsandboxed: bool,
    /// Начало навигации по часам цикла событий.
    started: Duration,
    /// URL навигации: его фрагмент в запрос не идёт, у документа остаётся (Fetch «main
    /// fetch»), переносясь через редиректы ([`crate::loader::Response::navigated_url`]).
    url: Url,
    /// Вид навигации запроса (отправка формы — по телу).
    kind: crate::navtiming::Kind,
    /// Навигация начата атрибутами владельца (Chromium `is_container_initiated`): ответ, прошедший
    /// TAO, — в записи `resource` родителя.
    load: Option<Load>,
}

impl Inner {
    /// Новый контекст V8 окна `window` кадра в окне `parent` (шаги страницы).
    fn realm<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        window: Gc<'s, Window>,
        parent: Gc<'s, Window>,
        secure: bool,
        same_origin: bool,
    ) -> bool {
        let Some(token) = self.token(cx, parent, same_origin) else { return false };
        self.realm_on(cx, window, token, secure, None)
    }

    /// Маркер безопасности контекста кадра в окне `parent`. Одно происхождение с родителем
    /// (ADR 036 п. 7) — маркер контекста окна родителя: доступ между контекстами без проверки
    /// V8. Иначе (`sandbox`, другое происхождение) у контекста свой маркер (по умолчанию — его
    /// глобальный объект) — `Some(None)`. `None` — шаблона или контекста родителя нет: кадра
    /// не будет.
    fn token<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        parent: Gc<'s, Window>,
        same_origin: bool,
    ) -> Option<Option<v8::Local<'s, v8::Value>>> {
        self.template.as_ref()?;
        match same_origin {
            true => self.context_of(cx, parent).map(|p| Some(p.get_security_token(glue::pin(cx)))),
            false => Some(None),
        }
    }

    /// Контекст окна `window` с маркером `token` (шаги страницы); `reuse` — прежний контекст
    /// кадра, чей глобальный прокси (`WindowProxy`) получает новый контекст (Blink
    /// `LocalWindowProxy::CreateContext` с прежним `global_proxy_`).
    fn realm_on<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        window: Gc<'s, Window>,
        token: Option<v8::Local<'s, v8::Value>>,
        secure: bool,
        reuse: Option<v8::Local<'s, v8::Context>>,
    ) -> bool {
        let Some(template) = &self.template else { return false };
        let pin = glue::pin(cx);
        let template = template.get(pin);
        let context = match reuse {
            Some(old) => glue::new_context_reusing(pin, Some(template), old),
            None => glue::new_context(pin, Some(template)),
        };
        setup(pin, context, token, secure, window);
        true
    }

    fn index<'s>(&self, cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Option<usize> {
        let n = self.frames.borrow().len();
        (0..n).find(|&i| {
            let f = self.frames.borrow()[i].window.get(cx);
            Gc::ptr_eq(f, w)
        })
    }

    fn parent<'s>(&self, cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Option<Gc<'s, Window>> {
        let i = self.index(cx, w)?;
        Some(self.frames.borrow()[i].parent.get(cx))
    }

    fn encoding_of<'s>(&self, cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> &'static Encoding {
        match self.index(cx, w) {
            Some(i) => self.frames.borrow()[i].encoding,
            None => self.top_encoding,
        }
    }

    /// URL, по которому судят о происхождении документа окна `w`: у `about:blank` и
    /// `about:srcdoc` — документа родителя (наследуют происхождение создателя).
    fn origin_url<'s>(&self, cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Url {
        let mut cur = w;
        loop {
            let url = cur.url(cx);
            match self.parent(cx, cur) {
                Some(p) if url.scheme() == "about" => cur = p,
                _ => return url,
            }
        }
    }

    /// Исполнитель скриптов документа кадра окна `w`; у начального пустого создаётся первым
    /// обращением, в контексте кадра.
    fn script_host<'s>(&self, cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Option<Rc<Host>> {
        let i = self.index(cx, w)?;
        let (id, document, encoding) = {
            let frames = self.frames.borrow();
            if let Some(h) = &frames[i].host {
                return Some(h.clone());
            }
            (FrameId(frames[i].id), frames[i].document, frames[i].encoding)
        };
        let ctx = self.context_of(cx, w)?;
        let scope = &mut v8::ContextScope::new(glue::pin(cx), ctx);
        let track = Track { frame: id, document, log: self.lifecycle.clone() };
        let host = scripts::new_host(scope, w, self.loader.clone(), self.timeout, encoding, track);
        self.frames.borrow_mut()[i].host = Some(host.clone());
        Some(host)
    }

    /// Начинает навигацию кадра окна `w`: прежние отменяются, разбор документа кадра прерван
    /// (Blink `FrameLoader::CancelProvisionalLoaderForNewNavigation`) — кроме случая `script`.
    fn begin<'s>(&self, cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, cancel: Option<Cancel>, script: bool) -> u64 {
        if !script {
            untra_dom::cancel_frame_parsing(cx, w);
            // После: обработчик `readystatechange` мог начать свою навигацию.
            self.cancel(cx, w, true);
            if self.index(cx, w).is_some() {
                let frame = self.frame_id(cx, w);
                self.note(self.mark(), FrameEvent::StartedLoading(frame));
            }
        }
        let id = self.next.get() + 1;
        self.next.set(id);
        self.navs.borrow_mut().push(Nav { id, window: Root::new(w), cancel, script });
        id
    }

    /// Отменяет навигации кадра окна `w`; `javascript:` — если `scripts`.
    fn cancel<'s>(&self, cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, scripts: bool) {
        let mut gone = Vec::new();
        let mut i = 0;
        while i < self.navs.borrow().len() {
            let (nw, script) = {
                let navs = self.navs.borrow();
                (navs[i].window.get(cx), navs[i].script)
            };
            if Gc::ptr_eq(nw, w) && (scripts || !script) {
                gone.push(self.navs.borrow_mut().remove(i));
            } else {
                i += 1;
            }
        }
        for n in &gone {
            if let Some(c) = &n.cancel {
                c.cancel();
            }
        }
    }

    /// Навигация `id` кончается: её окно, если она не отменена.
    fn take<'s>(&self, cx: &mut Scope<'s, '_>, id: u64) -> Option<Gc<'s, Window>> {
        let i = self.navs.borrow().iter().position(|n| n.id == id)?;
        let nav = self.navs.borrow_mut().remove(i);
        Some(nav.window.get(cx))
    }

    /// Идёт ли другая (не `javascript:`) навигация кадра окна `w`.
    fn navigating<'s>(&self, cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> bool {
        let n = self.navs.borrow().len();
        (0..n).any(|i| {
            let (nw, script) = {
                let navs = self.navs.borrow();
                (navs[i].window.get(cx), navs[i].script)
            };
            !script && Gc::ptr_eq(nw, w)
        })
    }

    /// Задача `f` сети в контексте окна `w` (снятие кадра её отбрасывает).
    fn post<'s>(
        self: &Rc<Self>,
        cx: &mut Scope<'s, '_>,
        w: Gc<'s, Window>,
        f: impl for<'a, 'i> FnOnce(&Rc<Inner>, &mut Scope<'a, 'i>) + 'static,
    ) -> bool {
        let Some(ctx) = self.context_of(cx, w) else { return false };
        let scope = &mut v8::ContextScope::new(glue::pin(cx), ctx);
        let me = self.clone();
        event_loop::post_task(glue::cx(scope), TaskSource::Networking, move |cx| {
            f(&me, cx);
            Ok(())
        });
        true
    }

    /// Навигация к готовому документу `doc` (`about:blank`, `about:srcdoc`, страница ошибки):
    /// фиксация задачей сети, как ответ загрузчика.
    fn later<'s>(self: &Rc<Self>, cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, doc: Doc) -> bool {
        let id = self.begin(cx, w, None, false);
        let posted = self.post(cx, w, move |me, cx| {
            if let Some(w) = me.take(cx, id) {
                me.commit(cx, w, doc);
            }
        });
        if !posted {
            self.take(cx, id);
        }
        posted
    }

    fn navigate<'s>(
        self: &Rc<Self>,
        cx: &mut Scope<'s, '_>,
        frame: Gc<'s, Window>,
        owner: Gc<'s, Node>,
        target: FrameTarget,
        request: Option<FrameRequest<'s>>,
    ) -> bool {
        let Some(parent) = self.parent(cx, frame) else { return false };
        // Инициатор (Blink `FrameLoadRequest::origin_window_`): документ, начавший навигацию
        // (`Location`, форма), иначе — родитель (атрибуты владельца).
        let source = request.as_ref().map_or(parent, |r| r.source);
        let creator = Window::outgoing_referrer(source, cx);
        // Политика: атрибут `referrerpolicy` владельца (Blink `LoadOrRedirectSubframe`; устаревшие
        // слова годятся) — только у навигации по атрибутам; у начатой документом — своя; иначе —
        // документа-инициатора.
        let own = match &request {
            None => owner.attribute(cx, "referrerpolicy").and_then(|p| ReferrerPolicy::parse_legacy(&p)),
            Some(r) => r.referrer_policy.and_then(ReferrerPolicy::parse),
        };
        let policy = own.or_else(|| crate::resources::document_policy(source)).unwrap_or_default();
        let referrer = |to: &Url| creator.as_ref().and_then(|c| referrer_by(policy, c, to));
        let url = match target {
            FrameTarget::Srcdoc(html) => {
                let url = Url::parse("about:srcdoc").expect("about:srcdoc");
                let referrer = referrer(&url).unwrap_or_default();
                // Политика `srcdoc` — копия родителя.
                let policy = parent.referrer_policy().map(Into::into);
                let doc = Doc { url, html, encoding: UTF_8, content_type: "text/html".into(), referrer, policy, nav: None, refresh: None };
                return self.later(cx, frame, doc);
            }
            FrameTarget::Url(url) => url,
        };
        match url.scheme() {
            "javascript" => return self.javascript(cx, frame, source, owner, &url),
            // Chromium `FilterURL`: прочие `about:` — `about:blank#blocked`; `about:srcdoc` не из
            // атрибута `srcdoc` — страница ошибки (`ERR_INVALID_URL`).
            "about" => {
                // Политика `about:blank` — копия инициатора.
                let policy = source.referrer_policy().map(Into::into);
                let referrer = referrer(&url).unwrap_or_default();
                let doc = if is_about_blank(&url) {
                    Doc::empty(url, referrer, policy)
                } else if url.path() == "srcdoc" {
                    Doc::error()
                } else {
                    let url = Url::parse("about:blank#blocked").expect("about:blank#blocked");
                    Doc::empty(url, referrer, policy)
                };
                return self.later(cx, frame, doc);
            }
            // Blink `FrameLoader::CanDisplay`: локальный ресурс — только из локального документа.
            "file" if self.origin_url(cx, source).scheme() != "file" => {
                crate::log_error(&format!("Not allowed to load local resource: {}", elided(&untra_url::without_userinfo(url.as_str()))));
                return false;
            }
            // Там же (`SecurityOrigin::CanDisplay` → `CanRequest`): `blob:` — только своего
            // происхождения; у непрозрачного инициатора — `blob:null/…`.
            "blob" if !own_blob(&url, &source.origin_text(cx)) => {
                crate::log_error(&format!("Not allowed to load local resource: {}", elided(&untra_url::without_userinfo(url.as_str()))));
                return false;
            }
            _ => {}
        }
        // Записи `resource` у `data:`/`blob:` нет (съёмка Chrome 157).
        let load = (request.is_none() && !is_local(&url)).then(|| {
            let initiator = if owner.is_html_element("frame") { "frame" } else { "iframe" };
            let origin = parent.origin_text(cx);
            Load::frame(cx, parent, url.clone(), origin, initiator)
        });
        if request.is_none()
            && let Some(i) = self.index(cx, frame)
        {
            self.frames.borrow_mut()[i].load = load.clone();
        }
        // Chromium `NavigationRequest::IsSelfReferentialURL`: у двух предков тот же URL без
        // фрагмента — страница ошибки.
        if self.self_referential(cx, parent, &url) {
            // Съёмка Chrome 157: навигация отменяется — документ прежний, `load` владельца нет.
            if is_local(&url) {
                return false;
            }
            return self.later(cx, frame, Doc::error());
        }
        let ancestors = self.ancestors(cx, parent).iter().map(|a| a.origin().ascii_serialization()).collect();
        let unsandboxed = sandbox(cx, owner).is_none_or(|s| s.iter().any(|t| t == "allow-same-origin"));
        let mut bare = url.clone();
        bare.set_fragment(None);
        // Тело `POST` формы и его тип (Blink `FormSubmission::Create`: `SetHttpBody`,
        // `SetHTTPContentType`).
        let (method, headers, body) = match request.and_then(|r| r.post) {
            Some(p) => ("POST", vec![("Content-Type".to_owned(), p.content_type)], Some(p.body)),
            None => ("GET", Vec::new(), None),
        };
        let request = Request {
            url: bare,
            method: method.into(),
            headers,
            body,
            // Fetch «destination» вложенной навигации: `frame` для `<frame>`.
            destination: if owner.is_html_element("frame") { Destination::Frame } else { Destination::Iframe },
            mode: RequestMode::Navigate,
            referrer: referrer(&url),
            referrer_policy: policy,
            initiator: Some(source.origin_text(cx)),
            credentials: CredentialsMode::Include,
            redirect: RedirectMode::Follow,
            async_or_defer: false,
            source: RequestSource::Fetch,
            use_cors_preflight: false,
            exempt_headers: Vec::new(),
            ancestors,
            user_activation: false,
            body_from_history: false,
            cache: CacheMode::Default,
            client_hints: Some(untra_dom::client_hints_delegate::frame_navigation(cx, parent, owner)),
        };
        let Some(ctx) = self.context_of(cx, frame) else { return false };
        let cancel = Cancel::default();
        let id = self.begin(cx, frame, Some(cancel.clone()), false);
        // Кадр снят обработчиком `readystatechange` прерванного документа.
        if self.index(cx, frame).is_none() {
            self.take(cx, id);
            return false;
        }
        let kind = crate::navtiming::kind(&request);
        let inherited = is_local(&request.url).then(|| source.referrer_policy().map(Into::into)).flatten();
        let pending = Pending { creator, policy, inherited, unsandboxed, url, kind, started: event_loop::now(cx), load };
        // `frame-src` родителя проверяет сеть: запрет — ошибка `net::ERR_BLOCKED_BY_CSP` (ADR 106).
        let csp = untra_dom::csp_policies(cx, parent);
        let (destination, none) = (request.destination, crate::csp::Initiator::NONE);
        let allowed = crate::csp::allow(cx, &csp, destination, &request.url, &none);
        // Ответ `data:`/`blob:` — без загрузчика и до возврата: отзыв `blob:` URL после начала
        // навигации ей не мешает (Blink `FrameLoadRequest`: `BlobURLToken`).
        let local = (allowed && is_local(&request.url)).then(|| self.local_response(cx, source, &request));
        let reply = {
            let scope = &mut v8::ContextScope::new(glue::pin(cx), ctx);
            let me = self.clone();
            let remote = event_loop::remote(glue::cx(scope), TaskSource::Networking, move |cx, mut r: Option<LoadResult>| {
                if let Some(Ok(resp)) = &r
                    && !crate::csp::allow_redirects(cx, &csp, destination, resp, &none)
                {
                    r = Some(Err(crate::csp::blocked_frame()));
                }
                me.delivered(cx, id, r, pending);
                Ok(())
            });
            Reply::to_loop(remote).with_cancel(cancel)
        };
        match (&self.loader, local) {
            _ if !allowed => reply.send(Err(crate::csp::blocked_frame())),
            (_, Some(result)) => reply.send(result),
            (Some(l), None) => {
                let from = parent.url(cx);
                l.start(request, crate::netlog_origin::mark(cx, Some(frame), "parser", Some(&from), reply));
            }
            (None, None) => reply.send(Err(crate::loader::LoadError("no loader (network is not allowed)".into()))),
        }
        true
    }

    /// Ответ на навигацию `data:` или `blob:`; реестр `blob:` — происхождения инициатора `source`.
    fn local_response<'s>(&self, cx: &mut Scope<'s, '_>, source: Gc<'s, Window>, request: &Request) -> LoadResult {
        if request.url.scheme() == "data" {
            return scripts::data_response(request);
        }
        let failed = |why: String| crate::loader::LoadError(why);
        let ctx = self.context_of(cx, source).ok_or_else(|| failed("blob: initiator is gone".into()))?;
        let scope = &mut v8::ContextScope::new(glue::pin(cx), ctx);
        let fetch = untra_web::NetRequest {
            url: request.url.clone(),
            method: request.method.clone(),
            headers: Vec::new(),
            body: None,
            mode: untra_bindings::RequestMode::SameOrigin,
            credentials: untra_bindings::RequestCredentials::SameOrigin,
            redirect: untra_bindings::RequestRedirect::Follow,
            referrer: untra_web::Referrer::None,
            referrer_policy: untra_bindings::ReferrerPolicy::Empty,
            source: untra_web::RequestSource::Fetch,
            use_cors_preflight: false,
            cache: untra_bindings::RequestCache::Default,
            exempt_headers: Vec::new(),
        };
        let mut r = untra_web::fetch_sync(glue::cx(scope), fetch, None).map_err(|e| failed(format!("{}: {e:?}", untra_url::without_userinfo(request.url.as_str()))))?;
        // Тип тела `blob:` не подбирается (net `ShouldSniffMimeType`: схема), пустой — `text/plain`.
        for (_, v) in r.headers.iter_mut().filter(|(n, v)| n.eq_ignore_ascii_case("content-type") && v.is_empty()) {
            *v = "text/plain".into();
        }
        Ok(crate::loader::Response {
            nav: None,
            status: r.status,
            status_text: r.status_text,
            headers: r.headers,
            body: r.body,
            url: r.url,
            redirects: Vec::new(),
            tainting: Default::default(),
        })
    }

    /// URL происхождения документов-предков от `parent` до верхнего уровня.
    fn ancestors<'s>(&self, cx: &mut Scope<'s, '_>, parent: Gc<'s, Window>) -> Vec<Url> {
        let mut out = Vec::new();
        let mut cur = Some(parent);
        while let Some(w) = cur {
            out.push(self.origin_url(cx, w));
            cur = self.parent(cx, w);
        }
        out
    }

    /// Есть ли среди предков (от `parent` вверх) два документа с URL `url` без фрагмента.
    fn self_referential<'s>(&self, cx: &mut Scope<'s, '_>, parent: Gc<'s, Window>, url: &Url) -> bool {
        let strip = |u: &Url| {
            let mut u = u.clone();
            u.set_fragment(None);
            u
        };
        let target = strip(url);
        let mut found = false;
        let mut cur = Some(parent);
        while let Some(w) = cur {
            if strip(&w.url(cx)) == target {
                if found {
                    return true;
                }
                found = true;
            }
            cur = self.parent(cx, w);
        }
        false
    }

    /// Ответ загрузчика на навигацию `id`.
    fn delivered(&self, cx: &mut Scope<'_, '_>, id: u64, result: Option<LoadResult>, p: Pending) {
        let Some(frame) = self.take(cx, id) else { return };
        let mut response = match result {
            Some(Ok(r)) => r,
            failed => {
                let why = match failed {
                    Some(Err(e)) => e.0,
                    _ => "loader dropped the request".into(),
                };
                crate::log_error(&format!("frame: {why}"));
                self.commit(cx, frame, Doc::error());
                return;
            }
        };
        let Some(parent) = self.parent(cx, frame) else { return };
        let ancestors = self.ancestors(cx, parent);
        if let Some(why) = crate::embed::blocked(&response, &ancestors) {
            crate::log_error(&why);
            self.commit(cx, frame, Doc::error());
            return;
        }
        // Ответ без содержимого: документ не меняется (Blink `DidDropNavigation`); запись — без типа
        // (`LocalFrameMojoHandler::AddResourceTimingEntryForFailedSubframeNavigation`).
        let empty = matches!(response.status, 204 | 205);
        if empty {
            response.headers.retain(|(n, _)| !n.eq_ignore_ascii_case("content-type"));
        }
        // Скачивание: документ не меняется, записи нет; неуспешное — страница ошибки (Chromium
        // `NavigationRequest::OnResponseStarted`, `IsFailedDownload`).
        let download = !empty && encoding::is_download(&response);
        if download && !(200..300).contains(&response.status) {
            crate::log_error(&format!("{}: download failed with status {}", elided(&untra_url::without_userinfo(response.url.as_str())), response.status));
            self.commit(cx, frame, Doc::error());
            return;
        }
        // Запись у родителя (Blink `HTMLFrameOwnerElement::AddResourceTiming`); без TAO — запасная
        // перед `load` владельца.
        if let Some(load) = p.load.as_ref().filter(|l| !download && l.allowed(&response)) {
            load.finish_with(cx, Some(&response));
        }
        if empty || download {
            self.expose(cx, frame);
            untra_dom::abort_frame_navigation(cx, frame);
            return;
        }
        let same = p.unsandboxed && response.url.origin() == ancestors[0].origin();
        let fallback = if same { self.encoding_of(cx, parent) } else { encoding::DEFAULT_ENCODING };
        match encoding::document_in(&response, fallback) {
            Ok(d) => {
                let referrer = p.creator.as_ref().and_then(|c| referrer_by(p.policy, c, &response.url)).unwrap_or_default();
                let elapsed = event_loop::now(cx).saturating_sub(p.started);
                let nav = crate::navtiming::info(
                    p.kind,
                    &response,
                    elapsed,
                    elapsed,
                    !referrer.is_empty(),
                    !self.virtual_time,
                );
                let doc = Doc {
                    nav: Some(nav),
                    url: response.navigated_url(&p.url),
                    html: d.html,
                    encoding: d.encoding,
                    content_type: d.content_type,
                    referrer,
                    policy: p.inherited.or_else(|| {
                        response.header_combined("referrer-policy").as_deref().and_then(crate::resources::header_referrer_policy)
                    }),
                    refresh: response.header_combined("refresh"),
                };
                self.commit(cx, frame, doc);
            }
            Err(e) => {
                crate::log_error(&format!("{}: {e}", elided(&untra_url::without_userinfo(response.url.as_str()))));
                self.expose(cx, frame);
                untra_dom::abort_frame_navigation(cx, frame);
            }
        }
    }

    /// Фиксация документа `doc` в кадре окна `frame` и его разбор со скриптами в контексте
    /// окна документа.
    fn commit<'s>(&self, cx: &mut Scope<'s, '_>, frame: Gc<'s, Window>, doc: Doc) {
        let document = scripts::new_document(cx, &doc.content_type);
        crate::note_address(&doc.url);
        let commit_type = doc.content_type.clone();
        let commit = FrameCommit {
            url: doc.url,
            encoding: doc.encoding.name().into(),
            content_type: doc.content_type,
            referrer: doc.referrer,
        };
        // Blink `WillCommitLoad` → `frameNavigated`: до контекстов нового документа.
        let navigated = self.index(cx, frame).map(|_| (self.mark(), self.frame_id(cx, frame)));
        let Some(w) = untra_dom::commit_frame_document(cx, frame, document, commit) else { return };
        if let Some((mark, id)) = navigated {
            self.note(mark, FrameEvent::Navigated(id));
            // Blink `DispatchDidClearDocumentOfWindowObject` после `DidCommitNavigation`.
            self.worlds.borrow_mut().expose(id);
        }
        w.set_referrer_policy(doc.policy.as_deref());
        if let Some(nav) = doc.nav {
            untra_dom::set_navigation_info(cx, w, nav);
        }
        // Blink `DocumentLoader::CommitNavigation`: заголовок `Refresh` — до разбора тела.
        untra_dom::handle_http_refresh_header(cx, w, doc.refresh.as_deref());
        let Some(ctx) = self.context_of(cx, w) else { return };
        {
            let scope = &mut v8::ContextScope::new(glue::pin(cx), ctx);
            // Обёртка нового документа — в контексте его окна (ADR 036 п. 6), и когда окно
            // переиспользовано (контекст прежний, `realm` не звался); она же — в кэш `document`.
            super::cache_document(scope, ctx, w);
        }
        // Миры кадра: новый контекст окна — шаги нового документа (скрипты, миры прежнего
        // документа); окно переиспользовано — новый документ в кэш `document` миров.
        let Some(i) = self.index(cx, w) else { return };
        let (id, number, fresh) = {
            let mut frames = self.frames.borrow_mut();
            frames[i].mime.clone_from(&commit_type);
            frames[i].document += 1;
            (FrameId(frames[i].id), frames[i].document, frames[i].fresh.take())
        };
        let window = Root::new(w);
        let before = |cx: &mut Scope<'_, '_>| {
            let w = window.get(cx);
            match fresh {
                Some(carried) => self.new_document(cx, id, w, carried),
                None => self.refresh_worlds(cx, id, w),
            }
            // Скрипт нового документа мог снять кадр.
            self.index(cx, w).is_some()
        };
        // Окно переиспользовано: исполнитель начального документа больше не нужен.
        let blank = self.index(cx, w).and_then(|i| self.frames.borrow_mut()[i].host.take());
        if let Some(h) = blank {
            h.retire();
        }
        let scope = &mut v8::ContextScope::new(glue::pin(cx), ctx);
        let track = Track { frame: id, document: number, log: self.lifecycle.clone() };
        let host =
            scripts::load(scope, w, &doc.html, &commit_type, self.loader.clone(), self.timeout, doc.encoding, track, before);
        // Кадр мог быть снят скриптом разбора: тогда исполнитель уходит с ним.
        let cx = glue::cx(scope);
        let old = self.index(cx, w).and_then(|i| {
            let mut frames = self.frames.borrow_mut();
            frames[i].encoding = doc.encoding;
            frames[i].host.replace(host)
        });
        drop(old);
    }

    /// Навигация к `javascript:` URL (Blink `FrameLoader::StartNavigation` →
    /// `Document::ProcessJavaScriptUrl`): только из документа-инициатора `initiator` того же
    /// происхождения и при разрешённых скриптах кадра; исполнение — задачей в контексте кадра.
    fn javascript<'s>(
        self: &Rc<Self>,
        cx: &mut Scope<'s, '_>,
        frame: Gc<'s, Window>,
        initiator: Gc<'s, Window>,
        owner: Gc<'s, Node>,
        url: &Url,
    ) -> bool {
        // Blink `FrameLoader::StartNavigation`: `CanExecuteScripts` инициатора (выключены
        // эмуляцией — URL не исполняется).
        if sandbox(cx, owner).is_some_and(|s| !s.iter().any(|t| t == "allow-scripts"))
            || !untra_dom::scripting_enabled()
            || !self.same_origin(cx, frame, initiator)
        {
            return false;
        }
        let source = javascript_source(url);
        let id = self.begin(cx, frame, None, true);
        let posted = self.post(cx, frame, move |me, cx| me.run_javascript(cx, id, &source));
        if !posted {
            self.take(cx, id);
        }
        posted
    }

    fn run_javascript(&self, cx: &mut Scope<'_, '_>, id: u64, source: &str) {
        let Some(frame) = self.take(cx, id) else { return };
        let had_navigation_before = self.navigating(cx, frame);
        // Blink `ScriptController::ExecuteJavaScriptURL`: скрипт создаёт контекст главного мира.
        let at = self.frame_id(cx, frame);
        self.worlds.borrow_mut().expose(at);
        let script = Classic { text: source, name: "", line: 0, shared: true };
        let (result, fired) = glue::watched(glue::pin(cx), |scope| scripts::run_classic_string(scope, &script));
        if fired {
            crate::log_error(&crate::interrupted("script", self.timeout));
        }
        // Blink `ScriptController::ExecuteJavaScriptURL`: скрипт снял кадр или начал
        // навигацию — результат не нужен.
        let Some(parent) = self.parent(cx, frame) else { return };
        if !had_navigation_before && self.navigating(cx, frame) {
            return;
        }
        match result {
            // Строка — новый документ (UTF-8) с URL прежнего; его фиксация отменяет идущую
            // навигацию кадра.
            Some(html) => {
                self.cancel(cx, frame, false);
                let doc = Doc {
                    url: frame.url(cx),
                    html,
                    encoding: UTF_8,
                    content_type: "text/html".into(),
                    referrer: parent.url(cx).into(),
                    policy: frame.referrer_policy().map(Into::into),
                    nav: None,
                    refresh: None,
                };
                self.commit(cx, frame, doc);
            }
            // Идущая навигация продолжается.
            None if self.navigating(cx, frame) => {}
            None => {
                // Документ ещё разбирается или ждёт скрипты: проверка — с их концом.
                let host = self.index(cx, frame).and_then(|i| self.frames.borrow()[i].host.clone());
                if host.is_none_or(|h| h.done()) {
                    untra_dom::frame_script_url_done(cx, frame);
                }
            }
        }
    }

    /// Кадр окна `w` снят: контекст, навигации и исполнитель.
    fn forget<'s>(&self, cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
        if let Some(context) = self.context_of(cx, w) {
            glue::detach_context(glue::pin(cx), context);
        }
        if self.index(cx, w).is_some() {
            let id = self.frame_id(cx, w);
            // Blink `LocalFrame::DetachImpl`: `frameDetached` до снятия контекстов (`ClearForClose`).
            self.note(self.mark(), FrameEvent::Detached(id));
            self.drop_contexts(cx, id, w, false);
            self.lifecycle.forget(id);
        }
        self.cancel(cx, w, true);
        let gone = self.index(cx, w).map(|i| self.frames.borrow_mut().remove(i));
        drop(gone);
    }
}

/// Миры и контексты кадров (ADR 060; Blink `WindowProxyManager`, `InspectorPageAgent`).
impl Inner {
    /// Контекст главного мира окна `w`, в каком бы мире ни был текущий контекст: пока
    /// изолированных миров нет — контекст создания обёртки окна, иначе — обёртки главного
    /// мира (realm — контекст главного кадра).
    fn context_of<'s>(&self, cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Option<v8::Local<'s, v8::Context>> {
        if self.worlds.borrow().worlds.is_empty() {
            return context_of(cx, w);
        }
        let pin = glue::pin(cx);
        let top = self.top.borrow().as_ref().map(|t| t.context.get(pin));
        let Some(top) = top else { return context_of(cx, w) };
        let realm = top.global(pin);
        let obj = glue::try_to_js_in(pin, w, realm).ok()?;
        obj.get_creation_context(pin)
    }

    /// Окна одного происхождения: у их контекстов главного мира общий маркер безопасности
    /// (его ставит [`Inner::realm`] по `same_origin` из `untra-dom`).
    fn same_origin<'s>(&self, cx: &mut Scope<'s, '_>, a: Gc<'s, Window>, b: Gc<'s, Window>) -> bool {
        let (Some(x), Some(y)) = (self.context_of(cx, a), self.context_of(cx, b)) else { return false };
        let pin = glue::pin(cx);
        let (x, y) = (x.get_security_token(pin), y.get_security_token(pin));
        x.strict_equals(y)
    }

    /// Номер кадра окна `w` (не вложенный — главный).
    fn frame_id<'s>(&self, cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> FrameId {
        self.index(cx, w).map_or(FrameId::MAIN, |i| FrameId(self.frames.borrow()[i].id))
    }

    /// Окно кадра `frame`.
    fn window_of<'s>(&self, cx: &mut Scope<'s, '_>, frame: FrameId) -> Option<Gc<'s, Window>> {
        if frame == FrameId::MAIN {
            return self.top.borrow().as_ref().map(|t| t.window.get(cx));
        }
        let frames = self.frames.borrow();
        frames.iter().find(|f| f.id == frame.0).map(|f| f.window.get(cx))
    }

    /// Безопасность контекста окна кадра `frame`.
    fn secure_of(&self, frame: FrameId) -> bool {
        if frame == FrameId::MAIN {
            return self.top.borrow().as_ref().is_some_and(|t| t.secure);
        }
        self.frames.borrow().iter().find(|f| f.id == frame.0).is_some_and(|f| f.secure)
    }

    /// Кадр окна `w` остался на своём документе: контекст начального объявлен
    /// ([`worlds::State::expose`]); идёт другая навигация — его объявит её исход.
    fn expose<'s>(&self, cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
        if self.index(cx, w).is_some() && !self.navigating(cx, w) {
            let id = self.frame_id(cx, w);
            self.worlds.borrow_mut().expose(id);
        }
    }

    /// Новый контекст в таблице (не объявлен): главный мир (`context` — `None`) или изолированный.
    fn register<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        frame: FrameId,
        w: Gc<'s, Window>,
        world: Option<usize>,
        context: Option<GlobalRef<v8::Context>>,
    ) {
        let origin = self.origin_url(cx, w).origin().ascii_serialization();
        self.worlds.borrow_mut().add(frame, world, origin, context);
        // V8 `V8RuntimeAgentImpl::addBindings`: при создании контекста, до скриптов инструмента.
        self.install_bindings(cx, frame, world);
    }

    /// Ставит в контекст мира `world` кадра `frame` привязки, которые ему положены.
    fn install_bindings<'s>(&self, cx: &mut Scope<'s, '_>, frame: FrameId, world: Option<usize>) {
        let names = {
            let mut st = self.worlds.borrow_mut();
            let st = &mut *st;
            let name = world.map_or("", |i| st.worlds[i].name.as_str());
            st.automation.bindings.new_context(frame, world, name)
        };
        if names.is_empty() {
            return;
        }
        let Some(context) = self.binding_context(cx, frame, world) else { return };
        for name in names {
            crate::binding::install(glue::pin(cx), context, &name);
        }
    }

    /// Контекст мира `world` кадра `frame`.
    fn binding_context<'s>(&self, cx: &mut Scope<'s, '_>, frame: FrameId, world: Option<usize>) -> Option<v8::Local<'s, v8::Context>> {
        match world {
            None => {
                let w = self.window_of(cx, frame)?;
                self.context_of(cx, w)
            }
            Some(_) => {
                let pin = glue::pin(cx);
                self.worlds.borrow().find(frame, world).and_then(|c| c.context.as_ref()).map(|g| g.get(pin))
            }
        }
    }

    /// Изолированный мир `name` изолята (Blink `EnsureInspectorIsolatedWorldWithName`):
    /// существующий или новый; `grant` — последний `grant_universal_access`. Новый мир при
    /// `eager` сразу получает контекст в каждом кадре: Blink создаёт контекст мира кадра при
    /// первом обращении (`WindowProxy(world)`), а ядро не создаёт контекст по обращению к окну
    /// (обёртка окна в мире — только прокси контекста мира), поэтому мир страницы есть во всех
    /// её документах (см. [`Inner::new_document`]); не тронутый в Blink контекст не объявлен
    /// ([`worlds::State::announce`]).
    fn ensure_world(&self, cx: &mut Scope<'_, '_>, name: &str, grant: bool, eager: bool) -> usize {
        let known = self.worlds.borrow().world_named(name);
        if let Some(i) = known {
            self.worlds.borrow_mut().worlds[i].grant = grant;
            return i;
        }
        let id = glue::new_world(glue::pin(cx));
        let world = {
            let mut st = self.worlds.borrow_mut();
            st.worlds.push(worlds::World { name: name.to_owned(), id, grant });
            st.worlds.len() - 1
        };
        if eager {
            let mut frames = vec![FrameId::MAIN];
            frames.extend(self.frames.borrow().iter().map(|f| FrameId(f.id)));
            for frame in frames {
                if let Some(w) = self.window_of(cx, frame) {
                    self.world_context(cx, frame, w, world, None);
                }
            }
        }
        world
    }

    /// Контекст мира `world` окна `w` кадра `frame` (Blink `WindowProxy(world)` →
    /// `LocalWindowProxy::Initialize`): существующий или новый — свои встроенные, глобальный
    /// объект по шаблону страницы, окно — то же (`bind_global` в мире), обёртка документа — в
    /// кэш `document` мира. `reuse` — прежний контекст мира кадра, чей прокси получает новый
    /// контекст. Маркер безопасности — по Blink `LocalWindowProxy::SetSecurityToken` (маркер
    /// главного мира окна вместе с миром): свой у мира, общий у контекстов мира окон с общим
    /// маркером главного мира ([`Inner::world_token`]).
    fn world_context<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        frame: FrameId,
        w: Gc<'s, Window>,
        world: usize,
        reuse: Option<GlobalRef<v8::Context>>,
    ) -> Option<v8::Local<'s, v8::Context>> {
        let found = {
            let pin = glue::pin(cx);
            let st = self.worlds.borrow();
            st.find(frame, Some(world)).and_then(|c| c.context.as_ref()).map(|g| g.get(pin))
        };
        if found.is_some() {
            return found;
        }
        let main = self.context_of(cx, w)?;
        let template = self.template.as_ref()?;
        let secure = self.secure_of(frame);
        let pin = glue::pin(cx);
        let template = template.get(pin);
        let id = self.worlds.borrow().worlds[world].id;
        let main_token = main.get_security_token(pin);
        let context = match reuse {
            Some(old) => {
                let old = old.get(pin);
                glue::new_context_reusing(pin, Some(template), old)
            }
            None => glue::new_context_in_world(pin, Some(template), id),
        };
        let token = self.world_token(cx, world, main_token);
        let pin = glue::pin(cx);
        setup(pin, context, Some(token), secure, w);
        let global = GlobalRef::new(pin, context);
        self.register(cx, frame, w, Some(world), Some(global));
        Some(context)
    }

    /// Маркер безопасности нового контекста мира `world` окна с маркером главного мира
    /// `main_token`: маркер живого контекста того же мира в кадре с тем же маркером главного
    /// мира, иначе новый символ (Blink: строка маркера главного мира с происхождением мира —
    /// равна у окон одного происхождения).
    fn world_token<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        world: usize,
        main_token: v8::Local<'s, v8::Value>,
    ) -> v8::Local<'s, v8::Value> {
        let peers: Vec<(FrameId, v8::Local<v8::Context>)> = {
            let pin = glue::pin(cx);
            let st = self.worlds.borrow();
            st.contexts
                .iter()
                .filter(|c| c.world == Some(world))
                .filter_map(|c| Some((c.frame, c.context.as_ref()?.get(pin))))
                .collect()
        };
        for (frame, iso) in peers {
            let Some(w) = self.window_of(cx, frame) else { continue };
            let Some(main) = self.context_of(cx, w) else { continue };
            let pin = glue::pin(cx);
            if main.get_security_token(pin).strict_equals(main_token) {
                return iso.get_security_token(pin);
            }
        }
        v8::Symbol::new(glue::pin(cx), None).into()
    }

    /// Шаги нового документа окна `w` кадра `frame` после создания контекста главного мира
    /// (Blink `DidCreateMainWorldContext` → `InjectScripts`, затем
    /// `LocalWindowProxyManager::UpdateDocument`): скрипты нового документа по порядку
    /// номеров — каждый в своём мире (мир скрипта — с универсальным доступом, как у Blink;
    /// исполнение — [`crate::run_tool_script`], Blink `EvaluateScriptOnNewDocument`), затем
    /// контексты остальных миров страницы (прокси — из `carried`, контекстов миров прежнего
    /// документа кадра). До любого скрипта страницы. Кадр снят скриптом — шаги
    /// кончаются.
    fn new_document<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        frame: FrameId,
        w: Gc<'s, Window>,
        mut carried: Vec<Carried>,
    ) {
        let scripts = self.worlds.borrow().automation.scripts.clone();
        for script in scripts {
            let alive = frame == FrameId::MAIN || self.index(cx, w).is_some();
            if !alive {
                return;
            }
            let ctx = match &script.world {
                None => self.context_of(cx, w),
                Some(name) => {
                    let world = self.ensure_world(cx, name, true, true);
                    let reuse = carried.iter().position(|c| c.world == world).map(|i| carried.remove(i).context);
                    let ctx = self.world_context(cx, frame, w, world, reuse);
                    // Контекст начального документа кадра ещё не объявлен — мир объявит `expose`.
                    let mut st = self.worlds.borrow_mut();
                    if st.is_announced(frame) {
                        st.announce(frame, Some(world));
                    }
                    ctx
                }
            };
            let Some(ctx) = ctx else { continue };
            let scope = &mut v8::ContextScope::new(glue::pin(cx), ctx);
            let ((), fired) = glue::watched(scope, |scope| crate::run_tool_script(scope, &script.source));
            if fired {
                crate::log_error(&crate::interrupted("new-document script", self.timeout));
            }
        }
        let n = self.worlds.borrow().worlds.len();
        for world in 0..n {
            if frame != FrameId::MAIN && self.index(cx, w).is_none() {
                return;
            }
            let old = carried.iter().position(|c| c.world == world).map(|i| carried.remove(i));
            // Blink `LocalWindowProxyManager::UpdateDocument`: миры, уже бывшие у кадра.
            let announce = frame == FrameId::MAIN || old.as_ref().is_some_and(|c| c.announced);
            self.world_context(cx, frame, w, world, old.map(|c| c.context));
            if announce {
                self.worlds.borrow_mut().announce(frame, Some(world));
            }
        }
    }

    /// Документ окна сменился без нового контекста (окно переиспользовано): обёртка нового
    /// документа — в кэш `document` контекстов миров кадра.
    fn refresh_worlds<'s>(&self, cx: &mut Scope<'s, '_>, frame: FrameId, w: Gc<'s, Window>) {
        let pin = glue::pin(cx);
        let contexts: Vec<v8::Local<v8::Context>> = {
            let st = self.worlds.borrow();
            st.contexts.iter().filter(|c| c.frame == frame).filter_map(|c| c.context.as_ref()).map(|g| g.get(pin)).collect()
        };
        for ctx in contexts {
            let scope = &mut v8::ContextScope::new(pin, ctx);
            super::cache_document(scope, ctx, w);
        }
    }

    /// Снимает контексты кадра `frame`; контексты изолированных миров — с отвязкой окна `w` и
    /// отсоединением прокси (Blink `ClearForNavigation`, `kGlobalObjectIsDetached`), если
    /// `detach_globals`. Возвращает контексты миров.
    fn drop_contexts<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        frame: FrameId,
        w: Gc<'s, Window>,
        detach_globals: bool,
    ) -> Vec<Carried> {
        let (gone, ended) = self.worlds.borrow_mut().remove_frame(frame);
        // V8 `InjectedScript::discardEvaluateCallbacks`: ответы — после `executionContextDestroyed`.
        for settled in ended {
            self.close_turn(cx, settled);
        }
        let pin = glue::pin(cx);
        let mut out = Vec::new();
        for c in gone {
            let announced = c.announced();
            let (Some(world), Some(g)) = (c.world, c.context) else { continue };
            let ctx = g.get(pin);
            if detach_globals {
                glue::unbind_global(pin, ctx, w);
            }
            glue::detach_context(pin, ctx);
            if detach_globals {
                glue::detach_global(pin, ctx);
            }
            out.push(Carried { world, context: g, announced });
        }
        out
    }
}

/// Интерфейс миров для страницы.
impl Frames {
    /// Главный кадр: окно `window` с контекстом главного мира `context` (после `bind_global` и
    /// кэша `document`); номера контекстов — после `after` (прежние страницы вкладки).
    pub(crate) fn set_top<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        window: Gc<'s, Window>,
        context: v8::Local<'s, v8::Context>,
        secure: bool,
        after: u64,
    ) {
        self.0.worlds.borrow_mut().next_context = after;
        let context = GlobalRef::new(glue::pin(cx), context);
        *self.0.top.borrow_mut() = Some(Top { window: Root::new(window), context, secure });
        self.0.register(cx, FrameId::MAIN, window, None, None);
        self.0.worlds.borrow_mut().announce(FrameId::MAIN, None);
    }

    /// Шаги нового документа главного кадра (до разбора): скрипты и миры `automation`.
    pub(crate) fn top_document<'s>(&self, cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, automation: worlds::Automation) {
        for (name, grant) in &automation.worlds {
            self.0.ensure_world(cx, name, *grant, false);
        }
        let mut st = self.0.worlds.borrow_mut();
        let run = !automation.worlds.is_empty() || !automation.scripts.is_empty();
        st.automation = worlds::Automation { worlds: Vec::new(), ..automation };
        drop(st);
        // Главный мир уже в таблице ([`Frames::set_top`]) — привязки ему здесь.
        self.0.install_bindings(cx, FrameId::MAIN, None);
        if run {
            self.0.new_document(cx, FrameId::MAIN, window, Vec::new());
        }
    }

    /// Контекст изолированного мира `name` кадра `frame` (CDP `Page.createIsolatedWorld`).
    pub(crate) fn create_isolated_world(
        &self,
        cx: &mut Scope<'_, '_>,
        frame: FrameId,
        name: &str,
        grant: bool,
    ) -> Result<ContextId, String> {
        let Some(w) = self.0.window_of(cx, frame) else { return Err("No frame for given id found".into()) };
        let world = self.0.ensure_world(cx, name, grant, true);
        self.0.world_context(cx, frame, w, world, None).ok_or("Could not create isolated world")?;
        let mut st = self.0.worlds.borrow_mut();
        Ok(st.announce(frame, Some(world)).expect("контекст мира только что создан"))
    }

    /// Контекст `id`, если он жив.
    pub(crate) fn resolve<'s>(&self, cx: &mut Scope<'s, '_>, id: ContextId) -> Option<v8::Local<'s, v8::Context>> {
        let (frame, isolated) = {
            let pin = glue::pin(cx);
            let st = self.0.worlds.borrow();
            let c = st.contexts.iter().find(|c| c.announced() && c.id == id)?;
            (c.frame, c.context.as_ref().map(|g| g.get(pin)))
        };
        if isolated.is_some() {
            return isolated;
        }
        let w = self.0.window_of(cx, frame)?;
        self.0.context_of(cx, w)
    }

    /// Номер живого контекста `target` (главный мир кадра или изолированный); код в нём уже
    /// исполняется — необъявленный контекст объявляется.
    pub(crate) fn context_id<'s>(&self, cx: &mut Scope<'s, '_>, target: v8::Local<'s, v8::Context>) -> Option<ContextId> {
        let list: Vec<(FrameId, Option<usize>, Option<v8::Local<'s, v8::Context>>)> = {
            let pin = glue::pin(cx);
            let st = self.0.worlds.borrow();
            st.contexts.iter().map(|c| (c.frame, c.world, c.context.as_ref().map(|g| g.get(pin)))).collect()
        };
        let (frame, world, _) = list.into_iter().find(|&(frame, _, isolated)| {
            let ctx = match isolated {
                Some(c) => Some(c),
                None => self.0.window_of(cx, frame).and_then(|w| self.0.context_of(cx, w)),
            };
            ctx == Some(target)
        })?;
        let mut st = self.0.worlds.borrow_mut();
        if world.is_none() {
            st.expose(frame);
        }
        st.announce(frame, world)
    }

    /// `Runtime.addBinding` сессии: привязка `name` в контекст `only`, иначе во все живые контексты мира
    /// `context_name` (`None` — все) с запоминанием для следующих.
    pub(crate) fn add_binding<'s>(&self, cx: &mut Scope<'s, '_>, session: &str, name: &str, only: Option<ContextId>, context_name: Option<&str>) -> Result<(), String> {
        let targets: Vec<(FrameId, Option<usize>)> = {
            let mut st = self.0.worlds.borrow_mut();
            let st = &mut *st;
            let world_name = |w: Option<usize>| w.map_or("", |i| st.worlds[i].name.as_str());
            let fits: Vec<(FrameId, Option<usize>)> = st
                .contexts
                .iter()
                .filter(|c| match only {
                    Some(id) => c.id == id,
                    None => context_name.is_none_or(|n| n == world_name(c.world)),
                })
                .map(|c| (c.frame, c.world))
                .collect();
            if only.is_some() && fits.is_empty() {
                return Err("Cannot find execution context with given executionContextId".into());
            }
            if only.is_none() {
                st.automation.bindings.persist(session, name, context_name);
            }
            fits.into_iter().filter(|&(f, w)| st.automation.bindings.claim(session, f, w, name)).collect()
        };
        for (frame, world) in targets {
            if let Some(context) = self.0.binding_context(cx, frame, world) {
                crate::binding::install(glue::pin(cx), context, name);
            }
        }
        Ok(())
    }

    pub(crate) fn state(&self) -> std::cell::RefMut<'_, worlds::State> {
        self.0.worlds.borrow_mut()
    }
}

impl untra_dom::FrameHost for Frames {
    fn navigating<'s>(&self, cx: &mut Scope<'s, '_>, window: Gc<'s, Window>) -> bool {
        self.0.navigating(cx, window)
    }

    fn script_host<'s>(&self, cx: &mut Scope<'s, '_>, window: Gc<'s, Window>) -> Option<Rc<dyn untra_dom::ScriptHost>> {
        Some(self.0.script_host(cx, window)?)
    }

    fn load_cancelled<'s>(&self, cx: &mut Scope<'s, '_>, window: Gc<'s, Window>) {
        self.0.lifecycle.forget(self.0.frame_id(cx, window));
    }

    fn stop<'s>(&self, cx: &mut Scope<'s, '_>, window: Gc<'s, Window>) -> bool {
        let navigating = self.0.navigating(cx, window);
        self.0.cancel(cx, window, true);
        if navigating {
            self.0.expose(cx, window);
        }
        navigating
    }

    fn create<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        window: Gc<'s, Window>,
        parent: Gc<'s, Window>,
        secure: bool,
        same_origin: bool,
    ) -> bool {
        if !self.0.realm(cx, window, parent, secure, same_origin) {
            return false;
        }
        let id = self.0.next_frame.get() + 1;
        self.0.next_frame.set(id);
        self.0.frames.borrow_mut().push(Frame {
            id,
            window: Root::new(window),
            parent: Root::new(parent),
            encoding: UTF_8,
            host: None,
            secure,
            fresh: None,
            mime: "text/html".into(),
            document: 0,
            load: None,
        });
        let frame = FrameId(id);
        // Blink `NotifyFrameAttachedToParent`: `frameAttached` до контекста начального документа.
        let parent_id = self.0.frame_id(cx, parent);
        self.0.note(self.0.mark(), FrameEvent::Attached { frame, parent: parent_id });
        self.0.register(cx, frame, window, None, None);
        // Начальный пустой документ: контекст главного мира создан — скрипты нового документа
        // (Blink `DidCreateMainWorldContext`).
        let run = {
            let st = self.0.worlds.borrow();
            !st.automation.scripts.is_empty() || !st.worlds.is_empty()
        };
        if run {
            self.0.new_document(cx, frame, window, Vec::new());
        }
        true
    }

    fn stays_initial<'s>(&self, cx: &mut Scope<'s, '_>, window: Gc<'s, Window>) {
        self.0.expose(cx, window);
    }

    fn destroy<'s>(&self, cx: &mut Scope<'s, '_>, window: Gc<'s, Window>) {
        self.0.forget(cx, window);
    }

    fn navigate<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        frame: Gc<'s, Window>,
        owner: Gc<'s, Node>,
        target: FrameTarget,
        request: Option<FrameRequest<'s>>,
    ) -> bool {
        self.0.navigate(cx, frame, owner, target, request)
    }

    /// Новый контекст окна `window` на глобальном прокси окна `old` (Blink
    /// `LocalWindowProxy::DisposeContext(kGlobalObjectIsDetached)`, затем `CreateContext` с
    /// прежним прокси): ссылки на `WindowProxy` кадра (`contentWindow`, `frames[i]`, `this`
    /// функций прежнего документа) ведут в новое окно. Порядок — SPEC `untra-js-core`:
    /// глобальный объект прежнего контекста отвязывается от окна `old`, задачи, таймеры и
    /// загрузки прежнего документа снимаются, прокси отсоединяется от прежнего глобального
    /// объекта; затем навигации и исполнитель `old` снимаются.
    fn replace<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        old: Gc<'s, Window>,
        window: Gc<'s, Window>,
        parent: Gc<'s, Window>,
        secure: bool,
        same_origin: bool,
    ) -> bool {
        let Some(token) = self.0.token(cx, parent, same_origin) else { return false };
        let previous = self.0.context_of(cx, old);
        if let Some(context) = previous {
            let pin = glue::pin(cx);
            glue::unbind_global(pin, context, old);
            glue::detach_context(pin, context);
            glue::detach_global(pin, context);
        }
        // Контексты миров прежнего документа (Blink `WindowProxyManager::ClearForNavigation`):
        // их прокси получат контексты нового документа при фиксации.
        let known = self.0.index(cx, old).is_some();
        let frame = self.0.frame_id(cx, old);
        let carried = if known { self.0.drop_contexts(cx, frame, old, true) } else { Vec::new() };
        if !self.0.realm_on(cx, window, token, secure, previous) {
            return false;
        }
        self.0.cancel(cx, old, true);
        let gone = self.0.index(cx, old).map(|i| {
            let mut frames = self.0.frames.borrow_mut();
            frames[i].window = Root::new(window);
            frames[i].secure = secure;
            frames[i].fresh = Some(carried);
            frames[i].host.take()
        });
        drop(gone);
        if known {
            self.0.register(cx, frame, window, None, None);
            self.0.worlds.borrow_mut().announce(frame, None);
        }
        true
    }

    /// Blink `DispatchDidHandleOnloadEvents`: отложенный `load` кадра наступил — в журнал сразу
    /// (`probe::LoadEventFired`; у главного кадра — запрос значка вкладки).
    fn onload_handled<'s>(&self, cx: &mut Scope<'s, '_>, _window: Gc<'s, Window>) {
        self.0.lifecycle.settle(cx);
    }

    fn before_owner_load<'s>(&self, cx: &mut Scope<'s, '_>, window: Gc<'s, Window>) {
        let load = self.0.index(cx, window).and_then(|i| self.0.frames.borrow_mut()[i].load.take());
        if let Some(load) = load {
            load.finish(cx, None);
        }
    }
}

/// Вложенный кадр страницы (CDP `Page.Frame` подкадра; Blink
/// `InspectorPageAgent::BuildObjectForFrame`, inspector_page_agent.cc:1491-1539).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubFrame {
    pub id: FrameId,
    /// Родительский кадр (главный или вложенный).
    pub parent: FrameId,
    /// URL документа кадра (Blink `DocumentLoader::Url`, с фрагментом).
    pub url: String,
    /// Происхождение документа (ASCII-сериализация; `about:blank` и `about:srcdoc` — создателя,
    /// непрозрачное — `null`).
    pub origin: String,
    /// MIME документа (Blink `DocumentLoader::MimeType`).
    pub mime_type: String,
    /// Имя кадра: атрибут `name` владельца, без него — `id` (Blink `Tree().GetName()`, затем
    /// `kIdAttr`); имя, заданное скриптом через `window.name`, — долг.
    pub name: String,
    /// Номер документа кадра: 0 — начальный пустой, +1 на каждую фиксацию (основа CDP `loaderId`).
    pub document: u64,
    /// Начатая навигация кадра ещё не зафиксирована.
    pub navigating: bool,
}

/// Событие кадров страницы (Blink `InspectorPageAgent`): кадр прикреплён
/// (`FrameAttachedToParent`), начал загрузку (навигация, кроме `javascript:` URL), получил новый
/// документ (`WillCommitLoad`), снят (`FrameDetachedFromParent`). Главного кадра события не касаются.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrameEvent {
    Attached { frame: FrameId, parent: FrameId },
    StartedLoading(FrameId),
    Navigated(FrameId),
    Detached(FrameId),
}

/// Запись общего журнала кадров и контекстов ([`Page::take_frame_events`]) в порядке событий.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrameRecord {
    Frame(FrameEvent),
    Context(worlds::ContextEvent),
}

/// Журнал событий кадров.
impl Inner {
    /// Место следующего события контекстов: их число с включения журнала, вместе с разобранными.
    fn mark(&self) -> usize {
        let st = self.worlds.borrow();
        st.events_taken + st.events.as_ref().map_or(0, Vec::len)
    }

    /// Журнал консоли страницы.
    pub(crate) fn console(&self) -> crate::console::ConsoleLog {
        self.worlds.borrow().console.clone()
    }

    /// Адрес и записи истории документа главного кадра; до него — пусто.
    pub(crate) fn top_history(&self, cx: &mut Scope<'_, '_>) -> (String, (Vec<String>, usize)) {
        let Some(w) = self.top.borrow().as_ref().map(|t| t.window.get(cx)) else { return Default::default() };
        (w.url(cx).to_string(), untra_dom::history_entries(cx, w))
    }

    /// Событие кадров в журнал (если он включён) на месте `mark` среди событий контекстов.
    fn note(&self, mark: usize, e: FrameEvent) {
        if let Some(j) = self.journal.borrow_mut().as_mut() {
            j.push((mark, e));
        }
    }
}

/// Элемент-владелец (`iframe`/`frame`) окна `w` в дереве `root` (с теневыми деревьями).
fn owner_in<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, w: Gc<'s, Window>) -> Option<Gc<'s, Node>> {
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if (n.is_html_element("iframe") || n.is_html_element("frame"))
            && untra_dom::node_windows(cx, n).1.is_some_and(|c| Gc::ptr_eq(c, w))
        {
            return Some(n);
        }
        if let Some(s) = untra_dom::inspector::shadow_root(cx, n) {
            stack.push(s);
        }
        let mut kids = Vec::new();
        let mut c = n.first_child(cx);
        while let Some(k) = c {
            kids.push(k);
            c = k.next_sibling(cx);
        }
        stack.extend(kids.into_iter().rev());
    }
    None
}

/// Дерево кадров для CDP (`Page.getFrameTree`, `Page.frameAttached`, `DOM.getFrameOwner`).
impl crate::Page {
    /// Вложенные кадры страницы в порядке прикрепления (у родителя — порядок Blink
    /// `Tree().FirstChild()`/`NextSibling()`): номер, родитель, документ, имя.
    pub fn subframes(&mut self) -> Vec<SubFrame> {
        let frames = self.frames.clone();
        self.with_scope(|scope, _| {
            let cx = glue::cx(scope);
            let me = &frames.0;
            let n = me.frames.borrow().len();
            let mut out = Vec::with_capacity(n);
            for i in 0..n {
                let (id, w, parent, mime, document) = {
                    let f = &me.frames.borrow()[i];
                    (FrameId(f.id), f.window.get(cx), f.parent.get(cx), f.mime.clone(), f.document)
                };
                let owner = owner_in(cx, parent.document(cx), w);
                let attr = |cx: &mut Scope<'_, '_>, k| owner.and_then(|o| o.attribute(cx, k)).filter(|v| !v.is_empty());
                let name = attr(cx, "name").or_else(|| attr(cx, "id")).unwrap_or_default();
                out.push(SubFrame {
                    id,
                    parent: me.frame_id(cx, parent),
                    url: w.url(cx).to_string(),
                    origin: me.origin_url(cx, w).origin().ascii_serialization(),
                    mime_type: mime,
                    name,
                    document,
                    navigating: me.navigating(cx, w),
                });
            }
            out
        })
    }

    /// CDP `DOM.getFrameOwner` (Blink `InspectorDOMAgent::getFrameOwner`,
    /// inspector_dom_agent.cc:3475-3505): `backendNodeId` элемента-владельца кадра. Кадра нет —
    /// «Frame with the given id was not found.»; у главного кадра (и кадра вне дерева родителя)
    /// владельца-элемента нет — «Frame with the given id does not belong to the target.».
    pub fn frame_owner(&mut self, frame: FrameId) -> Result<u32, String> {
        const NOT_FOUND: &str = "Frame with the given id was not found.";
        const FOREIGN: &str = "Frame with the given id does not belong to the target.";
        if frame == FrameId::MAIN {
            return Err(FOREIGN.into());
        }
        let frames = self.frames.clone();
        let mut refs = std::mem::take(&mut self.refs);
        let r = self.with_scope(|scope, _| {
            let cx = glue::cx(scope);
            let found = {
                let list = frames.0.frames.borrow();
                list.iter().find(|f| f.id == frame.0).map(|f| (f.window.get(cx), f.parent.get(cx)))
            };
            let (w, parent) = found.ok_or_else(|| NOT_FOUND.to_string())?;
            let owner = owner_in(cx, parent.document(cx), w).ok_or_else(|| FOREIGN.to_string())?;
            Ok(refs.id_of(cx, owner))
        });
        self.refs = refs;
        r
    }

    /// Включает журнал событий кадров ([`Page::take_frame_events`]); прежних событий в нём нет
    /// (живые кадры — [`Page::subframes`]).
    pub fn enable_frame_events(&mut self) {
        self.frames.0.journal.borrow_mut().get_or_insert_with(Vec::new);
    }

    /// События кадров с прошлого вызова (после [`Page::enable_frame_events`]) вместе с событиями
    /// контекстов (журнал [`Page::take_context_events`] разбирается здесь же) в порядке, в каком
    /// они случились: `Attached` — до контекста начального документа кадра, `Navigated` — до
    /// снятия прежних и создания новых контекстов кадра, `Detached` — до снятия контекстов
    /// кадра, как у Chrome. Журнал контекстов не включён — только события кадров.
    pub fn take_frame_events(&mut self) -> Vec<FrameRecord> {
        self.frames.0.take_records()
    }
}

impl Inner {
    /// [`crate::Page::take_frame_events`].
    pub(crate) fn take_records(&self) -> Vec<FrameRecord> {
        let frames = self.journal.borrow_mut().as_mut().map(std::mem::take).unwrap_or_default();
        let (first, contexts) = self.worlds.borrow_mut().take_events();
        let mut out = Vec::with_capacity(frames.len() + contexts.len());
        let mut contexts = (first..).zip(contexts).peekable();
        let mut frames = frames.into_iter().peekable();
        while let Some((mark, e)) = frames.next() {
            let next = frames.peek().map_or(usize::MAX, |n| n.0);
            while let Some((_, c)) = contexts.next_if(|(i, _)| *i < mark) {
                out.push(FrameRecord::Context(c));
            }
            // Blink: прежний контекст кадра снимается при смене окна (`DocumentLoader::InitializeWindow`) до
            // `WillCommitLoad`, новый создаётся после него.
            if matches!(e, FrameEvent::Navigated(_)) {
                while let Some((_, c)) = contexts.next_if(|(i, c)| *i < next && matches!(c, worlds::ContextEvent::Destroyed(_))) {
                    out.push(FrameRecord::Context(c));
                }
            }
            out.push(FrameRecord::Frame(e));
        }
        out.extend(contexts.map(|(_, c)| FrameRecord::Context(c)));
        out
    }
}

#[cfg(test)]
mod subframe_tests {
    use super::{FrameEvent, FrameRecord};
    use crate::{ContextEvent, FrameId, LoadOptions, Page, RunLimits, Url};
    use std::time::Duration;

    fn load(html: &str) -> Page {
        let opts = LoadOptions {
            virtual_time: true,
            url: Some(Url::parse("https://a.test/page.html").expect("URL теста")),
            ..LoadOptions::DEFAULT
        };
        let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
        idle(&mut p);
        p
    }

    fn idle(p: &mut Page) {
        p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
    }

    /// Дерево: кадры в порядке прикрепления, родитель вложенного — его кадр, имя — `name`, без
    /// него `id`; документ `srcdoc` — второй документ кадра, происхождение — создателя.
    #[test]
    fn subframes_tree_names_and_documents() {
        let mut p = load(
            "<!DOCTYPE html><iframe name=one srcdoc=\"<iframe id=inner srcdoc='x'></iframe>\"></iframe><iframe id=two></iframe>",
        );
        let f = p.subframes();
        assert_eq!(f.len(), 3, "{f:?}");
        let one = f.iter().find(|s| s.name == "one").expect("кадр one");
        let two = f.iter().find(|s| s.name == "two").expect("кадр two");
        let inner = f.iter().find(|s| s.name == "inner").expect("кадр inner");
        assert_eq!((one.parent, two.parent, inner.parent), (FrameId::MAIN, FrameId::MAIN, one.id));
        assert!(f.iter().position(|s| s.id == one.id) < f.iter().position(|s| s.id == two.id));
        assert_eq!((one.url.as_str(), one.document, one.mime_type.as_str()), ("about:srcdoc", 1, "text/html"));
        assert_eq!((two.url.as_str(), two.document), ("about:blank", 0));
        assert_eq!(inner.origin, "https://a.test");
    }

    /// Владелец кадра — его `iframe` (обратно по `backendNodeId` — кадр содержимого); главный и
    /// неизвестный кадр — ошибки Chrome.
    #[test]
    fn frame_owner_is_iframe_element() {
        let mut p = load("<!DOCTYPE html><div><iframe id=f></iframe></div>");
        let kid = p.subframes()[0].id;
        let backend = p.frame_owner(kid).expect("владелец");
        let info = p.describe_backend_node(backend).expect("узел");
        assert_eq!((info.description.node_name.as_str(), info.frame_id), ("IFRAME", Some(kid)));
        assert_eq!(p.frame_owner(kid), Ok(backend), "номер владельца устойчив");
        assert_eq!(p.frame_owner(FrameId::MAIN), Err("Frame with the given id does not belong to the target.".into()));
        assert_eq!(p.frame_owner(FrameId(99)), Err("Frame with the given id was not found.".into()));
    }

    /// Порядок журнала как у Chrome: `Attached` до контекста начального документа кадра;
    /// навигация — `StartedLoading`, `Navigated`, снятие прежнего и создание нового контекста;
    /// снятие кадра — `Detached`, затем снятие его контекста.
    #[test]
    fn journal_orders_frames_and_contexts() {
        let mut p = load("<!DOCTYPE html><body>");
        p.enable_context_events();
        p.enable_frame_events();
        p.evaluate("window.f = document.createElement('iframe'); document.body.append(f); 1").expect("вставка");
        let kid = p.subframes()[0].id;
        p.evaluate("f.srcdoc = '<p>x</p>'; 1").expect("srcdoc");
        idle(&mut p);
        p.evaluate("f.remove(); 1").expect("снятие");
        let log: Vec<String> = p
            .take_frame_events()
            .into_iter()
            .map(|r| match r {
                FrameRecord::Frame(FrameEvent::Attached { frame, parent }) => format!("attached {} {}", frame.get(), parent.get()),
                FrameRecord::Frame(FrameEvent::StartedLoading(f)) => format!("started {}", f.get()),
                FrameRecord::Frame(FrameEvent::Navigated(f)) => format!("navigated {}", f.get()),
                FrameRecord::Frame(FrameEvent::Detached(f)) => format!("detached {}", f.get()),
                FrameRecord::Context(ContextEvent::Created(c)) => format!("created {}", c.frame.get()),
                FrameRecord::Context(ContextEvent::Destroyed(_)) => "destroyed".into(),
            })
            .collect();
        let k = kid.get();
        let at = |w: &str| log.iter().position(|e| e == w).unwrap_or_else(|| panic!("нет «{w}» в {log:?}"));
        assert_eq!(log[..2], [format!("attached {k} 0"), format!("created {k}")], "{log:?}");
        // Фиксация: снятые контексты — до `Navigated` (Blink `InitializeWindow` до `WillCommitLoad`); окно начального
        // пустого документа переиспользуется — контекст прежний (ADR 036), смену контекста проверяет cli `cdp_frames`.
        let (started, navigated) = (at(&format!("started {k}")), at(&format!("navigated {k}")));
        assert!(started < navigated && log[started + 1..navigated].iter().all(|e| e == "destroyed"), "{log:?}");
        assert_eq!(log[log.len() - 2..], [format!("detached {k}"), "destroyed".to_string()], "{log:?}");
        assert!(p.take_frame_events().is_empty());
    }

    /// `javascript:` URL без результата: документ начальный, но контекст создан скриптом; включение
    /// событий создаёт главные миры и грузящихся кадров.
    #[test]
    fn javascript_url_and_forced_worlds_announce_context() {
        let subs = |p: &mut Page| p.enable_context_events().iter().filter(|c| c.frame != FrameId::MAIN).count();
        let mut p = load("<!DOCTYPE html><body>");
        p.evaluate("window.f = document.createElement('iframe'); f.src = 'javascript:void 0'; document.body.append(f); 1").expect("вставка");
        idle(&mut p);
        assert_eq!(subs(&mut p), 1);
        p.evaluate("window.g = document.createElement('iframe'); g.srcdoc = 'x'; document.body.append(g); 1").expect("вставка");
        assert_eq!(subs(&mut p), 1);
        p.force_main_worlds();
        assert_eq!(subs(&mut p), 2);
        idle(&mut p);
        assert_eq!(subs(&mut p), 2);
    }

    /// Отказ навигации (`file:` со страницы `https:`), пока идёт другая: контекст объявляет исход
    /// идущей, без неё — сам отказ.
    #[test]
    fn refused_navigation_keeps_context_unannounced_while_loading() {
        let subs = |p: &mut Page| p.enable_context_events().iter().filter(|c| c.frame != FrameId::MAIN).count();
        for (first, want) in [("data:text/html,x", 0), ("", 1)] {
            let mut p = load("<!DOCTYPE html><body>");
            let insert = format!(
                "window.f = document.createElement('iframe'); if ('{first}') {{ f.src = '{first}'; document.body.append(f); f.src = 'file:///x' }} else {{ f.src = 'file:///x'; document.body.append(f) }} 1"
            );
            p.evaluate(&insert).expect("вставка");
            assert_eq!(subs(&mut p), want, "первая навигация: {first:?}");
            idle(&mut p);
            assert_eq!(subs(&mut p), 1, "первая навигация: {first:?}");
        }
    }

    /// Изолированный мир грузящегося кадра (Blink `CreateIsolatedWorldImpl`) главного мира не
    /// объявляет; фиксация документа объявляет главный, мир сохраняет номер.
    #[test]
    fn isolated_world_before_main_world() {
        let sub = |p: &mut Page| -> Vec<(u64, Option<String>)> {
            let list = p.enable_context_events();
            list.into_iter().filter(|c| c.frame != FrameId::MAIN).map(|c| (c.id.get(), c.world)).collect()
        };
        let mut p = load("<!DOCTYPE html><body>");
        p.enable_context_events();
        p.enable_frame_events();
        p.evaluate("window.f = document.createElement('iframe'); f.srcdoc = 'x'; document.body.append(f); 1").expect("вставка");
        let frame = p
            .take_frame_events()
            .into_iter()
            .find_map(|r| match r {
                FrameRecord::Frame(FrameEvent::Attached { frame, .. }) => Some(frame),
                _ => None,
            })
            .expect("кадр прикреплён");
        let w = p.create_isolated_world(frame, "util", false).expect("мир");
        p.evaluate_in_world(w, "console.log(1); 1").expect("скрипт мира");
        assert_eq!(sub(&mut p), [(w.get(), Some("util".into()))]);
        idle(&mut p);
        let after = sub(&mut p);
        assert_eq!(after.len(), 2, "{after:?}");
        assert!(after.contains(&(w.get(), Some("util".into()))), "{after:?}");
        assert!(after.iter().any(|(id, world)| world.is_none() && *id > w.get()), "{after:?}");
    }

    /// Кадр с навигацией при вставке: контекст начального пустого документа не объявлен (Blink
    /// создаёт его после `DidCommitNavigation`), хотя окно переиспользуется; со скриптом нового
    /// документа — так же, мир скрипта — следом за главным.
    #[test]
    fn journal_announces_context_after_first_commit() {
        for scripted in [false, true] {
            let mut p = load("<!DOCTYPE html><body>");
            if scripted {
                p.add_script_to_evaluate_on_new_document("window.mark = 1", Some("util"));
            }
            p.enable_context_events();
            p.enable_frame_events();
            p.evaluate("window.f = document.createElement('iframe'); f.srcdoc = '<p>x</p>'; document.body.append(f); 1").expect("вставка");
            assert_eq!(p.enable_context_events().iter().filter(|c| c.frame != FrameId::MAIN).count(), 0);
            idle(&mut p);
            let log: Vec<String> = p
                .take_frame_events()
                .into_iter()
                .filter_map(|r| match r {
                    FrameRecord::Frame(FrameEvent::Attached { .. }) => Some("attached".into()),
                    FrameRecord::Frame(FrameEvent::Navigated(_)) => Some("navigated".into()),
                    FrameRecord::Context(ContextEvent::Created(c)) => Some(format!("created {}", c.world.as_deref().unwrap_or("-"))),
                    FrameRecord::Context(ContextEvent::Destroyed(_)) => Some("destroyed".into()),
                    _ => None,
                })
                .collect();
            let mut want = vec!["attached", "navigated", "created -"];
            if scripted {
                want.push("created util");
            }
            assert_eq!(log, want, "скрипт: {scripted}");
        }
    }
}
