//! События DOM (DOM §2): `Event` и его подклассы среза, слушатели целей,
//! рассылка с фазами захвата, цели и всплытия (DOM §2.9), обработчики
//! событий HTML (`on…`), события ошибок и отклонённых промисов (HTML).

use crate::event_target::EventTargetImpl;
use crate::navigation::{NavData, Navigation, NavigationHistoryEntry};
use crate::typed_om::{Numberish, StyleValue};
use crate::worker::{Worker, WorkerScope};
use crate::{
    AbortSignal, Dom, EventSource, FileReader, MediaQueryList, MessagePort, NetworkInformation, Node,
    Performance, Screen, VisualViewport, Window, Xhr, XhrUpload,
};
use std::sync::atomic::{AtomicU64, Ordering};
use untra_bindings::{
    AddEventListenerOptionsOrBoolean, BooleanOrEventListenerOptions, CloseEventInit, CloseEventMethods, CookieChangeEventInit,
    CookieChangeEventMethods, CookieListItem, CustomEventInit,
    CustomEventMethods, ErrorEventInit, ErrorEventMethods, EventInit, EventMethods, FontFaceSetLoadEventInit, FontFaceSetLoadEventMethods,
    AnimationPlaybackEventInit, AnimationPlaybackEventMethods, HashChangeEventInit, HashChangeEventMethods, MediaQueryListEventInit, MediaQueryListEventMethods,
    PopStateEventInit, PopStateEventMethods, RTCPeerConnectionIceEventInit, RTCPeerConnectionIceEventMethods, MessageEventInit, MessageEventMethods, PromiseRejectionEventInit, PromiseRejectionEventMethods,
    CommandEventInit, CommandEventMethods, ToggleEventInit, ToggleEventMethods, TaskPriority, TaskPriorityChangeEventInit, TaskPriorityChangeEventMethods,
};
use untra_js::event_loop::{self, RejectionKind, TaskSource, post_task};
use untra_js::{
    AnyGc, Error, Fallible, Gc, GcCell, JsObject, JsValue, Member, MemberVec, Root, Scope, Serialized, Trace,
    TracedRef, Wrappable, WrapperSlot,
};

// ---------- слушатели ----------

/// Зарегистрированный слушатель (DOM «event listener», GC-объект).
#[derive(Trace)]
pub struct Listener {
    #[no_trace]
    type_: String,
    /// Колбэк `addEventListener`; у слушателя обработчика события — текущее
    /// значение обработчика (меняется сеттером).
    callback: TracedRef,
    /// Номер слушателя: снимок списка на время рассылки хранит номера, а не
    /// ссылки (`Gc` в контейнере запрещён); снятый слушатель по номеру не
    /// находится — DOM «removed».
    #[no_trace]
    id: u64,
    #[no_trace]
    capture: bool,
    #[no_trace]
    passive: bool,
    #[no_trace]
    once: bool,
    /// Слушатель обработчика события (HTML «event handler»): имя атрибута `on…`.
    #[no_trace]
    handler: Option<&'static str>,
    /// HTML «internal raw uncompiled handler» обработчика из атрибута разметки (Blink
    /// `JSEventHandlerForContentAttribute` до `GetCompiledHandler`); `callback` тогда пуст.
    #[no_trace]
    raw: GcCell<Option<Box<RawHandler>>>,
}

/// Текст атрибута-обработчика и место для компиляции (Blink: `script_body_`,
/// `source_url_` — URL контекста исполнения, `position_` — строка разборщика с 0).
pub(crate) struct RawHandler {
    pub(crate) body: String,
    pub(crate) url: String,
    pub(crate) line: u32,
}

/// Слушатели цели (DOM «event listener list»). Карта обработчиков событий
/// (HTML «event handler map») — слушатели с `handler`: у обработчика со
/// значением `null` слушателя нет, и других наблюдаемых данных у него нет.
pub(crate) type Listeners = MemberVec<Listener>;

/// Номера слушателей (только сравнение на равенство; странице не видны).
static IDS: AtomicU64 = AtomicU64::new(1);

fn next_id() -> u64 {
    IDS.fetch_add(1, Ordering::Relaxed)
}

/// Слушатель с номером `id` и его место в списке.
fn by_id<'s>(cx: &Scope<'s, '_>, list: &Listeners, id: u64) -> Option<(usize, Gc<'s, Listener>)> {
    (0..list.len(cx))
        .filter_map(|i| list.get(cx, i).map(|l| (i, l)))
        .find(|(_, l)| l.id == id)
}

/// Слушатель обработчика `name` и его место в списке.
fn handler_listener<'s>(
    cx: &Scope<'s, '_>,
    list: &Listeners,
    name: &str,
) -> Option<(usize, Gc<'s, Listener>)> {
    (0..list.len(cx))
        .filter_map(|i| list.get(cx, i).map(|l| (i, l)))
        .find(|(_, l)| l.handler == Some(name))
}

