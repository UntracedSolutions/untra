//! Вложенные кадры `<iframe>` (ADR 036): `about:blank`-кадр при подключении элемента к
//! документу с окном, навигация по `src`/`srcdoc`, фиксация документа навигации, снятие при
//! отключении. Realm кадра (контекст V8 и его глобальный объект) и загрузку даёт
//! [`FrameHost`] верхнего крейта.

use crate::collections::html_el;
use crate::events::{self, Target};
use crate::mutation::NodeBag;
use crate::node::{self, Node, Quirks, window_of};
use crate::window::{LOAD_COMPLETED, LOAD_IN_PROGRESS, LOAD_NOT_RUN, Sandbox, Window};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use untra_bindings::DocumentReadyState;
use untra_js::event_loop::{TaskSource, post_task};
use untra_js::{Gc, MemberVec, Root, Scope, Trace};
use untra_url::Url;

/// Создатель realm кадра (реализует `untra-page`).
pub trait FrameHost {
    /// Новый контекст V8 с глобальным объектом `window` (его документ уже построен) кадра в
    /// окне `parent`: `secure` — HTML «secure context» кадра; `same_origin` — происхождение
    /// родителя, маркер безопасности общий с контекстом `parent` (иначе — свой). `false` —
    /// кадра не будет.
    fn create<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        window: Gc<'s, Window>,
        parent: Gc<'s, Window>,
        secure: bool,
        same_origin: bool,
    ) -> bool;

    /// Кадр окна `window` остаётся на начальном пустом документе: навигации нет (`about:blank` —
    /// синхронная фиксация в Blink) или она отвергнута (`FrameLoader::DidDropNavigation`).
    fn stays_initial<'s>(&self, _cx: &mut Scope<'s, '_>, _window: Gc<'s, Window>) {}

    /// Кадр снят (HTML «destroy a document»): задачи, таймеры и ожидания доставок его
    /// контекста больше не исполняются.
    fn destroy<'s>(&self, cx: &mut Scope<'s, '_>, window: Gc<'s, Window>);

    /// Начать навигацию кадра окна `frame` элемента `owner` к `target` (HTML «process the
    /// iframe attributes» → «navigate», Blink `HTMLFrameOwnerElement::LoadOrRedirectSubframe`
    /// → `Frame::Navigate`): загрузка, затем [`commit_frame_document`] и разбор, затем
    /// [`crate::finish_parsing`] нового окна. Прежняя навигация кадра отменяется. Синхронно
    /// скрипт не исполняется. `request` — навигация, начатая документом (`Location`, отправка
    /// формы), а не атрибутами владельца; `None` — атрибуты `owner` (`src`, `srcdoc`,
    /// `referrerpolicy`), инициатор — документ родителя. `true` — навигация начата, кадр
    /// грузится до `load` его окна или [`abort_frame_navigation`].
    fn navigate<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        frame: Gc<'s, Window>,
        owner: Gc<'s, Node>,
        target: FrameTarget,
        request: Option<FrameRequest<'s>>,
    ) -> bool;

    /// Точка создания контекста при фиксации без переиспользования окна (Blink
    /// `DocumentLoader::InitializeWindow` → `LocalWindowProxy`): новый контекст V8 с глобальным
    /// объектом `window` на глобальном прокси (`WindowProxy`) окна `old` — ссылки на прокси
    /// ведут в новое окно; задачи, таймеры и ожидания доставок контекста `old` больше не
    /// исполняются. `parent`, `secure`, `same_origin` — как у [`FrameHost::create`]. `false` —
    /// контекста нет: фиксация не состоялась.
    fn replace<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        old: Gc<'s, Window>,
        window: Gc<'s, Window>,
        parent: Gc<'s, Window>,
        secure: bool,
        same_origin: bool,
    ) -> bool;

    /// Исполнитель скриптов начального пустого документа кадра окна `window` (без навигации): нужен
    /// разборщику `document.open` и вставленным `script`; создаётся первым обращением. `None` —
    /// скрипты этого документа не исполняются.
    fn script_host<'s>(&self, _cx: &mut Scope<'s, '_>, _window: Gc<'s, Window>) -> Option<Rc<dyn crate::ScriptHost>> {
        None
    }

    /// Отменить навигацию кадра окна `window`, если она идёт (Blink `Document::open` →
    /// `FrameLoader::StopAllLoaders`; снятие кадра): документ остаётся прежним. `true` — отменена.
    fn stop<'s>(&self, _cx: &mut Scope<'s, '_>, _window: Gc<'s, Window>) -> bool {
        false
    }

    /// Инспектору ещё не начатого `load` документа окна `window` не ждать: разбор прерван
    /// навигацией, кадр снимается или документ открыт заново.
    fn load_cancelled<'s>(&self, cx: &mut Scope<'s, '_>, window: Gc<'s, Window>) {
        let _ = (cx, window);
    }

    /// Идёт ли навигация кадра окна `window` (Blink `FrameLoader::HasProvisionalNavigation`):
    /// начата [`FrameHost::navigate`] и ещё не зафиксирована и не отменена.
    fn navigating<'s>(&self, _cx: &mut Scope<'s, '_>, _window: Gc<'s, Window>) -> bool {
        false
    }

    /// `load` окна `window` (любого кадра, и главного) и `load` его элемента-владельца
    /// разосланы, документ «completely loaded» (Blink `Document::ImplicitClose` →
    /// `LocalFrameClient::DispatchDidHandleOnloadEvents`). Вызывается в момент рассылки, в том
    /// числе отложенной (таблицы стилей, медиа, кадры-потомки).
    fn onload_handled<'s>(&self, _cx: &mut Scope<'s, '_>, _window: Gc<'s, Window>) {}

    /// Сейчас будет `load` элемента-владельца кадра окна `window` (Blink
    /// `HTMLFrameOwnerElement::DispatchLoad` → `ReportFallbackResourceTimingIfNeeded`).
    fn before_owner_load<'s>(&self, _cx: &mut Scope<'s, '_>, _window: Gc<'s, Window>) {}
}

/// Куда ведёт навигация кадра ([`FrameHost::navigate`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrameTarget {
    /// URL `src` (разобран относительно базового URL документа владельца; пусто или ошибка
    /// разбора — `about:blank`).
    Url(url::Url),
    /// Документ из атрибута `srcdoc` (URL `about:srcdoc`).
    Srcdoc(String),
}

