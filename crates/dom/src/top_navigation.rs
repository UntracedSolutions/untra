//! Навигация окна верхнего уровня, начатая страницей (Blink `LocalFrame::Navigate` →
//! `FrameLoader::StartNavigation` → `LocalFrameClient::BeginNavigation`; новое окно —
//! `FrameTree::FindOrCreateFrameForNavigation`/`CreateNewWindow`). Источники — `Location`
//! (`href`, `assign`, `replace`, сеттеры частей, `reload`), `history.go(0)`, переход по ссылке
//! `a`/`area` и отправка формы. Загрузки здесь нет: запрос (последний выигрывает — как
//! `FrameLoader` отменяет прежнюю навигацию) получает хозяин окна ([`TopNavigationHost`],
//! ставит `untra-page`), исполняет его верхний крейт по возврате в цикл; скрипт после запроса
//! продолжает работать.

use crate::Window;
use crate::frames::FormPost;
use crate::window_features::WindowFeatures;
use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::{Rc, Weak};
use untra_js::{Gc, Scope};
use untra_url::Url;

/// Хозяин навигации окна верхнего уровня (`untra-page`).
pub trait TopNavigationHost {
    /// Запрос навигации; новый заменяет прежний, ещё не исполненный.
    fn request(&self, nav: TopNavigation);
    /// Сообщение консоли об отказе (Blink `LocalDOMWindow::PrintErrorMessage`,
    /// `AddConsoleMessage(kError)`): уровень `error`, источник `source`.
    fn console_error(&self, source: crate::ConsoleSource, message: String);
}

thread_local! {
    static HOST: RefCell<Option<Weak<dyn TopNavigationHost>>> = const { RefCell::new(None) };
}

/// Хозяин навигации окна верхнего уровня страницы потока (как [`crate::set_frame_host`]: на
/// потоке одна страница; `dom` держит слабо). `None` — снять.
pub fn set_top_navigation_host(host: Option<&Rc<dyn TopNavigationHost>>) {
    HOST.with_borrow_mut(|h| *h = host.map(Rc::downgrade));
}

fn host() -> Option<Rc<dyn TopNavigationHost>> {
    HOST.with_borrow(|h| h.as_ref().and_then(Weak::upgrade))
}

/// Как навигация обходится с историей (Blink `WebFrameLoadType`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavigationHandling {
    /// Новая запись (`kStandard`).
    Push,
    /// Замена записи (`kReplaceCurrentItem`).
    Replace,
    /// Перезагрузка документа (`kReload`): URL — документа окна.
    Reload,
}

/// Что начало навигацию (Blink `ClientNavigationReason`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InitiatorKind {
    /// Переход по ссылке (`kAnchorClick`).
    Link,
    /// Отправка формы (`kFormSubmissionGet`/`kFormSubmissionPost` — по `post`).
    Form,
    /// Скрипт: `Location`, `history.go(0)` (`kFrameNavigation`, у перезагрузки — `kReload`).
    Script,
}

/// Инициатор: документ окна-источника (`FrameLoadRequest::origin_window_`) и вид.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavigationInitiator {
    pub frame_url: url::Url,
    /// Происхождение документа окна-источника ([`Window::origin_text`]) на момент запроса (Blink
    /// `BeginNavigationParams`, `initiator_origin`): у `about:blank` и `srcdoc` — унаследованное, по `frame_url`
    /// его не вывести; непрозрачное — `null`.
    pub frame_origin: String,
    pub kind: InitiatorKind,
}

/// Куда открывается новое окно (Blink `NavigationPolicy`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NewWindowDisposition {
    /// `kNavigationPolicyNewForegroundTab`: `target=_blank`, неизвестное имя, Ctrl/⌘+Shift+щелчок.
    ForegroundTab,
    /// `kNavigationPolicyNewBackgroundTab`: Ctrl/⌘+щелчок, средняя кнопка.
    BackgroundTab,
    /// `kNavigationPolicyNewWindow`: Shift+щелчок; `kNavigationPolicyNewPopup`: `window.open` со
    /// списком features всплывающего окна (в CDP у обоих — `newWindow`).
    Window,
    /// `kNavigationPolicySplitView`: Ctrl/⌘+Alt+щелчок.
    SplitView,
}