/// Цель события: узел, окно или `Screen`/`ScreenOrientation` (других `EventTarget`
/// в срезе нет).
#[derive(Clone, Copy)]
pub(crate) enum Target<'s> {
    Node(Gc<'s, Node>),
    Window(Gc<'s, Window>),
    /// `Screen` или `ScreenOrientation`: родителя в пути события нет.
    Screen(Gc<'s, Screen>),
    /// `performance` окна: родителя нет.
    Performance(Gc<'s, Performance>),
    /// `visualViewport` окна: родителя нет.
    Viewport(Gc<'s, VisualViewport>),
    /// `MediaQueryList`: родителя нет.
    Mql(Gc<'s, MediaQueryList>),
    /// `Animation`: родителя нет.
    Animation(Gc<'s, crate::animation::Animation>),
    /// `AbortSignal`: родителя нет.
    Signal(Gc<'s, AbortSignal>),
    /// `XMLHttpRequest`: родителя нет.
    Xhr(Gc<'s, Xhr>),
    /// `XMLHttpRequestUpload`: родителя нет.
    Upload(Gc<'s, XhrUpload>),
    /// `FileReader`: родителя нет.
    Reader(Gc<'s, FileReader>),
    /// `EventSource`: родителя нет.
    Source(Gc<'s, EventSource>),
    /// Дорожки текста и cues (`text_track.rs`): родителя нет.
    Track(crate::text_track::TrackTarget<'s>),
    /// `BaseAudioContext`: родителя нет.
    AudioCtx(Gc<'s, crate::webaudio::Ctx>),
    /// `AudioNode`: родителя нет.
    AudioNode(Gc<'s, crate::webaudio::Node>),
    /// `RTCPeerConnection`: родителя нет.
    Rtc(Gc<'s, crate::webrtc::PeerConnection>),
    /// `RTCDataChannel`: родителя нет.
    RtcChannel(Gc<'s, crate::webrtc::DataChannel>),
    /// `WebSocket`: родителя нет.
    Socket(Gc<'s, crate::websocket::WebSocket>),
    /// `MessagePort`: родителя нет.
    Port(Gc<'s, MessagePort>),
    /// `NetworkInformation`: родителя нет.
    NetInfo(Gc<'s, NetworkInformation>),
    /// `Worker` (сторона создателя): родителя нет.
    Worker(Gc<'s, Worker>),
    /// Глобальный объект воркера: родителя нет.
    Scope(Gc<'s, WorkerScope>),
    /// Самостоятельная цель (`new EventTarget()`, наследник без реализации): родителя нет.
    Plain(Gc<'s, EventTargetImpl>),
    /// `navigation` окна: родителя нет.
    Nav(Gc<'s, Navigation>),
    /// `NavigationHistoryEntry`: родителя нет.
    NavEntry(Gc<'s, NavigationHistoryEntry>),
    /// `document.fonts`: родителя нет.
    Fonts(Gc<'s, crate::FontFaceSet>),
    /// IndexedDB: запрос (родитель — транзакция), транзакция (родитель — база), база.
    IdbReq(Gc<'s, crate::idb::IdbRequest>),
    IdbTx(Gc<'s, crate::idb::IdbTransaction>),
    IdbDb(Gc<'s, crate::idb::IdbDatabase>),
    /// Media Source Extensions: источник, буфер, список буферов; родителя нет.
    MediaSource(Gc<'s, crate::MediaSource>),
    SourceBuffer(Gc<'s, crate::SourceBuffer>),
    SourceBuffers(Gc<'s, crate::SourceBufferList>),
    /// `BroadcastChannel`: родителя нет.
    Broadcast(Gc<'s, crate::broadcast_channel::BroadcastChannel>),
    /// `cookieStore`: родителя нет.
    Cookies(Gc<'s, crate::cookie_store::CookieStore>),
}

impl<'s> Target<'s> {
    /// Список слушателей цели; у узла — создаёт редкие данные (`NodeRare`).
    pub(crate) fn listeners(&self, cx: &mut Scope<'s, '_>) -> ListRef<'s> {
        match self {
            Target::Node(n) => ListRef::Node(n.ensure_rare(cx)),
            _ => self.listeners_opt(cx).expect("у не-узла список есть всегда"),
        }
    }

    /// Список слушателей, если он может быть непустым (у узла без редких данных — нет).
    pub(crate) fn listeners_opt(&self, cx: &mut Scope<'s, '_>) -> Option<ListRef<'s>> {
        Some(match self {
            Target::Node(n) => ListRef::Node(n.rare(cx)?),
            Target::Window(w) => ListRef::Window(*w),
            Target::Screen(s) => ListRef::Screen(*s),
            Target::Performance(p) => ListRef::Performance(*p),
            Target::Viewport(v) => ListRef::Viewport(*v),
            Target::Mql(m) => ListRef::Mql(*m),
            Target::Animation(a) => ListRef::Animation(*a),
            Target::Signal(a) => ListRef::Signal(*a),
            Target::Xhr(x) => ListRef::Xhr(*x),
            Target::Upload(u) => ListRef::Upload(*u),
            Target::Reader(r) => ListRef::Reader(*r),
            Target::Source(r) => ListRef::Source(*r),
            Target::Track(t) => ListRef::Track(*t),
            Target::AudioCtx(a) => ListRef::AudioCtx(*a),
            Target::AudioNode(a) => ListRef::AudioNode(*a),
            Target::Rtc(a) => ListRef::Rtc(*a),
            Target::RtcChannel(a) => ListRef::RtcChannel(*a),
            Target::Socket(a) => ListRef::Socket(*a),
            Target::Port(p) => ListRef::Port(*p),
            Target::NetInfo(n) => ListRef::NetInfo(*n),
            Target::Worker(w) => ListRef::Worker(*w),
            Target::Scope(s) => ListRef::Scope(*s),
            Target::Plain(p) => ListRef::Plain(*p),
            Target::Nav(n) => ListRef::Nav(*n),
            Target::NavEntry(e) => ListRef::NavEntry(*e),
            Target::Fonts(f) => ListRef::Fonts(*f),
            Target::IdbReq(x) => ListRef::IdbReq(*x),
            Target::IdbTx(x) => ListRef::IdbTx(*x),
            Target::IdbDb(x) => ListRef::IdbDb(*x),
            Target::MediaSource(x) => ListRef::MediaSource(*x),
            Target::SourceBuffer(x) => ListRef::SourceBuffer(*x),
            Target::SourceBuffers(x) => ListRef::SourceBuffers(*x),
            Target::Broadcast(x) => ListRef::Broadcast(*x),
            Target::Cookies(x) => ListRef::Cookies(*x),
        })
    }

    /// Цель по значению `EventTarget` (`AnyGc`): узел, окно и прочие цели среза.
    pub(crate) fn from_any(a: AnyGc<'s>) -> Option<Target<'s>> {
        if let Some(n) = a.downcast::<Node>() {
            return Some(Target::Node(n));
        }
        if let Some(w) = a.downcast::<Window>() {
            return Some(Target::Window(w));
        }
        if let Some(s) = a.downcast::<Screen>() {
            return Some(Target::Screen(s));
        }
        if let Some(p) = a.downcast::<Performance>() {
            return Some(Target::Performance(p));
        }
        if let Some(v) = a.downcast::<VisualViewport>() {
            return Some(Target::Viewport(v));
        }
        if let Some(m) = a.downcast::<MediaQueryList>() {
            return Some(Target::Mql(m));
        }
        if let Some(m) = a.downcast::<crate::animation::Animation>() {
            return Some(Target::Animation(m));
        }
        if let Some(s) = a.downcast::<AbortSignal>() {
            return Some(Target::Signal(s));
        }
        if let Some(x) = a.downcast::<Xhr>() {
            return Some(Target::Xhr(x));
        }
        if let Some(u) = a.downcast::<XhrUpload>() {
            return Some(Target::Upload(u));
        }
        if let Some(r) = a.downcast::<FileReader>() {
            return Some(Target::Reader(r));
        }
        if let Some(r) = a.downcast::<EventSource>() {
            return Some(Target::Source(r));
        }
        if let Some(t) = crate::text_track::TrackTarget::from_any(a) {
            return Some(Target::Track(t));
        }
        if let Some(c) = a.downcast::<crate::webaudio::Ctx>() {
            return Some(Target::AudioCtx(c));
        }
        if let Some(n) = a.downcast::<crate::webaudio::Node>() {
            return Some(Target::AudioNode(n));
        }
        if let Some(n) = a.downcast::<crate::webrtc::PeerConnection>() {
            return Some(Target::Rtc(n));
        }
        if let Some(n) = a.downcast::<crate::webrtc::DataChannel>() {
            return Some(Target::RtcChannel(n));
        }
        if let Some(n) = a.downcast::<crate::websocket::WebSocket>() {
            return Some(Target::Socket(n));
        }
        if let Some(p) = a.downcast::<MessagePort>() {
            return Some(Target::Port(p));
        }
        if let Some(n) = a.downcast::<NetworkInformation>() {
            return Some(Target::NetInfo(n));
        }
        if let Some(w) = a.downcast::<Worker>() {
            return Some(Target::Worker(w));
        }
        if let Some(s) = a.downcast::<WorkerScope>() {
            return Some(Target::Scope(s));
        }
        if let Some(n) = a.downcast::<Navigation>() {
            return Some(Target::Nav(n));
        }
        if let Some(e) = a.downcast::<NavigationHistoryEntry>() {
            return Some(Target::NavEntry(e));
        }
        if let Some(f) = a.downcast::<crate::FontFaceSet>() {
            return Some(Target::Fonts(f));
        }
        if let Some(x) = a.downcast::<crate::idb::IdbRequest>() {
            return Some(Target::IdbReq(x));
        }
        if let Some(x) = a.downcast::<crate::idb::IdbTransaction>() {
            return Some(Target::IdbTx(x));
        }
        if let Some(x) = a.downcast::<crate::idb::IdbDatabase>() {
            return Some(Target::IdbDb(x));
        }
        if let Some(x) = a.downcast::<crate::MediaSource>() {
            return Some(Target::MediaSource(x));
        }
        if let Some(x) = a.downcast::<crate::SourceBuffer>() {
            return Some(Target::SourceBuffer(x));
        }
        if let Some(x) = a.downcast::<crate::SourceBufferList>() {
            return Some(Target::SourceBuffers(x));
        }
        if let Some(x) = a.downcast::<crate::broadcast_channel::BroadcastChannel>() {
            return Some(Target::Broadcast(x));
        }
        if let Some(x) = a.downcast::<crate::cookie_store::CookieStore>() {
            return Some(Target::Cookies(x));
        }
        a.downcast::<EventTargetImpl>().map(Target::Plain)
    }

    fn to_js_in(self, cx: &mut Scope<'s, '_>, r: JsObject<'s>) -> JsObject<'s> {
        match self {
            Target::Node(n) => untra_js::to_js_in(cx, n, r),
            Target::Window(w) => untra_js::to_js_in(cx, w, r),
            Target::Screen(s) => untra_js::to_js_in(cx, s, r),
            Target::Performance(p) => untra_js::to_js_in(cx, p, r),
            Target::Viewport(v) => untra_js::to_js_in(cx, v, r),
            Target::Mql(m) => untra_js::to_js_in(cx, m, r),
            Target::Animation(a) => untra_js::to_js_in(cx, a, r),
            Target::Signal(a) => untra_js::to_js_in(cx, a, r),
            Target::Xhr(x) => untra_js::to_js_in(cx, x, r),
            Target::Upload(u) => untra_js::to_js_in(cx, u, r),
            Target::Reader(x) => untra_js::to_js_in(cx, x, r),
            Target::Source(x) => untra_js::to_js_in(cx, x, r),
            Target::Track(t) => t.to_js_in(cx, r),
            Target::AudioCtx(x) => untra_js::to_js_in(cx, x, r),
            Target::AudioNode(x) => untra_js::to_js_in(cx, x, r),
            Target::Rtc(x) => untra_js::to_js_in(cx, x, r),
            Target::RtcChannel(x) => untra_js::to_js_in(cx, x, r),
            Target::Socket(x) => untra_js::to_js_in(cx, x, r),
            Target::Port(p) => untra_js::to_js_in(cx, p, r),
            Target::NetInfo(n) => untra_js::to_js_in(cx, n, r),
            Target::Worker(w) => untra_js::to_js_in(cx, w, r),
            Target::Scope(s) => untra_js::to_js_in(cx, s, r),
            Target::Plain(p) => untra_js::to_js_in(cx, p, r),
            Target::Nav(n) => untra_js::to_js_in(cx, n, r),
            Target::NavEntry(e) => untra_js::to_js_in(cx, e, r),
            Target::Fonts(f) => untra_js::to_js_in(cx, f, r),
            Target::IdbReq(x) => untra_js::to_js_in(cx, x, r),
            Target::IdbTx(x) => untra_js::to_js_in(cx, x, r),
            Target::IdbDb(x) => untra_js::to_js_in(cx, x, r),
            Target::MediaSource(x) => untra_js::to_js_in(cx, x, r),
            Target::SourceBuffer(x) => untra_js::to_js_in(cx, x, r),
            Target::SourceBuffers(x) => untra_js::to_js_in(cx, x, r),
            Target::Broadcast(x) => untra_js::to_js_in(cx, x, r),
            Target::Cookies(x) => untra_js::to_js_in(cx, x, r),
        }
    }

    /// Та же цель (тождество объекта).
    pub(crate) fn same(self, other: Target<'s>) -> bool {
        match (self, other) {
            (Target::Node(a), Target::Node(b)) => Gc::ptr_eq(a, b),
            (Target::Window(a), Target::Window(b)) => Gc::ptr_eq(a, b),
            (Target::Screen(a), Target::Screen(b)) => Gc::ptr_eq(a, b),
            (Target::Performance(a), Target::Performance(b)) => Gc::ptr_eq(a, b),
            (Target::Viewport(a), Target::Viewport(b)) => Gc::ptr_eq(a, b),
            (Target::Mql(a), Target::Mql(b)) => Gc::ptr_eq(a, b),
            (Target::Animation(a), Target::Animation(b)) => Gc::ptr_eq(a, b),
            (Target::Signal(a), Target::Signal(b)) => Gc::ptr_eq(a, b),
            (Target::Xhr(a), Target::Xhr(b)) => Gc::ptr_eq(a, b),
            (Target::Upload(a), Target::Upload(b)) => Gc::ptr_eq(a, b),
            (Target::Reader(a), Target::Reader(b)) => Gc::ptr_eq(a, b),
            (Target::Source(a), Target::Source(b)) => Gc::ptr_eq(a, b),
            (Target::Track(a), Target::Track(b)) => a.same(b),
            (Target::AudioCtx(a), Target::AudioCtx(b)) => Gc::ptr_eq(a, b),
            (Target::AudioNode(a), Target::AudioNode(b)) => Gc::ptr_eq(a, b),
            (Target::Rtc(a), Target::Rtc(b)) => Gc::ptr_eq(a, b),
            (Target::RtcChannel(a), Target::RtcChannel(b)) => Gc::ptr_eq(a, b),
            (Target::Socket(a), Target::Socket(b)) => Gc::ptr_eq(a, b),
            (Target::Port(a), Target::Port(b)) => Gc::ptr_eq(a, b),
            (Target::NetInfo(a), Target::NetInfo(b)) => Gc::ptr_eq(a, b),
            (Target::Worker(a), Target::Worker(b)) => Gc::ptr_eq(a, b),
            (Target::Scope(a), Target::Scope(b)) => Gc::ptr_eq(a, b),
            (Target::Plain(a), Target::Plain(b)) => Gc::ptr_eq(a, b),
            (Target::Nav(a), Target::Nav(b)) => Gc::ptr_eq(a, b),
            (Target::NavEntry(a), Target::NavEntry(b)) => Gc::ptr_eq(a, b),
            (Target::Fonts(a), Target::Fonts(b)) => Gc::ptr_eq(a, b),
            (Target::IdbReq(a), Target::IdbReq(b)) => Gc::ptr_eq(a, b),
            (Target::IdbTx(a), Target::IdbTx(b)) => Gc::ptr_eq(a, b),
            (Target::IdbDb(a), Target::IdbDb(b)) => Gc::ptr_eq(a, b),
            (Target::MediaSource(a), Target::MediaSource(b)) => Gc::ptr_eq(a, b),
            (Target::SourceBuffer(a), Target::SourceBuffer(b)) => Gc::ptr_eq(a, b),
            (Target::SourceBuffers(a), Target::SourceBuffers(b)) => Gc::ptr_eq(a, b),
            (Target::Broadcast(a), Target::Broadcast(b)) => Gc::ptr_eq(a, b),
            (Target::Cookies(a), Target::Cookies(b)) => Gc::ptr_eq(a, b),
            _ => false,
        }
    }

    fn any(self) -> AnyGc<'s> {
        match self {
            Target::Node(n) => n.into(),
            Target::Window(w) => w.into(),
            Target::Screen(s) => s.into(),
            Target::Performance(p) => p.into(),
            Target::Viewport(v) => v.into(),
            Target::Mql(m) => m.into(),
            Target::Animation(a) => a.into(),
            Target::Signal(a) => a.into(),
            Target::Xhr(x) => x.into(),
            Target::Upload(u) => u.into(),
            Target::Reader(r) => r.into(),
            Target::Source(r) => r.into(),
            Target::Track(t) => t.any(),
            Target::AudioCtx(a) => a.into(),
            Target::AudioNode(a) => a.into(),
            Target::Rtc(a) => a.into(),
            Target::RtcChannel(a) => a.into(),
            Target::Socket(a) => a.into(),
            Target::Port(p) => p.into(),
            Target::NetInfo(n) => n.into(),
            Target::Worker(w) => w.into(),
            Target::Scope(s) => s.into(),
            Target::Plain(p) => p.into(),
            Target::Nav(n) => n.into(),
            Target::NavEntry(e) => e.into(),
            Target::Fonts(f) => f.into(),
            Target::IdbReq(x) => x.into(),
            Target::IdbTx(x) => x.into(),
            Target::IdbDb(x) => x.into(),
            Target::MediaSource(x) => x.into(),
            Target::SourceBuffer(x) => x.into(),
            Target::SourceBuffers(x) => x.into(),
            Target::Broadcast(x) => x.into(),
            Target::Cookies(x) => x.into(),
        }
    }

    /// DOM «get the parent»: узел — назначенный слот, хозяин корня (кроме корня `stop`) или
    /// родитель; документ — окно, чей это документ (кроме `load`, HTML); окно — нет.
    fn parent(self, cx: &mut Scope<'s, '_>, event: &Event, stop: Option<Gc<'s, Node>>) -> Option<Target<'s>> {
        match self {
            Target::Window(_)
            | Target::Screen(_)
            | Target::Performance(_)
            | Target::Viewport(_)
            | Target::Mql(_)
            | Target::Animation(_)
            | Target::Signal(_)
            | Target::Xhr(_)
            | Target::Upload(_)
            | Target::Reader(_)
            | Target::Source(_)
            | Target::Track(_)
            | Target::AudioCtx(_)
            | Target::AudioNode(_)
            | Target::Rtc(_)
            | Target::RtcChannel(_)
            | Target::Socket(_)
            | Target::Port(_)
            | Target::NetInfo(_)
            | Target::Worker(_)
            | Target::Scope(_)
            | Target::Plain(_)
            | Target::Nav(_)
            | Target::NavEntry(_)
            | Target::Fonts(_) => None,
            Target::IdbReq(r) => r.parent(cx).map(Target::IdbTx),
            Target::IdbTx(t) => Some(Target::IdbDb(t.parent(cx))),
            Target::IdbDb(_) | Target::MediaSource(_) | Target::SourceBuffer(_) | Target::SourceBuffers(_) => None,
            Target::Broadcast(_) | Target::Cookies(_) => None,
            Target::Node(n) => {
                if let Some(p) = crate::event_path::parent(cx, n, stop) {
                    return Some(Target::Node(p));
                }
                if !n.is_document() || event.type_.with(cx, |t| t == "load") {
                    return None;
                }
                crate::node::window_of(cx, n).map(Target::Window)
            }
        }
    }

    /// Окно контекста исполнения цели (Blink `GetExecutionContext`): у узла — окно его
    /// документа (у документа без окна — окно-создатель, иначе текущее), у прочих — текущее.
    fn window(self, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Window>> {
        match self {
            Target::Window(w) => Some(w),
            Target::Node(n) => {
                let doc = Node::owner_document(n, cx).unwrap_or(n);
                crate::node::execution_window(cx, doc).or_else(|| crate::node::current_window(cx))
            }
            _ => crate::node::current_window(cx),
        }
    }

    /// DOM «default passive value»: `touchstart`, `touchmove`, `wheel`,
    /// `mousewheel` у окна, документа, корневого элемента и `body`.
    fn default_passive(self, cx: &mut Scope<'s, '_>, type_: &str) -> bool {
        if !matches!(type_, "touchstart" | "touchmove" | "wheel" | "mousewheel") {
            return false;
        }
        match self {
            Target::Window(_) => true,
            Target::Node(n) => n.is_document() || crate::node::is_root_or_body(cx, n),
            Target::Screen(_)
            | Target::Performance(_)
            | Target::Viewport(_)
            | Target::Mql(_)
            | Target::Animation(_)
            | Target::Signal(_)
            | Target::Xhr(_)
            | Target::Upload(_)
            | Target::Reader(_)
            | Target::Source(_)
            | Target::Track(_)
            | Target::AudioCtx(_)
            | Target::AudioNode(_)
            | Target::Rtc(_)
            | Target::RtcChannel(_)
            | Target::Socket(_)
            | Target::Port(_)
            | Target::NetInfo(_)
            | Target::Worker(_)
            | Target::Scope(_)
            | Target::Plain(_)
            | Target::Nav(_)
            | Target::NavEntry(_)
            | Target::Fonts(_)
            | Target::IdbReq(_)
            | Target::IdbTx(_)
            | Target::IdbDb(_)
            | Target::MediaSource(_)
            | Target::SourceBuffer(_)
            | Target::SourceBuffers(_)
            | Target::Broadcast(_)
            | Target::Cookies(_) => false,
        }
    }
}

/// Держатель списка слушателей (разыменовывается в [`Listeners`]).
pub(crate) enum ListRef<'s> {
    Node(Gc<'s, crate::node::NodeRare>),
    Window(Gc<'s, Window>),
    Screen(Gc<'s, Screen>),
    Performance(Gc<'s, Performance>),
    Viewport(Gc<'s, VisualViewport>),
    Mql(Gc<'s, MediaQueryList>),
    Animation(Gc<'s, crate::animation::Animation>),
    Signal(Gc<'s, AbortSignal>),
    Xhr(Gc<'s, Xhr>),
    Upload(Gc<'s, XhrUpload>),
    Reader(Gc<'s, FileReader>),
    Source(Gc<'s, EventSource>),
    Track(crate::text_track::TrackTarget<'s>),
    AudioCtx(Gc<'s, crate::webaudio::Ctx>),
    AudioNode(Gc<'s, crate::webaudio::Node>),
    Rtc(Gc<'s, crate::webrtc::PeerConnection>),
    RtcChannel(Gc<'s, crate::webrtc::DataChannel>),
    Socket(Gc<'s, crate::websocket::WebSocket>),
    Port(Gc<'s, MessagePort>),
    NetInfo(Gc<'s, NetworkInformation>),
    Worker(Gc<'s, Worker>),
    Scope(Gc<'s, WorkerScope>),
    Plain(Gc<'s, EventTargetImpl>),
    Nav(Gc<'s, Navigation>),
    NavEntry(Gc<'s, NavigationHistoryEntry>),
    /// `document.fonts`: родителя нет.
    Fonts(Gc<'s, crate::FontFaceSet>),
    IdbReq(Gc<'s, crate::idb::IdbRequest>),
    IdbTx(Gc<'s, crate::idb::IdbTransaction>),
    IdbDb(Gc<'s, crate::idb::IdbDatabase>),
    MediaSource(Gc<'s, crate::MediaSource>),
    SourceBuffer(Gc<'s, crate::SourceBuffer>),
    SourceBuffers(Gc<'s, crate::SourceBufferList>),
    /// `BroadcastChannel`: родителя нет.
    Broadcast(Gc<'s, crate::broadcast_channel::BroadcastChannel>),
    /// `cookieStore`: родителя нет.
    Cookies(Gc<'s, crate::cookie_store::CookieStore>),
}

impl std::ops::Deref for ListRef<'_> {
    type Target = Listeners;
    fn deref(&self) -> &Listeners {
        match self {
            ListRef::Node(n) => &n.listeners,
            ListRef::Window(w) => &w.listeners,
            ListRef::Screen(s) => &s.listeners,
            ListRef::Performance(p) => &p.listeners,
            ListRef::Viewport(v) => &v.listeners,
            ListRef::Mql(m) => &m.listeners,
            ListRef::Animation(a) => &a.listeners,
            ListRef::Signal(a) => &a.listeners,
            ListRef::Xhr(x) => &x.listeners,
            ListRef::Upload(u) => &u.listeners,
            ListRef::Reader(r) => &r.listeners,
            ListRef::Source(r) => &r.listeners,
            ListRef::Track(t) => t.listeners(),
            ListRef::AudioCtx(a) => &a.listeners,
            ListRef::AudioNode(a) => &a.listeners,
            ListRef::Rtc(a) => &a.listeners,
            ListRef::RtcChannel(a) => &a.listeners,
            ListRef::Socket(a) => &a.listeners,
            ListRef::Port(p) => &p.listeners,
            ListRef::NetInfo(n) => &n.listeners,
            ListRef::Worker(w) => &w.listeners,
            ListRef::Scope(s) => &s.listeners,
            ListRef::Plain(p) => &p.listeners,
            ListRef::Nav(n) => &n.listeners,
            ListRef::NavEntry(e) => &e.listeners,
            ListRef::Fonts(f) => &f.listeners,
            ListRef::IdbReq(x) => &x.listeners,
            ListRef::IdbTx(x) => &x.listeners,
            ListRef::IdbDb(x) => &x.listeners,
            ListRef::MediaSource(x) => &x.listeners,
            ListRef::SourceBuffer(x) => &x.listeners,
            ListRef::SourceBuffers(x) => &x.listeners,
            ListRef::Broadcast(x) => &x.listeners,
            ListRef::Cookies(x) => &x.listeners,
        }
    }
}

/// Цель пути без узла после первой (`Event::path_more`).
#[derive(Trace)]
struct PathTarget {
    target: TargetRef,
}

/// Цель, которую хранит не событие (`Touch.target`, `touch.rs`).
#[derive(Trace)]
pub(crate) struct HeldTarget {
    target: TargetRef,
}

impl HeldTarget {
    pub(crate) fn empty() -> Self {
        HeldTarget { target: TargetRef::empty() }
    }

    pub(crate) fn set<'s>(&self, cx: &mut Scope<'s, '_>, t: Option<Target<'s>>) {
        self.target.set(cx, t);
    }

    pub(crate) fn get<'s>(&self, cx: &Scope<'s, '_>) -> Option<Target<'s>> {
        self.target.get(cx)
    }

    pub(crate) fn any<'s>(&self, cx: &Scope<'s, '_>) -> Option<AnyGc<'s>> {
        self.target.get(cx).map(Target::any)
    }
}

/// Ссылка на цель в поле события: занято не больше одного поля. Узел и окно — на месте; прочие
/// цели — в отдельном объекте: их поля у каждого события стоили бы дороже самой рассылки.
#[derive(Trace)]
struct TargetRef {
    node: Member<Node>,
    window: Member<Window>,
    other: Member<OtherRef>,
}

impl TargetRef {
    fn empty() -> Self {
        TargetRef { node: Member::empty(), window: Member::empty(), other: Member::empty() }
    }

    fn get<'s>(&self, cx: &Scope<'s, '_>) -> Option<Target<'s>> {
        if let Some(n) = self.node.get(cx) {
            return Some(Target::Node(n));
        }
        if let Some(w) = self.window.get(cx) {
            return Some(Target::Window(w));
        }
        self.other.get(cx)?.get(cx)
    }

    fn set(&self, cx: &mut Scope<'_, '_>, t: Option<Target<'_>>) {
        let (node, window, other) = match t {
            Some(Target::Node(n)) => (Some(n), None, None),
            Some(Target::Window(w)) => (None, Some(w), None),
            t => (None, None, t),
        };
        self.node.set(cx, node);
        self.window.set(cx, window);
        if other.is_none() {
            self.other.set(cx, None);
            return;
        }
        let place = match self.other.get(cx) {
            Some(o) => o,
            None => {
                let o = Gc::new(cx, OtherRef::empty());
                self.other.set(cx, Some(o));
                o
            }
        };
        place.set(cx, other);
    }
}

/// Цель [`TargetRef`], кроме узла и окна: занято не больше одного поля.
#[derive(Trace)]
struct OtherRef {
    screen: Member<Screen>,
    performance: Member<Performance>,
    viewport: Member<VisualViewport>,
    mql: Member<MediaQueryList>,
    animation: Member<crate::animation::Animation>,
    signal: Member<AbortSignal>,
    xhr: Member<Xhr>,
    upload: Member<XhrUpload>,
    reader: Member<FileReader>,
    source: Member<EventSource>,
    track: crate::text_track::TrackRef,
    audio_ctx: Member<crate::webaudio::Ctx>,
    audio_node: Member<crate::webaudio::Node>,
    rtc: Member<crate::webrtc::PeerConnection>,
    rtc_channel: Member<crate::webrtc::DataChannel>,
    socket: Member<crate::websocket::WebSocket>,
    port: Member<MessagePort>,
    net_info: Member<NetworkInformation>,
    worker: Member<Worker>,
    scope: Member<WorkerScope>,
    plain: Member<EventTargetImpl>,
    nav: Member<Navigation>,
    nav_entry: Member<NavigationHistoryEntry>,
    fonts: Member<crate::FontFaceSet>,
    idb_req: Member<crate::idb::IdbRequest>,
    idb_tx: Member<crate::idb::IdbTransaction>,
    idb_db: Member<crate::idb::IdbDatabase>,
    media_source: Member<crate::MediaSource>,
    source_buffer: Member<crate::SourceBuffer>,
    source_buffers: Member<crate::SourceBufferList>,
    broadcast: Member<crate::broadcast_channel::BroadcastChannel>,
    cookies: Member<crate::cookie_store::CookieStore>,
}

impl OtherRef {
    fn empty() -> Self {
        OtherRef {
            screen: Member::empty(),
            performance: Member::empty(),
            viewport: Member::empty(),
            mql: Member::empty(),
            animation: Member::empty(),
            signal: Member::empty(),
            xhr: Member::empty(),
            upload: Member::empty(),
            reader: Member::empty(),
            source: Member::empty(),
            track: crate::text_track::TrackRef::empty(),
            audio_ctx: Member::empty(),
            audio_node: Member::empty(),
            rtc: Member::empty(),
            rtc_channel: Member::empty(),
            socket: Member::empty(),
            port: Member::empty(),
            net_info: Member::empty(),
            worker: Member::empty(),
            scope: Member::empty(),
            plain: Member::empty(),
            nav: Member::empty(),
            nav_entry: Member::empty(),
            fonts: Member::empty(),
            idb_req: Member::empty(),
            idb_tx: Member::empty(),
            idb_db: Member::empty(),
            media_source: Member::empty(),
            source_buffer: Member::empty(),
            source_buffers: Member::empty(),
            broadcast: Member::empty(),
            cookies: Member::empty(),
        }
    }

    fn get<'s>(&self, cx: &Scope<'s, '_>) -> Option<Target<'s>> {
        if let Some(s) = self.screen.get(cx) {
            return Some(Target::Screen(s));
        }
        if let Some(p) = self.performance.get(cx) {
            return Some(Target::Performance(p));
        }
        if let Some(v) = self.viewport.get(cx) {
            return Some(Target::Viewport(v));
        }
        if let Some(m) = self.mql.get(cx) {
            return Some(Target::Mql(m));
        }
        if let Some(a) = self.animation.get(cx) {
            return Some(Target::Animation(a));
        }
        if let Some(a) = self.signal.get(cx) {
            return Some(Target::Signal(a));
        }
        if let Some(x) = self.xhr.get(cx) {
            return Some(Target::Xhr(x));
        }
        if let Some(u) = self.upload.get(cx) {
            return Some(Target::Upload(u));
        }
        if let Some(r) = self.reader.get(cx) {
            return Some(Target::Reader(r));
        }
        if let Some(r) = self.source.get(cx) {
            return Some(Target::Source(r));
        }
        if let Some(t) = self.track.get(cx) {
            return Some(Target::Track(t));
        }
        if let Some(a) = self.audio_ctx.get(cx) {
            return Some(Target::AudioCtx(a));
        }
        if let Some(a) = self.audio_node.get(cx) {
            return Some(Target::AudioNode(a));
        }
        if let Some(a) = self.rtc.get(cx) {
            return Some(Target::Rtc(a));
        }
        if let Some(a) = self.rtc_channel.get(cx) {
            return Some(Target::RtcChannel(a));
        }
        if let Some(a) = self.socket.get(cx) {
            return Some(Target::Socket(a));
        }
        if let Some(p) = self.port.get(cx) {
            return Some(Target::Port(p));
        }
        if let Some(n) = self.net_info.get(cx) {
            return Some(Target::NetInfo(n));
        }
        if let Some(w) = self.worker.get(cx) {
            return Some(Target::Worker(w));
        }
        if let Some(s) = self.scope.get(cx) {
            return Some(Target::Scope(s));
        }
        if let Some(n) = self.nav.get(cx) {
            return Some(Target::Nav(n));
        }
        if let Some(e) = self.nav_entry.get(cx) {
            return Some(Target::NavEntry(e));
        }
        if let Some(f) = self.fonts.get(cx) {
            return Some(Target::Fonts(f));
        }
        if let Some(x) = self.idb_req.get(cx) {
            return Some(Target::IdbReq(x));
        }
        if let Some(x) = self.idb_tx.get(cx) {
            return Some(Target::IdbTx(x));
        }
        if let Some(x) = self.idb_db.get(cx) {
            return Some(Target::IdbDb(x));
        }
        if let Some(x) = self.media_source.get(cx) {
            return Some(Target::MediaSource(x));
        }
        if let Some(x) = self.source_buffer.get(cx) {
            return Some(Target::SourceBuffer(x));
        }
        if let Some(x) = self.source_buffers.get(cx) {
            return Some(Target::SourceBuffers(x));
        }
        if let Some(x) = self.broadcast.get(cx) {
            return Some(Target::Broadcast(x));
        }
        if let Some(x) = self.cookies.get(cx) {
            return Some(Target::Cookies(x));
        }
        self.plain.get(cx).map(Target::Plain)
    }

    fn set(&self, cx: &mut Scope<'_, '_>, t: Option<Target<'_>>) {
        self.screen.set(cx, None);
        self.performance.set(cx, None);
        self.viewport.set(cx, None);
        self.mql.set(cx, None);
        self.animation.set(cx, None);
        self.signal.set(cx, None);
        self.xhr.set(cx, None);
        self.upload.set(cx, None);
        self.reader.set(cx, None);
        self.source.set(cx, None);
        self.track.set(cx, None);
        self.audio_ctx.set(cx, None);
        self.audio_node.set(cx, None);
        self.rtc.set(cx, None);
        self.rtc_channel.set(cx, None);
        self.socket.set(cx, None);
        self.port.set(cx, None);
        self.net_info.set(cx, None);
        self.worker.set(cx, None);
        self.scope.set(cx, None);
        self.plain.set(cx, None);
        self.nav.set(cx, None);
        self.nav_entry.set(cx, None);
        self.fonts.set(cx, None);
        self.idb_req.set(cx, None);
        self.idb_tx.set(cx, None);
        self.idb_db.set(cx, None);
        self.media_source.set(cx, None);
        self.source_buffer.set(cx, None);
        self.source_buffers.set(cx, None);
        self.broadcast.set(cx, None);
        self.cookies.set(cx, None);
        match t {
            Some(Target::Screen(s)) => self.screen.set(cx, Some(s)),
            Some(Target::Performance(p)) => self.performance.set(cx, Some(p)),
            Some(Target::Viewport(v)) => self.viewport.set(cx, Some(v)),
            Some(Target::Mql(m)) => self.mql.set(cx, Some(m)),
            Some(Target::Animation(a)) => self.animation.set(cx, Some(a)),
            Some(Target::Signal(a)) => self.signal.set(cx, Some(a)),
            Some(Target::Xhr(x)) => self.xhr.set(cx, Some(x)),
            Some(Target::Upload(u)) => self.upload.set(cx, Some(u)),
            Some(Target::Reader(r)) => self.reader.set(cx, Some(r)),
            Some(Target::Source(r)) => self.source.set(cx, Some(r)),
            Some(Target::Track(t)) => self.track.set(cx, Some(t)),
            Some(Target::AudioCtx(a)) => self.audio_ctx.set(cx, Some(a)),
            Some(Target::AudioNode(a)) => self.audio_node.set(cx, Some(a)),
            Some(Target::Rtc(a)) => self.rtc.set(cx, Some(a)),
            Some(Target::RtcChannel(a)) => self.rtc_channel.set(cx, Some(a)),
            Some(Target::Socket(a)) => self.socket.set(cx, Some(a)),
            Some(Target::Port(p)) => self.port.set(cx, Some(p)),
            Some(Target::NetInfo(n)) => self.net_info.set(cx, Some(n)),
            Some(Target::Worker(w)) => self.worker.set(cx, Some(w)),
            Some(Target::Scope(s)) => self.scope.set(cx, Some(s)),
            Some(Target::Plain(p)) => self.plain.set(cx, Some(p)),
            Some(Target::Nav(n)) => self.nav.set(cx, Some(n)),
            Some(Target::NavEntry(e)) => self.nav_entry.set(cx, Some(e)),
            Some(Target::Fonts(f)) => self.fonts.set(cx, Some(f)),
            Some(Target::IdbReq(x)) => self.idb_req.set(cx, Some(x)),
            Some(Target::IdbTx(x)) => self.idb_tx.set(cx, Some(x)),
            Some(Target::IdbDb(x)) => self.idb_db.set(cx, Some(x)),
            Some(Target::MediaSource(x)) => self.media_source.set(cx, Some(x)),
            Some(Target::SourceBuffer(x)) => self.source_buffer.set(cx, Some(x)),
            Some(Target::SourceBuffers(x)) => self.source_buffers.set(cx, Some(x)),
            Some(Target::Broadcast(x)) => self.broadcast.set(cx, Some(x)),
            Some(Target::Cookies(x)) => self.cookies.set(cx, Some(x)),
            Some(Target::Node(_) | Target::Window(_)) | None => {}
        }
    }
}

/// DOM «add an event listener» (`addEventListener`).
pub(crate) fn add_event_listener<'s>(
    cx: &mut Scope<'s, '_>,
    target: Target<'s>,
    type_: String,
    callback: Option<JsObject<'s>>,
    options: Option<AddEventListenerOptionsOrBoolean<'s>>,
) {
    // DOM «flatten more»: `boolean` — `capture`; словарь — его поля.
    let (capture, passive, once, signal) = match options {
        None => (false, None, false, None),
        Some(AddEventListenerOptionsOrBoolean::Boolean(b)) => (b, None, false, None),
        Some(AddEventListenerOptionsOrBoolean::AddEventListenerOptions(o)) => {
            let signal = o.signal.and_then(|a| a.downcast::<AbortSignal>());
            (o.base.capture, o.passive, o.once, signal)
        }
    };
    // DOM «add an event listener» шаг 2: прерванный сигнал — слушателя нет.
    if signal.is_some_and(|a| crate::abort::aborted(cx, a)) {
        return;
    }
    let Some(cb) = callback else { return };
    // Blink `AddEventListenerInternal`: без контекста исполнения слушателя нет; `unload` —
    // только при включённой возможности `unload` политики документа (ADR 036 п. 3).
    if type_ == "unload" && !target.window(cx).is_some_and(|w| crate::permissions_policy::unload_enabled(cx, &w)) {
        return;
    }
    let passive = passive.unwrap_or_else(|| target.default_passive(cx, &type_));
    let list = target.listeners(cx);
    let mut existing = None;
    for i in 0..list.len(cx) {
        let Some(l) = list.get(cx, i) else { continue };
        if l.handler.is_none()
            && l.type_ == type_
            && l.capture == capture
            && l.callback.get(cx) == Some(JsValue::from(cb))
        {
            existing = Some(i);
            break;
        }
    }
    // Повтор (тип, колбэк, `capture`) — ничего, и его `signal` не действует на
    // имеющегося (Chrome 157; DOM шаг 6 сняли бы его).
    if existing.is_some() {
        return;
    }
    let id = push_listener(cx, target, type_, cb, capture, passive, once);
    // Шаг 6: алгоритм прерывания сигнала снимает слушателя (DOM «remove an event
    // listener»).
    if let Some(a) = signal {
        let r = Gc::new(cx, Removal { target: TargetRef::empty(), id });
        r.target.set(cx, Some(target));
        let algo = crate::abort::AbortAlgorithm::remove_listener(cx, r);
        crate::abort::add_algorithm(cx, a, algo);
    }
}

/// Новый слушатель в конец списка цели; его номер.
fn push_listener<'s>(
    cx: &mut Scope<'s, '_>,
    target: Target<'s>,
    type_: String,
    cb: JsObject<'s>,
    capture: bool,
    passive: bool,
    once: bool,
) -> u64 {
    if capture && type_ == "load" {
        // Blink `Node::AddedEventListener`, `LocalDOMWindow::AddedEventListener`.
        let doc = match target {
            Target::Node(n) if n.is_document() => Some(n),
            Target::Node(n) => crate::node::Node::owner_document(n, cx),
            Target::Window(w) => Some(w.document(cx)),
            _ => None,
        };
        if let Some(doc) = doc {
            crate::small_members::note_captured_load(cx, doc);
        }
    }
    let list = target.listeners(cx);
    let id = next_id();
    let entry = Gc::new(
        cx,
        Listener {
            type_,
            callback: TracedRef::empty(),
            id,
            capture,
            passive,
            once,
            handler: None,
            raw: GcCell::new(None),
        },
    );
    entry.callback.set(cx, Some(cb.into()));
    list.push(cx, entry);
    listeners_changed(cx, target);
    id
}

/// Снятие слушателя номер `id` с цели (алгоритм прерывания `signal` слушателя).
#[derive(Trace)]
pub(crate) struct Removal {
    target: TargetRef,
    #[no_trace]
    id: u64,
}

impl Removal {
    /// DOM «remove an event listener»: снятый слушатель по номеру не находится
    /// и в идущей рассылке не вызывается.
    pub(crate) fn run(&self, cx: &mut Scope<'_, '_>) {
        let Some(t) = self.target.get(cx) else { return };
        let Some(list) = t.listeners_opt(cx) else { return };
        if let Some((i, _)) = by_id(cx, &list, self.id) {
            list.remove(cx, i);
        }
        listeners_changed(cx, t);
    }
}

/// Список слушателей цели изменился: держатели, которые зависят от слушателей
/// (`AbortSignal` — DOM §3.2.1, `MediaQueryList` — Blink `HasPendingActivity`, `CookieStore` —
/// подписка на изменения cookies).
pub(crate) fn listeners_changed<'s>(cx: &mut Scope<'s, '_>, target: Target<'s>) {
    match target {
        Target::Signal(a) => crate::abort::refresh(cx, a),
        Target::Mql(m) => crate::match_media::refresh(cx, m),
        Target::Animation(a) => crate::animation::playback::refresh(cx, a),
        Target::Cookies(c) => crate::cookie_store::refresh(cx, c),
        _ => {}
    }
}

/// Есть ли у списка слушатель события `type_` (в том числе обработчик `on…`).
pub(crate) fn has_listener(cx: &Scope<'_, '_>, list: &Listeners, type_: &str) -> bool {
    (0..list.len(cx)).any(|i| list.get(cx, i).is_some_and(|l| l.type_ == type_))
}

/// Blink `EventHandlerRegistry` (`kWheelEventBlocking`): у цели `t` есть не пассивный
/// слушатель одного из `types`.
pub(crate) fn has_blocking_listener<'s>(cx: &mut Scope<'s, '_>, t: Target<'s>, types: &[&str]) -> bool {
    let Some(list) = t.listeners_opt(cx) else { return false };
    (0..list.len(cx)).any(|i| list.get(cx, i).is_some_and(|l| !l.passive && types.contains(&l.type_.as_str())))
}

/// Blink `EventTarget::HasEventListeners(type)` (`capture` ложно) или
/// `HasCapturingEventListeners(type)` (истинно) у узла `n`.
pub fn node_has_listener<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, crate::node::Node>, type_: &str, capture: bool) -> bool {
    let Some(rare) = n.rare(cx) else { return false };
    let list = &rare.listeners;
    (0..list.len(cx)).any(|i| list.get(cx, i).is_some_and(|l| l.type_ == type_ && (!capture || l.capture)))
}

/// DOM «remove an event listener» (`removeEventListener`).
pub(crate) fn remove_event_listener<'s>(
    cx: &mut Scope<'s, '_>,
    target: Target<'s>,
    type_: &str,
    callback: Option<JsObject<'s>>,
    options: Option<BooleanOrEventListenerOptions>,
) {
    let capture = match options {
        None => false,
        Some(BooleanOrEventListenerOptions::Boolean(b)) => b,
        Some(BooleanOrEventListenerOptions::EventListenerOptions(o)) => o.capture,
    };
    let Some(cb) = callback else { return };
    let Some(list) = target.listeners_opt(cx) else { return };
    let found = (0..list.len(cx)).find(|&i| {
        list.get(cx, i).is_some_and(|l| {
            l.handler.is_none()
                && l.type_ == type_
                && l.capture == capture
                && l.callback.get(cx) == Some(JsValue::from(cb))
        })
    });
    if let Some(i) = found {
        list.remove(cx, i);
    }
    listeners_changed(cx, target);
}

/// HTML «erase all event listeners and handlers» цели.
pub(crate) fn erase<'s>(cx: &mut Scope<'s, '_>, target: Target<'s>) {
    let Some(list) = target.listeners_opt(cx) else { return };
    while list.len(cx) > 0 {
        list.remove(cx, list.len(cx) - 1);
    }
}

/// Геттер атрибута-обработчика `name`: текущее значение или `null`.
pub(crate) fn event_handler<'s>(
    cx: &mut Scope<'s, '_>,
    list: &Listeners,
    name: &str,
) -> Option<JsObject<'s>> {
    let (_, l) = handler_listener(cx, list, name)?;
    l.callback.get(cx).and_then(JsValue::as_object)
}

/// Геттер атрибута-обработчика цели, у которой бывают обработчики из атрибутов разметки
/// (узел, окно): HTML «getting the current value of the event handler» — сырой текст
/// компилируется ([`compile_raw`]).
pub(crate) fn current_handler<'s>(
    cx: &mut Scope<'s, '_>,
    target: Target<'s>,
    list: &Listeners,
    name: &str,
) -> Option<JsObject<'s>> {
    let (_, l) = handler_listener(cx, list, name)?;
    compile_raw(cx, target, l);
    l.callback.get(cx).and_then(JsValue::as_object)
}

/// HTML «getting the current value of the event handler», шаг 3 (Blink
/// `JSEventHandlerForContentAttribute::GetListenerObject`): сырой текст компилируется один
/// раз в контексте окна цели ([`crate::handlers::compile`]); неудача — значение `null`
/// (слушатель остаётся).
fn compile_raw<'s>(cx: &mut Scope<'s, '_>, target: Target<'s>, l: Gc<'s, Listener>) {
    let Some(name) = l.handler else { return };
    let Some((body, url, line)) = l.raw.with(cx, |r| r.as_deref().map(|r| (r.body.clone(), r.url.clone(), r.line))) else {
        return;
    };
    let f = crate::handlers::compile(cx, target, name, &body, &url, line);
    l.raw.set(cx, None);
    l.callback.set(cx, f.map(Into::into));
}

/// Новый слушатель обработчика `name` в конец списка (HTML «activate an event handler»).
fn new_handler<'s>(cx: &mut Scope<'s, '_>, list: &Listeners, name: &'static str) -> Gc<'s, Listener> {
    let type_ = name.strip_prefix("on").unwrap_or(name).to_string();
    let entry = Gc::new(
        cx,
        Listener {
            type_,
            callback: TracedRef::empty(),
            id: next_id(),
            capture: false,
            passive: false,
            once: false,
            handler: Some(name),
            raw: GcCell::new(None),
        },
    );
    list.push(cx, entry);
    entry
}

/// Сеттер атрибута-обработчика `name` (HTML «event handler IDL attributes»):
/// `null` снимает слушателя («deactivate»); первое не-`null` значение
/// регистрирует слушателя в конец списка («activate»), замена значения
/// его место не меняет.
pub(crate) fn set_event_handler<'s>(
    cx: &mut Scope<'s, '_>,
    list: &Listeners,
    name: &'static str,
    value: Option<JsObject<'s>>,
) {
    match (handler_listener(cx, list, name), value) {
        (Some((_, l)), Some(v)) => {
            l.raw.set(cx, None);
            l.callback.set(cx, Some(v.into()));
        }
        (Some((i, _)), None) => list.remove(cx, i),
        (None, None) => {}
        (None, Some(v)) => {
            let l = new_handler(cx, list, name);
            l.callback.set(cx, Some(v.into()));
        }
    }
}

/// HTML «event handler content attribute» изменён (Blink `SetAttributeEventListener` с
/// `JSEventHandlerForContentAttribute`): `None` снимает слушателя, текст заменяет значение
/// на месте или регистрирует слушателя в конец списка.
pub(crate) fn set_raw_handler(cx: &mut Scope<'_, '_>, list: &Listeners, name: &'static str, raw: Option<RawHandler>) {
    match (handler_listener(cx, list, name), raw) {
        (Some((_, l)), Some(r)) => {
            l.callback.set(cx, None);
            l.raw.set(cx, Some(Box::new(r)));
        }
        (Some((i, _)), None) => list.remove(cx, i),
        (None, None) => {}
        (None, Some(r)) => {
            let l = new_handler(cx, list, name);
            l.raw.set(cx, Some(Box::new(r)));
        }
    }
}

// ---------- событие ----------

/// Флаги события (DOM §2.2) и атрибуты `bubbles`, `cancelable`, `composed`,
/// `isTrusted`.
const STOP_PROPAGATION: u16 = 1;
const STOP_IMMEDIATE: u16 = 1 << 1;
const CANCELED: u16 = 1 << 2;
const IN_PASSIVE: u16 = 1 << 3;
const COMPOSED: u16 = 1 << 4;
const INITIALIZED: u16 = 1 << 5;
const DISPATCH: u16 = 1 << 6;
const TRUSTED: u16 = 1 << 7;
const BUBBLES: u16 = 1 << 8;
const CANCELABLE: u16 = 1 << 9;
/// Blink `EventPath::AdjustForDisabledFormControl` (доверенные `mousedown`, `mouseup`, `click`,
/// `dblclick`): путь обрывается на первом выключенном элементе управления формы.
const CUT_AT_DISABLED: u16 = 1 << 10;
/// Blink `MessageEvent::is_data_dirty_`/`is_ports_dirty_` (`[CachedAttribute]` `data` и `ports`):
/// значение сменилось с прошлого чтения; ставятся созданием и `initMessageEvent`, снимаются
/// геттером.
const DATA_DIRTY: u16 = 1 << 11;
const PORTS_DIRTY: u16 = 1 << 12;
/// DOM «legacyOutputDidListenersThrowFlag» (Blink `LegacyDidListenersThrow`): слушатель бросил
/// исключение в последней рассылке; снимается в начале рассылки.
const LISTENERS_THREW: u16 = 1 << 13;

/// `eventPhase` (константы `Event` в IDL).
const NONE: u8 = 0;
const CAPTURING_PHASE: u8 = 1;
const AT_TARGET: u8 = 2;
const BUBBLING_PHASE: u8 = 3;

/// Интерфейс события: один тип Rust на `Event` и подклассы среза (аргумент
/// `dispatchEvent(Event)` — `Gc<D::Event>`, ADR 021).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EventKind {
    Event,
    Custom,
    Error,
    PromiseRejection,
    HashChange,
    PopState,
    Ui,
    Focus,
    Mouse,
    Keyboard,
    Composition,
    Progress,
    PageTransition,
    /// `WebGLContextEvent` (`statusMessage` — в `UiData::data`).
    WebGlContext,
    /// `RTCPeerConnectionIceEvent`.
    RtcIce,
    Pointer,
    Input,
    Submit,
    FormData,
    /// `OfflineAudioCompletionEvent`.
    OfflineAudioCompletion,
    Message,
    Toggle,
    Command,
    MediaQueryList,
    /// `AnimationPlaybackEvent` (`animation`).
    AnimationPlayback,
    /// `AnimationEvent` (`animation::event`).
    Animation,
    Text,
    Wheel,
    /// `TrackEvent` (`text_track.rs`): дорожка — в `related`.
    Track,
    Navigate,
    NavigationCurrentEntryChange,
    /// `CloseEvent` (`WebSocket`).
    Close,
    /// `SecurityPolicyViolationEvent` (`csp_violation`).
    SecurityPolicyViolation,
    /// `IDBVersionChangeEvent` (`untra_dom::idb`).
    IdbVersionChange,
    /// `TouchEvent` (`touch.rs`).
    Touch,
    TaskPriorityChange,
    /// `FontFaceSetLoadEvent` (`document.fonts`).
    FontFaceSetLoad,
    /// `CookieChangeEvent` (`cookie_store.rs`).
    CookieChange,
}

/// Грани события [`EventKind::FontFaceSetLoad`].
#[derive(Trace)]
struct FontFaces {
    list: MemberVec<crate::FontFace>,
}

/// Данные подклассов: `ErrorEvent` (кроме `error`), `HashChangeEvent`,
/// `PopStateEvent` (кроме `state`).
enum Info {
    Error(ErrorInfo),
    HashChange { old_url: String, new_url: String },
    PopState { has_ua_visual_transition: bool },
    /// `MessageEvent`: `origin`, `lastEventId`.
    Message { origin: String, last_event_id: String },
    /// `ToggleEvent`: `oldState`, `newState`.
    Toggle { old_state: String, new_state: String },
    /// `CommandEvent`: `command`.
    Command { command: String },
    /// `MediaQueryListEvent` из словаря (у события списка — список в `related`).
    MediaQuery { media: String, matches: bool },
    /// `AnimationEvent`: `animationName`, `elapsedTime`, `pseudoElement`; `animation` — в `related`.
    Animation(crate::animation::event::Data),
    Ui(Box<UiData>),
    /// `TaskPriorityChangeEvent`: `previousPriority`.
    TaskPriorityChange(TaskPriority),
    /// `CloseEvent`: `wasClean`, `code`, `reason`.
    Close { was_clean: bool, code: u16, reason: String },
    /// `SecurityPolicyViolationEvent`.
    Csp(Box<crate::csp_violation::EventData>),
    /// `IDBVersionChangeEvent`: `oldVersion`, `newVersion`, `dataLoss` (`total`).
    IdbVersion { old: u64, new: Option<u64>, data_loss: bool },
    /// `CookieChangeEvent`: `changed`, `deleted`.
    CookieChange { changed: Vec<CookieListItem>, deleted: Vec<CookieListItem> },
}

/// Данные семейства UI-событий (`UIEvent` и потомки, `ProgressEvent`, `PageTransitionEvent`):
/// одна структура на все виды, лишнее у вида остаётся нулевым.
#[derive(Clone, Default)]
pub(crate) struct UiData {
    pub detail: i32,
    /// Биты `MODIFIER_*`.
    pub mods: u16,
    pub screen_x: f64,
    pub screen_y: f64,
    pub client_x: f64,
    pub client_y: f64,
    /// Прокрутка окна при создании доверенного события (`pageX` = `clientX` + `scroll_x`).
    pub scroll_x: f64,
    pub scroll_y: f64,
    /// Смещение от края поля отступа цели доверенного события (`offsetX`/`offsetY`).
    pub offset: Option<(f64, f64)>,
    pub button: i16,
    pub buttons: u16,
    pub movement_x: i32,
    pub movement_y: i32,
    pub key: String,
    pub code: String,
    pub location: u32,
    pub repeat: bool,
    pub is_composing: bool,
    pub char_code: u32,
    pub key_code: u32,
    pub data: String,
    pub length_computable: bool,
    pub loaded: f64,
    pub total: f64,
    pub persisted: bool,
    /// `PointerEvent` (Pointer Events 3).
    pub pointer: PointerData,
    /// `InputEvent`: `data` (`None` — `null`), `inputType`.
    pub input_data: Option<String>,
    pub input_type: String,
    /// `WheelEvent`.
    pub wheel: WheelData,
}

/// Поля `WheelEvent` (UI Events §3.6, Blink `WheelEvent`).
#[derive(Clone, Copy, Default)]
pub(crate) struct WheelData {
    pub delta_x: f64,
    pub delta_y: f64,
    pub delta_z: f64,
    pub delta_mode: u32,
    /// Нестандартные `wheelDeltaX`/`wheelDeltaY`.
    pub wheel_delta_x: i32,
    pub wheel_delta_y: i32,
}

/// Поля `PointerEvent`.
#[derive(Clone, Default)]
pub(crate) struct PointerData {
    pub pointer_id: i32,
    pub width: f64,
    pub height: f64,
    pub pressure: f32,
    pub tangential_pressure: f32,
    pub tilt_x: i32,
    pub tilt_y: i32,
    pub twist: i32,
    pub altitude_angle: f64,
    pub azimuth_angle: f64,
    pub pointer_type: String,
    pub is_primary: bool,
    pub persistent_device_id: i32,
}

/// Данные `ErrorEvent` (кроме `error`).
#[derive(Clone, Default)]
struct ErrorInfo {
    message: String,
    filename: String,
    lineno: u32,
    colno: u32,
    /// Мир создания (Blink `ErrorEvent::world_`): текущий мир при создании события.
    world: Option<untra_js::WorldId>,
}

/// Событие (DOM «Event») и подклассы `CustomEvent`, `ErrorEvent`,
/// `PromiseRejectionEvent`.
#[derive(Trace)]
pub struct Event {
    wrapper: WrapperSlot,
    #[no_trace]
    kind: EventKind,
    type_: GcCell<String>,
    flags: GcCell<u16>,
    phase: GcCell<u8>,
    /// `timeStamp`, мс от начала навигации окна-создателя.
    #[no_trace]
    time_stamp: f64,
    target: TargetRef,
    current_target: TargetRef,
    /// DOM «path» на время рассылки: узлы от цели вверх, затем окно — или одна
    /// цель без родителя (`Screen`, `performance`, `visualViewport`).
    path_nodes: MemberVec<Node>,
    path_rest: TargetRef,
    /// Следующие цели без узлов (DOM «get the parent» не-узлов: запрос IndexedDB →
    /// транзакция → соединение, Blink `IDBRequest::DispatchEventInternal`).
    path_more: MemberVec<PathTarget>,
    /// Области деревьев пути — только когда путь или `relatedTarget` в теневом дереве.
    scopes: Member<crate::event_path::PathScopes>,
    /// `CustomEvent.detail`, `ErrorEvent.error`, `PromiseRejectionEvent.reason`,
    /// `PopStateEvent.state`.
    value: TracedRef,
    /// `PromiseRejectionEvent.promise`.
    promise: TracedRef,
    /// Принятое сообщение `MessageEvent` агента: другой мир читает `data` из него заново.
    received: Member<crate::messaging::Message>,
    /// Состояние записи у `popstate` истории (`value` пуст).
    entry_state: Member<crate::history::EventState>,
    #[no_trace]
    info: GcCell<Option<Box<Info>>>,
    /// `UIEvent.view`.
    view: Member<Window>,
    /// `FocusEvent.relatedTarget`, `MouseEvent.relatedTarget`, `MessageEvent.source`; у
    /// `MediaQueryListEvent` списка (Blink `media_query_list_`) — сам список.
    related: TargetRef,
    /// `FormDataEvent.formData`.
    form_data: Member<untra_web::FormData>,
    /// `SubmitEvent.submitter`, `ToggleEvent.source` (Blink `submitter_`, `source_`): в отличие от
    /// `related`, по областям пути не перенацеливается и после рассылки не сбрасывается.
    submitter: Member<Node>,
    /// `OfflineAudioCompletionEvent.renderedBuffer`.
    rendered_buffer: Member<crate::webaudio::Buffer>,
    /// `RTCPeerConnectionIceEvent.candidate`.
    ice_candidate: Member<crate::webrtc::IceCandidate>,
    /// `FontFaceSetLoadEvent.fontfaces`; пусто — граней нет.
    font_faces: Member<FontFaces>,
    /// `MessageEvent.ports`.
    ports: MemberVec<MessagePort>,
    /// `NavigateEvent`, `NavigationCurrentEntryChangeEvent` ([`crate::navigation`]).
    pub(crate) nav: Member<NavData>,
    /// `AnimationPlaybackEvent`: `currentTime`, `timelineTime`.
    times: Member<AnimationTimes>,
    /// `TouchEvent`: списки касаний ([`crate::touch`]).
    pub(crate) touch: Member<crate::touch::TouchLists>,
}

/// Времена `AnimationPlaybackEvent`: числа или переданные скриптом объекты.
#[derive(Trace)]
struct AnimationTimes {
    current: AnimationTime,
    timeline: AnimationTime,
}

#[derive(Trace)]
struct AnimationTime {
    #[no_trace]
    ms: Option<f64>,
    object: Member<StyleValue>,
}

impl AnimationTime {
    fn get<'s>(&self, cx: &Scope<'s, '_>) -> Option<Numberish<'s>> {
        match self.object.get(cx) {
            Some(v) => Some(Numberish::CSSNumericValue(v)),
            None => self.ms.map(Numberish::Double),
        }
    }
}

impl Wrappable for Event {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        match self.kind {
            EventKind::Event => "Event",
            EventKind::Custom => "CustomEvent",
            EventKind::Error => "ErrorEvent",
            EventKind::PromiseRejection => "PromiseRejectionEvent",
            EventKind::HashChange => "HashChangeEvent",
            EventKind::Close => "CloseEvent",
            EventKind::SecurityPolicyViolation => "SecurityPolicyViolationEvent",
            EventKind::IdbVersionChange => "IDBVersionChangeEvent",
            EventKind::Touch => "TouchEvent",
            EventKind::PopState => "PopStateEvent",
            EventKind::Ui => "UIEvent",
            EventKind::Focus => "FocusEvent",
            EventKind::Mouse => "MouseEvent",
            EventKind::Keyboard => "KeyboardEvent",
            EventKind::Composition => "CompositionEvent",
            EventKind::Progress => "ProgressEvent",
            EventKind::PageTransition => "PageTransitionEvent",
            EventKind::WebGlContext => "WebGLContextEvent",
            EventKind::RtcIce => "RTCPeerConnectionIceEvent",
            EventKind::Pointer => "PointerEvent",
            EventKind::Input => "InputEvent",
            EventKind::Submit => "SubmitEvent",
            EventKind::FormData => "FormDataEvent",
            EventKind::OfflineAudioCompletion => "OfflineAudioCompletionEvent",
            EventKind::Message => "MessageEvent",
            EventKind::Toggle => "ToggleEvent",
            EventKind::Command => "CommandEvent",
            EventKind::TaskPriorityChange => "TaskPriorityChangeEvent",
            EventKind::FontFaceSetLoad => "FontFaceSetLoadEvent",
            EventKind::CookieChange => "CookieChangeEvent",
            EventKind::MediaQueryList => "MediaQueryListEvent",
            EventKind::AnimationPlayback => "AnimationPlaybackEvent",
            EventKind::Animation => "AnimationEvent",
            EventKind::Text => "TextEvent",
            EventKind::Wheel => "WheelEvent",
            EventKind::Track => "TrackEvent",
            EventKind::Navigate => "NavigateEvent",
            EventKind::NavigationCurrentEntryChange => "NavigationCurrentEntryChangeEvent",
        }
    }
}

/// Окно текущего контекста (HTML «relevant global object»).
fn current_window<'s>(cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Window>> {
    untra_js::current_global(cx).and_then(|g| g.downcast::<Window>())
}

/// `timeStamp`: «current high resolution time» окна текущего контекста — тот же
/// источник, что `performance.now()`. Окна нет — 0.
fn time_stamp(cx: &mut Scope<'_, '_>) -> f64 {
    let Some(w) = current_window(cx) else {
        return 0.0;
    };
    let origin = w.time_origin(cx);
    crate::performance::now_since(cx, origin)
}

impl Event {
    /// DOM «create an event»: флаг «initialized», `isTrusted` — `trusted`.
    pub(crate) fn new<'s>(
        cx: &mut Scope<'s, '_>,
        kind: EventKind,
        type_: String,
        init: &EventInit,
        trusted: bool,
    ) -> Gc<'s, Event> {
        // Blink `MessageEvent`: `is_data_dirty_` и `is_ports_dirty_` с создания — `true`.
        let mut flags = INITIALIZED | if kind == EventKind::Message { DATA_DIRTY | PORTS_DIRTY } else { 0 };
        for (on, f) in [
            (init.bubbles, BUBBLES),
            (init.cancelable, CANCELABLE),
            (init.composed, COMPOSED),
            (trusted, TRUSTED),
        ] {
            if on {
                flags |= f;
            }
        }
        let time_stamp = time_stamp(cx);
        Gc::new(
            cx,
            Event {
                wrapper: WrapperSlot::new(),
                kind,
                type_: GcCell::new(type_),
                flags: GcCell::new(flags),
                phase: GcCell::new(NONE),
                time_stamp,
                target: TargetRef::empty(),
                current_target: TargetRef::empty(),
                path_nodes: MemberVec::new(),
                path_rest: TargetRef::empty(),
                path_more: MemberVec::new(),
                scopes: Member::empty(),
                value: TracedRef::empty(),
                promise: TracedRef::empty(),
                received: Member::empty(),
                entry_state: Member::empty(),
                info: GcCell::new(None),
                view: Member::empty(),
                related: TargetRef::empty(),
                form_data: Member::empty(),
                submitter: Member::empty(),
                rendered_buffer: Member::empty(),
                ice_candidate: Member::empty(),
                font_faces: Member::empty(),
                ports: MemberVec::new(),
                nav: Member::empty(),
                times: Member::empty(),
                touch: Member::empty(),
            },
        )
    }

    /// DOM «createEvent»: событие без флага «initialized» (до `initEvent` не рассылается).
    pub(crate) fn new_uninitialized<'s>(cx: &mut Scope<'s, '_>, kind: EventKind) -> Gc<'s, Event> {
        let e = Event::new(cx, kind, String::new(), &EventInit { bubbles: false, cancelable: false, composed: false }, false);
        e.set_flag(cx, INITIALIZED, false);
        e
    }

    /// Событие кадра (Blink `Event::Create` и `SetTarget` до `EnqueuePerFrameEvent`):
    /// доверенное, не отменяемое, цель — до постановки в очередь кадра.
    pub(crate) fn for_frame<'s>(cx: &mut Scope<'s, '_>, target: Target<'s>, type_: &str, bubbles: bool) -> Gc<'s, Event> {
        let init = EventInit { bubbles, cancelable: false, composed: false };
        let e = Event::new(cx, EventKind::Event, type_.to_string(), &init, true);
        e.target.set(cx, Some(target));
        e
    }

    /// `change` списка `list` (Blink `MediaQueryListEvent(MediaQueryList*)`): доверенное, не
    /// всплывает, не отменяется; цель — список; `media` и `matches` — живые значения списка.
    pub(crate) fn for_media_query_list<'s>(cx: &mut Scope<'s, '_>, list: Gc<'s, MediaQueryList>) -> Gc<'s, Event> {
        let init = EventInit { bubbles: false, cancelable: false, composed: false };
        let e = Event::new(cx, EventKind::MediaQueryList, "change".into(), &init, true);
        e.target.set(cx, Some(Target::Mql(list)));
        e.related.set(cx, Some(Target::Mql(list)));
        e
    }

    /// Событие анимации `target` (Blink `AnimationPlaybackEvent` и `SetTarget`): доверенное, не
    /// всплывает, не отменяется; времена — миллисекунды.
    pub(crate) fn for_animation<'s>(
        cx: &mut Scope<'s, '_>,
        target: Gc<'s, crate::animation::Animation>,
        type_: &str,
        current_time: Option<Numberish<'s>>,
        timeline_time: Option<Numberish<'s>>,
    ) -> Gc<'s, Event> {
        let init = EventInit { bubbles: false, cancelable: false, composed: false };
        let e = Event::new(cx, EventKind::AnimationPlayback, type_.into(), &init, true);
        e.set_animation_times(cx, current_time, timeline_time);
        e.target.set(cx, Some(Target::Animation(target)));
        e
    }

    /// Данные `AnimationEvent` ([`crate::animation::event`]).
    pub(crate) fn set_animation_data(&self, cx: &mut Scope<'_, '_>, data: crate::animation::event::Data) {
        self.info.set(cx, Some(Box::new(Info::Animation(data))));
    }

    /// Цель события кадра до рассылки.
    pub(crate) fn set_node_target<'s>(&self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) {
        self.target.set(cx, Some(Target::Node(n)));
    }

    pub(crate) fn animation_data<R>(
        &self,
        cx: &mut Scope<'_, '_>,
        f: impl FnOnce(&crate::animation::event::Data) -> R,
    ) -> Option<R> {
        self.info.with(cx, |i| match i.as_deref() {
            Some(Info::Animation(data)) => Some(f(data)),
            _ => None,
        })
    }

    fn set_animation_times<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        current: Option<Numberish<'s>>,
        timeline: Option<Numberish<'s>>,
    ) {
        let number = |t: &Option<Numberish<'s>>| match t {
            Some(Numberish::Double(ms)) => Some(*ms),
            _ => None,
        };
        let times = Gc::new(
            cx,
            AnimationTimes {
                current: AnimationTime { ms: number(&current), object: Member::empty() },
                timeline: AnimationTime { ms: number(&timeline), object: Member::empty() },
            },
        );
        for (slot, time) in [(&times.current, current), (&times.timeline, timeline)] {
            if let Some(Numberish::CSSNumericValue(v)) = time {
                slot.object.set(cx, Some(v));
            }
        }
        self.times.set(cx, Some(times));
    }

    /// Цель события (Blink `RawTarget`): у события кадра — заданная при постановке.
    pub(crate) fn raw_target<'s>(&self, cx: &Scope<'s, '_>) -> Option<Target<'s>> {
        self.target.get(cx)
    }

    /// Тип события — замыканию.
    pub(crate) fn type_with<R>(&self, cx: &mut Scope<'_, '_>, f: impl FnOnce(&str) -> R) -> R {
        self.type_.with(cx, |t| f(t))
    }

    pub(crate) fn is_type(&self, cx: &mut Scope<'_, '_>, type_: &str) -> bool {
        self.type_with(cx, |t| t == type_)
    }

    fn has(&self, cx: &mut Scope<'_, '_>, f: u16) -> bool {
        self.flags.get(cx) & f != 0
    }

    pub(crate) fn bubbles(&self, cx: &mut Scope<'_, '_>) -> bool {
        self.has(cx, BUBBLES)
    }

    pub(crate) fn composed(&self, cx: &mut Scope<'_, '_>) -> bool {
        self.has(cx, COMPOSED)
    }

    pub(crate) fn canceled(&self, cx: &mut Scope<'_, '_>) -> bool {
        self.has(cx, CANCELED)
    }

    fn set_flag(&self, cx: &mut Scope<'_, '_>, f: u16, on: bool) {
        self.flags.with(cx, |x| if on { *x |= f } else { *x &= !f });
    }

    /// DOM «legacyOutputDidListenersThrowFlag» последней рассылки (Blink
    /// `Event::LegacyDidListenersThrow`): слушатель или обработчик бросил исключение.
    pub(crate) fn listeners_threw(&self, cx: &mut Scope<'_, '_>) -> bool {
        self.has(cx, LISTENERS_THREW)
    }

    /// Путь рассылки обрывается на выключенном элементе управления формы (`CUT_AT_DISABLED`).
    pub(crate) fn cut_at_disabled_control(&self, cx: &mut Scope<'_, '_>) {
        self.set_flag(cx, CUT_AT_DISABLED, true);
    }

    /// DOM «set the canceled flag»: только у отменяемого и не в пассивном слушателе.
    fn cancel(&self, cx: &mut Scope<'_, '_>) {
        let f = self.flags.get(cx);
        if f & CANCELABLE != 0 && f & IN_PASSIVE == 0 {
            self.set_flag(cx, CANCELED, true);
        }
    }

    /// DOM «initialize» (`initEvent`); во время рассылки — ничего (`false`).
    fn init(&self, cx: &mut Scope<'_, '_>, type_: String, bubbles: bool, cancelable: bool) -> bool {
        if self.has(cx, DISPATCH) {
            return false;
        }
        self.flags.with(cx, |x| {
            *x |= INITIALIZED;
            *x &= !(STOP_PROPAGATION | STOP_IMMEDIATE | CANCELED | TRUSTED | BUBBLES | CANCELABLE);
            if bubbles {
                *x |= BUBBLES;
            }
            if cancelable {
                *x |= CANCELABLE;
            }
        });
        self.target.set(cx, None);
        self.type_.set(cx, type_);
        true
    }

    /// Узел пути `i` (окно и вне пути — `None`).
    pub(crate) fn path_node<'s>(&self, cx: &Scope<'s, '_>, i: usize) -> Option<Gc<'s, crate::node::Node>> {
        match self.path_item(cx, i)? {
            Target::Node(n) => Some(n),
            _ => None,
        }
    }

    fn path_len(&self, cx: &Scope<'_, '_>) -> usize {
        self.path_nodes.len(cx) + usize::from(self.path_rest.get(cx).is_some()) + self.path_more.len(cx)
    }

    fn path_item<'s>(&self, cx: &Scope<'s, '_>, i: usize) -> Option<Target<'s>> {
        let n = self.path_nodes.len(cx);
        if i < n {
            return self.path_nodes.get(cx, i).map(Target::Node);
        }
        // Узлы, затем окно — или цепочка целей без узлов (пути не смешиваются).
        match i - n {
            0 => self.path_rest.get(cx),
            k => self.path_more.get(cx, k - 1).and_then(|m| m.target.get(cx)),
        }
    }

    fn clear_path(&self, cx: &mut Scope<'_, '_>) {
        while !self.path_nodes.is_empty(cx) {
            let last = self.path_nodes.len(cx) - 1;
            self.path_nodes.remove(cx, last);
        }
        self.path_rest.set(cx, None);
        while !self.path_more.is_empty(cx) {
            let last = self.path_more.len(cx) - 1;
            self.path_more.remove(cx, last);
        }
        self.scopes.set(cx, None);
        if let Some(l) = self.touch.get(cx) {
            l.clear_path(cx);
        }
    }

    /// Путь без узлов с номера `len` и окна.
    fn shrink_path(&self, cx: &mut Scope<'_, '_>, len: usize) {
        while self.path_nodes.len(cx) > len {
            let last = self.path_nodes.len(cx) - 1;
            self.path_nodes.remove(cx, last);
        }
        self.path_rest.set(cx, None);
        while !self.path_more.is_empty(cx) {
            let last = self.path_more.len(cx) - 1;
            self.path_more.remove(cx, last);
        }
    }

    /// Область узла пути `i`; у окна — верхнего узла (Blink `WindowEventContext`).
    fn tree_at<'s>(&self, cx: &Scope<'s, '_>, i: usize) -> Option<Gc<'s, crate::event_path::TreeCtx>> {
        let s = self.scopes.get(cx)?;
        s.at(cx, i.min(self.path_nodes.len(cx).checked_sub(1)?))
    }

    /// Номер первого узла пути той же области деревьев, что у `i` (без теневых деревьев — 0).
    pub(crate) fn first_of_tree(&self, cx: &Scope<'_, '_>, i: usize) -> usize {
        let Some(t) = self.tree_at(cx, i) else { return 0 };
        (0..i).find(|&k| self.tree_at(cx, k).is_some_and(|x| Gc::ptr_eq(x, t))).unwrap_or(i)
    }

    /// Blink `CurrentTargetSameAsTarget`.
    fn at_target(&self, cx: &Scope<'_, '_>, i: usize) -> bool {
        let Some(t) = self.tree_at(cx, i) else { return i == 0 };
        matches!((self.path_nodes.get(cx, i), t.target.get(cx)), (Some(a), Some(b)) if Gc::ptr_eq(a, b))
    }

    fn push_path(&self, cx: &mut Scope<'_, '_>, t: Target<'_>) {
        match t {
            Target::Node(n) => self.path_nodes.push(cx, n),
            t if self.path_rest.get(cx).is_none() => self.path_rest.set(cx, Some(t)),
            t => {
                let m = Gc::new(cx, PathTarget { target: TargetRef::empty() });
                m.target.set(cx, Some(t));
                self.path_more.push(cx, m);
            }
        }
    }

    fn set_error_info(&self, cx: &mut Scope<'_, '_>, info: ErrorInfo) {
        self.info.set(cx, Some(Box::new(Info::Error(info))));
    }

    /// Blink `Event::CanBeDispatchedInWorld`: `ErrorEvent` и `PromiseRejectionEvent` привязаны к
    /// миру создания (у второго он же — мир промиса), остальные события — к любому.
    pub(crate) fn can_be_dispatched_in_world(&self, cx: &mut Scope<'_, '_>, world: untra_js::WorldId) -> bool {
        if let Some(p) = self.promise.get(cx).and_then(JsValue::as_object) {
            return untra_js::creation_world(cx, p).is_none_or(|w| w == world);
        }
        self.info.with(cx, |e| match e.as_deref() {
            Some(Info::Error(i)) => i.world.is_none_or(|w| w == world),
            _ => true,
        })
    }

    fn error_info(&self, cx: &mut Scope<'_, '_>) -> ErrorInfo {
        self.info.with(cx, |e| match e.as_deref() {
            Some(Info::Error(i)) => i.clone(),
            _ => ErrorInfo::default(),
        })
    }

    pub(crate) fn kind(&self) -> EventKind {
        self.kind
    }

    /// Данные UI-события (значения по умолчанию, если вид без них).
    pub(crate) fn ui(&self, cx: &mut Scope<'_, '_>) -> UiData {
        self.info.with(cx, |e| match e.as_deref() {
            Some(Info::Ui(u)) => (**u).clone(),
            _ => UiData::default(),
        })
    }

    pub(crate) fn set_ui(&self, cx: &mut Scope<'_, '_>, u: UiData) {
        self.info.set(cx, Some(Box::new(Info::Ui(Box::new(u)))));
    }

    pub(crate) fn view<'s>(&self, cx: &Scope<'s, '_>) -> Option<Gc<'s, Window>> {
        self.view.get(cx)
    }

    pub(crate) fn set_view<'s>(&self, cx: &mut Scope<'s, '_>, w: Option<Gc<'s, Window>>) {
        self.view.set(cx, w);
    }

    pub(crate) fn related<'s>(&self, cx: &Scope<'s, '_>) -> Option<AnyGc<'s>> {
        self.related.get(cx).map(Target::any)
    }

    pub(crate) fn form_data<'s>(&self, cx: &Scope<'s, '_>) -> Option<Gc<'s, untra_web::FormData>> {
        self.form_data.get(cx)
    }

    pub(crate) fn set_form_data<'s>(&self, cx: &mut Scope<'s, '_>, d: Option<Gc<'s, untra_web::FormData>>) {
        self.form_data.set(cx, d);
    }

    /// `SubmitEvent`: отправитель (`submitter`) и `relatedTarget` для обрезки пути (Blink
    /// `SubmitEvent` — оба из `SubmitEventInit.submitter`, submit_event.cc:22-23).
    pub(crate) fn set_submitter<'s>(&self, cx: &mut Scope<'s, '_>, s: Option<Gc<'s, Node>>) {
        self.submitter.set(cx, s);
        self.related.set(cx, s.map(Target::Node));
    }

    pub(crate) fn submitter<'s>(&self, cx: &Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        self.submitter.get(cx)
    }

    pub(crate) fn rendered_buffer<'s>(&self, cx: &Scope<'s, '_>) -> Option<Gc<'s, crate::webaudio::Buffer>> {
        self.rendered_buffer.get(cx)
    }

    pub(crate) fn set_rendered_buffer<'s>(&self, cx: &mut Scope<'s, '_>, b: Option<Gc<'s, crate::webaudio::Buffer>>) {
        self.rendered_buffer.set(cx, b);
    }

    pub(crate) fn set_related<'s>(&self, cx: &mut Scope<'s, '_>, a: Option<AnyGc<'s>>) {
        self.related.set(cx, a.and_then(Target::from_any));
    }

    /// DOM «initEvent» без проверки флага: `false`, если идёт рассылка.
    pub(crate) fn re_init(&self, cx: &mut Scope<'_, '_>, type_: String, bubbles: bool, cancelable: bool) -> bool {
        self.init(cx, type_, bubbles, cancelable)
    }

    /// Blink `Event::SetType` до рассылки: флаги (и доверенность) не меняются.
    pub(crate) fn set_type(&self, cx: &mut Scope<'_, '_>, type_: String) {
        self.type_.set(cx, type_);
    }

    fn set_hash_change(&self, cx: &mut Scope<'_, '_>, old_url: String, new_url: String) {
        self.info
            .set(cx, Some(Box::new(Info::HashChange { old_url, new_url })));
    }

    /// `source` `ToggleEvent` и `CommandEvent` (Blink `ToggleEvent::source` → `Event::Retarget`,
    /// event.cc:281): против области текущей цели-узла, без неё — против документа источника.
    fn retargeted_source<'s>(&self, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        let s = self.submitter(cx)?;
        let against = match self.current_target.get(cx) {
            Some(Target::Node(c)) => Some(c),
            _ => crate::node::doc_of(cx, s),
        };
        Some(against.map_or(s, |b| crate::shadow::retarget(cx, s, b)))
    }

    /// `(oldState, newState)` `ToggleEvent`.
    fn toggle_state(&self, cx: &mut Scope<'_, '_>) -> (String, String) {
        self.info.with(cx, |e| match e.as_deref() {
            Some(Info::Toggle { old_state, new_state }) => (old_state.clone(), new_state.clone()),
            _ => (String::new(), String::new()),
        })
    }

    /// `(wasClean, code, reason)` `CloseEvent`.
    fn close_info(&self, cx: &mut Scope<'_, '_>) -> (bool, u16, String) {
        self.info.with(cx, |e| match e.as_deref() {
            Some(Info::Close { was_clean, code, reason }) => (*was_clean, *code, reason.clone()),
            _ => (false, 0, String::new()),
        })
    }

    /// Данные `SecurityPolicyViolationEvent` (`csp_violation`).
    pub(crate) fn set_csp(&self, cx: &mut Scope<'_, '_>, data: crate::csp_violation::EventData) {
        self.info.set(cx, Some(Box::new(Info::Csp(Box::new(data)))));
    }

    pub(crate) fn with_csp<R>(&self, cx: &mut Scope<'_, '_>, f: impl FnOnce(&crate::csp_violation::EventData) -> R) -> R {
        self.info.with(cx, |e| match e.as_deref() {
            Some(Info::Csp(d)) => f(d),
            _ => f(&crate::csp_violation::EventData::default()),
        })
    }

    /// Доверенный `close` `WebSocket` (Blink `CloseEvent(wasClean, code, reason)`: не всплывает,
    /// не отменяется).
    pub(crate) fn close<'s>(cx: &mut Scope<'s, '_>, was_clean: bool, code: u16, reason: String) -> Gc<'s, Event> {
        let init = EventInit { bubbles: false, cancelable: false, composed: false };
        let e = Event::new(cx, EventKind::Close, "close".into(), &init, true);
        e.info.set(cx, Some(Box::new(Info::Close { was_clean, code, reason })));
        e
    }

    /// Доверенный `change` `CookieStore` (Blink `CookieChangeEvent::Create`: не всплывает, не
    /// отменяется).
    pub(crate) fn cookie_change<'s>(cx: &mut Scope<'s, '_>, changed: Vec<CookieListItem>, deleted: Vec<CookieListItem>) -> Gc<'s, Event> {
        let init = EventInit { bubbles: false, cancelable: false, composed: false };
        let e = Event::new(cx, EventKind::CookieChange, "change".into(), &init, true);
        e.info.set(cx, Some(Box::new(Info::CookieChange { changed, deleted })));
        e
    }

    /// Доверенное событие набора граней (Blink `FontFaceSetLoadEvent::CreateForFontFaces`: не
    /// всплывает, не отменяется) без граней.
    pub(crate) fn font_face_set_load<'s>(cx: &mut Scope<'s, '_>, type_: &str) -> Gc<'s, Event> {
        let init = EventInit { bubbles: false, cancelable: false, composed: false };
        Event::new(cx, EventKind::FontFaceSetLoad, type_.into(), &init, true)
    }

    /// Ещё одна грань в `fontfaces`.
    pub(crate) fn push_font_face<'s>(&self, cx: &mut Scope<'s, '_>, face: Gc<'s, crate::FontFace>) {
        let faces = match self.font_faces.get(cx) {
            Some(f) => f,
            None => {
                let f = Gc::new(cx, FontFaces { list: MemberVec::new() });
                self.font_faces.set(cx, Some(f));
                f
            }
        };
        faces.list.push(cx, face);
    }

    /// Доверенное `prioritychange` (Blink `DOMTaskSignal::SignalPriorityChange`: не всплывает,
    /// не отменяется).
    pub(crate) fn task_priority_change<'s>(cx: &mut Scope<'s, '_>, previous: TaskPriority) -> Gc<'s, Event> {
        let init = EventInit { bubbles: false, cancelable: false, composed: false };
        let e = Event::new(cx, EventKind::TaskPriorityChange, "prioritychange".into(), &init, true);
        e.info.set(cx, Some(Box::new(Info::TaskPriorityChange(previous))));
        e
    }

    /// Доверенное `IDBVersionChangeEvent` (Blink `IDBVersionChangeEvent::Create`: не всплывает,
    /// не отменяется).
    pub(crate) fn idb_version<'s>(cx: &mut Scope<'s, '_>, type_: &str, old: u64, new: Option<u64>) -> Gc<'s, Event> {
        let init = EventInit { bubbles: false, cancelable: false, composed: false };
        let e = Event::new(cx, EventKind::IdbVersionChange, type_.into(), &init, true);
        e.info.set(cx, Some(Box::new(Info::IdbVersion { old, new, data_loss: false })));
        e
    }

    fn idb_version_info(&self, cx: &mut Scope<'_, '_>) -> (u64, Option<u64>, bool) {
        self.info.with(cx, |e| match e.as_deref() {
            Some(Info::IdbVersion { old, new, data_loss }) => (*old, *new, *data_loss),
            _ => (0, None, false),
        })
    }

    /// `(oldURL, newURL)` `HashChangeEvent`.
    fn hash_change(&self, cx: &mut Scope<'_, '_>) -> (String, String) {
        self.info.with(cx, |e| match e.as_deref() {
            Some(Info::HashChange { old_url, new_url }) => (old_url.clone(), new_url.clone()),
            _ => (String::new(), String::new()),
        })
    }
}

// ---------- рассылка ----------

fn invalid_state(msg: &str) -> Error {
    Error::Dom {
        name: "InvalidStateError",
        message: msg.into(),
    }
}

/// `dispatchEvent` (DOM): уже рассылается или не инициализировано —
/// `InvalidStateError`; `isTrusted` — `false`; возврат — «не отменено». Узел документа без
/// контекста исполнения (кадр ушёл, Blink `Document::Shutdown`) — `false` без рассылки
/// (`EventTarget::dispatchEventForBindings`); у документа без окна контекст — окно-создатель.
pub(crate) fn dispatch_event<'s>(
    cx: &mut Scope<'s, '_>,
    target: Target<'s>,
    event: Gc<'s, Event>,
) -> Fallible<bool> {
    if event.has(cx, DISPATCH) {
        return Err(invalid_state("The event is already being dispatched."));
    }
    if !event.has(cx, INITIALIZED) {
        return Err(invalid_state("The event provided is uninitialized."));
    }
    if let Target::Node(n) = target {
        let doc = if n.is_document() { Some(n) } else { crate::node::doc_of(cx, n) };
        if doc.is_some_and(|d| crate::node::execution_window(cx, d).is_none()) {
            return Ok(false);
        }
    }
    event.set_flag(cx, TRUSTED, false);
    // Blink: `kCanceledBeforeDispatch` — не отмена обработчиком, возврат `true`.
    if let Target::Track(t) = target
        && crate::text_track::cancel_before_dispatch(cx, t)
    {
        return Ok(true);
    }
    Ok(dispatch(cx, target, event, None))
}

/// DOM «dispatch»: путь от цели вверх (узлы через слоты и теневые корни, документ, окно —
/// «get the parent»; цель и `relatedTarget` по областям — `event_path.rs`), захват с конца
/// пути, затем всплытие. `target_override` — HTML «legacy target override» (`load` окна:
/// `target` — документ). Возврат — «не отменено».
pub(crate) fn dispatch<'s>(
    cx: &mut Scope<'s, '_>,
    target: Target<'s>,
    event: Gc<'s, Event>,
    target_override: Option<Target<'s>>,
) -> bool {
    if let Target::Track(t) = target
        && crate::text_track::cancel_before_dispatch(cx, t)
    {
        return false;
    }
    event.set_flag(cx, DISPATCH, true);
    // `LISTENERS_THREW` не сбрасывается: у Blink `legacy_did_listeners_throw_flag_` только
    // ставится (event.h:326), как у события, разосланного повторно.
    event.clear_path(cx);
    let node = match target {
        Target::Node(n) => Some(n),
        _ => None,
    };
    let composed = event.has(cx, COMPOSED);
    let stop = node.and_then(|n| crate::event_path::stop_at(cx, n, composed));
    let mut crossed = false;
    let cut = event.has(cx, CUT_AT_DISABLED);
    let mut cur = Some(target);
    while let Some(p) = cur {
        if cut && matches!(p, Target::Node(n) if crate::html_element::is_disabled_form_control(cx, n)) {
            break;
        }
        event.push_path(cx, p);
        crossed = crossed || matches!(p, Target::Node(n) if n.is_shadow_root());
        cur = p.parent(cx, &event, stop);
    }
    // Blink `AdjustForRelatedTarget`: у событий мыши (кроме `wheel`), указателя и фокуса, один документ.
    // У `submit`, `ToggleEvent` и `CommandEvent` — источник (`submitter`/`source`, Blink `SubmitEvent::DispatchEvent`,
    // `ToggleEvent::DispatchEvent` → `EventPath::AdjustForReferenceTarget`, event_path.cc:289):
    // перенацеленный в дерево цели источник, равный цели, заменяется целью — иначе путь пуст.
    let related = match (node, event.related.get(cx)) {
        (Some(n), Some(Target::Node(r)))
            if matches!(event.kind, EventKind::Mouse | EventKind::Pointer | EventKind::Focus | EventKind::Submit | EventKind::Toggle | EventKind::Command) =>
        {
            let source = matches!(event.kind, EventKind::Submit | EventKind::Toggle | EventKind::Command);
            let r = if source && Gc::ptr_eq(crate::shadow::retarget(cx, r, n), n) { n } else { r };
            let docs = (crate::node::doc_of(cx, n), crate::node::doc_of(cx, r));
            matches!(docs, (Some(a), Some(b)) if Gc::ptr_eq(a, b)).then_some(r)
        }
        _ => None,
    };
    if let Some(n) = node
        && (crossed || (cut && crate::event_path::in_shadow_tree(cx, n)) || related.is_some_and(|r| crate::event_path::in_shadow_tree(cx, r)))
    {
        let scopes = crate::event_path::PathScopes::of_path(cx, &event.path_nodes);
        event.scopes.set(cx, Some(scopes));
        if let Some(r) = related {
            let full = event.path_nodes.len(cx);
            let len = scopes.retarget_related(cx, n, r);
            if len < full {
                event.shrink_path(cx, len);
            }
            if len == 0 {
                // Blink: пустой путь — рассылки нет, цель не ставится.
                event.clear_path(cx);
                event.set_flag(cx, DISPATCH, false);
                return true;
            }
        }
    }
    event.target.set(cx, Some(target_override.unwrap_or(target)));
    let len = event.path_len(cx);
    // Blink `TouchEvent::DispatchEvent`: `EventPath::AdjustForTouchEvent` у доверенного.
    if event.kind == EventKind::Touch && event.has(cx, TRUSTED) {
        crate::touch::adjust_for_path(cx, event);
    }
    // DOM «activation target» у `click` (`MouseEvent` и производные).
    let click = matches!(event.kind, EventKind::Mouse | EventKind::Pointer | EventKind::Wheel) && event.type_.with(cx, |t| t == "click");
    let activation = if click { crate::activation::find(cx, event) } else { None };
    // Blink `HTMLInputElement::LegacyPreActivationBehavior`: только левая кнопка.
    let left = event.ui(cx).button == 0;
    let saved = activation.filter(|_| left).and_then(|a| crate::forms::pre_activation(cx, a));
    let mut wrapper = None;
    for i in (0..len).rev() {
        let phase = if event.at_target(cx, i) { AT_TARGET } else { CAPTURING_PHASE };
        event.phase.set(cx, phase);
        invoke(cx, event, i, true, &mut wrapper);
    }
    for i in 0..len {
        let at_target = event.at_target(cx, i);
        if !at_target && !event.has(cx, BUBBLES) {
            continue;
        }
        let phase = if at_target { AT_TARGET } else { BUBBLING_PHASE };
        event.phase.set(cx, phase);
        invoke(cx, event, i, false, &mut wrapper);
    }
    // Цель после рассылки (Blink `WindowEventContext::Target`): видимая верхнему узлу пути,
    // в теневом дереве — `None`.
    // Событие узла `load` до окна не идёт и цели после рассылки не имеет.
    let after = if node.is_some() && event.is_type(cx, "load") {
        Some(None)
    } else {
        event.tree_at(cx, len).map(|t| if t.shadow { None } else { t.target.get(cx) })
    };
    if after.is_some() {
        event.target.set(cx, Some(target));
    }
    event.phase.set(cx, NONE);
    event.current_target.set(cx, None);
    event.flags.with(cx, |x| {
        *x &= !(DISPATCH | STOP_PROPAGATION | STOP_IMMEDIATE)
    });
    let ok = !event.has(cx, CANCELED);
    // Путь нужен поведению активации (как Blink `DispatchEventPostProcess`); `composedPath()`
    // без текущей цели уже пуст.
    if click {
        crate::activation::after_click(cx, event, node, activation, saved);
    }
    if let Some(after) = after {
        event.target.set(cx, after.map(Target::Node));
        if after.is_none() {
            event.related.set(cx, None);
        }
    }
    event.clear_path(cx);
    ok
}

/// Обёртка события последнего мира слушателя (`None` — мир без контекста создания колбэка).
type WrapperCache<'s> = Option<(Option<untra_js::WorldId>, JsObject<'s>)>;

/// Контекста исполнения у цели `current` нет (Blink `GetExecutionContext()` пуст или `ToScriptState`
/// пуст): документ кадра, чей кадр ушёл (`doc.window` сброшен, `Document::Shutdown`), документ
/// без окна и без окна-создателя, окно без кадра. У документа без окна контекст — окно-создатель
/// (`createHTMLDocument`, `DOMParser`, `new Document`, клон, `template`), оно могло уйти раньше.
fn target_context_gone<'s>(cx: &mut Scope<'s, '_>, current: Target<'s>) -> bool {
    let window = match current {
        Target::Window(w) => Some(w),
        Target::Node(n) => {
            let doc = Node::owner_document(n, cx).unwrap_or(n);
            match crate::node::execution_window(cx, doc) {
                Some(w) => Some(w),
                None => return true,
            }
        }
        _ => None,
    };
    window.is_some_and(|w| {
        let doc = w.document(cx);
        crate::node::window_of(cx, doc).is_none()
    })
}

/// DOM «invoke» для элемента пути `i` в фазе захвата (`capture`) или всплытия.
fn invoke<'s>(
    cx: &mut Scope<'s, '_>,
    event: Gc<'s, Event>,
    i: usize,
    capture: bool,
    wrapper: &mut WrapperCache<'s>,
) {
    if event.has(cx, STOP_PROPAGATION) {
        return;
    }
    let Some(current) = event.path_item(cx, i) else {
        return;
    };
    event.current_target.set(cx, Some(current));
    let mut in_shadow = false;
    if let Some(t) = event.tree_at(cx, i) {
        in_shadow = t.shadow;
        let seen = t.target.get(cx);
        event.target.set(cx, seen.map(Target::Node));
        if let Some(r) = t.related.get(cx) {
            event.related.set(cx, Some(Target::Node(r)));
        }
    }
    // Blink `NodeEventContext::HandleLocalEvents`: списки касаний — своей области; у окна
    // (`WindowEventContext`) и у недоверенного события остаются прежние.
    if event.kind == EventKind::Touch && event.has(cx, TRUSTED) && matches!(current, Target::Node(_)) {
        crate::touch::lists_at(cx, event, i);
    }
    // Снимок списка (DOM «clone»): номера слушателей этого типа и фазы.
    let ty = event.type_.get(cx);
    // Blink `HTMLFormElement::HandleLocalEvents`: `submit`/`reset` не своей цели форма-предок
    // при всплытии не получает и останавливает (вложенные формы, Chrome 157).
    if !capture && !event.at_target(cx, i) && matches!(current, Target::Node(n) if n.is_html_element("form")) && (ty == "submit" || ty == "reset") {
        event.set_flag(cx, STOP_PROPAGATION, true);
        return;
    }
    let Some(list) = current.listeners_opt(cx) else { return };
    let ids: Vec<u64> = (0..list.len(cx))
        .filter_map(|k| list.get(cx, k))
        .filter(|l| l.type_ == ty && l.capture == capture)
        .map(|l| l.id)
        .collect();
    if ids.is_empty() {
        return;
    }
    inner_invoke(cx, event, current, &ids, in_shadow, wrapper);
}

/// DOM «inner invoke»: слушатели снимка, ещё не снятые, по порядку.
fn inner_invoke<'s>(
    cx: &mut Scope<'s, '_>,
    event: Gc<'s, Event>,
    current: Target<'s>,
    ids: &[u64],
    in_shadow: bool,
    wrapper: &mut WrapperCache<'s>,
) {
    for &id in ids {
        let Some(list) = current.listeners_opt(cx) else { continue };
        let Some((at, l)) = by_id(cx, &list, id) else {
            continue;
        };
        if l.once {
            list.remove(cx, at);
        }
        // Blink `JSBasedEventListener::Invoke`: событие, привязанное к миру, слушателю чужого
        // мира не рассылается — до компиляции обработчика. Мир обработчика атрибута — главный
        // (`JSEventHandlerForContentAttribute::GetWorld`), остальных — realm создания колбэка.
        let world = if l.raw.with(cx, |r| r.is_some()) {
            Some(untra_js::WorldId::MAIN)
        } else {
            l.callback.get(cx).and_then(JsValue::as_object).and_then(|cb| untra_js::creation_world(cx, cb))
        };
        // Blink `JSBasedEventListener::Invoke`: `ToScriptState(контекст исполнения цели)` пуст у цели
        // со снятым окном — слушатель не вызывается, какого бы мира он ни был. Проверка у каждого
        // слушателя: кадр мог уйти во время рассылки (слушатель снял `iframe`).
        if target_context_gone(cx, current) || world.is_some_and(|w| !event.can_be_dispatched_in_world(cx, w)) {
            continue;
        }
        // HTML «inner invoke» → «the event handler processing algorithm», шаг 1: текущее
        // значение обработчика (сырой текст компилируется).
        compile_raw(cx, current, l);
        let Some(cb) = l.callback.get(cx).and_then(JsValue::as_object) else {
            continue;
        };
        // Blink `JSBasedEventListener::Invoke`: слушатель из снятого контекста (кадр удалён)
        // не вызывается.
        if cb.creation_context_detached(cx) {
            continue;
        }
        // Обёртка события — только когда есть кого вызвать; своя у мира слушателя (Blink
        // `JSBasedEventListener::Invoke`: `js_event` берётся для мира слушателя). Обёртка мира у
        // события одна (слот мира), поэтому смена мира без выделений возвращает прежний объект.
        let ev = match *wrapper {
            Some((w, ev)) if w == world => ev,
            _ => {
                // DOM «fire an event», шаг 2 (Blink `JSBasedEventListener::Invoke`,
                // js_based_event_listener.cc:119-166): обёртка — в realm цели, а не слушателя
                // (слушатель родителя на окне кадра), но в мире слушателя.
                let realm = match current {
                    Target::Window(_) | Target::Node(_) => current.window(cx).map(|w| untra_js::to_js_in(cx, w, cb)),
                    Target::Broadcast(b) => b.owner(cx).map(|w| untra_js::to_js_in(cx, w, cb)),
                    Target::Cookies(c) => c.owner(cx).map(|w| untra_js::to_js_in(cx, w, cb)),
                    _ => None,
                };
                let ev = untra_js::to_js_in(cx, event, realm.unwrap_or(cb));
                *wrapper = Some((world, ev));
                ev
            }
        };
        let this = current.to_js_in(cx, cb);
        // HTML «inner invoke», шаги 8–9: «global» — глобальный объект realm создания самого
        // объекта-колбэка (Blink `ToLocalDOMWindow(script_state_of_listener)`); не окно —
        // `window.event` не трогается (замены окном отправки нет).
        // Цель вызова в теневом дереве — `window.event` не меняется (DOM «invocation target in shadow tree»).
        let window = untra_js::creation_global(cx, cb).and_then(|g| g.downcast::<Window>()).filter(|_| !in_shadow);
        // HTML: на время вызова событие — «current event» окна (`window.event`).
        let prev = window.map(|w| w.swap_current_event(cx, Some(event)));
        if l.passive {
            event.set_flag(cx, IN_PASSIVE, true);
        }
        if let Some(name) = l.handler {
            call_handler(cx, event, current, name, cb, this, ev);
        } else {
            if !call_listener(cx, cb, this, ev) {
                event.set_flag(cx, LISTENERS_THREW, true);
            }
        }
        event.set_flag(cx, IN_PASSIVE, false);
        if let (Some(w), Some(prev)) = (window, prev) {
            w.swap_current_event(cx, prev);
        }
        if event.has(cx, STOP_IMMEDIATE) {
            break;
        }
    }
}

/// WebIDL «call a user object's operation» (`EventListener`): вызываемое — с
/// `this` = текущая цель, иначе `handleEvent` объекта с `this` = объект. `false` — бросило.
fn call_listener<'s>(
    cx: &mut Scope<'s, '_>,
    cb: JsObject<'s>,
    this: JsObject<'s>,
    ev: JsObject<'s>,
) -> bool {
    let (func, this) = match cb.as_function() {
        Some(f) => (f, this),
        None => match cb.get_caught(cx, "handleEvent") {
            Ok(f) => match f.as_function() {
                Some(f) => (f, cb),
                None => {
                    // WebIDL «call a user object's operation» шаг 10.2 (Blink
                    // `CallbackInvokeHelper::PrepareForCall`, callback_invoke_helper.cc:73):
                    // невызываемая операция — `TypeError`, сообщается как брошенное слушателем.
                    // Ошибка — в realm слушателя (`CallbackRelevantScriptState`,
                    // callback_invoke_helper.cc:62); снятый realm — в текущем.
                    const MSG: &str =
                        "Failed to execute 'handleEvent' on 'EventListener': The provided callback is not callable.";
                    let v = untra_js::with_context_of(cx, cb, |cx| Error::Type(MSG.into()).into_value(cx))
                        .unwrap_or_else(|| Error::Type(MSG.into()).into_value(cx));
                    if let Some(v) = v {
                        event_loop::report_exception(cx, v);
                    }
                    return false;
                }
            },
            Err(exc) => {
                // Как в Chrome: исключение геттера `handleEvent` сообщается и
                // не прерывает рассылку.
                event_loop::report_caught(cx, exc);
                return false;
            }
        },
    };
    if let Err(exc) = func.call_caught(cx, this.into(), &[ev.into()]) {
        // HTML «report an exception» с местом броска; рассылка продолжается,
        // как в Chrome.
        event_loop::report_caught(cx, exc);
        return false;
    }
    true
}

/// HTML «the event handler processing algorithm»: значение берётся в момент
/// вызова, невызываемое хранится, но не вызывается; `error` (`ErrorEvent`)
/// у окна и глобального объекта воркера — пять аргументов и отмена возвратом `true`; иначе — `false`.
/// `onbeforeunload` (`OnBeforeUnloadEventHandler`) — результат приводится к `DOMString?`
/// и событие не отменяет (`BeforeUnloadEvent` в срезе нет), как Blink
/// `JSEventHandler::InvokeInternal`.
fn call_handler<'s>(
    cx: &mut Scope<'s, '_>,
    event: Gc<'s, Event>,
    current: Target<'s>,
    name: &str,
    cb: JsObject<'s>,
    this: JsObject<'s>,
    ev: JsObject<'s>,
) {
    let Some(func) = cb.as_function() else { return };
    // HTML: `currentTarget` реализует `WindowOrWorkerGlobalScope` — окно или глобальный
    // объект воркера (`OnErrorEventHandler` в IDL обоих).
    let special = event.kind == EventKind::Error
        && matches!(current, Target::Window(_) | Target::Scope(_))
        && event.type_.with(cx, |t| t == "error");
    let r = if special {
        let e = event.error_info(cx);
        let error = ErrorEventMethods::<Dom>::error(event, cx);
        let args = [
            JsValue::string(cx, &e.message),
            JsValue::string(cx, &e.filename),
            JsValue::number(cx, f64::from(e.lineno)),
            JsValue::number(cx, f64::from(e.colno)),
            error,
        ];
        func.call_caught(cx, this.into(), &args)
    } else {
        func.call_caught(cx, this.into(), &[ev.into()])
    };
    match r {
        Ok(v) if name == "onbeforeunload" => {
            // WebIDL «invoke a callback function» шаг 13: `DOMString?`; ошибка преобразования
            // сообщается (Blink `V8ScriptRunner::ReportException`).
            if !v.is_null() && !v.is_undefined()
                && let Err(exc) = v.to_string(cx)
            {
                event_loop::report_exception(cx, exc);
            }
        }
        Ok(v) => {
            let want = special;
            if v.as_bool() == Some(want) {
                event.cancel(cx);
            }
        }
        Err(exc) => {
            event.set_flag(cx, LISTENERS_THREW, true);
            event_loop::report_caught(cx, exc);
        }
    }
}

/// HTML «fire an event»: новое доверенное `Event` рассылается у цели.
pub(crate) fn fire<'s>(cx: &mut Scope<'s, '_>, target: Target<'s>, type_: &str, bubbles: bool) {
    let init = EventInit {
        bubbles,
        cancelable: false,
        composed: false,
    };
    let event = Event::new(cx, EventKind::Event, type_.to_string(), &init, true);
    dispatch(cx, target, event, None);
}

/// Доверенный `ToggleEvent` (Blink `ToggleEvent::Create`): не всплывает; `source` — инициатор,
/// с ним событие составное (Blink `ShadowRootReferenceTarget`, stable в 157).
pub(crate) fn toggle_event<'s>(
    cx: &mut Scope<'s, '_>,
    type_: &str,
    cancelable: bool,
    old_state: &str,
    new_state: &str,
    source: Option<Gc<'s, Node>>,
) -> Gc<'s, Event> {
    let init = EventInit { bubbles: false, cancelable, composed: source.is_some() };
    let e = Event::new(cx, EventKind::Toggle, type_.to_string(), &init, true);
    let toggle = Info::Toggle { old_state: old_state.to_string(), new_state: new_state.to_string() };
    e.info.set(cx, Some(Box::new(toggle)));
    e.set_submitter(cx, source);
    e
}

/// Доверенный `CommandEvent` кнопки `source` (Blink `HTMLElement::HandleCommandForActivation`):
/// не всплывает, отменяемое, составное.
pub(crate) fn command_event<'s>(cx: &mut Scope<'s, '_>, command: &str, source: Gc<'s, Node>) -> Gc<'s, Event> {
    let init = EventInit { bubbles: false, cancelable: true, composed: true };
    let e = Event::new(cx, EventKind::Command, "command".to_string(), &init, true);
    e.info.set(cx, Some(Box::new(Info::Command { command: command.to_string() })));
    e.set_submitter(cx, Some(source));
    e
}

/// Blink `OfflineAudioContext::FireCompletionEvent`: `complete` (`OfflineAudioCompletionEvent`) с `renderedBuffer`.
pub(crate) fn fire_offline_completion<'s>(cx: &mut Scope<'s, '_>, target: Target<'s>, buffer: Gc<'s, crate::webaudio::Buffer>) {
    let init = EventInit {
        bubbles: false,
        cancelable: false,
        composed: false,
    };
    let event = Event::new(cx, EventKind::OfflineAudioCompletion, "complete".to_string(), &init, true);
    event.set_rendered_buffer(cx, Some(buffer));
    dispatch(cx, target, event, None);
}

/// XHR «fire a progress event»: `ProgressEvent` `type_` (не всплывает, не
/// отменяется); `lengthComputable` — `total` не 0.
pub(crate) fn fire_progress<'s>(cx: &mut Scope<'s, '_>, target: Target<'s>, type_: &str, loaded: u64, total: u64) {
    fire_progress_as(cx, target, type_, total != 0, loaded, total);
}

/// `ProgressEvent` `type_` с заданным `lengthComputable` (Blink `ProgressEvent::Create`).
pub(crate) fn fire_progress_as<'s>(
    cx: &mut Scope<'s, '_>,
    target: Target<'s>,
    type_: &str,
    length_computable: bool,
    loaded: u64,
    total: u64,
) {
    let init = EventInit {
        bubbles: false,
        cancelable: false,
        composed: false,
    };
    let event = Event::new(cx, EventKind::Progress, type_.to_string(), &init, true);
    let ui = UiData {
        length_computable,
        loaded: loaded as f64,
        total: total as f64,
        ..UiData::default()
    };
    event.set_ui(cx, ui);
    dispatch(cx, target, event, None);
}

/// HTML «update document for history step application» (навигация к фрагменту):
/// задачей `DomManipulation` — `hashchange` (`HashChangeEvent`, не всплывает, не
/// отменяется) на окне с прежним и новым URL.
pub(crate) fn queue_hashchange<'s>(
    cx: &mut Scope<'s, '_>,
    w: Gc<'s, Window>,
    old_url: String,
    new_url: String,
) {
    let window = Root::new(w);
    post_task(cx, TaskSource::DomManipulation, move |cx| {
        let w = window.get(cx);
        let init = EventInit {
            bubbles: false,
            cancelable: false,
            composed: false,
        };
        let event = Event::new(cx, EventKind::HashChange, "hashchange".into(), &init, true);
        event.set_hash_change(cx, old_url, new_url);
        dispatch(cx, Target::Window(w), event, None);
        Ok(())
    });
}

/// HTML «update document for history step application»: `popstate`
/// (`PopStateEvent`, не всплывает, не отменяется) на окне сразу, `state` — состояние
/// записи истории.
pub(crate) fn fire_popstate<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, state: Gc<'s, crate::history::EventState>) {
    let init = EventInit {
        bubbles: false,
        cancelable: false,
        composed: false,
    };
    let event = Event::new(cx, EventKind::PopState, "popstate".into(), &init, true);
    event.entry_state.set(cx, Some(state));
    event.info.set(
        cx,
        Some(Box::new(Info::PopState {
            has_ua_visual_transition: false,
        })),
    );
    dispatch(cx, Target::Window(w), event, None);
}

/// HTML «fire an event» на окне с «legacy target override» (`load`):
/// `target` — документ окна.
pub(crate) fn fire_with_document_target<'s>(
    cx: &mut Scope<'s, '_>,
    w: Gc<'s, Window>,
    type_: &str,
) {
    let doc = w.document(cx);
    let init = EventInit {
        bubbles: false,
        cancelable: false,
        composed: false,
    };
    let event = Event::new(cx, EventKind::Event, type_.to_string(), &init, true);
    dispatch(cx, Target::Window(w), event, Some(Target::Node(doc)));
}

/// HTML «unload a document»: `pagehide` (`PageTransitionEvent`, всплывает, отменяется,
/// `persisted` — нет) на окне с «legacy target override» — документом.
pub(crate) fn fire_pagehide<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let doc = w.document(cx);
    let init = EventInit {
        bubbles: true,
        cancelable: true,
        composed: false,
    };
    let event = Event::new(cx, EventKind::PageTransition, "pagehide".into(), &init, true);
    event.set_ui(cx, UiData::default());
    dispatch(cx, Target::Window(w), event, Some(Target::Node(doc)));
}

/// Blink `LocalDOMWindow::FrameDestroyed`: при снятии кадра слушатели (и обработчики `on…`)
/// всех узлов документа и окна снимаются; поставленные после — остаются.
pub(crate) fn remove_all_listeners<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    fn clear<'s>(cx: &mut Scope<'s, '_>, t: Target<'s>) {
        if let Some(l) = t.listeners_opt(cx) {
            while let Some(i) = l.len(cx).checked_sub(1) {
                l.remove(cx, i);
            }
        }
    }
    let doc = w.document(cx);
    let mut cur = Some(doc);
    while let Some(n) = cur {
        clear(cx, Target::Node(n));
        cur = crate::node::next_in_tree(cx, n, doc);
    }
    clear(cx, Target::Window(w));
}

/// HTML «unload a document» (Blink `Document::DispatchUnloadEvents`): `unload` (не всплывает,
/// не отменяется) на окне с целью-документом.
pub(crate) fn fire_unload<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let doc = w.document(cx);
    let init = EventInit {
        bubbles: false,
        cancelable: false,
        composed: false,
    };
    let event = Event::new(cx, EventKind::Event, "unload".into(), &init, true);
    dispatch(cx, Target::Window(w), event, Some(Target::Node(doc)));
}

// ---------- привязки ----------

impl EventMethods<Dom> for Event {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        type_: String,
        init: EventInit,
    ) -> Fallible<Gc<'s, Self>> {
        Ok(Event::new(cx, EventKind::Event, type_, &init, false))
    }
    fn type_<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.type_.get(cx)
    }
    fn target<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<AnyGc<'s>> {
        this.target.get(cx).map(Target::any)
    }
    fn src_element<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<AnyGc<'s>> {
        this.target.get(cx).map(Target::any)
    }
    fn current_target<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<AnyGc<'s>> {
        this.current_target.get(cx).map(Target::any)
    }
    /// Blink `Event::composedPath` (event.cc:327): путь, пока идёт рассылка (есть текущая
    /// цель), без узлов закрытых корней, невидимых текущей цели; у окна — путь верхнего узла;
    /// у прочих целей не-узлов (IDB, XHR, `AbortSignal`, окно без узлов) — только текущая цель
    /// (`ComposedPathReturnTargetBeingDispatched`, stable).
    fn composed_path<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<AnyGc<'s>> {
        let Some(current) = this.current_target.get(cx) else {
            return Vec::new();
        };
        let nodes = this.path_nodes.len(cx);
        match current {
            Target::Node(_) => {}
            Target::Window(_) if nodes > 0 => {}
            other => return vec![other.any()],
        }
        // Номер текущей цели; окно видит то же, что верхний узел.
        let from = match this.current_target.get(cx) {
            Some(Target::Node(c)) => (0..nodes).find(|&i| this.path_nodes.get(cx, i).is_some_and(|n| Gc::ptr_eq(n, c))),
            _ => nodes.checked_sub(1),
        };
        let scopes = this.scopes.get(cx).zip(from);
        (0..this.path_len(cx))
            .filter(|&i| i >= nodes || scopes.is_none_or(|(s, from)| s.visible(cx, i, from)))
            .collect::<Vec<_>>()
            .into_iter()
            .filter_map(|i| this.path_item(cx, i))
            .map(Target::any)
            .collect()
    }
    fn event_phase<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u16 {
        u16::from(this.phase.get(cx))
    }
    fn stop_propagation<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        this.set_flag(cx, STOP_PROPAGATION, true);
    }
    fn stop_immediate_propagation<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        this.set_flag(cx, STOP_PROPAGATION | STOP_IMMEDIATE, true);
    }
    fn cancel_bubble<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.has(cx, STOP_PROPAGATION)
    }
    /// DOM: `true` — флаг «stop propagation», `false` — ничего.
    fn set_cancel_bubble<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: bool) {
        if value {
            this.set_flag(cx, STOP_PROPAGATION, true);
        }
    }
    fn bubbles<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.has(cx, BUBBLES)
    }
    fn cancelable<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.has(cx, CANCELABLE)
    }
    fn prevent_default<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        this.cancel(cx);
        if this.kind == EventKind::Touch && !this.has(cx, CANCELABLE) {
            let type_ = this.type_.with(cx, |t| t.clone());
            crate::touch::prevent_ignored(&type_);
        }
    }
    fn default_prevented<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.has(cx, CANCELED)
    }
    fn return_value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        !this.has(cx, CANCELED)
    }
    /// DOM: `false` — «set the canceled flag», `true` — ничего.
    fn set_return_value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: bool) {
        if !value {
            this.cancel(cx);
        }
    }
    fn composed<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.has(cx, COMPOSED)
    }
    fn is_trusted<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.has(cx, TRUSTED)
    }
    fn time_stamp<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f64 {
        this.time_stamp
    }
    fn init_event<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        bubbles: bool,
        cancelable: bool,
    ) {
        this.init(cx, type_, bubbles, cancelable);
    }
}