/// Навигация кадра, начатая документом (Blink `FrameLoadRequest` из `Location::SetLocation`
/// и `FormSubmission::Navigate`), для [`FrameHost::navigate`].
pub struct FrameRequest<'s> {
    /// Окно документа-инициатора (Blink `FrameLoadRequest::origin_window_`; HTML «sourceDocument»):
    /// по нему происхождение инициатора (`Origin`, `Sec-Fetch-Site`) и реферер.
    pub source: Gc<'s, Window>,
    /// Тело отправки формы методом `POST`; `None` — `GET`.
    pub post: Option<FormPost>,
    /// Своя политика реферера, каноническое имя (Blink `FrameLoadRequest::SetNoReferrer`:
    /// `rel=noreferrer`; `referrerpolicy` ссылки); `None` — политика документа-инициатора.
    pub referrer_policy: Option<&'static str>,
}

/// Тело `POST` отправки формы (Blink `FormSubmission::Create` → `EncodedFormData`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormPost {
    pub body: Vec<u8>,
    /// `Content-Type` тела (`application/x-www-form-urlencoded`, `text/plain`).
    pub content_type: String,
}

/// Документ, фиксируемый в кадре ([`commit_frame_document`]).
pub struct FrameCommit {
    /// URL документа (`about:srcdoc` у `srcdoc`).
    pub url: url::Url,
    /// Кодировка (`characterSet`) и тип (`contentType`, без параметров) документа.
    pub encoding: String,
    pub content_type: String,
    /// `document.referrer` документа не `about:` (у `about:blank`/`about:srcdoc` — URL
    /// документа родителя).
    pub referrer: String,
}

/// Предел кадров страницы (Blink `Page::kMaxNumberOfFrames`): сверх него элемент кадра не
/// получает.
const MAX_FRAMES: usize = 1000;

/// Ход выгрузки окна ([`unload`], Blink `LoadEventProgress`): идёт `pagehide`; дальше документ
/// скрыт; выгрузка без событий (`load` документа не начинался, `kLoadEventNotRun`).
pub(crate) const UNLOAD_PAGEHIDE: u8 = 1;
pub(crate) const UNLOAD_HIDDEN: u8 = 2;
pub(crate) const UNLOAD_SKIPPED: u8 = 3;

/// Blink `Document::GetPageVisibilityState`: документ без окна и документ, чья выгрузка дошла до
/// `visibilitychange` (`kUnloadVisibilityChangeInProgress`), скрыты; иначе — видимость страницы
/// (на переднем плане, как у headed-эталона).
pub(crate) fn page_visible(cx: &mut Scope<'_, '_>, w: Option<Gc<'_, Window>>) -> bool {
    w.is_some_and(|w| w.unload_stage(cx) != UNLOAD_HIDDEN)
}

thread_local! {
    static HOST: RefCell<Option<Weak<dyn FrameHost>>> = const { RefCell::new(None) };
    /// На потоке создавался HTML-элемент `iframe`: без него вставка не ищет кадры.
    static SEEN: Cell<bool> = const { Cell::new(false) };
    /// Живых кадров на потоке (у страницы потока): без них удаление не ищет кадры.
    static LIVE: Cell<usize> = const { Cell::new(0) };
    /// Blink `SubframeLoadingDisabler`: корни, в которых кадры не создаются (идёт снятие).
    static DISABLED: RefCell<Vec<Root<Node>>> = const { RefCell::new(Vec::new()) };
}

/// Временный стек окон (`Gc` в `Vec` запрещён).
#[derive(Trace)]
struct WindowBag {
    v: MemberVec<Window>,
}

/// Корни [`DISABLED`] на время снятия: снимаются при выходе (и раскрутке).
pub(crate) struct Disabler(usize);

impl Disabler {
    pub(crate) fn new() -> Self {
        Disabler(DISABLED.with_borrow(Vec::len))
    }

    pub(crate) fn add(&self, root: Gc<'_, Node>) {
        DISABLED.with_borrow_mut(|d| d.push(Root::new(root)));
    }
}

impl Drop for Disabler {
    fn drop(&mut self) {
        let tail = DISABLED.with_borrow_mut(|d| d.split_off(self.0.min(d.len())));
        drop(tail);
    }
}

/// Создатель кадров страницы потока (держит страница; слабая ссылка — кадры не
/// переживают её). Новая страница сбрасывает счётчики потока.
pub fn set_frame_host(host: Option<&Rc<dyn FrameHost>>) {
    HOST.with_borrow_mut(|h| *h = host.map(Rc::downgrade));
    SEEN.set(false);
    LIVE.set(0);
}

pub(crate) fn saw_iframe() {
    SEEN.set(true);
}

/// На потоке создавался `iframe`: без него вставка их не ищет.
pub(crate) fn seen() -> bool {
    SEEN.get()
}

/// HTML «iframe post-connection steps»: кадр `about:blank`; без `srcdoc` и с `src` пустым,
/// без него или `about:blank` — синхронный `load` на элементе. Остальное грузит T3.
pub(crate) fn connect<'s>(cx: &mut Scope<'s, '_>, f: Gc<'s, Node>) {
    // Предыдущий `load` мог отключить элемент или уже дать ему кадр.
    let doc = crate::shadow::including_root(cx, f);
    if !doc.is_document() || f.rare(cx).is_some_and(|r| r.content_window.get(cx).is_some()) {
        return;
    }
    // Blink `IsAtFrameLimit`, `SubframeLoadingDisabler`.
    if LIVE.get() >= MAX_FRAMES || loading_disabled(cx, f) {
        return;
    }
    let Some(parent) = window_of(cx, doc) else { return };
    let Some(host) = host() else { return };
    let fdoc = crate::new_document(cx);
    let html = html_el(cx, fdoc, "html");
    node::insert(cx, fdoc, html, None);
    for local in ["head", "body"] {
        let e = html_el(cx, fdoc, local);
        node::insert(cx, html, e, None);
    }
    fdoc.set_quirks(cx, Quirks::Full);
    node::set_ready(cx, fdoc, DocumentReadyState::Complete);
    let sandboxed = sandboxed(cx, f);
    let flags = sandbox_flags(cx, f, parent);
    let w = Window::new_frame(cx, fdoc, parent, f, sandboxed);
    set_sandbox(cx, w, flags);
    // Начальный пустой документ — политика создателя (копия `PolicyContainer`).
    w.set_referrer_policy(parent.referrer_policy());
    let secure = w.secure_context(cx);
    let same_origin = w.same_origin(cx, &parent);
    if !host.create(cx, w, parent, secure, same_origin) {
        fdoc.window.set(cx, None);
        return;
    }
    f.ensure_rare(cx).content_window.set(cx, Some(w));
    Window::ensure_frames(parent, cx).children.push(cx, w);
    LIVE.set(LIVE.get() + 1);
    // HTML «process the iframe attributes» с «initialInsertion»: `about:blank` — синхронный
    // `load` элемента без навигации; иначе — навигация.
    let target = match f.attribute(cx, "srcdoc") {
        Some(doc) => FrameTarget::Srcdoc(doc),
        None => {
            let src = f.attribute(cx, "src");
            url_target(src_url(cx, parent, src))
        }
    };
    match target {
        FrameTarget::Url(u) if is_about_blank(&crate::address::from_boundary(&u)) => {
            host.stays_initial(cx, w);
            commit_blank(cx, w, f);
        }
        t => navigate(cx, &*host, w, f, t, None),
    }
}

