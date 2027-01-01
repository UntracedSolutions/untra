//! HTML «form submission algorithm» после событий (Blink `HTMLFormElement::ScheduleFormSubmission`,
//! `FormSubmission::Create`, `Frame::ScheduleFormSubmission`, `FormDataEncoder`): атрибуты формы
//! с поправками отправителя, URL действия, кодировка по `accept-charset`, список записей (событие
//! `formdata`), `application/x-www-form-urlencoded` в запрос URL, поиск целевого кадра и
//! навигация задачей `DomManipulation`; `POST` в кадр — тело по `enctype` (`FormDataEncoder`).

use crate::Dom;
use crate::forms;
use crate::frames::FormPost;
use crate::node::{self, Node};
use crate::window::{Sandbox, Window};
use encoding_rs::{Encoding, UTF_8};
use untra_bindings::{FileOrString, FormDataMethods, WindowMethods};
use untra_js::event_loop::{TaskSource, post_task};
use untra_js::{Gc, Root, Scope};
use untra_url::Url;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Method {
    Get,
    Post,
    Dialog,
}

/// Blink `FormSubmission::Attributes::ParseMethodType`.
fn parse_method(v: &str) -> Method {
    if v.eq_ignore_ascii_case("post") {
        Method::Post
    } else if v.eq_ignore_ascii_case("dialog") {
        Method::Dialog
    } else {
        Method::Get
    }
}

fn is_html_space(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\x0c' | '\r' | ' ')
}

/// Атрибуты отправки (Blink `FormSubmission::Attributes`): формы, затем `formaction`,
/// `formenctype`, `formmethod`, `formtarget` кнопки-отправителя, если они заданы.
struct Attributes {
    action: String,
    method: Method,
    target: String,
    enctype: Enctype,
}

/// Blink `FormSubmission::Attributes::ParseEncodingType`: без учёта регистра ASCII, прочее —
/// `application/x-www-form-urlencoded`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Enctype {
    UrlEncoded,
    Multipart,
    TextPlain,
}

fn parse_enctype(v: &str) -> Enctype {
    if v.eq_ignore_ascii_case("multipart/form-data") {
        Enctype::Multipart
    } else if v.eq_ignore_ascii_case("text/plain") {
        Enctype::TextPlain
    } else {
        Enctype::UrlEncoded
    }
}

fn attributes<'s>(cx: &mut Scope<'s, '_>, form: Gc<'s, Node>, submitter: Option<Gc<'s, Node>>) -> Attributes {
    let mut a = Attributes {
        action: form.attribute(cx, "action").unwrap_or_default().trim_matches(is_html_space).to_owned(),
        method: parse_method(&form.attribute(cx, "method").unwrap_or_default()),
        target: form.attribute(cx, "target").unwrap_or_default(),
        enctype: parse_enctype(&form.attribute(cx, "enctype").unwrap_or_default()),
    };
    if let Some(s) = submitter.filter(|s| s.is_html_element("input") || s.is_html_element("button")) {
        if let Some(v) = s.attribute(cx, "formaction") {
            a.action = v.trim_matches(is_html_space).to_owned();
        }
        if let Some(v) = s.attribute(cx, "formenctype") {
            a.enctype = parse_enctype(&v);
        }
        if let Some(v) = s.attribute(cx, "formmethod") {
            a.method = parse_method(&v);
        }
        if let Some(v) = s.attribute(cx, "formtarget") {
            a.target = v;
        }
    }
    a
}

/// Blink `FormDataEncoder::EncodingFromAcceptCharset` и `EncodingForFormSubmission`: первая
/// известная метка `accept-charset` (разделители — пробел и запятая), иначе кодировка документа;
/// UTF-16 и `replacement` — UTF-8 («output encoding»).
fn submission_encoding(accept_charset: Option<&str>, document: &'static Encoding) -> &'static Encoding {
    let picked = accept_charset
        .and_then(|v| v.split([' ', ',']).filter(|t| !t.is_empty()).find_map(|t| Encoding::for_label(t.as_bytes())));
    picked.unwrap_or(document).output_encoding()
}

/// Blink `FormDataEncoder::EncodeStringAsFormData` (режим `kNormalizeCRLF`) над байтами строки в
/// кодировке `enc` (незакодируемое — `&#N;`, Blink `UnencodableHandling::kXmlCharRef`):
/// ASCII-буквы, цифры и `-._*` — как есть, пробел — `+`, перевод строки (`LF`, одиночный `CR`,
/// `CRLF`) — `%0D%0A`, прочее — `%XX`.
fn encode_component(out: &mut String, s: &str, enc: &'static Encoding) {
    let (bytes, _, _) = enc.encode(s);
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.' | b'_' | b'*') {
            out.push(c as char);
        } else if c == b' ' {
            out.push('+');
        } else if c == b'\n' || (c == b'\r' && bytes.get(i + 1) != Some(&b'\n')) {
            out.push_str("%0D%0A");
        } else if c != b'\r' {
            out.push_str(&format!("%{c:02X}"));
        }
        i += 1;
    }
}