/// Значение создано в другом мире JS: текущему его отдавать нельзя.
fn from_other_world<'s>(cx: &mut Scope<'s, '_>, v: JsValue<'s>) -> bool {
    let world = untra_js::current_world(cx);
    v.as_object().and_then(|o| untra_js::creation_world(cx, o)).is_some_and(|w| w != world)
}

/// Значение для текущего мира (Blink `WorldSafeV8ReferenceInternal::ToWorldSafeValue`): примитив и
/// объект своего мира — как есть, объект чужого — новый клон в текущем realm при каждом чтении;
/// не клонируется (функция, узел, бросивший геттер) — `null` без исключения.
pub(crate) fn world_safe_value<'s>(cx: &mut Scope<'s, '_>, v: JsValue<'s>) -> JsValue<'s> {
    if !from_other_world(cx, v) {
        return v;
    }
    match Serialized::serialize_swallow(cx, v) {
        Some(s) => s.deserialize(cx),
        None => JsValue::null(cx),
    }
}

impl CustomEventMethods<Dom> for Event {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        type_: String,
        init: CustomEventInit<'s>,
    ) -> Fallible<Gc<'s, Self>> {
        let e = Event::new(cx, EventKind::Custom, type_, &init.base, false);
        e.value.set(cx, Some(init.detail));
        Ok(e)
    }
    /// Blink `CustomEvent::detail`: чужому миру — клон (`GetAcrossWorld`).
    fn detail<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsValue<'s> {
        match this.value.get(cx) {
            Some(v) => world_safe_value(cx, v),
            None => JsValue::null(cx),
        }
    }
    fn init_custom_event<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        bubbles: bool,
        cancelable: bool,
        detail: JsValue<'s>,
    ) {
        if this.init(cx, type_, bubbles, cancelable) {
            this.value.set(cx, Some(detail));
        }
    }
}