/// Синхронная фиксация `about:blank` в новом кадре `w` элемента `f`: `load` владельца — рассылка
/// `load` документа (окно слушателей ещё не имеет). Документ, открытый в ней `document.open`,
/// своего `load` не получает, а незакрытый — `load` предков не держит.
fn commit_blank<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, f: Gc<'s, Node>) {
    let Some(st) = w.frames_state(cx) else { return };
    st.blank.set(cx, true);
    st.finished.set(cx, false);
    w.set_load_progress(cx, LOAD_IN_PROGRESS);
    events::fire(cx, Target::Node(f), "load", false);
    w.set_load_progress(cx, LOAD_COMPLETED);
    load_finished(cx, w);
    if st.loading.get(cx) {
        loaded(cx, w);
    }
}

/// Навигация кадра `w` элемента `f` через `host`: начата — кадр грузится.
fn navigate<'s>(
    cx: &mut Scope<'s, '_>,
    host: &dyn FrameHost,
    w: Gc<'s, Window>,
    f: Gc<'s, Node>,
    t: FrameTarget,
    request: Option<FrameRequest<'s>>,
) {
    let script = matches!(&t, FrameTarget::Url(u) if u.scheme() == "javascript");
    if !host.navigate(cx, w, f, t, request) {
        host.stays_initial(cx, w);
    } else if let Some(st) = w.frames_state(cx) {
        st.loading.set(cx, true);
        // Blink `Document::ProcessJavaScriptUrl`: начальный пустой документ получит `load`.
        if script && st.initial.get(cx) && !st.blank.get(cx) {
            w.set_load_progress(cx, LOAD_NOT_RUN);
        }
    }
}

/// Навигация нынешнего окна кадра элемента `owner` к `url`, начатая документом окна `source`
/// (`Location`, отправка формы в кадр — Blink `Frame::Navigate` из `Location::SetLocation`,
/// `FormSubmission::Navigate`); `post` — тело `POST`, `referrer_policy` — см. [`FrameRequest`].
/// Кадра или создателя нет — ничего.
pub(crate) fn navigate_owner<'s>(
    cx: &mut Scope<'s, '_>,
    owner: Gc<'s, Node>,
    url: Url,
    source: Gc<'s, Window>,
    post: Option<FormPost>,
    referrer_policy: Option<&'static str>,
) {
    let Some(w) = content_window(cx, owner) else { return };
    let Some(host) = host() else { return };
    navigate(cx, &*host, w, owner, url_target(url), Some(FrameRequest { source, post, referrer_policy }));
}

/// Создатель кадров страницы потока, если он ещё жив.
fn host() -> Option<Rc<dyn FrameHost>> {
    HOST.with_borrow(|h| h.as_ref().and_then(Weak::upgrade))
}

/// Обработка `load` окна `w` закончена — хозяину ([`FrameHost::onload_handled`]).
pub(crate) fn onload_handled<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    if let Some(host) = host() {
        host.onload_handled(cx, w);
    }
}

/// HTML «process the iframe attributes» при смене атрибута `src` или `srcdoc` (`local`;
/// `old` — прежнее значение) подключённого `iframe` — как Blink
/// `HTMLFrameElementBase::ParseAttribute`: `srcdoc` задан — `about:srcdoc`; снят — `src`, а без
/// него (если `srcdoc` был) — `about:blank`; `src` (в том числе снятый — `about:blank`) — если
/// `srcdoc` нет. Навигация обычная, и к `about:blank` тоже. Кадра у элемента нет (предел,
/// снятие) — создаётся как при вставке (Blink `LoadOrRedirectSubframe`).
pub(crate) fn attr_changed<'s>(cx: &mut Scope<'s, '_>, f: Gc<'s, Node>, local: &str, old: Option<String>) {
    let doc = crate::shadow::including_root(cx, f);
    if !doc.is_document() {
        return;
    }
    let Some(parent) = window_of(cx, doc) else { return };
    let target = match local {
        "srcdoc" => match (f.attribute(cx, "srcdoc"), f.attribute(cx, "src")) {
            (Some(d), _) => FrameTarget::Srcdoc(d),
            (None, Some(src)) => url_target(src_url(cx, parent, Some(src))),
            (None, None) if old.is_some() => url_target(about_blank()),
            (None, None) => return,
        },
        "src" if f.attribute(cx, "srcdoc").is_none() => {
            let src = f.attribute(cx, "src");
            url_target(src_url(cx, parent, src))
        }
        _ => return,
    };
    match content_window(cx, f) {
        Some(w) => {
            if let Some(host) = host() {
                navigate(cx, &*host, w, f, target, None);
            }
        }
        None => connect(cx, f),
    }
}

/// Цель навигации кадра по URL; на границе с `page` — тип крейта `url`.
fn url_target(u: Url) -> FrameTarget {
    FrameTarget::Url(crate::address::to_boundary(&u).unwrap_or_else(|| url::Url::parse(node::ABOUT_BLANK).expect("about:blank — URL")))
}

fn about_blank() -> Url {
    Url::parse(node::ABOUT_BLANK)
}

/// HTML «matches about:blank».
pub(crate) fn is_about_blank(u: &Url) -> bool {
    u.protocol() == "about" && u.path() == "blank" && u.host().is_empty()
}

/// URL `src` (Blink `HTMLFrameElementBase::OpenURL`): без пробелов HTML по краям; пусто —
/// `about:blank`; разбор относительно базового URL документа окна `parent`, ошибка —
/// `about:blank` (HTML «shared attribute processing steps»).
fn src_url<'s>(cx: &mut Scope<'s, '_>, parent: Gc<'s, Window>, src: Option<String>) -> Url {
    let src = src.unwrap_or_default();
    let src = src.trim_matches(|c: char| matches!(c, ' ' | '\t' | '\n' | '\x0C' | '\r'));
    if src.is_empty() {
        return about_blank();
    }
    Window::encoding_parse(parent, cx, src).unwrap_or_else(|_| about_blank())
}

/// Выгрузка документа окна верхнего уровня `w` перед фиксацией нового документа навигации
/// (Blink `FrameLoader::DetachDocument` → `Document::DispatchUnloadEvents`): `pagehide`
/// (`persisted` — нет), документ скрыт — `visibilitychange`, `webkitvisibilitychange`, затем
/// `unload`; потом кадры документа снимаются с их выгрузкой. Пока идёт выгрузка, кадры не
/// создаются, `document.open()` без действия, навигации не запрашиваются. Повторный вызов и окно
/// кадра — ничего.
pub fn unload_top_document<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    if w.parent_window(cx).is_some() || w.is_closed(cx) || w.unload_stage(cx) != 0 {
        return;
    }
    Window::ensure_frames(w, cx);
    let doc = w.document(cx);
    let off = Disabler::new();
    off.add(doc);
    crate::parser::ignore_opens_during_unload(cx, doc, true);
    unload(cx, w);
    disconnect(cx, doc, false);
    crate::parser::ignore_opens_during_unload(cx, doc, false);
}