/// `application/x-www-form-urlencoded` списка записей (Blink `FormData::EncodeFormData`):
/// у файла — его имя.
pub(crate) fn urlencoded(entries: &[(String, String)], enc: &'static Encoding) -> String {
    let mut out = String::new();
    for (name, value) in entries {
        if !out.is_empty() {
            out.push('&');
        }
        encode_component(&mut out, name, enc);
        out.push('=');
        encode_component(&mut out, value, enc);
    }
    out
}

/// `text/plain` списка записей (Blink `FormDataEncoder::AddKeyValuePairAsFormData` с
/// `kTextPlain`): `имя=значение` и CRLF на запись, байты в кодировке `enc` (незакодируемое —
/// `&#N;`), переводы строк (`LF`, одиночный `CR`) — CRLF.
fn text_plain(entries: &[(String, String)], enc: &'static Encoding) -> Vec<u8> {
    fn normalized(out: &mut Vec<u8>, s: &str, enc: &'static Encoding) {
        let (b, _, _) = enc.encode(s);
        for (i, &c) in b.iter().enumerate() {
            if c == b'\n' || (c == b'\r' && b.get(i + 1) != Some(&b'\n')) {
                out.extend_from_slice(b"\r\n");
            } else if c != b'\r' {
                out.push(c);
            }
        }
    }
    let mut out = Vec::new();
    for (name, value) in entries {
        normalized(&mut out, name, enc);
        out.push(b'=');
        normalized(&mut out, value, enc);
        out.extend_from_slice(b"\r\n");
    }
    out
}

/// Песочница без `allow-forms` у документа окна (Blink `IsSandboxed(kForms)`; флаги — с
/// создания кадра или фиксации навигации, вместе с флагами предков).
pub(crate) fn forms_sandboxed<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> bool {
    crate::frames::sandbox_of(cx, w).forms
}

/// Blink `LocalFrame::CanNavigate` (HTML «allowed to navigate»): может ли документ окна `w`
/// начать навигацию окна `target` к `dest` (`None` — URL ещё нет, Blink `NullURL()`: поиск окна
/// по имени без навигации). Ошибка — причина из сообщения Blink (`PrintNavigationErrorMessage`
/// печатает вызывающий).
///
/// Своё окно — да. `javascript:` — только в окно того же происхождения. В песочнице — только
/// потомки и вершина: вершина — с `allow-top-navigation`, либо с
/// `allow-top-navigation-by-user-activation` при временной активации источника. Без песочницы —
/// окно, у которого источник того же происхождения, что оно или один из его предков
/// (`CanAccessAncestor`); вершина чужого происхождения (фреймбастинг, chromestatus
/// 5851021045661696) — только при липкой активации источника, навигации внутри происхождения
/// вершины или того же регистрируемого домена и схемы; иначе — нет.
pub(crate) fn can_navigate<'s>(
    cx: &mut Scope<'s, '_>,
    w: Gc<'s, Window>,
    target: Gc<'s, Window>,
    dest: Option<&Url>,
) -> Result<(), &'static str> {
    if Gc::ptr_eq(w, target) {
        return Ok(());
    }
    if dest.is_some_and(|u| u.protocol() == "javascript") && !w.same_origin(cx, &target) {
        return Err("The frame attempting navigation must be same-origin with the target if navigating to a javascript: url");
    }
    let flags = crate::frames::sandbox_of(cx, w);
    let is_top = target.parent_window(cx).is_none();
    if flags.navigation {
        let descendant = is_inclusive_descendant(cx, target, w);
        let activation = crate::user_activation::has_transient(cx, w);
        // Blink: вершина — `Tree().Top()` источника; окон верхнего уровня, кроме вершины страницы
        // (всплывающих с `opener`), у страницы нет — проверки всплывающего окна здесь не нужны.
        // `can_navigate_top_without_user_gesture` политики документа снимается только песочницей,
        // которую документ задал себе сам (CSP `sandbox`); флаги здесь — от атрибута `sandbox`
        // владельца (встраивающий разрешил явно), так что липкая активация не требуется.
        sandbox_permits(flags, is_top, descendant, activation)?;
        if is_top {
            return Ok(());
        }
    }
    if can_access_ancestor(cx, w, target) {
        return Ok(());
    }
    // Окно без родителя: его открыватель или кадр того же происхождения, что предок
    // открывателя, — да; открывателей у окон страницы нет.
    if is_top {
        let sticky = crate::user_activation::has_sticky(w);
        if sticky || dest.is_some_and(|u| same_origin_url(cx, target, u)) || same_site_url(cx, target, dest) {
            return Ok(());
        }
        // `GetContentSettings()->allow_popup` — у профиля без исключений сайтов ложь.
        return Err("The frame attempting navigation is targeting its top-level window, but is neither same-origin with its target nor has it received a user gesture. See https://www.chromestatus.com/feature/5851021045661696.");
    }
    Err("The frame attempting navigation is neither same-origin with the target, nor is it the target's parent or opener.")
}