impl ErrorEventMethods<Dom> for Event {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        type_: String,
        init: ErrorEventInit<'s>,
    ) -> Fallible<Gc<'s, Self>> {
        let e = Event::new(cx, EventKind::Error, type_, &init.base, false);
        let world = Some(untra_js::current_world(cx));
        e.set_error_info(
            cx,
            ErrorInfo {
                message: init.message,
                filename: init.filename,
                lineno: init.lineno,
                colno: init.colno,
                world,
            },
        );
        // Chrome 157: без члена и с `undefined` — `undefined`, `null` — `null`.
        e.value.set(cx, init.error);
        Ok(e)
    }
    fn message<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.error_info(cx).message
    }
    fn filename<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.error_info(cx).filename
    }
    fn lineno<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        this.error_info(cx).lineno
    }
    fn colno<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        this.error_info(cx).colno
    }
    /// Нет значения — `undefined` (Chrome 157: `new ErrorEvent('x').error`, `throw undefined`).
    fn error<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsValue<'s> {
        // Blink `ErrorEvent::error`: из чужого мира — `null` (исключение мира не утекает).
        let world = untra_js::current_world(cx);
        if !this.can_be_dispatched_in_world(cx, world) {
            return JsValue::null(cx);
        }
        match this.value.get(cx) {
            // `navigateerror` главного мира может нести отказ обработчика другого мира.
            Some(v) => world_safe_value(cx, v),
            None => JsValue::undefined(cx),
        }
    }
}