/// Фиксация документа навигации `document` в кадре окна `frame` (Blink
/// `DocumentLoader::CommitNavigation`): прежний документ выгружается (`pagehide`,
/// `visibilitychange`, `unload`) и его кадры снимаются — пока идёт выгрузка, новые кадры не
/// создаются и `document.open()` без действия. Окно переиспользуется, если прежний документ —
/// начальный пустой и происхождение то же (Blink `ShouldReuseDOMWindow`); иначе — новое окно на
/// прежнем `WindowProxy` ([`FrameHost::replace`]), прежнее окно закрыто. Песочница — по
/// атрибуту `sandbox` владельца сейчас. Возврат — окно документа (кадр грузится до `load`
/// этого окна); `None` — кадр снят обработчиками выгрузки или контекста нет.
pub fn commit_frame_document<'s>(
    cx: &mut Scope<'s, '_>,
    frame: Gc<'s, Window>,
    document: Gc<'s, Node>,
    commit: FrameCommit,
) -> Option<Gc<'s, Window>> {
    // Кадр снят или снимается (идёт его выгрузка).
    if frame.is_closed(cx) || frame.parent_window(cx).is_none() || frame.unload_stage(cx) != 0 {
        return None;
    }
    // Blink `FrameLoader::DetachDocument`.
    let old_doc = frame.document(cx);
    {
        let off = Disabler::new();
        off.add(old_doc);
        crate::parser::ignore_opens_during_unload(cx, old_doc, true);
        unload(cx, frame);
        if !frame.is_closed(cx) {
            disconnect(cx, old_doc, false);
        }
        crate::parser::ignore_opens_during_unload(cx, old_doc, false);
    }
    let st = frame.frames_state(cx)?;
    if st.closed.get(cx) {
        return None;
    }
    let parent = st.parent.get(cx)?;
    let owner = st.frame_element.get(cx)?;
    let sandboxed = sandboxed(cx, owner);
    let flags = sandbox_flags(cx, owner, parent);
    let creator = Window::frame_creator(cx, parent, &crate::address::from_boundary(&commit.url), &commit.referrer, sandboxed);
    let info = (commit.encoding, commit.content_type);
    crate::selection::context_destroyed(cx, old_doc);
    crate::canvas::context_destroyed(cx, old_doc);
    crate::parser::abort(cx, old_doc);
    // До смены документа и контекста: окно начального документа переиспользуется.
    crate::subresources::context_destroyed(cx, frame);
    if frame.reusable_for(cx, &creator) {
        Window::reuse(frame, cx, document, crate::address::from_boundary(&commit.url), creator, sandboxed, info);
        set_sandbox(cx, frame, flags);
        crate::frame_view::carry(cx, frame, &st);
        frame.frames_state(cx)?.loading.set(cx, true);
        return Some(frame);
    }
    let w = Window::successor(frame, cx, document, crate::address::from_boundary(&commit.url), creator, sandboxed, info)?;
    set_sandbox(cx, w, flags);
    crate::frame_view::carry(cx, w, &st);
    let secure = w.secure_context(cx);
    let same_origin = w.same_origin(cx, &parent);
    let replaced = host().is_some_and(|host| host.replace(cx, frame, w, parent, secure, same_origin));
    if !replaced {
        document.window.set(cx, None);
        return None;
    }
    w.frames_state(cx)?.loading.set(cx, true);
    // Окно на месте прежнего: в списке кадров родителя и у владельца.
    if let Some(p) = parent.frames_state(cx) {
        let all = Gc::new(cx, WindowBag { v: MemberVec::new() });
        let mut i = 0;
        while let Some(c) = p.children.get(cx, i) {
            all.v.push(cx, if Gc::ptr_eq(c, frame) { w } else { c });
            i += 1;
        }
        while let Some(last) = p.children.len(cx).checked_sub(1) {
            p.children.remove(cx, last);
        }
        let mut i = 0;
        while let Some(c) = all.v.get(cx, i) {
            p.children.push(cx, c);
            i += 1;
        }
    }
    owner.ensure_rare(cx).content_window.set(cx, Some(w));
    st.frame_element.set(cx, None);
    st.parent.set(cx, None);
    st.closed.set(cx, true);
    crate::rendering::discard(cx, frame);
    crate::idle::context_destroyed(cx, frame);
    crate::event_source::context_destroyed(cx, frame);
    crate::media_source::context_destroyed(cx, frame);
    crate::websocket::context_destroyed(cx, frame);
    events::remove_all_listeners(cx, frame);
    crate::match_media::context_destroyed(cx, frame);
    crate::permission_overrides::context_destroyed(cx, frame);
    crate::geolocation::context_destroyed(cx, frame);
    old_doc.window.set(cx, None);
    crate::cssom_sheets::context_lost();
    Some(w)
}

/// Навигация кадра окна `frame` кончилась без нового документа (отмена, ответ без
/// содержимого): кадр больше не грузится, родитель может завершить загрузку.
pub fn abort_frame_navigation<'s>(cx: &mut Scope<'s, '_>, frame: Gc<'s, Window>) {
    loaded(cx, frame);
}

/// `javascript:` URL в кадре окна `frame` исполнен без нового документа (Blink
/// `Document::ExecuteJavaScriptUrls` → `CheckCompleted`): начальный пустой документ получает
/// `load`, загруженный — только перестаёт грузиться, что освобождает `load` предков. Разбор
/// документа окончен — проверил вызывающий.
pub fn frame_script_url_done<'s>(cx: &mut Scope<'s, '_>, frame: Gc<'s, Window>) {
    if frame.frames_state(cx).is_some_and(|f| f.load_pending.get(cx)) {
        settle(cx, frame);
    } else if frame.load_needed(cx) {
        crate::window_loaded(cx, frame);
    } else {
        loaded(cx, frame);
    }
}