/// Запреты [`can_navigate`] в песочнице для цели — не своего окна: `is_top` — вершина,
/// `descendant` — потомок окна-источника, `activation` — у источника временная активация.
/// Пропущенный потомок проверяется дальше как без песочницы.
fn sandbox_permits(flags: Sandbox, is_top: bool, descendant: bool, activation: bool) -> Result<(), &'static str> {
    if !descendant && !is_top {
        return Err("The frame attempting navigation is sandboxed, and is therefore disallowed from navigating its ancestors.");
    }
    if is_top {
        if flags.top_navigation && flags.top_navigation_by_user_activation {
            return Err("The frame attempting navigation of the top-level window is sandboxed, but the flag of 'allow-top-navigation' or 'allow-top-navigation-by-user-activation' is not set.");
        }
        if flags.top_navigation && !activation {
            return Err("The frame attempting navigation of the top-level window is sandboxed with the 'allow-top-navigation-by-user-activation' flag, but has no user activation (aka gesture). See https://www.chromestatus.com/feature/5629582019395584.");
        }
    }
    Ok(())
}

/// Blink `CanAccessAncestor`: источник `w` того же происхождения, что `target` или один из его
/// предков; документы `file:` — между собой да.
fn can_access_ancestor<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, target: Gc<'s, Window>) -> bool {
    let local = w.opaque(cx).is_none() && w.origin_url(cx).protocol() == "file";
    let mut cur = Some(target);
    while let Some(a) = cur {
        if w.same_origin(cx, &a) || (local && a.opaque(cx).is_none() && a.origin_url(cx).protocol() == "file") {
            return true;
        }
        cur = a.parent_window(cx);
    }
    false
}

/// `target`'s origin `CanAccess(SecurityOrigin::Create(url))`: происхождение документа окна —
/// кортеж, равный происхождению `url` (непрозрачные и `file:` — нет).
fn same_origin_url<'s>(cx: &mut Scope<'s, '_>, target: Gc<'s, Window>, url: &Url) -> bool {
    if target.opaque(cx).is_some() {
        return false;
    }
    let t = crate::address::document_origin(&target.origin_url(cx));
    t != "null" && t == crate::address::document_origin(url)
}

/// Blink `LocalFrame::CanNavigate`: регистрируемый домен (`GetDomainAndRegistry` с частными
/// реестрами) домена происхождения окна `target` (`SecurityOrigin::Domain()` — с учётом
/// `document.domain`, [`Window::domain`]) и хоста `dest` непуст и один, схемы равны. Реестр общих
/// суффиксов — у сети (хранилище cookie окна, [`crate::CookieStore::registrable_domain`]).
fn same_site_url<'s>(cx: &mut Scope<'s, '_>, target: Gc<'s, Window>, dest: Option<&Url>) -> bool {
    let Some(dest) = dest else { return false };
    let Some(store) = target.cookie_store() else { return false };
    let domain = target.domain(cx);
    let scheme = target.origin_url(cx);
    same_site(&**store, &domain, scheme.protocol(), dest)
}

/// Один ли сайт у документов окон (у Chrome — общий процесс отрисовки): одно окно, одно происхождение
/// или сайт; документ с непрозрачным происхождением — сам по себе.
pub(crate) fn same_site_windows<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Window>, b: Gc<'s, Window>) -> bool {
    if Gc::ptr_eq(a, b) {
        return true;
    }
    if b.opaque(cx).is_some() || a.opaque(cx).is_some() {
        return false;
    }
    let url = b.origin_url(cx);
    same_origin_url(cx, a, &url) || same_site_url(cx, a, Some(&url))
}