/// `CloseEvent` (HTML §9.3.4, Blink `close_event.h`): поля словаря, отсутствующие — `false`, `0`, `""`.
impl CloseEventMethods<Dom> for Event {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, type_: String, init: CloseEventInit) -> Fallible<Gc<'s, Self>> {
        let e = Event::new(cx, EventKind::Close, type_, &init.base, false);
        let info = Info::Close {
            was_clean: init.was_clean.unwrap_or_default(),
            code: init.code.unwrap_or_default(),
            reason: init.reason.unwrap_or_default(),
        };
        e.info.set(cx, Some(Box::new(info)));
        Ok(e)
    }
    fn was_clean<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.close_info(cx).0
    }
    fn code<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u16 {
        this.close_info(cx).1
    }
    fn reason<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.close_info(cx).2
    }
}

impl untra_bindings::IDBVersionChangeEventMethods<Dom> for Event {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        type_: String,
        init: untra_bindings::IDBVersionChangeEventInit,
    ) -> Fallible<Gc<'s, Self>> {
        let e = Event::new(cx, EventKind::IdbVersionChange, type_, &init.base, false);
        let info = Info::IdbVersion {
            old: init.old_version,
            new: init.new_version,
            data_loss: matches!(init.data_loss, untra_bindings::IDBDataLossAmount::Total),
        };
        e.info.set(cx, Some(Box::new(info)));
        Ok(e)
    }
    fn old_version<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u64 {
        this.idb_version_info(cx).0
    }
    fn new_version<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<u64> {
        this.idb_version_info(cx).1
    }
    fn data_loss<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> untra_bindings::IDBDataLossAmount {
        if this.idb_version_info(cx).2 { untra_bindings::IDBDataLossAmount::Total } else { untra_bindings::IDBDataLossAmount::None }
    }
    /// Blink `dataLossMessage`: словарь его не задаёт, доверенные события — пустая строка.
    fn data_loss_message<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        String::new()
    }
}