/// Цель навигации.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NavigationTarget {
    /// Окно верхнего уровня страницы.
    Current,
    /// Новое окно верхнего уровня: `name` — его `window.name` (у `_blank` и щелчка с
    /// модификатором — пусто); `opener` — у нового окна будет `window.opener` (окно-источник).
    New { name: String, opener: bool, disposition: NewWindowDisposition },
}

/// Запрос навигации окна верхнего уровня для [`TopNavigationHost::request`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TopNavigation {
    pub url: url::Url,
    pub handling: NavigationHandling,
    pub initiator: NavigationInitiator,
    /// Тело отправки формы методом `POST` (`Content-Type` — `content_type`); `None` — `GET`.
    pub post: Option<FormPost>,
    /// Политика реферера запроса, каноническое имя: своя ([`crate::hyperlink::own_policy`]), иначе
    /// документа-инициатора при навигации (Blink `FrameLoadRequest`); `None` — по умолчанию.
    pub referrer_policy: Option<&'static str>,
    pub target: NavigationTarget,
    /// У окна-источника была активация пользователя (Blink `HasTransientUserActivation`,
    /// `ResourceRequest::HasUserGesture`).
    pub user_activation: bool,
}

/// Запрос изнутри `dom`: окно-источник и URL как типы крейта.
pub(crate) struct Request<'s> {
    pub(crate) source: Gc<'s, Window>,
    pub(crate) url: Url,
    pub(crate) handling: NavigationHandling,
    pub(crate) kind: InitiatorKind,
    pub(crate) post: Option<FormPost>,
    /// Своя политика реферера; `None` — документа `source`.
    pub(crate) referrer_policy: Option<&'static str>,
    pub(crate) target: NavigationTarget,
    /// Замена уже решена при планировании (Blink `FormSubmission::Create`).
    pub(crate) decided: bool,
    /// Новое окно — по политике щелчка с модификатором (Blink `FindOrCreateFrameForNavigation`
    /// возвращает кадр-источник: навигация начинается в нём с политикой новой вкладки), а не
    /// `CreateNewWindow` (`_blank`, имя не найдено).
    pub(crate) by_policy: bool,
}

/// Blink `NavigationPolicy` щелчка по ссылке.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Policy {
    CurrentTab,
    New(NewWindowDisposition),
    Download,
}

/// Сырое событие ввода, которое сейчас обрабатывается (Blink `CurrentInputEvent`): кнопка, что
/// дала бы щелчок (`kMouseUp` левой, средней, правой — 0, 1, 2; клавиша Enter — 0), и
/// модификаторы `MOD_*`. Иное событие ввода — без кнопки.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CurrentInput {
    pub(crate) button: Option<i16>,
    pub(crate) mods: u16,
}

thread_local! {
    static CURRENT_INPUT: std::cell::Cell<Option<CurrentInput>> = const { std::cell::Cell::new(None) };
}

/// Пока жив — `input` текущее событие ввода (Blink `CurrentInputEvent::Get` на время
/// `WidgetBaseInputHandler::HandleInputEvent`); по сбросу — прежнее.
pub(crate) struct InputScope(Option<CurrentInput>);

impl InputScope {
    pub(crate) fn enter(input: CurrentInput) -> InputScope {
        InputScope(CURRENT_INPUT.replace(Some(input)))
    }
}

impl Drop for InputScope {
    fn drop(&mut self) {
        CURRENT_INPUT.set(self.0);
    }
}

/// Blink `NavigationPolicyFromEventModifiers` (модификатор новой вкладки — Ctrl).
fn policy_from_modifiers(button: i16, mods: u16) -> Policy {
    use crate::pointer::{MOD_ALT, MOD_CTRL, MOD_SHIFT};
    let (ctrl, shift, alt) = (mods & MOD_CTRL != 0, mods & MOD_SHIFT != 0, mods & MOD_ALT != 0);
    let new_tab = button == 1 || ctrl;
    if new_tab && alt && !shift {
        Policy::New(NewWindowDisposition::SplitView)
    } else if !new_tab && !shift && !alt {
        Policy::CurrentTab
    } else if new_tab {
        Policy::New(if shift { NewWindowDisposition::ForegroundTab } else { NewWindowDisposition::BackgroundTab })
    } else if shift {
        Policy::New(NewWindowDisposition::Window)
    } else {
        Policy::Download
    }
}