/// Blink `Document::CancelParsing` документа окна кадра `frame` — начало новой навигации кадра и
/// его снятие: разбор прерван (`document.open`/`write` дальше без действия), готовность
/// «complete» (`readystatechange` синхронно), `load` уже не будет, `Refresh` снят.
pub fn cancel_frame_parsing<'s>(cx: &mut Scope<'s, '_>, frame: Gc<'s, Window>) {
    let Some(f) = frame.frames_state(cx) else { return };
    let doc = frame.document(cx);
    crate::parser::abort(cx, doc);
    f.load_pending.set(cx, false);
    load_cancelled(cx, frame);
    frame.set_load_progress(cx, LOAD_COMPLETED);
    crate::refresh::cancel(cx, frame);
    node::set_ready(cx, doc, DocumentReadyState::Complete);
    // Blink `Document::Abort` → `CheckCompletedInternal`: загрузка объявлена законченной — сразу
    // или с концом кадров-потомков и подресурсов.
    if !f.finished.get(cx) && defer_load(cx, frame) {
        return;
    }
    load_finished(cx, frame);
}

/// Blink `FrameLoader::StopAllLoaders` кадра окна `w` перед снятием: кадры-потомки — раньше;
/// разбор и навигации отменены, загрузка закончена — родитель проверяет свою.
fn stop_loaders<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    // Предок раньше потомков; обход — с конца.
    let all = Gc::new(cx, WindowBag { v: MemberVec::new() });
    all.v.push(cx, w);
    let mut i = 0;
    while let Some(top) = all.v.get(cx, i) {
        // `load` снимаемого кадра, дождавшегося снятия своих потомков, приходит странице, но не
        // инспектору (Chrome 157: `lifecycleEvent` `load` нет).
        load_cancelled(cx, top);
        let mut k = 0;
        while let Some(c) = top.child_frame(cx, k) {
            all.v.push(cx, c);
            k += 1;
        }
        i += 1;
    }
    while let Some(c) = all.v.len(cx).checked_sub(1).and_then(|i| all.v.get(cx, i)) {
        all.v.remove(cx, all.v.len(cx) - 1);
        // Обработчики могли снять кадр.
        if c.is_closed(cx) || c.unload_stage(cx) != 0 {
            continue;
        }
        cancel_frame_parsing(cx, c);
        if let Some(host) = host() {
            host.stop(cx, c);
        }
        load_finished(cx, c);
        loaded(cx, c);
    }
}

/// `document.open` документа окна `w` (Blink `Document::open`, до замены документа): идущая
/// навигация кадра отменяется, предки проверяют конец своей загрузки.
pub(crate) fn stop_for_open<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    if w.parent_window(cx).is_some() && host().is_some_and(|h| h.stop(cx, w)) {
        loaded(cx, w);
    }
}

/// `document.open` документа окна `w` состоялся: документ не начальный пустой, его `load` ещё
/// будет — кроме открытого внутри рассылки `load` (Blink `Document::ImplicitOpen`); кадр снова
/// грузится, если `load` родителя впереди (`FrameLoader::DidExplicitOpen`).
pub(crate) fn opened<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    load_cancelled(cx, w);
    if w.load_progress(cx) != LOAD_IN_PROGRESS {
        w.set_load_progress(cx, LOAD_NOT_RUN);
    }
    let Some(f) = w.frames_state(cx) else { return };
    f.initial.set(cx, false);
    f.load_pending.set(cx, false);
    if f.parent.get(cx).is_some_and(|p| p.load_needed(cx)) {
        f.loading.set(cx, true);
    }
}

/// Ещё не начатый `load` окна `w` отменён ([`FrameHost::load_cancelled`]).
fn load_cancelled<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    if let Some(host) = host().filter(|_| w.load_needed(cx)) {
        host.load_cancelled(cx, w);
    }
}

/// Исполнитель скриптов начального пустого документа окна `w` ([`FrameHost::script_host`]).
pub(crate) fn script_host<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Option<Weak<dyn crate::ScriptHost>> {
    w.parent_window(cx)?;
    host()?.script_host(cx, w).map(|h| Rc::downgrade(&h))
}

/// Загрузка документа окна `w` объявлена законченной (Blink `SetSentDidFinishLoad`); рассылка
/// `load` кончилась — отложенное внутри неё не нужно.
pub(crate) fn load_finished<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    if let Some(f) = w.frames_state(cx) {
        f.finished.set(cx, true);
        if w.load_progress(cx) == LOAD_COMPLETED {
            f.load_pending.set(cx, false);
        }
    }
}

/// `load` окна `w` ждёт: идёт его же рассылка, подресурсы элементов или кадры-потомки.
fn blocked<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> bool {
    w.load_progress(cx) == LOAD_IN_PROGRESS || crate::subresources::delaying(cx, w) || descendants_loading(cx, w)
}

/// Есть ли у окна `w` грузящиеся кадры-потомки (Blink `AllDescendantsAreComplete`).
fn descendants_loading<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> bool {
    if w.child_frame(cx, 0).is_none() {
        return false;
    }
    let stack = Gc::new(cx, WindowBag { v: MemberVec::new() });
    stack.v.push(cx, w);
    while let Some(top) = stack.v.len(cx).checked_sub(1).and_then(|i| stack.v.get(cx, i)) {
        stack.v.remove(cx, stack.v.len(cx) - 1);
        let mut i = 0;
        while let Some(c) = top.child_frame(cx, i) {
            if c.frames_state(cx).is_some_and(|f| f.loading.get(cx)) {
                return true;
            }
            stack.v.push(cx, c);
            i += 1;
        }
    }
    false
}

/// Blink `Document::ShouldComplete` для `load` окна `w`: пока кадры-потомки грузятся или
/// подресурсы элементов задерживают `load` (`subresources::delaying`), `load` откладывается до
/// их конца ([`loaded`], [`settle`]); `true` — отложен.
pub(crate) fn defer_load<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> bool {
    if !blocked(cx, w) {
        return false;
    }
    Window::ensure_frames(w, cx).load_pending.set(cx, true);
    true
}

/// Blink `LocalDOMWindow::DispatchLoadEvent`: после `load` окна кадра — `load` его
/// элемента-владельца (`HTMLFrameOwnerElement::DispatchLoad`).
pub(crate) fn fire_owner_load<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let Some(f) = w.frames_state(cx) else { return };
    if f.closed.get(cx) {
        return;
    }
    if let Some(owner) = f.frame_element.get(cx) {
        if let Some(host) = host() {
            host.before_owner_load(cx, w);
        }
        events::fire(cx, Target::Node(owner), "load", false);
    }
}

/// Blink `FrameLoader::DidFinishNavigation`: кадр окна `w` загружен — родитель проверяет,
/// не пора ли завершить свою загрузку (`CheckCompleted`), и так вверх по дереву кадров.
pub(crate) fn loaded<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    if let Some(p) = finished(cx, w) {
        settle(cx, p);
    }
}