impl HashChangeEventMethods<Dom> for Event {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        type_: String,
        init: HashChangeEventInit,
    ) -> Fallible<Gc<'s, Self>> {
        let e = Event::new(cx, EventKind::HashChange, type_, &init.base, false);
        let old_url = init.old_url.unwrap_or_default();
        let new_url = init.new_url.unwrap_or_default();
        e.set_hash_change(cx, old_url, new_url);
        Ok(e)
    }
    fn old_url<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.hash_change(cx).0
    }
    fn new_url<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.hash_change(cx).1
    }
}

/// `AnimationPlaybackEvent` (Web Animations §6.8): времена — миллисекунды, `CSSNumericValue` или `null`.
impl AnimationPlaybackEventMethods<Dom> for Event {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        type_: String,
        init: AnimationPlaybackEventInit<'s, Dom>,
    ) -> Fallible<Gc<'s, Self>> {
        let e = Event::new(cx, EventKind::AnimationPlayback, type_, &init.base, false);
        e.set_animation_times(cx, init.current_time, init.timeline_time);
        Ok(e)
    }
    fn current_time<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Numberish<'s>> {
        this.times.get(cx)?.current.get(cx)
    }
    fn timeline_time<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Numberish<'s>> {
        this.times.get(cx)?.timeline.get(cx)
    }
}