/// Blink `NavigationPolicyFromCurrentEvent`: политика по текущему событию ввода; без него и без
/// кнопки щелчка — своё окно.
fn policy_from_input(input: Option<CurrentInput>) -> Policy {
    match input {
        Some(CurrentInput { button: Some(b), mods }) => policy_from_modifiers(b, mods),
        _ => Policy::CurrentTab,
    }
}

/// Blink `NavigationPolicyForCreateWindow`: вид нового окна `window.open` — `popup` по списку
/// features; модификаторы текущего ввода `input` (новая вкладка, окно, разделение) — поверх,
/// загрузка — нет.
fn new_window_disposition(popup: bool, input: Option<CurrentInput>) -> NewWindowDisposition {
    match policy_from_input(input) {
        Policy::New(d) => d,
        Policy::CurrentTab | Policy::Download if popup => NewWindowDisposition::Window,
        Policy::CurrentTab | Policy::Download => NewWindowDisposition::ForegroundTab,
    }
}

/// Новое окно `window.open` без `opener` (Blink `FrameTree::FindOrCreateFrameForNavigation` →
/// `CreateNewWindow`): `opener` — окно, у которого вызван `open` (его выгрузка, песочница и
/// активация), `initiator` — окно скрипта (`FrameLoadRequest(entered_window, …)`: инициатор и
/// реферер), `name` — имя нового окна или `_blank`.
pub(crate) fn open_without_opener<'s>(
    cx: &mut Scope<'s, '_>,
    opener: Gc<'s, Window>,
    initiator: Gc<'s, Window>,
    url: Url,
    name: &str,
    features: WindowFeatures,
) {
    let name = if name.eq_ignore_ascii_case("_blank") { String::new() } else { name.to_owned() };
    let disposition = new_window_disposition(features.opens_popup(), current_input());
    let req = Request {
        source: opener,
        url,
        handling: NavigationHandling::Push,
        kind: InitiatorKind::Script,
        post: None,
        // `SecurityPolicy::GenerateReferrer` в `LocalDOMWindow::open`: `noreferrer` — `kNever`.
        referrer_policy: if features.noreferrer { Some("no-referrer") } else { None },
        target: NavigationTarget::New { name, opener: false, disposition },
        decided: true,
        by_policy: false,
    };
    let top = crate::submission::top(cx, opener);
    Window::request_from(top, cx, req, initiator);
}

/// Blink `NavigationPolicyFromEvent`: политика по кнопке и модификаторам события щелчка
/// (`NavigationPolicyFromEventInternal`) сверяется с текущим событием ввода `input`
/// (`NavigationPolicyFromCurrentEvent`): загрузка, фоновая вкладка и разделение окна — только
/// если ввод пользователя дал бы то же (иначе — своё окно, передняя вкладка, своё окно).
/// Исключения событий, созданных в изолированном мире (`NewTabModifierSetFromIsolatedWorld`),
/// нет: изолированных миров с конструкторами событий нет.
pub(crate) fn policy_from_event(button: i16, mods: u16, input: Option<CurrentInput>) -> Policy {
    let event = policy_from_modifiers(button, mods);
    let user = policy_from_input(input);
    match event {
        Policy::Download if user != Policy::Download => Policy::CurrentTab,
        Policy::New(NewWindowDisposition::BackgroundTab) if user != Policy::New(NewWindowDisposition::BackgroundTab) => {
            Policy::New(NewWindowDisposition::ForegroundTab)
        }
        Policy::New(NewWindowDisposition::SplitView) if user != Policy::New(NewWindowDisposition::SplitView) => Policy::CurrentTab,
        p => p,
    }
}

/// Текущее событие ввода ([`InputScope`]).
pub(crate) fn current_input() -> Option<CurrentInput> {
    CURRENT_INPUT.get()
}

/// Blink `LocalFrame::PrintNavigationErrorMessage`: цель — URL документа (локальный кадр) или
/// происхождение (кадр другого происхождения).
pub(crate) fn navigation_error<'s>(cx: &mut Scope<'s, '_>, source: Gc<'s, Window>, target: Gc<'s, Window>, reason: &str) {
    let (from, to) = (source.kurl(cx), target.kurl(cx));
    let origin = if source.same_origin(cx, &target) { None } else { Some(target.origin_text(cx)) };
    // `LocalDOMWindow::PrintErrorMessage`: `kJavaScript`.
    console_error_with(crate::ConsoleSource::Javascript, |shown| {
        let desc = match &origin {
            None => format!("with URL '{}'", shown(to.as_str())),
            Some(o) => format!("with origin '{o}'"),
        };
        format!("Unsafe attempt to initiate navigation for frame {desc} from frame with URL '{}'. {reason}\n", shown(from.as_str()))
    });
}

