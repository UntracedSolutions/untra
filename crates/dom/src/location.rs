//! `Location` (HTML §7.10.6): один объект на окно, адрес — URL документа окна.
//! Навигация к фрагменту того же документа и навигация окна кадра — настоящие; окну верхнего
//! уровня — запрос навигации хозяину страницы ([`crate::top_navigation`]): URL не меняется до
//! загрузки нового документа верхним крейтом.

use crate::frames::FormPost;
use crate::history::{Handling, History};
use crate::top_navigation::{InitiatorKind, NavigationHandling, NavigationTarget, Request};
use crate::{Dom, DomStringList, Node, Window, address};
use untra_bindings::LocationMethods;
use untra_js::{Error, Fallible, Gc, Member, Scope, Trace, Wrappable, WrapperSlot};
use untra_url::{Url, url_utils};

#[derive(Trace)]
pub struct Location {
    wrapper: WrapperSlot,
    window: Member<Window>,
    /// `ancestorOrigins` — один `DOMStringList` (создаётся первым обращением).
    ancestor_origins: Member<DomStringList>,
}

impl Wrappable for Location {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "Location"
    }
}

/// Текст Blink для URL, который не разбирается (`Location::SetLocation`).
fn invalid_url(value: &str) -> Error {
    Error::Dom {
        name: "SyntaxError",
        message: format!("'{value}' is not a valid URL."),
    }
}

impl Location {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, Window>) -> Gc<'s, Location> {
        let l = Gc::new(
            cx,
            Location {
                wrapper: WrapperSlot::new(),
                window: Member::empty(),
                ancestor_origins: Member::empty(),
            },
        );
        l.window.set(cx, Some(window));
        l
    }

    pub(crate) fn window<'s>(&self, cx: &Scope<'s, '_>) -> Gc<'s, Window> {
        self.window.get(cx).expect("у Location есть окно")
    }

    /// HTML «this's url»: URL документа окна.
    fn kurl(&self, cx: &mut Scope<'_, '_>) -> Url {
        let w = self.window(cx);
        w.kurl(cx)
    }

    /// HTML «encoding-parse a URL» относительно базового URL документа.
    fn parse(&self, cx: &mut Scope<'_, '_>, value: &str) -> Fallible<Url> {
        let w = self.window(cx);
        Window::encoding_parse(w, cx, value).map_err(|_| invalid_url(value))
    }

    /// HTML «Location-object navigate» → «navigate»: URL, равный нынешнему без
    /// фрагментов, с фрагментом — навигация к фрагменту (запись истории, URL
    /// документа, `popstate` сразу, `hashchange` задачей, если фрагмент другой).
    /// Запись заменяется, если так просили (`replace`), документ ещё не загружен
    /// полностью (HTML: до `load`; при навигации к другому документу — ещё и без временной
    /// активации пользователя, при навигации к фрагменту она не учитывается) или URL тот же
    /// («auto» → «replace»). Иное — загрузка документа (см. [`navigate`]).
    /// `CanNavigate` не пускает (Blink `Location::SetLocation`) — сообщение консоли и `SecurityError`.
    fn navigate(&self, cx: &mut Scope<'_, '_>, url: Url, how: Handling) -> Fallible<()> {
        let w = self.window(cx);
        let source = script_source(cx, w);
        if let Err(reason) = crate::submission::can_navigate(cx, source, w, Some(&url)) {
            crate::top_navigation::navigation_error(cx, source, w, reason);
            return Err(Error::Dom {
                name: "SecurityError",
                message: format!("The current window does not have permission to navigate the target frame to '{}'.", url.as_str()),
            });
        }
        navigate(cx, w, url, how);
        Ok(())
    }

    /// Сеттер части URL: изменённая копия — «Location-object navigate»; `edit`
    /// возвращает `false`, если по HTML присваивание ничего не делает.
    fn set_part(&self, cx: &mut Scope<'_, '_>, edit: impl FnOnce(&Url) -> Option<Url>) -> Fallible<()> {
        let cur = self.kurl(cx);
        match edit(&cur) {
            Some(new) => self.navigate(cx, new, Handling::Push),
            None => Ok(()),
        }
    }
}