/// `MediaQueryListEvent` (CSSOM View §4.2, Blink `MediaQueryListEvent`): у события списка
/// `media` и `matches` — живые значения списка, у созданного скриптом — из словаря.
impl MediaQueryListEventMethods<Dom> for Event {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        type_: String,
        init: MediaQueryListEventInit,
    ) -> Fallible<Gc<'s, Self>> {
        let e = Event::new(cx, EventKind::MediaQueryList, type_, &init.base, false);
        e.info.set(cx, Some(Box::new(Info::MediaQuery { media: init.media, matches: init.matches })));
        Ok(e)
    }
    fn media<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        if let Some(Target::Mql(l)) = this.related.get(cx) {
            return l.media_text();
        }
        this.info.with(cx, |i| match i.as_deref() {
            Some(Info::MediaQuery { media, .. }) => media.clone(),
            _ => String::new(),
        })
    }
    fn matches<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        if let Some(Target::Mql(l)) = this.related.get(cx) {
            return MediaQueryList::current_matches(l, cx);
        }
        this.info.with(cx, |i| matches!(i.as_deref(), Some(Info::MediaQuery { matches: true, .. })))
    }
}

/// `ToggleEvent` (HTML §8.1.8.3, Blink `ToggleEvent`): состояния — из словаря, `source` — он же
/// цель-спутник события (`relatedTarget` Blink, toggle_event.cc:30,46-47).
impl ToggleEventMethods<Dom> for Event {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        type_: String,
        init: ToggleEventInit<'s, Dom>,
    ) -> Fallible<Gc<'s, Self>> {
        let e = Event::new(cx, EventKind::Toggle, type_, &init.base, false);
        let toggle = Info::Toggle { old_state: init.old_state, new_state: init.new_state };
        e.info.set(cx, Some(Box::new(toggle)));
        e.set_submitter(cx, init.source);
        Ok(e)
    }
    fn old_state<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.toggle_state(cx).0
    }
    fn new_state<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.toggle_state(cx).1
    }
    fn source<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        this.retargeted_source(cx)
    }
}