/// Как адрес входит в текст сообщения: целиком или без логина и пароля.
pub(crate) type ShownUrl = for<'a> fn(&'a str) -> Cow<'a, str>;

/// [`console_error`] с адресами в тексте: `text` собирает его, пропуская каждый адрес через
/// переданную функцию. Консоли страницы — адрес целиком, как у Chrome; stderr — без userinfo.
pub(crate) fn console_error_with(source: crate::ConsoleSource, text: impl Fn(ShownUrl) -> String) {
    match host() {
        Some(h) => h.console_error(source, text(|u| Cow::Borrowed(u))),
        None => eprintln!("untra: {}", text(untra_url::without_userinfo)),
    }
}

/// Сообщение консоли страницы; без хозяина — stderr.
pub(crate) fn console_error(source: crate::ConsoleSource, message: String) {
    match host() {
        Some(h) => h.console_error(source, message),
        None => eprintln!("untra: {message}"),
    }
}

/// Blink `KURL::ElidedString`.
pub(crate) fn elided(s: &str) -> String {
    let units: Vec<u16> = s.encode_utf16().collect();
    if units.len() <= 1024 {
        return s.to_string();
    }
    let left = String::from_utf16_lossy(&units[..511]);
    let right = String::from_utf16_lossy(&units[units.len() - 510..]);
    format!("{left}...{right}")
}

/// Тип `data:`-URL (Blink `IsDataURLMimeTypeSupported`: `net::DataURL::Parse` и
/// `IsSupportedMimeType`) — такой документ Chrome отрисовал бы; иначе загрузка (не блокируется).
fn data_url_renderable(u: &Url) -> bool {
    let rest = u.as_str().get(5..).unwrap_or("");
    let Some((meta, _)) = rest.split_once(',') else { return false };
    let mime = meta.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    if mime.is_empty() {
        return true;
    }
    // `blink::IsSupportedMimeType`: изображения, документы (HTML, XML, текст, JSON), скрипты, медиа;
    // не отрисовываемые текстовые типы (`IsUnsupportedTextMimeType`) — загрузка.
    crate::mime::is_supported(&mime)
}