/// Кадр окна `w` больше не грузится; родитель, если проверять пора и ему. Кадр ещё грузится, пока
/// `load` его документа не разослан (навигация из него отменена) или идёт навигация, начатая до
/// конца этого `load` (Blink `SentDidFinishLoad`, `HasProvisionalNavigation`). Документ, открытый
/// `document.open` после загрузки, кадр не держит: готовность Blink здесь не смотрит.
fn finished<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Option<Gc<'s, Window>> {
    let f = w.frames_state(cx)?;
    if !f.finished.get(cx) || host().is_some_and(|h| h.navigating(cx, w)) {
        return None;
    }
    f.loading.set(cx, false);
    f.parent.get(cx)
}

/// Blink `Document::CheckCompleted` → `FrameLoader::DidFinishNavigation`: отложенный `load` окна
/// `w` и его предков, если их кадры-потомки больше не грузятся. Уже загруженный кадр передаёт
/// проверку родителю: тот мог ждать кадр, вставленный после `load` этого.
pub(crate) fn settle<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    if !ancestor_waits(cx, w) {
        return;
    }
    let mut cur = w;
    loop {
        let Some(f) = cur.frames_state(cx) else { return };
        let pending = f.load_pending.get(cx);
        // `load` ещё впереди (разбор, рассылка): проверка придёт с его концом.
        if f.closed.get(cx) || (!pending && f.loading.get(cx)) || blocked(cx, cur) {
            return;
        }
        if pending {
            f.load_pending.set(cx, false);
            crate::complete_load(cx, cur);
        }
        let Some(p) = finished(cx, cur) else { return };
        cur = p;
    }
}

/// HTML «parse a sandboxing directive»: атрибут `sandbox` есть и в его списке лексем (ASCII
/// без учёта регистра) нет `allow-same-origin` — у документа кадра своё непрозрачное
/// происхождение. Флаги берутся при создании кадра (поздняя смена атрибута — к следующей
/// навигации, T3).
pub(crate) fn sandboxed<'s>(cx: &mut Scope<'s, '_>, f: Gc<'s, Node>) -> bool {
    f.attribute(cx, "sandbox").is_some_and(|v| {
        !v.split(|c: char| c.is_ascii_whitespace())
            .any(|t| t.eq_ignore_ascii_case("allow-same-origin"))
    })
}

/// Лексемы `sandbox`, известные Chrome 157 (`ParseWebSandboxToken`, ASCII без учёта регистра).
const SANDBOX_TOKENS: [&str; 15] = [
    "allow-downloads",
    "allow-forms",
    "allow-modals",
    "allow-orientation-lock",
    "allow-pointer-lock",
    "allow-popups",
    "allow-popups-to-escape-sandbox",
    "allow-presentation",
    "allow-same-origin",
    "allow-scripts",
    "allow-storage-access-by-user-activation",
    "allow-top-navigation",
    "allow-top-navigation-by-user-activation",
    "allow-top-navigation-to-custom-protocols",
    "allow-same-site-none-cookies",
];

/// Текст ошибки `ParseWebSandboxPolicy` (`error_message`): неизвестные лексемы в порядке
/// появления без повторов; `None` — все верны.
fn sandbox_error(value: &str) -> Option<String> {
    let mut bad: Vec<&str> = Vec::new();
    for t in value.split([' ', '\n', '\t', '\r', '\u{c}']).filter(|t| !t.is_empty()) {
        if !SANDBOX_TOKENS.iter().any(|k| k.eq_ignore_ascii_case(t)) && !bad.contains(&t) {
            bad.push(t);
        }
    }
    (!bad.is_empty()).then(|| {
        format!("'{}' {}", bad.join("', '"), if bad.len() > 1 { "are invalid sandbox flags." } else { "is an invalid sandbox flag." })
    })
}

/// Blink `HTMLIFrameElement::ParseAttribute` для `sandbox`: при каждой установке атрибута
/// (разбор, `setAttribute`, клонирование) неверные лексемы — сообщение консоли error.
pub(crate) fn sandbox_attr_set<'s>(cx: &mut Scope<'s, '_>, f: Gc<'s, Node>) {
    if !f.is_html_element("iframe") {
        return;
    }
    // Blink `Document::AddConsoleMessage`: документ без окна (template, DOMParser,
    // createHTMLDocument) в консоль не пишет.
    let Some(doc) = crate::node::doc_of(cx, f) else { return };
    if window_of(cx, doc).is_none() {
        return;
    }
    if let Some(m) = f.attribute(cx, "sandbox").and_then(|v| sandbox_error(&v)) {
        crate::top_navigation::console_error(crate::ConsoleSource::Other, format!("Error while parsing the 'sandbox' attribute: {m}"));
    }
}

/// Флаги песочницы документа кадра `f` в окне `parent` (HTML «determine the creation sandboxing
/// flags», Blink `ParseWebSandboxPolicy`): по атрибуту `sandbox` при создании кадра или
/// фиксации навигации (лексемы — ASCII без учёта регистра) вместе с флагами документа родителя.
pub(crate) fn sandbox_flags<'s>(cx: &mut Scope<'s, '_>, f: Gc<'s, Node>, parent: Gc<'s, Window>) -> Sandbox {
    let own = Sandbox::parse(f.attribute(cx, "sandbox").as_deref());
    own.union(sandbox_of(cx, parent))
}

/// Скрипты документа окна `w` разрешены (Blink `CanExecuteScripts(kNotAboutToExecuteScript)`); без
/// окна — эмуляцией страницы.
pub(crate) fn can_execute_scripts<'s>(cx: &mut Scope<'s, '_>, w: Option<Gc<'s, Window>>) -> bool {
    !w.is_some_and(|w| sandbox_of(cx, w).automatic_features) && crate::emulation::scripting_enabled()
}

/// Скрипту документа окна `w` можно исполниться (Blink `LocalDOMWindow::CanExecuteScripts`,
/// `kAboutToExecuteScript`): не выключены эмуляцией, песочница документа их не запрещает (запрет —
/// ошибка консоли).
pub(crate) fn about_to_execute_script<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> bool {
    if sandbox_of(cx, w).automatic_features {
        let url = w.kurl(cx);
        crate::top_navigation::console_error_with(crate::ConsoleSource::Security, |shown| {
            format!(
                "Blocked script execution in '{}' because the document's frame is sandboxed and the 'allow-scripts' \
                 permission is not set.",
                crate::top_navigation::elided(&shown(url.as_str()))
            )
        });
        return false;
    }
    crate::emulation::scripting_enabled()
}

/// Флаги песочницы документа окна `w` (у верхнего уровня — нет).
pub(crate) fn sandbox_of<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Sandbox {
    w.frames_state(cx).map_or_else(Sandbox::default, |f| f.sandbox.get())
}

fn set_sandbox<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, flags: Sandbox) {
    if let Some(f) = w.frames_state(cx) {
        f.sandbox.set(flags);
    }
}