/// Сравнение сайтов [`same_site_url`]: домен `domain` происхождения цели со схемой `scheme` и
/// URL назначения `dest`.
fn same_site(store: &dyn crate::CookieStore, domain: &str, scheme: &str, dest: &Url) -> bool {
    match (registrable_domain(store, domain), registrable_domain(store, dest.host())) {
        (Some(a), Some(b)) => a == b && scheme == dest.protocol(),
        _ => false,
    }
}

/// Blink `network_utils::GetDomainAndRegistry(host, kIncludePrivateRegistries)`: у IP-адреса и
/// пустого хоста — нет; иначе — по реестру `store`.
pub(crate) fn registrable_domain(store: &dyn crate::CookieStore, host: &str) -> Option<String> {
    let bare = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host);
    if host.is_empty() || bare.parse::<std::net::IpAddr>().is_ok() {
        return None;
    }
    store.registrable_domain(host).map(|d| d.to_ascii_lowercase())
}

/// Вершина цепочки кадров окна.
pub(crate) fn top<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Gc<'s, Window> {
    let mut t = w;
    while let Some(p) = t.parent_window(cx) {
        t = p;
    }
    t
}

/// Следующий кадр в прямом порядке дерева кадров `root` после `w` (Blink
/// `FrameTree::TraverseNext(stay_within)`); снятые кадры пропускаются.
pub(crate) fn next_frame<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, root: Gc<'s, Window>) -> Option<Gc<'s, Window>> {
    if let Some(c) = first_live_child(cx, w, 0) {
        return Some(c);
    }
    let mut cur = w;
    loop {
        if Gc::ptr_eq(cur, root) {
            return None;
        }
        let parent = cur.parent_window(cx)?;
        let mut i = 0;
        while let Some(c) = parent.child_frame(cx, i) {
            i += 1;
            if Gc::ptr_eq(c, cur) {
                break;
            }
        }
        if let Some(s) = first_live_child(cx, parent, i) {
            return Some(s);
        }
        cur = parent;
    }
}

fn first_live_child<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, from: usize) -> Option<Gc<'s, Window>> {
    let mut i = from;
    while let Some(c) = w.child_frame(cx, i) {
        if !c.is_closed(cx) {
            return Some(c);
        }
        i += 1;
    }
    None
}

/// Blink `FrameTree::FindFrameForNavigationInternal` (без связанных страниц: других вкладок
/// у страницы нет): `_self`/пусто, `_top`, `_parent`; `_blank` — нет; иначе по имени — сначала
/// само окно и его потомки, затем всё дерево от вершины.
pub(crate) fn find_target<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, name: &str) -> Option<Gc<'s, Window>> {
    if name.is_empty() || name.eq_ignore_ascii_case("_self") {
        return Some(w);
    }
    if name.eq_ignore_ascii_case("_top") {
        return Some(top(cx, w));
    }
    if name.eq_ignore_ascii_case("_parent") {
        return Some(w.parent_window(cx).unwrap_or(w));
    }
    if name.eq_ignore_ascii_case("_blank") {
        return None;
    }
    let mut cur = Some(w);
    while let Some(f) = cur {
        if <Window as WindowMethods<Dom>>::name(f, cx) == name {
            return Some(f);
        }
        cur = next_frame(cx, f, w);
    }
    let t = top(cx, w);
    let mut cur = Some(t);
    while let Some(f) = cur {
        if <Window as WindowMethods<Dom>>::name(f, cx) == name && !is_inclusive_descendant(cx, f, w) {
            return Some(f);
        }
        cur = next_frame(cx, f, t);
    }
    None
}

fn is_inclusive_descendant<'s>(cx: &mut Scope<'s, '_>, f: Gc<'s, Window>, of: Gc<'s, Window>) -> bool {
    let mut cur = Some(f);
    while let Some(w) = cur {
        if Gc::ptr_eq(w, of) {
            return true;
        }
        cur = w.parent_window(cx);
    }
    false
}

/// Blink `FrameLoadRequest::CleanNavigationTarget`: цель с переводом строки или табуляцией и
/// `<` — `_blank`.
pub(crate) fn clean_target(t: String) -> String {
    if t.contains(['\n', '\r', '\t']) && t.contains('<') { "_blank".into() } else { t }
}

/// Список записей формы и пары его строк.
type Entries<'s> = (Gc<'s, untra_web::FormData>, Vec<(String, String)>);