impl Window {
    /// Единственный приёмник навигаций окна верхнего уровня `this` (Blink `LocalFrame::Navigate`
    /// → `FrameLoader::StartNavigation`, новое окно — `CreateNewWindow`); `CanNavigate` проверил
    /// инициатор (`Location`, поиск цели ссылки, формы и `window.open`):
    /// - `javascript:` — не поддержано (stderr);
    /// - в своё окно (кадр навигации — вершина): `data:` (отрисовываемый тип) и `filesystem:` не
    ///   перезагрузкой — «Not allowed to navigate top frame to …»; идёт выгрузка документа вершины —
    ///   ничего; замена записи — по `NavigationShouldReplaceCurrentHistoryEntry`; временная
    ///   активация гаснет во всём дереве кадров;
    /// - в новое окно по модификатору щелчка (кадр навигации — источник): идёт выгрузка его
    ///   документа — ничего; `data:`/`filesystem:` и гашение активации — только если источник —
    ///   вершина (`IsMainFrame`);
    /// - в новое окно (`CreateNewWindow`): идёт выгрузка документа источника — ничего; песочница
    ///   без `allow-popups` — «Blocked opening …»; активация гаснет (окно создано); `data:`/
    ///   `filesystem:` отсекает навигация уже нового окна — оно открывается пустым
    ///   (`about:blank`), сообщение — в его консоли, не этой страницы.
    pub(crate) fn request_top_navigation<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, req: Request<'s>) {
        let initiator = req.source;
        Self::request_from(this, cx, req, initiator);
    }

    /// [`Window::request_top_navigation`], где документ-инициатор (адрес и политика реферера) — окна
    /// `initiator`, а не `req.source`: у `window.open` это окно скрипта.
    fn request_from<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, req: Request<'s>, initiator: Gc<'s, Window>) {
        let Request { source, mut url, mut handling, kind, mut post, referrer_policy, target, decided, by_policy } = req;
        if url.protocol() == "javascript" {
            eprintln!("untra: navigation to javascript: is not supported: {}", untra_url::without_userinfo(url.as_str()));
            return;
        }
        let blocked_scheme = handling != NavigationHandling::Reload
            && (url.protocol() == "filesystem" || (url.protocol() == "data" && data_url_renderable(&url)));
        let blocked_message = |url: &Url, shown: ShownUrl| format!("Not allowed to navigate top frame to {} URL: {}", url.protocol(), elided(&shown(url.as_str())));
        // Кадр навигации (`StartNavigation`) или окно-открыватель (`CreateNewWindow`).
        let frame = match target {
            NavigationTarget::Current => this,
            NavigationTarget::New { .. } => source,
        };
        let main_frame = frame.parent_window(cx).is_none();
        // Blink `PageDismissalEventBeingDispatched`: навигаций во время выгрузки нет;
        // `StartNavigation` проверяет после отсечки `data:`/`filesystem:`, `CreateNewWindow` — первой.
        let start = |blocked: bool, cx: &mut Scope<'s, '_>| {
            if blocked {
                // `FrameLoader::StartNavigation` (`frame_loader.cc:760`): `kSecurity`.
                console_error_with(crate::ConsoleSource::Security, |shown| blocked_message(&url, shown));
                return false;
            }
            !frame.page_dismissal(cx)
        };
        match &target {
            NavigationTarget::Current => {
                if !start(blocked_scheme, cx) {
                    return;
                }
                if handling == NavigationHandling::Push && !decided && should_replace(cx, this, source, kind, &url) {
                    handling = NavigationHandling::Replace;
                }
            }
            NavigationTarget::New { .. } if by_policy => {
                if !start(main_frame && blocked_scheme, cx) {
                    return;
                }
            }
            NavigationTarget::New { .. } => {
                if frame.page_dismissal(cx) {
                    return;
                }
                if crate::frames::sandbox_of(cx, source).popups {
                    // `CreateNewWindow` (`create_window.cc:354`): `kSecurity`.
                    console_error_with(crate::ConsoleSource::Security, |shown| {
                        format!(
                            "Blocked opening '{}' in a new window because the request was made in a sandboxed frame whose 'allow-popups' permission is not set.",
                            elided(&shown(url.as_str()))
                        )
                    });
                    return;
                }
                if blocked_scheme {
                    url = Url::parse(crate::node::ABOUT_BLANK);
                    post = None;
                }
            }
        }
        let Some(host) = host() else {
            eprintln!("untra: navigation is not supported: {}", untra_url::without_userinfo(url.as_str()));
            return;
        };
        let user_activation = crate::user_activation::has_transient(cx, source);
        // Blink: `StartNavigation` гасит активацию у кадра навигации — вершины; `CreateNewWindow`
        // — у окна-открывателя (браузер, `kConsumeTransientActivation` во всём дереве кадров).
        if main_frame || (matches!(target, NavigationTarget::New { .. }) && !by_policy) {
            crate::user_activation::consume(cx, frame);
        }
        let Some(boundary) = crate::address::to_boundary(&url) else {
            eprintln!("untra: navigation is not supported: {}", untra_url::without_userinfo(url.as_str()));
            return;
        };
        let frame_url = initiator.url(cx);
        let frame_origin = initiator.origin_text(cx);
        host.request(TopNavigation {
            url: boundary,
            handling,
            initiator: NavigationInitiator { frame_url, frame_origin, kind },
            post,
            referrer_policy: referrer_policy.or_else(|| initiator.referrer_policy()),
            target,
            user_activation,
        });
    }
}