/// Элемент `f` — в корне, где идёт снятие кадров ([`DISABLED`]).
fn loading_disabled<'s>(cx: &mut Scope<'s, '_>, f: Gc<'s, Node>) -> bool {
    let mut i = 0;
    while let Some(root) = DISABLED.with_borrow(|d| d.get(i).map(|r| r.get(cx))) {
        if crate::shadow::host_including_ancestor(cx, root, f) {
            return true;
        }
        i += 1;
    }
    false
}

/// Blink `ChildFrameDisconnector` перед удалением `root` из дерева (`with_root` — и его
/// самого, иначе только потомков): кадры поддерева в порядке дерева снимаются с событиями
/// выгрузки ([`detach`]); пока идёт снятие, новые кадры в поддереве не создаются. Скрипт
/// обработчиков может менять дерево: владелец, ушедший из поддерева, не снимается.
pub(crate) fn disconnect<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, with_root: bool) {
    if LIVE.get() == 0 {
        return;
    }
    let bag = Gc::new(cx, NodeBag { v: MemberVec::new() });
    if with_root {
        collect_owners(cx, root, bag);
    } else {
        // `kDescendantsOnly`: только дети `root` (каждый с тенями), тень самого `root` остаётся.
        let mut c = root.first_child(cx);
        while let Some(n) = c {
            collect_owners(cx, n, bag);
            c = n.next_sibling(cx);
        }
    }
    if bag.v.is_empty(cx) {
        return;
    }
    let off = Disabler::new();
    off.add(root);
    let mut i = 0;
    while let Some(f) = bag.v.get(cx, i) {
        if (i == 0 || crate::shadow::host_including_ancestor(cx, root, f))
            && let Some(w) = content_window(cx, f)
        {
            detach(cx, w);
        }
        i += 1;
    }
}

/// Blink `ChildFrameDisconnector::CollectFrameOwners`: владельцы кадров поддерева `root` (с ним
/// самим) в его порядке — узел, затем его светлые потомки, затем его теневой корень.
fn collect_owners<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, bag: Gc<'s, NodeBag>) {
    let mut cur = Some(root);
    while let Some(n) = cur {
        if content_window(cx, n).is_some() {
            bag.v.push(cx, n);
        }
        cur = next_owner_order(cx, n, root);
    }
}

/// Следующий после `n` узел поддерева `root` в порядке [`collect_owners`]; теневые корни
/// выдаются сами (владельцами не бывают).
fn next_owner_order<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, root: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    if let Some(c) = n.first_child(cx) {
        return Some(c);
    }
    if let Some(s) = crate::shadow::root_at(cx, n) {
        return Some(s);
    }
    let mut cur = n;
    loop {
        if Gc::ptr_eq(cur, root) {
            return None;
        }
        if let Some(s) = cur.next_sibling(cx) {
            return Some(s);
        }
        cur = match cur.parent(cx) {
            // Светлые дети `p` пройдены — его тень.
            Some(p) => match crate::shadow::root_at(cx, p) {
                Some(s) => return Some(s),
                None => p,
            },
            // Тень пройдена — хозяин целиком.
            None => crate::shadow::host_of(cx, cur)?,
        };
    }
}

/// HTML «removing steps» `iframe` в уже отключённом поддереве `child` (пути без
/// [`disconnect`]): оставшиеся кадры снимаются без событий.
pub(crate) fn removed<'s>(cx: &mut Scope<'s, '_>, _parent: Gc<'s, Node>, child: Gc<'s, Node>) {
    if LIVE.get() == 0 {
        return;
    }
    let mut cur = Some(child);
    while let Some(n) = cur {
        if let Some(w) = content_window(cx, n) {
            destroy_tree(cx, w);
        }
        cur = crate::shadow::next_including(cx, n, child);
    }
}

/// Blink `LocalFrame::Detach` без рекурсии по стеку Rust: документ кадра выгружается
/// ([`unload`]), затем так же — дочерние кадры по порядку (каждый целиком), затем кадр
/// снимается ([`close`]). Пока кадр снимается, в его документе новые кадры не создаются.
fn detach<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let parent = w.parent_window(cx);
    stop_loaders(cx, w);
    detach_frames(cx, w);
    // Снятый кадр больше не грузится (Blink `FrameLoader::DidFinishNavigation` при снятии).
    if let Some(p) = parent {
        settle(cx, p);
    }
}

/// Ход [`detach`] без проверки родителя.
fn detach_frames<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let off = Disabler::new();
    let stack = Gc::new(cx, WindowBag { v: MemberVec::new() });
    stack.v.push(cx, w);
    // Владельцы дочерних кадров уровней стека (Blink `Frame::DetachChildren` →
    // `ChildFrameDisconnector`: снимок в порядке дерева после выгрузки); у уровня — начало его
    // снимка и следующий номер.
    let owners = Gc::new(cx, NodeBag { v: MemberVec::new() });
    let mut levels = vec![Level::default()];
    while let Some(top) = stack.v.len(cx).checked_sub(1).and_then(|i| stack.v.get(cx, i)) {
        let li = levels.len() - 1;
        // Обработчики могли снять кадр вложенным удалением.
        if top.is_closed(cx) {
            pop_level(cx, stack, owners, &mut levels);
            continue;
        }
        if top.unload_stage(cx) == 0 {
            let doc = top.document(cx);
            off.add(doc);
            // Blink `LocalFrame::DetachImpl`: на всё снятие кадра и его дочерних.
            crate::parser::ignore_opens_during_unload(cx, doc, true);
            levels[li].counted = true;
            unload(cx, top);
            continue;
        }
        let doc = top.document(cx);
        let (start, mut next) = *levels[li].snap.get_or_insert_with(|| {
            let start = owners.v.len(cx);
            collect_owners(cx, doc, owners);
            (start, start)
        });
        // `DisconnectCollectedFrameOwners`: кроме первого — только владелец, оставшийся в документе.
        let mut child = None;
        while let Some(o) = owners.v.get(cx, next) {
            next += 1;
            if (next - 1 == start || crate::shadow::host_including_ancestor(cx, doc, o))
                && let Some(c) = content_window(cx, o).filter(|c| !c.is_closed(cx))
            {
                child = Some(c);
                break;
            }
        }
        levels[li].snap = Some((start, next));
        // Кадр вне снимка (не должен остаться) — по порядку создания.
        if let Some(c) = child.or_else(|| top.child_frame(cx, 0)) {
            stack.v.push(cx, c);
            levels.push(Level::default());
            continue;
        }
        close(cx, top);
        pop_level(cx, stack, owners, &mut levels);
    }
}

/// Уровень стека [`detach`].
#[derive(Default)]
struct Level {
    /// Снимок владельцев дочерних кадров: начало в общем списке и следующий номер.
    snap: Option<(usize, usize)>,
    /// Уровень поднял счётчик «ignore-opens-during-unload» документа кадра.
    counted: bool,
}