/// Список записей формы (HTML «constructing the entry list» с событием `formdata`) в кодировке
/// `enc` парами строк: у файла — имя файла.
fn entry_list<'s>(
    cx: &mut Scope<'s, '_>,
    form: Gc<'s, Node>,
    submitter: Option<Gc<'s, Node>>,
    enc: &'static Encoding,
) -> Option<Entries<'s>> {
    let fd = forms::construct_entry_list(cx, form, submitter, enc.name())?;
    let mut out = Vec::new();
    let mut i = 0;
    while let Some((name, v)) = <untra_web::FormData as FormDataMethods<Dom>>::iter_pair(fd, cx, i) {
        let value = match v {
            FileOrString::String(s) => s,
            FileOrString::File(f) => f.file_name().unwrap_or_default().to_owned(),
        };
        out.push((name, value));
        i += 1;
    }
    Some((fd, out))
}

/// Навигация, которую планирует отправка формы: целевое окно, URL и тело `POST`.
struct Planned<'s> {
    target: FormTarget<'s>,
    url: Url,
    post: Option<FormPost>,
    /// `no-referrer` у `rel=noreferrer` (Blink `FrameLoadRequest::SetNoReferrer`), иначе —
    /// политика документа при планировании (запрос создаёт `FormSubmission::Create`).
    referrer_policy: &'static str,
}

/// Целевое окно отправки: найденное или новое окно верхнего уровня (`_blank`, неизвестное имя;
/// Blink `CreateNewWindow`) с именем и `opener`.
enum FormTarget<'s> {
    Window(Gc<'s, Window>),
    New { name: String, opener: bool },
}

/// Связи `rel` формы (Blink `HTMLFormElement::ParseAttribute`: пробелы ASCII, без учёта
/// регистра ASCII): `noreferrer`, `noopener`, `opener`.
fn form_rel<'s>(cx: &mut Scope<'s, '_>, form: Gc<'s, Node>) -> crate::hyperlink::Rel {
    let v = form.attribute(cx, "rel");
    crate::hyperlink::Rel::parse(v.as_deref())
}

/// HTML «submit» после событий (Blink `ScheduleFormSubmission`): `submit()` и неотменённое
/// событие `submit`. Документ без окна, неподключённая форма, повторный вход (идёт отправка
/// или событие `formdata` этой формы) — ничего; `dialog` — ничего (диалог закрывает
/// [`crate::html_dialog::submit_form`] до вызова); песочница без `allow-forms` — ничего. Целевой кадр — по `formtarget`/`target`/`target`
/// элемента `base`; новое окно (`_blank`, неизвестное имя) и окно верхнего уровня — запрос
/// навигации хозяину страницы ([`crate::top_navigation`]); `mailto:` не поддержан — stderr.
pub(crate) fn submit<'s>(cx: &mut Scope<'s, '_>, form: Gc<'s, Node>, submitter: Option<Gc<'s, Node>>) {
    let Some(doc) = node::doc_of(cx, form) else { return };
    let Some(w) = node::window_of(cx, doc) else { return };
    let st = forms::state(cx, form);
    if !crate::shadow::is_connected(cx, form) || st.submitting || st.constructing_entries {
        return;
    }
    forms::update(cx, form, |s| s.submitting = true);
    let planned = plan(cx, form, doc, w, submitter);
    forms::update(cx, form, |s| s.submitting = false);
    if let Some(p) = planned {
        schedule(cx, w, p);
    }
}