/// Blink `LocalFrame::NavigationShouldReplaceCurrentHistoryEntry` для `kStandard` окна `w`:
/// тот же URL (не форма, источник того же происхождения) — замена; форма из другого окна — нет;
/// после `load` или при активации пользователя — нет; ссылка — нет; иначе (скрипт и форма до
/// `load`) — замена.
pub(crate) fn should_replace<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, source: Gc<'s, Window>, kind: InitiatorKind, url: &Url) -> bool {
    let form = kind == InitiatorKind::Form;
    if !form && *url == w.kurl(cx) && source.same_origin(cx, &w) {
        return true;
    }
    if form && !Gc::ptr_eq(source, w) {
        return false;
    }
    if w.completely_loaded(cx) || crate::user_activation::has_transient(cx, w) {
        return false;
    }
    kind != InitiatorKind::Link
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pointer::{MOD_ALT, MOD_CTRL, MOD_META, MOD_SHIFT};

    #[test]
    fn policy_from_modifiers() {
        use NewWindowDisposition::*;
        // Событие и ввод пользователя совпадают.
        let p = |button, mods| policy_from_event(button, mods, Some(CurrentInput { button: Some(button), mods }));
        assert_eq!(p(0, 0), Policy::CurrentTab);
        assert_eq!(p(0, MOD_CTRL), Policy::New(BackgroundTab));
        assert_eq!(p(0, MOD_META), Policy::CurrentTab);
        assert_eq!(p(1, 0), Policy::New(BackgroundTab));
        assert_eq!(p(0, MOD_CTRL | MOD_SHIFT), Policy::New(ForegroundTab));
        assert_eq!(p(0, MOD_SHIFT), Policy::New(Window));
        assert_eq!(p(0, MOD_ALT), Policy::Download);
        assert_eq!(p(0, MOD_CTRL | MOD_ALT), Policy::New(SplitView));
        // Без ввода пользователя: загрузки и разделения нет, фоновая вкладка — передняя.
        let synth = |mods| policy_from_event(0, mods, None);
        assert_eq!(synth(MOD_ALT), Policy::CurrentTab);
        assert_eq!(synth(MOD_CTRL), Policy::New(ForegroundTab));
        assert_eq!(synth(MOD_CTRL | MOD_ALT), Policy::CurrentTab);
        assert_eq!(synth(MOD_SHIFT), Policy::New(Window));
        // Синтетический щелчок с Ctrl внутри обработчика ввода без модификаторов — тоже передняя;
        // внутри щелчка с Ctrl (ввод пользователя — фоновая вкладка) — фоновая.
        let plain = Some(CurrentInput { button: Some(0), mods: 0 });
        assert_eq!(policy_from_event(0, MOD_CTRL, plain), Policy::New(ForegroundTab));
        let ctrl = Some(CurrentInput { button: Some(0), mods: MOD_CTRL });
        assert_eq!(policy_from_event(0, MOD_CTRL, ctrl), Policy::New(BackgroundTab));
        // Ввод без кнопки щелчка (`mousedown`, клавиша не Enter) — как без ввода.
        let down = Some(CurrentInput { button: None, mods: MOD_ALT });
        assert_eq!(policy_from_event(0, MOD_ALT, down), Policy::CurrentTab);
    }

    /// Таблица — чтение `NavigationPolicyForCreateWindow` (`navigation_policy.cc:163`).
    #[test]
    fn disposition_of_opened_window() {
        use NewWindowDisposition::*;
        let d = |popup, button, mods| new_window_disposition(popup, Some(CurrentInput { button, mods }));
        assert_eq!((new_window_disposition(false, None), new_window_disposition(true, None)), (ForegroundTab, Window));
        assert_eq!((d(false, Some(0), 0), d(true, Some(0), 0)), (ForegroundTab, Window));
        assert_eq!((d(false, Some(0), MOD_CTRL), d(true, Some(0), MOD_CTRL)), (BackgroundTab, BackgroundTab));
        assert_eq!((d(false, Some(0), MOD_SHIFT), d(true, Some(0), MOD_SHIFT)), (Window, Window));
        assert_eq!((d(false, Some(0), MOD_ALT), d(true, Some(0), MOD_ALT)), (ForegroundTab, Window));
        assert_eq!((d(false, None, MOD_CTRL), d(true, None, MOD_CTRL)), (ForegroundTab, Window));
    }

    #[test]
    fn data_urls() {
        let r = |s: &str| data_url_renderable(&Url::parse(s));
        assert!(r("data:,hi"));
        assert!(r("data:text/html;base64,PGI+"));
        assert!(r("data:image/png;base64,AA=="));
        assert!(r("data:application/ld+json,{}"));
        assert!(!r("data:application/octet-stream,x"));
        assert!(!r("data:text/csv,a,b"));
        assert!(!r("data:application/pdf,x"));
    }

    #[test]
    fn elide() {
        let long = "a".repeat(1100);
        let e = elided(&long);
        assert_eq!(e.len(), 511 + 3 + 510);
        assert_eq!(elided("abc"), "abc");
    }
}