/// Снимает верхний уровень [`detach`] со стека вместе с его снимком владельцев.
fn pop_level<'s>(
    cx: &mut Scope<'s, '_>,
    stack: Gc<'s, WindowBag>,
    owners: Gc<'s, NodeBag>,
    levels: &mut Vec<Level>,
) {
    let i = stack.v.len(cx) - 1;
    let w = stack.v.get(cx, i).expect("уровень");
    stack.v.remove(cx, i);
    let level = levels.pop().expect("уровень");
    if level.counted {
        let doc = w.document(cx);
        crate::parser::ignore_opens_during_unload(cx, doc, false);
    }
    if let Some((start, _)) = level.snap {
        while owners.v.len(cx) > start {
            owners.v.remove(cx, owners.v.len(cx) - 1);
        }
    }
}

/// HTML «unload a document» (Blink `Document::DispatchUnloadEvents`) при снятии кадра:
/// документ, чей `load` не начинался (`kLoadEventNotRun`), — без событий и остаётся видимым; иначе `pagehide`, затем документ скрыт — `visibilitychange` и
/// `webkitvisibilitychange` (всплывают; только если страница была видима), затем `unload`
/// (Chrome 157 по умолчанию: `Permissions-Policy: unload` — `EnableForAll`, `kDeprecateUnload`
/// выключен; ADR 036 п. 3). `EndEditing` поля ввода в фокусе видимого странице следа не
/// оставляет (проверка орфографии, автозаполнение) — его нет.
fn unload<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let f = w.frames_state(cx).expect("окно кадра");
    let doc = w.document(cx);
    if w.load_needed(cx) {
        f.unload.set(cx, UNLOAD_SKIPPED);
        return;
    }
    f.unload.set(cx, UNLOAD_PAGEHIDE);
    events::fire_pagehide(cx, w);
    if f.closed.get(cx) {
        f.unload.set(cx, UNLOAD_HIDDEN);
        return;
    }
    let visible = page_visible(cx, Some(w));
    f.unload.set(cx, UNLOAD_HIDDEN);
    if visible {
        events::fire(cx, Target::Node(doc), "visibilitychange", true);
        events::fire(cx, Target::Node(doc), "webkitvisibilitychange", true);
    }
    if f.closed.get(cx) {
        return;
    }
    events::fire_unload(cx, w);
}

/// Отложен ли `load` окна `w` или кого-то из его предков.
fn ancestor_waits<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> bool {
    let mut cur = Some(w);
    while let Some(f) = cur.and_then(|w| w.frames_state(cx)) {
        if f.load_pending.get(cx) {
            return true;
        }
        cur = f.parent.get(cx);
    }
    false
}

/// Снятие кадра `w` с вложенными без событий, без рекурсии: сначала листья.
fn destroy_tree<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    // Родитель проверяет конец загрузки задачей: шаги удаления скрипт не исполняют.
    if let Some(p) = w.parent_window(cx).filter(|p| ancestor_waits(cx, *p)) {
        let p = Root::new(p);
        post_task(cx, TaskSource::DomManipulation, move |cx| {
            let p = p.get(cx);
            settle(cx, p);
            Ok(())
        });
    }
    let mut cur = w;
    loop {
        if let Some(c) = cur.child_frame(cx, 0) {
            cur = c;
            continue;
        }
        let parent = cur.parent_window(cx);
        let done = Gc::ptr_eq(cur, w);
        close(cx, cur);
        match parent {
            Some(p) if !done => cur = p,
            _ => return,
        }
    }
}

/// HTML «destroy a child navigable» для кадра без дочерних: у окна — `closed`, без родителя
/// (из его списка кадров уходит) и владельца, документ без окна (`defaultView` — `null`),
/// задачи контекста сняты ([`FrameHost::destroy`]).
fn close<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let f = w.frames_state(cx).expect("окно кадра");
    let doc = w.document(cx);
    crate::parser::abort(cx, doc);
    crate::focus::frame_detached(cx, w);
    if let Some(p) = f.parent.get(cx).and_then(|p| p.frames_state(cx)) {
        let mut i = 0;
        while let Some(c) = p.children.get(cx, i) {
            if Gc::ptr_eq(c, w) {
                p.children.remove(cx, i);
                break;
            }
            i += 1;
        }
    }
    if let Some(r) = f.frame_element.get(cx).and_then(|el| el.rare(cx)) {
        r.content_window.set(cx, None);
    }
    f.frame_element.set(cx, None);
    f.parent.set(cx, None);
    f.closed.set(cx, true);
    crate::rendering::discard(cx, w);
    crate::idle::context_destroyed(cx, w);
    crate::event_source::context_destroyed(cx, w);
    crate::media_source::context_destroyed(cx, w);
    crate::subresources::context_destroyed(cx, w);
    crate::websocket::context_destroyed(cx, w);
    events::remove_all_listeners(cx, w);
    crate::match_media::context_destroyed(cx, w);
    crate::permission_overrides::context_destroyed(cx, w);
    crate::geolocation::context_destroyed(cx, w);
    if let Some(host) = host() {
        host.destroy(cx, w);
    }
    let doc = w.document(cx);
    crate::selection::context_destroyed(cx, doc);
    crate::canvas::context_destroyed(cx, doc);
    doc.window.set(cx, None);
    crate::cssom_sheets::context_lost();
    LIVE.set(LIVE.get().saturating_sub(1));
}

/// `contentWindow`: окно кадра элемента.
pub(crate) fn content_window<'s>(cx: &mut Scope<'s, '_>, f: Gc<'s, Node>) -> Option<Gc<'s, Window>> {
    f.rare(cx)?.content_window.get(cx)
}

/// Blink `HTMLFrameOwnerElement::contentDocument`: документ кадра. Доступ по происхождению
/// (чужое, в том числе другое непрозрачное, — `null`, ADR 036 п. 7) проверяют привязки
/// (`[CheckSecurity=ReturnValue]`, `Dom::allow_access`).
pub(crate) fn content_document<'s>(cx: &mut Scope<'s, '_>, f: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    Some(content_window(cx, f)?.document(cx))
}

#[cfg(test)]
mod sandbox_tests {
    use super::sandbox_error;

    #[test]
    fn invalid_tokens_message() {
        assert_eq!(sandbox_error("allow-fullscreen").as_deref(), Some("'allow-fullscreen' is an invalid sandbox flag."));
        assert_eq!(sandbox_error("a  b\tA a").as_deref(), Some("'a', 'b', 'A' are invalid sandbox flags."));
        assert_eq!(sandbox_error("allow-scripts ALLOW-Forms allow-same-site-none-cookies"), None);
        assert_eq!(sandbox_error(""), None);
        assert_eq!(sandbox_error("allow-scripts x").as_deref(), Some("'x' is an invalid sandbox flag."));
    }
}