/// Blink `FormSubmission::Create` и проверки `ScheduleFormSubmission` до постановки задачи:
/// целевое окно и URL навигации (`GET`: запрос — записи формы).
fn plan<'s>(
    cx: &mut Scope<'s, '_>,
    form: Gc<'s, Node>,
    doc: Gc<'s, Node>,
    w: Gc<'s, Window>,
    submitter: Option<Gc<'s, Node>>,
) -> Option<Planned<'s>> {
    let attrs = attributes(cx, form, submitter);
    if attrs.method == Method::Dialog {
        return None;
    }
    let raw = if attrs.action.is_empty() {
        <Node as untra_bindings::DocumentMethods<Dom>>::url(doc, cx)
    } else {
        attrs.action.clone()
    };
    // Blink `FormSubmission::Create`: список записей (событие `formdata`) строится и при
    // неразобранном `action`; навигации тогда нет.
    let parsed = node::encoding_parse_url(cx, form, &raw);
    let mailto = parsed.as_ref().is_ok_and(|u| u.protocol() == "mailto");
    let enc = if mailto {
        UTF_8
    } else {
        let accept = form.attribute(cx, "accept-charset");
        submission_encoding(accept.as_deref(), node::document_encoding(cx, doc))
    };
    let (fd, entries) = entry_list(cx, form, submitter, enc)?;
    let mut url = parsed.ok()?;
    let base_target = crate::hyperlink::base_target(cx, form);
    let name = clean_target(if attrs.target.is_empty() { base_target.unwrap_or_default() } else { attrs.target });
    let rel = form_rel(cx, form);
    let target = match find_target(cx, w, &name) {
        // Песочница не пускает в чужое окно: навигации нет (Blink `FindOrCreateFrameForNavigation`
        // → `CanNavigate` с сообщением консоли).
        Some(t) => {
            if let Err(reason) = can_navigate(cx, w, t, Some(&url)) {
                crate::top_navigation::navigation_error(cx, w, t, reason);
                return None;
            }
            FormTarget::Window(t)
        }
        None => {
            // Blink `FormSubmission::Create`: `noreferrer`, `noopener`, `_blank` без `opener` —
            // без `opener`.
            let blank = name.eq_ignore_ascii_case("_blank");
            let opener = !(rel.noreferrer || rel.noopener || (blank && !rel.opener));
            FormTarget::New { name: if blank { String::new() } else { name }, opener }
        }
    };
    // Обработчики `formdata` могли снять форму.
    if !crate::shadow::is_connected(cx, form) || forms_sandboxed(cx, w) {
        return None;
    }
    if mailto {
        eprintln!("untra: form submission is not supported: mailto {}", untra_url::without_userinfo(url.as_str()));
        return None;
    }
    // Blink `FormSubmission::Create`: тело `POST` по `enctype`, у `GET` — запрос URL.
    let post = match attrs.method {
        Method::Post => Some(match attrs.enctype {
            Enctype::UrlEncoded => FormPost {
                body: urlencoded(&entries, enc).into_bytes(),
                content_type: "application/x-www-form-urlencoded".into(),
            },
            Enctype::TextPlain => FormPost { body: text_plain(&entries, enc), content_type: "text/plain".into() },
            // `EncodeMultiPartFormData` с границей `GenerateUniqueBoundaryString` в кодировке
            // отправки `enc` (`ConstructEntryList` с `EncodingForFormSubmission`).
            Enctype::Multipart => {
                // У Chrome навигация кончается страницей ошибки, здесь её нет (SPEC, долги): отправки нет.
                let x = match untra_web::BodyInit::FormData(fd).extract_encoded(cx, enc) {
                    Ok(x) => x,
                    Err(e) => {
                        eprintln!("untra: form submission failed: {}: file cannot be read ({:?})", untra_url::without_userinfo(url.as_str()), e.error);
                        return None;
                    }
                };
                FormPost { body: x.bytes, content_type: x.content_type.unwrap_or_default() }
            }
        }),
        _ => {
            if url.protocol() != "javascript" {
                url.set_query(Some(&urlencoded(&entries, enc)));
            }
            None
        }
    };
    let referrer_policy = if rel.noreferrer { Some("no-referrer") } else { w.referrer_policy() };
    Some(Planned { target, url, post, referrer_policy: referrer_policy.unwrap_or(crate::subresources::DEFAULT_POLICY) })
}

/// Blink `Frame::ScheduleFormSubmission`: навигация целевого окна задачей `DomManipulation`;
/// новая отправка в то же окно до задачи отменяет прежнюю. `javascript:` — сразу (Blink
/// `FormSubmission::Navigate` без задачи). Инициатор — окно формы `source`. Замена записи окна
/// верхнего уровня решается сейчас (Blink `FormSubmission::Create`); новое окно — задачей без
/// отмены (окно новое).
fn schedule<'s>(cx: &mut Scope<'s, '_>, source: Gc<'s, Window>, p: Planned<'s>) {
    let Planned { target, url, post, referrer_policy } = p;
    let target = match target {
        FormTarget::Window(t) => t,
        FormTarget::New { name, opener } => {
            let source = Root::new(source);
            post_task(cx, TaskSource::DomManipulation, move |cx| {
                let source = source.get(cx);
                let disposition = crate::top_navigation::NewWindowDisposition::ForegroundTab;
                let target = crate::top_navigation::NavigationTarget::New { name, opener, disposition };
                let top = top(cx, source);
                let req = crate::top_navigation::Request {
                    source,
                    url,
                    handling: crate::top_navigation::NavigationHandling::Push,
                    kind: crate::top_navigation::InitiatorKind::Form,
                    post,
                    referrer_policy: Some(referrer_policy),
                    target,
                    decided: true,
                    by_policy: false,
                };
                Window::request_top_navigation(top, cx, req);
                Ok(())
            });
            return;
        }
    };
    let owner = target.frames_state(cx).and_then(|f| f.frame_element.get(cx));
    let replace = owner.is_none()
        && crate::top_navigation::should_replace(cx, target, source, crate::top_navigation::InitiatorKind::Form, &url);
    let send = Send { url, post, referrer_policy, replace };
    if send.url.protocol() == "javascript" {
        navigate(cx, target, owner, source, send);
        return;
    }
    let st = Window::ensure_frames(target, cx);
    let version = st.form_task.get(cx) + 1;
    st.form_task.set(cx, version);
    let target = Root::new(target);
    let owner = owner.map(Root::new);
    let source = Root::new(source);
    post_task(cx, TaskSource::DomManipulation, move |cx| {
        let target = target.get(cx);
        if target.frames_state(cx).is_some_and(|f| f.form_task.get(cx) == version) && !target.is_closed(cx) {
            let owner = owner.map(|o| o.get(cx));
            let source = source.get(cx);
            navigate(cx, target, owner, source, send);
        }
        Ok(())
    });
}