/// `CommandEvent` (HTML «CommandEvent», Blink `CommandEvent`).
impl CommandEventMethods<Dom> for Event {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        type_: String,
        init: CommandEventInit<'s, Dom>,
    ) -> Fallible<Gc<'s, Self>> {
        let e = Event::new(cx, EventKind::Command, type_, &init.base, false);
        e.info.set(cx, Some(Box::new(Info::Command { command: init.command })));
        e.set_submitter(cx, init.source);
        Ok(e)
    }
    fn source<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        this.retargeted_source(cx)
    }
    fn command<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.info.with(cx, |e| match e.as_deref() {
            Some(Info::Command { command }) => command.clone(),
            _ => String::new(),
        })
    }
}

/// `TaskPriorityChangeEvent` (Prioritized Task Scheduling, Blink `TaskPriorityChangeEvent`).
impl TaskPriorityChangeEventMethods<Dom> for Event {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        type_: String,
        init: TaskPriorityChangeEventInit,
    ) -> Fallible<Gc<'s, Self>> {
        let e = Event::new(cx, EventKind::TaskPriorityChange, type_, &init.base, false);
        e.info.set(cx, Some(Box::new(Info::TaskPriorityChange(init.previous_priority))));
        Ok(e)
    }
    fn previous_priority<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> TaskPriority {
        this.info.with(cx, |e| match e.as_deref() {
            Some(Info::TaskPriorityChange(p)) => *p,
            _ => TaskPriority::UserVisible,
        })
    }
}

/// `CookieChangeEvent` (Cookie Store API, Blink `cookie_change_event.cc`): отсутствующий список — пустой.
impl CookieChangeEventMethods<Dom> for Event {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, type_: String, init: CookieChangeEventInit) -> Fallible<Gc<'s, Self>> {
        let e = Event::new(cx, EventKind::CookieChange, type_, &init.base, false);
        let info = Info::CookieChange {
            changed: init.changed.unwrap_or_default(),
            deleted: init.deleted.unwrap_or_default(),
        };
        e.info.set(cx, Some(Box::new(info)));
        Ok(e)
    }
    fn changed<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<CookieListItem> {
        this.info.with(cx, |e| match e.as_deref() {
            Some(Info::CookieChange { changed, .. }) => changed.clone(),
            _ => Vec::new(),
        })
    }
    fn deleted<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<CookieListItem> {
        this.info.with(cx, |e| match e.as_deref() {
            Some(Info::CookieChange { deleted, .. }) => deleted.clone(),
            _ => Vec::new(),
        })
    }
}

/// `FontFaceSetLoadEvent` (CSS Font Loading §3.1, Blink `FontFaceSetLoadEvent`).
impl FontFaceSetLoadEventMethods<Dom> for Event {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, type_: String, init: FontFaceSetLoadEventInit<'s>) -> Fallible<Gc<'s, Self>> {
        let e = Event::new(cx, EventKind::FontFaceSetLoad, type_, &init.base, false);
        for f in init.fontfaces.iter().filter_map(|a| a.downcast::<crate::FontFace>()) {
            e.push_font_face(cx, f);
        }
        Ok(e)
    }
    fn fontfaces<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<AnyGc<'s>> {
        let Some(l) = this.font_faces.get(cx) else { return Vec::new() };
        (0..l.list.len(cx)).filter_map(|i| l.list.get(cx, i)).map(AnyGc::from).collect()
    }
}

/// `RTCPeerConnectionIceEvent` (webrtc-pc §4.8.2, Blink `RTCPeerConnectionIceEvent`): кандидат —
/// в `value`; у события конца сбора (`webrtc.rs`) — `null`.
impl RTCPeerConnectionIceEventMethods<Dom> for Event {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        type_: String,
        init: RTCPeerConnectionIceEventInit<'s, Dom>,
    ) -> Fallible<Gc<'s, Self>> {
        let e = Event::new(cx, EventKind::RtcIce, type_, &init.base, false);
        e.ice_candidate.set(cx, init.candidate.flatten());
        Ok(e)
    }
    fn candidate<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, crate::webrtc::IceCandidate>> {
        this.ice_candidate.get(cx)
    }
}

/// Доверенное `icecandidate` (Blink `RTCPeerConnectionIceEvent::Create(nullptr)`): конец сбора.
pub(crate) fn rtc_ice_event<'s>(cx: &mut Scope<'s, '_>) -> Gc<'s, Event> {
    let init = EventInit { bubbles: false, cancelable: false, composed: false };
    Event::new(cx, EventKind::RtcIce, "icecandidate".into(), &init, true)
}

impl PopStateEventMethods<Dom> for Event {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        type_: String,
        init: PopStateEventInit<'s>,
    ) -> Fallible<Gc<'s, Self>> {
        let e = Event::new(cx, EventKind::PopState, type_, &init.base, false);
        e.value.set(cx, Some(init.state));
        e.info.set(
            cx,
            Some(Box::new(Info::PopState {
                has_ua_visual_transition: init.has_ua_visual_transition,
            })),
        );
        Ok(e)
    }
    /// Blink `PopStateEvent::state`: значение словаря (чужому миру — клон, по умолчанию `null`)
    /// или состояние записи истории.
    fn state<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsValue<'s>> {
        if let Some(s) = this.entry_state.get(cx) {
            return Ok(s.read(cx));
        }
        Ok(match this.value.get(cx) {
            Some(v) => world_safe_value(cx, v),
            None => JsValue::null(cx),
        })
    }
    /// Blink `PopStateEvent::IsStateDirty`: всегда `false` — первое прочитанное `state` остаётся
    /// на обёртке.
    fn is_state_dirty<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        false
    }
    /// Перехода с анимацией агента нет: у событий истории — `false`.
    fn has_ua_visual_transition<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.info.with(cx, |i| {
            matches!(
                i.as_deref(),
                Some(Info::PopState {
                    has_ua_visual_transition: true
                })
            )
        })
    }
}

impl PromiseRejectionEventMethods<Dom> for Event {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        type_: String,
        init: PromiseRejectionEventInit<'s>,
    ) -> Fallible<Gc<'s, Self>> {
        let e = Event::new(cx, EventKind::PromiseRejection, type_, &init.base, false);
        e.promise.set(cx, Some(init.promise.into()));
        e.value.set(cx, init.reason);
        Ok(e)
    }
    fn promise<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsObject<'s> {
        this.promise
            .get(cx)
            .and_then(JsValue::as_object)
            .expect("у PromiseRejectionEvent есть промис")
    }
    /// Нет значения или мир чужой — `undefined` (Blink `PromiseRejectionEvent::reason`).
    fn reason<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsValue<'s> {
        let world = untra_js::current_world(cx);
        if !this.can_be_dispatched_in_world(cx, world) {
            return JsValue::undefined(cx);
        }
        match this.value.get(cx) {
            Some(v) => v,
            None => JsValue::undefined(cx),
        }
    }
}

// ---------- ошибки и отклонённые промисы (HTML) ----------

/// Неперехваченное исключение для HTML «report an exception».
pub struct ErrorReport<'s> {
    /// Текст V8 (`Uncaught Error: …`) — `ErrorEvent.message`, как в Chrome.
    pub message: String,
    pub filename: String,
    pub lineno: u32,
    /// С 1, как `colno` Chrome.
    pub colno: u32,
    pub error: JsValue<'s>,
}

/// HTML «report an exception»: событие `error` (`ErrorEvent`, отменяемое) на
/// окне текущего контекста. Возврат `true` — не отменено (сообщить в
/// консоль). Ошибка во время рассылки `error` (HTML «in error reporting
/// mode») — сразу `true`, без нового события.
pub fn report_error<'s>(cx: &mut Scope<'s, '_>, r: &ErrorReport<'s>) -> bool {
    if let Some(scope) = crate::worker::current_scope(cx) {
        return crate::worker::report_in_worker(cx, scope, r);
    }
    let Some(w) = current_window(cx) else {
        return true;
    };
    if w.error_reporting(cx) {
        return true;
    }
    let e = error_event(cx, r);
    w.set_error_reporting(cx, true);
    let not_canceled = dispatch(cx, Target::Window(w), e, None);
    w.set_error_reporting(cx, false);
    not_canceled
}

/// Доверенное отменяемое `error` (`ErrorEvent`) отчёта об исключении.
pub(crate) fn error_event<'s>(cx: &mut Scope<'s, '_>, r: &ErrorReport<'s>) -> Gc<'s, Event> {
    let init = EventInit {
        bubbles: false,
        cancelable: true,
        composed: false,
    };
    let e = Event::new(cx, EventKind::Error, "error".into(), &init, true);
    let world = Some(untra_js::current_world(cx));
    e.set_error_info(
        cx,
        ErrorInfo {
            message: r.message.clone(),
            filename: r.filename.clone(),
            lineno: r.lineno,
            colno: r.colno,
            world,
        },
    );
    // Брошенное значение как есть: `throw undefined` — `undefined`, `throw null` — `null`.
    e.value.set(cx, Some(r.error));
    e
}

/// Доверенное простое событие (`Event`).
pub(crate) fn simple_event<'s>(cx: &mut Scope<'s, '_>, type_: &str, bubbles: bool, cancelable: bool) -> Gc<'s, Event> {
    let init = EventInit { bubbles, cancelable, composed: false };
    Event::new(cx, EventKind::Event, type_.to_string(), &init, true)
}

/// HTML «notify about rejected promises»: `unhandledrejection` (отменяемое;
/// возврат `true` — не отменено, сообщить в консоль) или `rejectionhandled`
/// на окне или глобальном объекте воркера текущего контекста.
pub fn report_rejection<'s>(
    cx: &mut Scope<'s, '_>,
    kind: RejectionKind,
    promise: JsObject<'s>,
    reason: JsValue<'s>,
) -> bool {
    // Окно или глобальный объект воркера текущего контекста (HTML: у любого глобального).
    let target = match crate::worker::current_scope(cx) {
        Some(scope) => Target::Scope(scope),
        None => match current_window(cx) {
            Some(w) => Target::Window(w),
            None => return true,
        },
    };
    let (type_, cancelable) = match kind {
        RejectionKind::Unhandled => ("unhandledrejection", true),
        RejectionKind::Handled => ("rejectionhandled", false),
    };
    let init = EventInit {
        bubbles: false,
        cancelable,
        composed: false,
    };
    let e = Event::new(cx, EventKind::PromiseRejection, type_.into(), &init, true);
    e.promise.set(cx, Some(promise.into()));
    e.value.set(cx, Some(reason));
    dispatch(cx, target, e, None)
}

impl Event {
    /// Событие `message`/`messageerror` доставки (HTML «fire an event named message
    /// using MessageEvent»): доверенное, не всплывает, не отменяется.
    pub(crate) fn message<'s>(
        cx: &mut Scope<'s, '_>,
        type_: &str,
        data: JsValue<'s>,
        origin: String,
        source: Option<Target<'s>>,
        ports: Option<&MemberVec<MessagePort>>,
    ) -> Gc<'s, Event> {
        let init = EventInit { bubbles: false, cancelable: false, composed: false };
        let e = Event::new(cx, EventKind::Message, type_.to_string(), &init, true);
        e.value.set(cx, Some(data));
        e.set_message(cx, origin, String::new(), source);
        for i in 0..ports.map_or(0, |l| l.len(cx)) {
            if let Some(p) = ports.and_then(|l| l.get(cx, i)) {
                e.ports.push(cx, p);
            }
        }
        e
    }

    /// Сообщение, из которого событие получило `data`.
    pub(crate) fn set_received<'s>(&self, cx: &mut Scope<'s, '_>, msg: Gc<'s, crate::messaging::Message>) {
        self.received.set(cx, Some(msg));
    }

    /// Blink `EventSource::OnMessageEvent`: `MessageEvent` с `origin` потока и `lastEventId`.
    pub(crate) fn event_source_message<'s>(
        cx: &mut Scope<'s, '_>,
        type_: &str,
        data: JsValue<'s>,
        origin: String,
        last_event_id: String,
    ) -> Gc<'s, Event> {
        let init = EventInit { bubbles: false, cancelable: false, composed: false };
        let e = Event::new(cx, EventKind::Message, type_.to_string(), &init, true);
        e.value.set(cx, Some(data));
        e.set_message(cx, origin, last_event_id, None);
        e
    }

    fn set_message<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        origin: String,
        last_event_id: String,
        source: Option<Target<'s>>,
    ) {
        self.info.set(cx, Some(Box::new(Info::Message { origin, last_event_id })));
        self.related.set(cx, source);
        while !self.ports.is_empty(cx) {
            self.ports.remove(cx, self.ports.len(cx) - 1);
        }
    }

    fn push_ports<'s>(&self, cx: &mut Scope<'s, '_>, ports: &[AnyGc<'s>]) {
        for p in ports.iter().filter_map(|a| a.downcast::<MessagePort>()) {
            self.ports.push(cx, p);
        }
    }

    fn message_info<R>(&self, cx: &mut Scope<'_, '_>, f: impl FnOnce(&str, &str) -> R) -> R {
        self.info.with(cx, |i| match i.as_deref() {
            Some(Info::Message { origin, last_event_id }) => f(origin, last_event_id),
            _ => f("", ""),
        })
    }
}

impl MessageEventMethods<Dom> for Event {
    /// Blink `MessageEvent::Create`: `source` — окно или порт, иначе `TypeError`;
    /// `origin` — заданная строка как есть.
    fn constructor<'s>(cx: &mut Scope<'s, '_>, type_: String, init: MessageEventInit<'s, Dom>) -> Fallible<Gc<'s, Self>> {
        let source = match init.source {
            None => None,
            Some(a) => match Target::from_any(a) {
                Some(t @ (Target::Window(_) | Target::Port(_))) => Some(t),
                _ => {
                    return Err(Error::Type(
                        "The optional 'source' property is neither a Window nor MessagePort.".into(),
                    ));
                }
            },
        };
        let e = Event::new(cx, EventKind::Message, type_, &init.base, false);
        // Blink: `undefined` и `null` словаря — нет данных (`data` — `null`).
        if !init.data.is_null() && !init.data.is_undefined() {
            e.value.set(cx, Some(init.data));
        }
        e.set_message(cx, init.origin, init.last_event_id, source);
        e.push_ports(cx, &init.ports);
        Ok(e)
    }
    /// Нет данных — `null`; `undefined` из порта остаётся `undefined`. Blink `MessageEvent::data`:
    /// чтение снимает `is_data_dirty_`; другой мир читает своё значение из принятого сообщения,
    /// данные страницы получает клоном.
    fn data<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsValue<'s> {
        this.set_flag(cx, DATA_DIRTY, false);
        let Some(v) = this.value.get(cx) else {
            return JsValue::null(cx);
        };
        if from_other_world(cx, v)
            && let Some(own) = this.received.get(cx).and_then(|m| m.read_again(cx))
        {
            return own;
        }
        world_safe_value(cx, v)
    }
    fn origin<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.message_info(cx, |o, _| o.to_string())
    }
    fn last_event_id<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.message_info(cx, |_, l| l.to_string())
    }
    fn source<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<AnyGc<'s>> {
        this.related(cx)
    }
    /// Blink `MessageEvent::IsDataDirty`.
    fn is_data_dirty<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.has(cx, DATA_DIRTY)
    }
    /// Blink `MessageEvent::ports`: копия списка, чтение снимает `is_ports_dirty_`.
    fn ports<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<AnyGc<'s>> {
        this.set_flag(cx, PORTS_DIRTY, false);
        (0..this.ports.len(cx)).filter_map(|i| this.ports.get(cx, i)).map(AnyGc::from).collect()
    }
    /// Blink `MessageEvent::isPortsDirty`.
    fn is_ports_dirty<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.has(cx, PORTS_DIRTY)
    }
    /// Blink `MessageEvent::initMessageEvent`: во время рассылки — ничего; данные и порты —
    /// новые (`is_data_dirty_`, `is_ports_dirty_`).
    #[allow(clippy::too_many_arguments)]
    fn init_message_event<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        bubbles: bool,
        cancelable: bool,
        data: JsValue<'s>,
        origin: String,
        last_event_id: String,
        source: Option<AnyGc<'s>>,
        ports: Vec<AnyGc<'s>>,
    ) {
        if !this.init(cx, type_, bubbles, cancelable) {
            return;
        }
        this.value.set(cx, Some(data));
        this.received.set(cx, None);
        this.set_message(cx, origin, last_event_id, source.and_then(Target::from_any));
        this.push_ports(cx, &ports);
        this.set_flag(cx, DATA_DIRTY | PORTS_DIRTY, true);
    }
}
