//! HTML «HTMLHyperlinkElementUtils» у `a` и `area`: `href` и части URL, `origin`,
//! `toString`. URL — атрибут `href`, разобранный относительно базового URL документа
//! элемента («reinitialize url» при каждом обращении), ошибка разбора — нет URL. Сеттеры
//! частей — по WHATWG URL (`untra_url::url_utils`), затем «update href» (атрибут — сериализация).
//! Значения сверены с Chrome 157 (`./x chrome`).

use crate::address::url_origin;
use crate::element::set_attr_value;
use crate::node::{Node, plain_name};
use crate::location::Nav;
use crate::top_navigation::{InitiatorKind, NavigationHandling, NavigationTarget, NewWindowDisposition, Policy, Request};
use untra_js::{Gc, Scope};
use untra_url::{Url, url_utils};

/// HTML «reinitialize url»: «encoding-parsing a URL» `href` относительно документа узла; нет
/// атрибута или ошибка разбора (`!KURL::IsValid()`) — нет URL (Chrome 157: `href` — атрибут,
/// остальные части пусты).
fn url_of<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Url> {
    let href = el.attribute(cx, "href")?;
    crate::node::encoding_parse_url(cx, el, &href).ok()
}

/// HTML «follow the hyperlink» (Blink `HTMLAnchorElementBase::HandleClick` →
/// `NavigateToHyperlink`): «cannot navigate» — ничего; URL — «encoding-parsing» `href` (ошибка —
/// ничего); `policy` — по событию щелчка ([`crate::top_navigation::policy_from_event`]).
/// Атрибут `download` (кроме Alt-щелчка) у читаемого документом адреса — загрузка
/// ([`crate::download`]) раньше разбора цели и модификаторов. Alt-щелчок не поддержан — строка в stderr. Цель —
/// атрибут `target`, иначе `target` первого `base` документа (Blink `CleanNavigationTarget`);
/// `rel`: `noreferrer` — без реферера и без `opener`, `noopener` и `_blank` без `opener` — без
/// `opener` (`HandleRelAttribute`). Щелчок с модификатором (новая вкладка или окно) — поверх
/// цели (`FindOrCreateFrameForNavigation`; недоверенный щелчок в песочнице без `allow-popups` —
/// в своё окно); иначе окно по имени (`_self`, `_top`, `_parent`, имя кадра; песочница —
/// `CanNavigate`), не найдено — новое окно с этим именем.
pub(crate) fn follow<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, policy: Policy, trusted: bool) {
    if crate::activation::cannot_navigate(cx, el) {
        return;
    }
    let Some(w) = crate::node::doc_of(cx, el).and_then(|d| crate::node::window_of(cx, d)) else { return };
    let Some(url) = url_of(cx, el) else { return };
    if policy == Policy::Download {
        eprintln!("untra: downloads are not supported: {}", untra_url::without_userinfo(url.as_str()));
        return;
    }
    let rel = Rel::parse(el.attribute(cx, "rel").as_deref());
    let referrer_policy = own_policy(cx, el, &rel);
    if let Some(name) = el.attribute(cx, "download")
        && crate::download::can_read_content(cx, w, &url)
    {
        crate::download::start(cx, w, el, url, name, referrer_policy, trusted);
        return;
    }
    let target = match el.attribute(cx, "target") {
        Some(t) => t,
        None => base_target(cx, el).unwrap_or_default(),
    };
    let target = crate::submission::clean_target(target);
    let blank = target.eq_ignore_ascii_case("_blank");
    let opener = !(rel.noreferrer || rel.noopener || (blank && !rel.opener));
    let policy = match policy {
        Policy::New(_) if !trusted && crate::frames::sandbox_of(cx, w).popups => Policy::CurrentTab,
        p => p,
    };
    if let Policy::New(disposition) = policy {
        // Модификатор щелчка — поверх цели: новое окно без `opener` из своего окна.
        let target = NavigationTarget::New { name: String::new(), opener: false, disposition };
        open_new(cx, w, url, referrer_policy, target, true);
        return;
    }
    match crate::submission::find_target(cx, w, &target) {
        Some(t) => {
            if let Err(reason) = crate::submission::can_navigate(cx, w, t, Some(&url)) {
                crate::top_navigation::navigation_error(cx, w, t, reason);
                return;
            }
            let nav = Nav {
                source: w,
                kind: InitiatorKind::Link,
                post: None,
                referrer_policy,
                decided: false,
                element: Some(el),
                trusted,
            };
            crate::location::navigate_with(cx, t, url, crate::history::Handling::Push, nav);
        }
        None => {
            let name = if blank { String::new() } else { target };
            let target = NavigationTarget::New { name, opener, disposition: NewWindowDisposition::ForegroundTab };
            open_new(cx, w, url, referrer_policy, target, false);
        }
    }
}