/// Запрос отправки без окон (живёт в задаче).
struct Send {
    url: Url,
    post: Option<FormPost>,
    referrer_policy: &'static str,
    /// Замена записи окна верхнего уровня (решена при планировании).
    replace: bool,
}

/// Навигация окна: кадр — через создателя кадров страницы; верхний уровень — «navigate»
/// (`GET` к фрагменту — навигация к фрагменту, иначе запрос навигации хозяину страницы).
fn navigate<'s>(cx: &mut Scope<'s, '_>, target: Gc<'s, Window>, owner: Option<Gc<'s, Node>>, source: Gc<'s, Window>, s: Send) {
    match owner {
        Some(o) => crate::frames::navigate_owner(cx, o, s.url, source, s.post, Some(s.referrer_policy)),
        None => {
            let how = if s.replace { crate::history::Handling::Replace } else { crate::history::Handling::Push };
            let nav = crate::location::Nav {
                source,
                kind: crate::top_navigation::InitiatorKind::Form,
                post: s.post,
                referrer_policy: Some(s.referrer_policy),
                decided: true,
                element: None,
                trusted: false,
            };
            crate::location::navigate_with(cx, target, s.url, how, nav);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use encoding_rs::{EUC_KR, ISO_2022_JP, SHIFT_JIS, UTF_16LE, WINDOWS_1252};

    fn one(name: &str, value: &str, enc: &'static Encoding) -> String {
        urlencoded(&[(name.into(), value.into())], enc)
    }

    #[test]
    fn urlencoded_bytes() {
        assert_eq!(one("a b", "x-._*~!'()", UTF_8), "a+b=x-._*%7E%21%27%28%29");
        assert_eq!(one("n", "a\nb\rc\r\nd", UTF_8), "n=a%0D%0Ab%0D%0Ac%0D%0Ad");
        assert_eq!(one("n", "é", UTF_8), "n=%C3%A9");
        assert_eq!(one("n", "é", WINDOWS_1252), "n=%E9");
        assert_eq!(urlencoded(&[("a".into(), "1".into()), ("b".into(), String::new())], UTF_8), "a=1&b=");
        assert_eq!(urlencoded(&[], UTF_8), "");
    }

    #[test]
    fn urlencoded_unencodable_is_ncr() {
        assert_eq!(one("n", "가", EUC_KR), "n=%B0%A1");
        assert_eq!(one("n", "\u{4E02}", EUC_KR), "n=%26%2319970%3B");
        assert_eq!(one("n", "\u{20AC}", SHIFT_JIS), "n=%26%238364%3B");
        // ISO-2022-JP: ссылка на символ — в ASCII, переход обратно в ASCII перед ней.
        assert_eq!(one("n", "\u{3042}\u{0102}", ISO_2022_JP), "n=%1B%24B%24%22%1B%28B%26%23258%3B");
    }

    #[test]
    fn accept_charset() {
        assert_eq!(submission_encoding(Some("bogus, euc-kr utf-8"), UTF_8), EUC_KR);
        assert_eq!(submission_encoding(Some(" ,bogus "), SHIFT_JIS), SHIFT_JIS);
        assert_eq!(submission_encoding(None, UTF_16LE), UTF_8);
        assert_eq!(submission_encoding(Some("utf-16le"), SHIFT_JIS), UTF_8);
    }

    #[test]
    fn sandbox_navigation() {
        let sb = Sandbox::parse(Some("allow-scripts"));
        let top = Sandbox::parse(Some("ALLOW-TOP-NAVIGATION\tallow-forms"));
        let by_activation = Sandbox::parse(Some("allow-top-navigation-by-user-activation"));
        let ok = |f, top, desc, act| sandbox_permits(f, top, desc, act).is_ok();
        // Песочница: потомки — да, родитель и чужие кадры — нет, вершина — с `allow-top-navigation`.
        assert!(ok(sb, false, true, false));
        assert!(!ok(sb, false, false, false));
        assert!(!ok(sb, true, false, true));
        assert!(ok(top, true, false, false));
        assert!(!ok(top, false, false, false));
        // Одного `allow-top-navigation-by-user-activation` мало без активации пользователя.
        assert!(!ok(by_activation, true, false, false));
        assert!(ok(by_activation, true, false, true));
        assert!(sandbox_permits(sb, true, false, false).unwrap_err().contains("'allow-top-navigation' or"));
        assert!(sandbox_permits(by_activation, true, false, false).unwrap_err().contains("has no user activation"));
    }

    #[test]
    fn registrable_domains() {
        struct Suffixes;
        impl crate::CookieStore for Suffixes {
            fn cookies_for_document(&self, _: &url::Url) -> String {
                String::new()
            }
            fn set_from_document(&self, _: &url::Url, _: &str) {}
            fn registrable_domain(&self, host: &str) -> Option<String> {
                Some(host.to_owned())
            }
        }
        assert_eq!(registrable_domain(&Suffixes, "WWW.A.test").as_deref(), Some("www.a.test"));
        assert_eq!(registrable_domain(&Suffixes, "127.0.0.1"), None);
        assert_eq!(registrable_domain(&Suffixes, "[::1]"), None);
        assert_eq!(registrable_domain(&Suffixes, ""), None);
    }

    /// Blink `LocalFrame::CanNavigate`: сайт вершины — по `SecurityOrigin::Domain()`
    /// (`document.domain`), а не по хосту URL; схема — происхождения.
    #[test]
    fn same_site_by_origin_domain() {
        struct TwoLabels;
        impl crate::CookieStore for TwoLabels {
            fn cookies_for_document(&self, _: &url::Url) -> String {
                String::new()
            }
            fn set_from_document(&self, _: &url::Url, _: &str) {}
            fn registrable_domain(&self, host: &str) -> Option<String> {
                let l: Vec<&str> = host.split('.').collect();
                (l.len() >= 2).then(|| l[l.len() - 2..].join("."))
            }
        }
        let u = |s: &str| Url::parse(s);
        assert!(same_site(&TwoLabels, "a.test", "https", &u("https://www.a.test/")));
        assert!(same_site(&TwoLabels, "x.a.test", "https", &u("https://a.test/")));
        assert!(!same_site(&TwoLabels, "a.test", "http", &u("https://a.test/")));
        assert!(!same_site(&TwoLabels, "b.test", "https", &u("https://a.test/")));
        // Непрозрачное происхождение — пустой домен; IP-адрес — без регистрируемого домена.
        assert!(!same_site(&TwoLabels, "", "https", &u("https://a.test/")));
        assert!(!same_site(&TwoLabels, "10.0.0.1", "https", &u("https://10.0.0.1/")));
    }

    #[test]
    fn sandbox_flags_parse_and_inherit() {
        assert_eq!(Sandbox::parse(None), Sandbox::default());
        let s = Sandbox::parse(Some(""));
        assert!(s.navigation && s.forms && s.top_navigation && s.top_navigation_by_user_activation);
        let f = Sandbox::parse(Some(" Allow-Forms\x0callow-top-navigation-by-user-activation "));
        assert!(f.navigation && !f.forms && f.top_navigation && !f.top_navigation_by_user_activation);
        // Флаги кадра — вместе с флагами родителя.
        let child = Sandbox::default().union(Sandbox::parse(Some("allow-forms allow-top-navigation")));
        assert!(child.navigation && !child.forms && !child.top_navigation);
        assert!(Sandbox::parse(Some("allow-forms")).union(Sandbox::parse(Some("allow-scripts"))).forms);
        let allowed = Sandbox::parse(Some("allow-storage-access-by-user-activation"));
        assert!(s.storage_access && !allowed.storage_access);
        assert!(allowed.union(Sandbox::parse(Some("allow-scripts"))).storage_access);
    }

    #[test]
    fn charset_names() {
        // Значение `_charset_` — имя кодировки отправки (Blink `TextEncoding::GetName`).
        assert_eq!(submission_encoding(Some("euc-kr"), UTF_8).name(), "EUC-KR");
        assert_eq!(submission_encoding(Some("sjis"), UTF_8).name(), "Shift_JIS");
        assert_eq!(submission_encoding(None, WINDOWS_1252).name(), "windows-1252");
        assert_eq!(submission_encoding(None, UTF_16LE).name(), "UTF-8");
    }

    #[test]
    fn target_cleaning() {
        assert_eq!(clean_target("a\n<b".into()), "_blank");
        assert_eq!(clean_target("a<b".into()), "a<b");
    }
}