impl LocationMethods<Dom> for Location {
    fn href<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.kurl(cx).as_str().to_owned()
    }
    fn set_href<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        let url = this.parse(cx, &value)?;
        this.navigate(cx, url, Handling::Push)
    }
    /// Происхождение URL (`SecurityOrigin::Create(url)` Blink: `file:` — `file://`).
    fn origin<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        address::url_origin(&this.kurl(cx))
    }
    fn protocol<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        url_utils::protocol(&this.kurl(cx))
    }
    /// `Location::setProtocol`: `KURL::SetProtocol` отказал — `SyntaxError` (текст Blink).
    fn set_protocol<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        let mut url = this.kurl(cx);
        if !url.set_protocol(&value) {
            return Err(Error::Dom {
                name: "SyntaxError",
                message: format!("'{value}' is an invalid protocol."),
            });
        }
        this.navigate(cx, url, Handling::Push)
    }
    fn host<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        address::host(&this.kurl(cx))
    }
    fn set_host<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        this.set_part(cx, |u| url_utils::set_host(u, &value))
    }
    fn hostname<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        url_utils::hostname(&this.kurl(cx))
    }
    fn set_hostname<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        this.set_part(cx, |u| url_utils::set_hostname(u, &value))
    }
    fn port<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        url_utils::port(&this.kurl(cx))
    }
    fn set_port<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        this.set_part(cx, |u| url_utils::set_port(u, &value))
    }
    fn pathname<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        url_utils::pathname(&this.kurl(cx))
    }
    fn set_pathname<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        this.set_part(cx, |u| url_utils::set_pathname(u, &value))
    }
    fn search<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        url_utils::search(&this.kurl(cx))
    }
    fn set_search<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        this.set_part(cx, |u| url_utils::set_search(u, &value))
    }
    fn hash<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        url_utils::hash(&this.kurl(cx))
    }
    /// Тот же фрагмент — ничего; «нет фрагмента» и пустой равны (Blink
    /// `EqualIgnoringNullity`): `hash = ""` без фрагмента URL не меняет.
    fn set_hash<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        this.set_part(cx, |u| {
            // Пустая строка — пустой фрагмент (`#`), а не его отсутствие.
            let mut new = u.clone();
            new.set_fragment_identifier(Some(value.strip_prefix('#').unwrap_or(&value)));
            if !new.is_valid() {
                return None;
            }
            (new.fragment_identifier().unwrap_or("") != u.fragment_identifier().unwrap_or("")).then_some(new)
        })
    }
    fn assign<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, url: String) -> Fallible<()> {
        let url = this.parse(cx, &url)?;
        this.navigate(cx, url, Handling::Push)
    }
    /// Как `assign`, но запись истории заменяется.
    fn replace<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, url: String) -> Fallible<()> {
        let url = this.parse(cx, &url)?;
        this.navigate(cx, url, Handling::Replace)
    }
    /// Перезагрузка (Blink `Location::reload` → `LocalFrame::Reload(kReload)`), см. [`reload`].
    fn reload<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let w = this.window(cx);
        reload(cx, w);
    }
    fn to_string<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.kurl(cx).as_str().to_owned()
    }
    /// HTML §7.10.6 «ancestor origins list»: у документа верхнего уровня без фреймов —
    /// пустой список; один объект на `Location`.
    fn ancestor_origins<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, DomStringList> {
        if let Some(l) = this.ancestor_origins.get(cx) {
            return l;
        }
        let l = DomStringList::new(cx, Vec::new());
        this.ancestor_origins.set(cx, Some(l));
        l
    }
}

/// Навигация, начатая документом окна `source` (Blink `FrameLoadRequest`): вид инициатора, тело
/// `POST`, своя политика реферера ([`crate::hyperlink::own_policy`]); `decided` — замена записи уже решена при планировании (форма);
/// `element` — элемент-источник, `trusted` — по доверенному событию (Blink `GetSourceElement`,
/// `TriggeringEventInfo::kFromTrustedEvent`: `sourceElement` и `userInitiated` события `navigate`).
pub(crate) struct Nav<'s> {
    pub(crate) source: Gc<'s, Window>,
    pub(crate) kind: InitiatorKind,
    pub(crate) post: Option<FormPost>,
    pub(crate) referrer_policy: Option<&'static str>,
    pub(crate) decided: bool,
    pub(crate) element: Option<Gc<'s, Node>>,
    pub(crate) trusted: bool,
}