/// Новое окно верхнего уровня: запрос хозяину вершины; `by_policy` — по модификатору щелчка
/// (навигация в кадре-источнике с политикой), иначе — Blink `CreateNewWindow`.
fn open_new<'s>(
    cx: &mut Scope<'s, '_>,
    source: Gc<'s, crate::Window>,
    url: Url,
    referrer_policy: Option<&'static str>,
    target: NavigationTarget,
    by_policy: bool,
) {
    let top = crate::submission::top(cx, source);
    let req = Request {
        source,
        url,
        handling: NavigationHandling::Push,
        kind: InitiatorKind::Link,
        post: None,
        referrer_policy,
        target,
        decided: true,
        by_policy,
    };
    crate::Window::request_top_navigation(top, cx, req);
}

/// Своя политика реферера навигации по ссылке `el` (Blink `AnchorElementUtils`): `rel=noreferrer` —
/// `no-referrer`, иначе допустимый `referrerpolicy` (устаревшие слова годятся); `None` — документа.
fn own_policy<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, rel: &Rel) -> Option<&'static str> {
    if rel.noreferrer {
        return Some("no-referrer");
    }
    crate::subresources::policy_of(el.attribute(cx, "referrerpolicy").as_deref())
}

/// Связи `rel` ссылки, влияющие на навигацию (Blink `AnchorElementUtils::ParseRelAttribute`:
/// ASCII без учёта регистра, лексемы через пробелы HTML).
#[derive(Default)]
pub(crate) struct Rel {
    pub(crate) noreferrer: bool,
    pub(crate) noopener: bool,
    pub(crate) opener: bool,
}

impl Rel {
    pub(crate) fn parse(v: Option<&str>) -> Rel {
        let mut r = Rel::default();
        for t in v.unwrap_or("").split([' ', '\t', '\n', '\x0C', '\r']) {
            if t.eq_ignore_ascii_case("noreferrer") {
                r.noreferrer = true;
            } else if t.eq_ignore_ascii_case("noopener") {
                r.noopener = true;
            } else if t.eq_ignore_ascii_case("opener") {
                r.opener = true;
            }
        }
        r
    }
}

/// HTML «get an element's target»: `target` первого `base` с ним в документе элемента.
pub(crate) fn base_target<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<String> {
    let doc = crate::node::doc_of(cx, el)?;
    let mut cur = Some(doc);
    while let Some(n) = cur {
        if n.is_html_element("base")
            && let Some(t) = n.attribute(cx, "target")
        {
            return Some(t);
        }
        cur = crate::node::next_in_tree(cx, n, doc);
    }
    None
}

/// HTML «update href»: атрибут `href` — сериализация URL.
fn update<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, u: &Url) {
    set_attr_value(cx, el, plain_name("href"), u.as_str().to_string());
}

/// Сеттер части: нет URL — ничего; `f` — новый URL (`None` — без «update href»).
fn modify<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, f: impl FnOnce(&Url) -> Option<Url>) {
    let Some(u) = url_of(cx, el) else { return };
    if let Some(new) = f(&u) {
        update(cx, el, &new);
    }
}

pub(crate) fn href<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> String {
    match url_of(cx, el) {
        Some(u) => u.as_str().to_owned(),
        None => el.attribute(cx, "href").unwrap_or_default(),
    }
}

pub(crate) fn set_href<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, value: String) {
    set_attr_value(cx, el, plain_name("href"), value);
}

/// Часть URL; нет URL — `none`.
fn part<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, none: &str, f: impl FnOnce(&Url) -> String) -> String {
    url_of(cx, el).map_or_else(|| none.to_string(), |u| f(&u))
}

/// Методы `HTMLHyperlinkElementUtils` в `impl` трейта интерфейса (`a`, `area`).
macro_rules! hyperlink_methods {
    () => {
        fn href<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
            crate::hyperlink::href(cx, this)
        }
        fn set_href<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
            crate::hyperlink::set_href(cx, this, value)
        }
        fn origin<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
            crate::hyperlink::origin(cx, this)
        }
        fn protocol<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
            crate::hyperlink::protocol(cx, this)
        }
        fn set_protocol<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
            crate::hyperlink::set_protocol(cx, this, value)
        }
        fn username<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
            crate::hyperlink::username(cx, this)
        }
        fn set_username<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
            crate::hyperlink::set_username(cx, this, value)
        }
        fn password<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
            crate::hyperlink::password(cx, this)
        }
        fn set_password<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
            crate::hyperlink::set_password(cx, this, value)
        }
        fn host<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
            crate::hyperlink::host(cx, this)
        }
        fn set_host<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
            crate::hyperlink::set_host(cx, this, value)
        }
        fn hostname<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
            crate::hyperlink::hostname(cx, this)
        }
        fn set_hostname<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
            crate::hyperlink::set_hostname(cx, this, value)
        }
        fn port<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
            crate::hyperlink::port(cx, this)
        }
        fn set_port<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
            crate::hyperlink::set_port(cx, this, value)
        }
        fn pathname<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
            crate::hyperlink::pathname(cx, this)
        }
        fn set_pathname<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
            crate::hyperlink::set_pathname(cx, this, value)
        }
        fn search<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
            crate::hyperlink::search(cx, this)
        }
        fn set_search<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
            crate::hyperlink::set_search(cx, this, value)
        }
        fn hash<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
            crate::hyperlink::hash(cx, this)
        }
        fn set_hash<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
            crate::hyperlink::set_hash(cx, this, value)
        }
    };
}
pub(crate) use hyperlink_methods;

/// `origin`: `SecurityOrigin::Create(url)` Blink (`file:` — `file://`); нет URL — `""`.
pub(crate) fn origin<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> String {
    part(cx, el, "", url_origin)
}

pub(crate) fn protocol<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> String {
    part(cx, el, ":", url_utils::protocol)
}

pub(crate) fn set_protocol<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, value: String) {
    modify(cx, el, |u| url_utils::set_protocol(u, &value));
}

pub(crate) fn username<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> String {
    part(cx, el, "", url_utils::username)
}

pub(crate) fn set_username<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, value: String) {
    modify(cx, el, |u| url_utils::set_username(u, &value));
}

pub(crate) fn password<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> String {
    part(cx, el, "", url_utils::password)
}

pub(crate) fn set_password<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, value: String) {
    modify(cx, el, |u| url_utils::set_password(u, &value));
}

pub(crate) fn host<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> String {
    part(cx, el, "", url_utils::host)
}

pub(crate) fn set_host<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, value: String) {
    modify(cx, el, |u| url_utils::set_host(u, &value));
}

pub(crate) fn hostname<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> String {
    part(cx, el, "", url_utils::hostname)
}

pub(crate) fn set_hostname<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, value: String) {
    modify(cx, el, |u| url_utils::set_hostname(u, &value));
}

pub(crate) fn port<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> String {
    part(cx, el, "", url_utils::port)
}

pub(crate) fn set_port<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, value: String) {
    modify(cx, el, |u| url_utils::set_port(u, &value));
}

pub(crate) fn pathname<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> String {
    part(cx, el, "", url_utils::pathname)
}

pub(crate) fn set_pathname<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, value: String) {
    modify(cx, el, |u| url_utils::set_pathname(u, &value));
}

pub(crate) fn search<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> String {
    part(cx, el, "", url_utils::search)
}

pub(crate) fn set_search<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, value: String) {
    modify(cx, el, |u| url_utils::set_search(u, &value));
}

pub(crate) fn hash<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> String {
    part(cx, el, "", url_utils::hash)
}

pub(crate) fn set_hash<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, value: String) {
    modify(cx, el, |u| url_utils::set_hash(u, &value));
}