/// HTML «navigate» окна `w` к `url` из скрипта (`Location`, `window.open` в известное окно):
/// инициатор — окно incumbent realm (`FrameLoadRequest(incumbent_window, …)`), без него —
/// текущего. См. [`navigate_with`].
pub(crate) fn navigate<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, url: Url, how: Handling) {
    let source = script_source(cx, w);
    let nav = Nav {
        source,
        kind: InitiatorKind::Script,
        post: None,
        referrer_policy: None,
        decided: false,
        element: None,
        trusted: false,
    };
    navigate_with(cx, w, url, how, nav)
}

/// Окно-инициатор навигации окна `w` из скрипта: incumbent realm, без него — текущее, иначе `w`.
fn script_source<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Gc<'s, Window> {
    untra_js::incumbent_global(cx)
        .and_then(|g| g.downcast::<Window>())
        .or_else(|| crate::node::current_window(cx))
        .unwrap_or(w)
}

/// HTML «navigate» окна `w` к `url`: URL, равный нынешнему без фрагментов, с фрагментом (не
/// `POST`) — навигация к фрагменту (запись заменяется до полной загрузки документа и при том же
/// URL); окно кадра — загрузка документа (Blink `Frame::Navigate`, создатель кадров страницы);
/// верхний уровень — запрос навигации ([`Window::request_top_navigation`]).
pub(crate) fn navigate_with<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, url: Url, how: Handling, nav: Nav<'s>) {
    let cur = w.kurl(cx);
    if nav.post.is_none() && url.has_fragment_identifier() && address::equal_except_fragment(&cur, &url) {
        let how = if !w.completely_loaded(cx) || url == cur { Handling::Replace } else { how };
        let h = Window::history(w, cx);
        History::navigate_to_fragment(h, cx, url, how, nav.trusted, nav.element);
        return;
    }
    // Blink `FrameLoader::StartNavigation`: `navigate` окна, если инициатор имеет к нему доступ.
    if nav.source.same_origin(cx, &w) {
        let mut params =
            crate::navigation::Params::new(url.clone(), crate::navigation::EventType::CrossDocument, how.into());
        params.user_initiated = nav.trusted;
        if crate::navigation::dispatch_navigate_from(cx, w, params, nav.element) != crate::navigation::Dispatch::Continue
        {
            return;
        }
    }
    if let Some(owner) = w.frames_state(cx).and_then(|f| f.frame_element.get(cx)) {
        crate::frames::navigate_owner(cx, owner, url, nav.source, nav.post, nav.referrer_policy);
        return;
    }
    // Кадр, снятый с родителя, — не верхний уровень.
    if w.is_closed(cx) {
        return;
    }
    let handling = match how {
        Handling::Push => NavigationHandling::Push,
        Handling::Replace => NavigationHandling::Replace,
    };
    let Nav { source, kind, post, referrer_policy, decided, .. } = nav;
    let target = NavigationTarget::Current;
    let req = Request { source, url, handling, kind, post, referrer_policy, target, decided, by_policy: false };
    Window::request_top_navigation(w, cx, req);
}

/// HTML «reload» окна `w` (`location.reload()`, `history.go(0)`; Blink `LocalFrame::Reload`):
/// документ `javascript:` — ничего (Blink `Location::reload`); верхний уровень — запрос перезагрузки (URL документа);
/// окно кадра — не поддержано (stderr).
pub(crate) fn reload<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let url = w.kurl(cx);
    if url.protocol() == "javascript" {
        return;
    }
    // Blink `FrameLoader::StartNavigation`: `navigate` вида `reload`.
    let p = crate::navigation::Params::new(url.clone(), crate::navigation::EventType::CrossDocument, crate::navigation::NavType::Reload);
    if crate::navigation::dispatch_navigate(cx, w, p) != crate::navigation::Dispatch::Continue {
        return;
    }
    if w.parent_window(cx).is_some() || w.is_closed(cx) {
        eprintln!("untra: frame reload is not supported: {}", untra_url::without_userinfo(url.as_str()));
        return;
    }
    // Инициатор перезагрузки — само окно (`FrameLoadRequest(DomWindow(), …)`).
    let req = Request {
        source: w,
        url,
        handling: NavigationHandling::Reload,
        kind: InitiatorKind::Script,
        post: None,
        referrer_policy: None,
        target: NavigationTarget::Current,
        decided: true,
        by_policy: false,
    };
    Window::request_top_navigation(w, cx, req);
}
