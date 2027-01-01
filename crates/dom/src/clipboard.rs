// Copyright 2019 The Chromium Authors (Blink `modules/clipboard`; BSD-3-Clause, см. LICENSE
// Chromium). Перенос на Rust — Untra (ADR 010 п. 5).
//! Async Clipboard API: `navigator.clipboard` (`Clipboard`) и `ClipboardItem` (Blink
//! `modules/clipboard/clipboard.cc`, `clipboard_promise.cc`, `clipboard_item.cc`).
//!
//! Буфер обмена — память страницы потока ([`Buffer`]): системный буфер ОС не читается и не
//! пишется. Порядок проверок — Blink `ClipboardPromise::ValidatePreconditions`: окно в фокусе,
//! политика разрешений, затем разрешение (в Chrome — ответ `PermissionService`, здесь —
//! [`crate::permission_overrides::state`] и транзитная активация); отказ по разрешению и сама операция
//! приходят задачей цикла (Mojo-ответ браузера).

use crate::event_target::EventTargetImpl;
use crate::permission_overrides::{self, Answer, Permission};
use crate::{Dom, Window};
use std::cell::RefCell;
use untra_bindings::{ClipboardItemMethods, ClipboardMethods, ClipboardUnsanitizedFormats, PermissionState};
use untra_js::event_loop::{TaskSource, post_task};
use untra_js::{AnyGc, Error, Fallible, Gc, JsObject, JsPromise, JsValue, MemberVec, Root, Scope, Trace, TracedPromise, Wrappable, WrapperSlot};
use untra_web::Blob;

const PLAIN: &str = "text/plain";
const HTML: &str = "text/html";
const SVG: &str = "image/svg+xml";
const PNG: &str = "image/png";
/// `ui::kWebClipboardFormatPrefix`.
const WEB_PREFIX: &str = "web ";
/// `ClipboardHost::kMaxFormatSize`.
const MAX_FORMAT_SIZE: usize = 1024;
/// `ui::kMaxRegisteredClipboardFormats`.
const MAX_CUSTOM_FORMATS: usize = 100;
const WRITE: Op = ("write", "Clipboard");
const POLICY_MESSAGE: &str = "The Clipboard API has been blocked because of a permissions policy applied to the current document. See https://crbug.com/414348233 for more details.";

/// Содержимое буфера обмена сессии (Blink `SystemClipboard`, Chrome — `ui::Clipboard`).
#[derive(Default, Clone)]
struct Buffer {
    plain: Option<String>,
    html: Option<String>,
    svg: Option<String>,
    png: Option<Vec<u8>>,
    /// `web …` пользовательские форматы (имя с префиксом, байты).
    custom: Vec<(String, Vec<u8>)>,
    /// `SystemClipboard::SequenceNumber`: растёт при каждой записи.
    sequence: u64,
}

thread_local! {
    static BUFFER: RefCell<Buffer> = RefCell::new(Buffer::default());
}

/// Запись простого текста (`SystemClipboard::WritePlainText` и `CommitWrite`): прочие форматы очищаются.
pub(crate) fn write_plain_text(text: &str) {
    BUFFER.with(|b| {
        let mut b = b.borrow_mut();
        let sequence = b.sequence + 1;
        *b = Buffer { plain: Some(text.to_owned()), sequence, ..Buffer::default() };
    });
}

/// Разметка буфера (`SystemClipboard::ReadHTML`); `None` — формата нет.
pub(crate) fn read_html() -> Option<String> {
    BUFFER.with(|b| b.borrow().html.clone())
}

/// Запись набора форматов одной фиксацией (`CommitWrite`).
pub(crate) fn write_formats(plain: Option<String>, html: Option<String>) {
    BUFFER.with(|b| {
        let mut b = b.borrow_mut();
        let sequence = b.sequence + 1;
        *b = Buffer { plain, html, sequence, ..Buffer::default() };
    });
}

/// `SystemClipboard::ReadPlainText`: пустой буфер — пустая строка.
pub(crate) fn read_plain_text() -> String {
    BUFFER.with(|b| b.borrow().plain.clone().unwrap_or_default())
}

/// Номер последней записи.
pub(crate) fn sequence() -> u64 {
    BUFFER.with(|b| b.borrow().sequence)
}

/// Форматы буфера (`ReadAvailableCustomAndStandardFormats`), только поддержанные `ClipboardItem.supports`.
fn available_formats() -> Vec<String> {
    BUFFER.with(|b| {
        let b = b.borrow();
        let mut v = Vec::new();
        if b.plain.as_deref().is_some_and(|t| !t.is_empty()) {
            v.push(PLAIN.to_owned());
        }
        if b.html.is_some() {
            v.push(HTML.to_owned());
        }
        if b.svg.is_some() {
            v.push(SVG.to_owned());
        }
        if b.png.is_some() {
            v.push(PNG.to_owned());
        }
        v.extend(b.custom.iter().map(|(n, _)| n.clone()));
        v
    })
}

/// Байты формата `ty` из буфера.
fn read_format(ty: &str) -> Option<Vec<u8>> {
    BUFFER.with(|b| {
        let b = b.borrow();
        match ty {
            PLAIN => b.plain.as_ref().map(|s| s.as_bytes().to_vec()),
            HTML => b.html.as_ref().map(|s| s.as_bytes().to_vec()),
            SVG => b.svg.as_ref().map(|s| s.as_bytes().to_vec()),
            PNG => b.png.clone(),
            _ => b.custom.iter().find(|(n, _)| n == ty).map(|(_, d)| d.clone()),
        }
    })
}

/// Blink `Clipboard::ParseWebCustomFormat`: `web <тип/подтип>` → `тип/подтип`; иначе пусто.
fn parse_web_custom_format(format: &str) -> String {
    let Some(rest) = format.strip_prefix(WEB_PREFIX) else { return String::new() };
    let (top, sub) = match rest.split_once('/') {
        Some(p) => p,
        None => return String::new(),
    };
    let token = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&c));
    if !token(top) || !token(sub) {
        return String::new();
    }
    format!("{}/{}", top.to_ascii_lowercase(), sub.to_ascii_lowercase())
}

/// `ClipboardItem.supports` (Blink `ClipboardItem::supports`, окно: не воркер).
fn supports(ty: &str) -> bool {
    if ty.len() >= MAX_FORMAT_SIZE {
        return false;
    }
    if !parse_web_custom_format(ty).is_empty() {
        return true;
    }
    matches!(ty, PNG | PLAIN | HTML | SVG)
}

/// Метод и интерфейс для текстов отказов (`Failed to execute 'm' on 'I': …`).
type Op = (&'static str, &'static str);

/// Исключение метода: приставку `Failed to execute …` добавляют привязки.
fn dom_err(name: &'static str, message: &str) -> Error {
    Error::Dom { name, message: message.to_owned() }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Read,
    Write,
    /// Запись с форматами `web …` (`will_be_sanitized = false`).
    WriteCustom,
}

/// Окно операции и его профиль: проверки Blink `ValidatePreconditions` до запроса разрешения.
fn validate<'s>(cx: &mut Scope<'s, '_>, access: Access) -> Fallible<Gc<'s, Window>> {
    let Some(w) = crate::node::current_window(cx) else {
        return Err(dom_err("NotAllowedError", "Document detached."));
    };
    let doc = w.document(cx);
    if !crate::focus::is_document_focused(cx, doc) {
        return Err(dom_err("NotAllowedError", "Document is not focused."));
    }
    let feature = if access == Access::Read { "clipboard-read" } else { "clipboard-write" };
    if !crate::permissions_policy::feature_enabled(cx, &w, feature) {
        return Err(dom_err("NotAllowedError", POLICY_MESSAGE));
    }
    Ok(w)
}

/// Ответ `PermissionService::RequestPermission` (Chrome 157). Замена автоматизации разрешает только
/// `granted`: окна запроса нет. Состояние профиля: запись при `prompt` разрешается транзитной
/// активацией, чтение при `prompt` без пользователя отклоняется.
fn permission<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, access: Access) -> Fallible<bool> {
    // Blink `ValidatePreconditions`: санитарная запись с жестом — отдельное право, прочая — чтение и запись.
    let gesture = access != Access::Read && crate::user_activation::has_transient(cx, w);
    let p = Permission {
        key: if access == Access::Read { "clipboard-read" } else { "clipboard-write" },
        kind: if access == Access::Write && gesture { "clipboardSanitizedWrite" } else { "clipboardReadWrite" },
    };
    let state = match permission_overrides::state(cx, w.profile().map(|p| &**p), Some(w), p)? {
        Answer::Override(s) => return Ok(s == PermissionState::Granted),
        Answer::Profile(s) => s,
    };
    Ok(match state {
        PermissionState::Granted if access == Access::Read => true,
        // Запись в Chrome 157 без транзитной активации отклоняется и при `granted` профиля.
        PermissionState::Granted | PermissionState::Prompt => gesture,
        PermissionState::Denied => false,
    })
}

/// Что исполняет задача после ответа браузера.
enum Action {
    WriteText(String),
    Write(Vec<(String, Vec<u8>)>),
    ReadText,
    Read,
    /// Отказ по разрешению: текст Blink.
    Deny(String),
}

#[derive(Trace)]
struct Pending {
    promise: TracedPromise,
}

fn reject<'s>(cx: &mut Scope<'s, '_>, p: JsPromise<'s>, name: &'static str, message: &str) -> Result<(), JsValue<'s>> {
    let v = dom_err(name, message).into_value(cx).unwrap_or_else(|| JsValue::undefined(cx));
    p.reject(cx, v)
}

/// Исполняет `action` в окне: в Blink — продолжение после `PermissionService` и ответа `ClipboardHost`.
fn finish<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, p: JsPromise<'s>, action: Action, op: Op) -> Result<(), JsValue<'s>> {
    let doc = w.document(cx);
    let focused = |cx: &mut Scope<'s, '_>| crate::focus::is_document_focused(cx, doc);
    match action {
        Action::Deny(m) => reject(cx, p, "NotAllowedError", &m),
        Action::WriteText(text) => {
            write_plain_text(&text);
            let v = JsValue::undefined(cx);
            p.resolve(cx, v)
        }
        Action::Write(reps) => {
            let mut plain = None;
            let mut html = None;
            for (ty, data) in reps {
                let text = String::from_utf8_lossy(&data).into_owned();
                match ty.as_str() {
                    PLAIN => plain = Some(text),
                    HTML => html = Some(text),
                    _ => {}
                }
            }
            write_formats(plain, html);
            let v = JsValue::undefined(cx);
            p.resolve(cx, v)
        }
        Action::ReadText => {
            if !focused(cx) {
                return reject(cx, p, "NotAllowedError", &format!("Failed to execute '{}' on '{}': Document is not focused.", op.0, op.1));
            }
            let v = JsValue::string(cx, &read_plain_text());
            p.resolve(cx, v)
        }
        Action::Read => {
            if !focused(cx) {
                return reject(cx, p, "NotAllowedError", &format!("Failed to execute '{}' on '{}': Document is not focused.", op.0, op.1));
            }
            let types = available_formats().into_iter().filter(|t| supports(t)).collect::<Vec<_>>();
            let snapshot = types.iter().filter_map(|t| read_format(t).map(|d| (t.clone(), d))).collect();
            let item = ClipboardItem::create(cx, snapshot, sequence());
            let obj = untra_js::to_js(cx, item);
            let arr = JsObject::array(cx, &[obj.into()]);
            p.resolve(cx, arr.into())
        }
    }
}

/// Промис и задача `action` после ответа разрешения.
fn start<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, access: Access, action: Action, op: Op) -> Fallible<JsPromise<'s>> {
    let allowed = permission(cx, w, access)?;
    let action = if allowed {
        action
    } else if access == Access::Read {
        Action::Deny(format!("Failed to execute '{}' on '{}': Read permission denied.", op.0, op.1))
    } else {
        Action::Deny(format!("Failed to execute '{}' on '{}': Write permission denied.", op.0, op.1))
    };
    let promise = JsPromise::new(cx).ok_or(Error::Thrown)?;
    let pending = Gc::new(cx, Pending { promise: TracedPromise::empty() });
    pending.promise.set(cx, Some(promise));
    let (pending, win) = (Root::new(pending), Root::new(w));
    // Blink: `RequestPermission` — вызов по mojo в процесс браузера и ответ обратно; ответ
    // приходит не раньше следующей порции задач, поэтому `setTimeout(0)` успевает раньше
    // (съёмка Chrome 157: m,t,w). Два прыжка цикла: запрос уходит, ответ возвращается.
    post_task(cx, TaskSource::DomManipulation, move |cx| {
        let (pending, win) = (pending, win);
        post_task(cx, TaskSource::DomManipulation, move |cx| {
            let promise = pending.get(cx).promise.get(cx).expect("промис");
            let w = win.get(cx);
            finish(cx, w, promise, action, op)
        });
        Ok(())
    });
    Ok(promise)
}

impl ClipboardMethods<Dom> for EventTargetImpl {
    fn read<'s>(_this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        let w = validate(cx, Access::Read)?;
        start(cx, w, Access::Read, Action::Read, ("read", "Clipboard"))
    }

    /// `read(formats)`: Blink `HandleRead` — единственный несанитарный формат — `text/html`.
    fn read_2<'s>(_this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, formats: ClipboardUnsanitizedFormats) -> Fallible<JsPromise<'s>> {
        if let Some(list) = formats.unsanitized.as_ref().filter(|l| !l.is_empty()) {
            if list.len() > 1 {
                return Err(dom_err("NotAllowedError", "Reading multiple unsanitized formats is not supported."));
            }
            if list[0] != HTML {
                return Err(dom_err("NotAllowedError", &format!("The unsanitized type {} is not supported.", list[0])));
            }
        }
        let w = validate(cx, Access::Read)?;
        start(cx, w, Access::Read, Action::Read, ("read", "Clipboard"))
    }

    fn read_text<'s>(_this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        let w = validate(cx, Access::Read)?;
        start(cx, w, Access::Read, Action::ReadText, ("readText", "Clipboard"))
    }

    fn write<'s>(_this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, data: Vec<AnyGc<'s>>) -> Fallible<JsPromise<'s>> {
        if data.len() > 1 {
            return Err(dom_err("NotAllowedError", "Support for multiple ClipboardItems is not implemented."));
        }
        let Some(item) = data.first().and_then(|g| g.downcast::<ClipboardItem>()) else {
            // Нет элементов: ничего не делать (Blink `HandleWrite`).
            let promise = JsPromise::new(cx).ok_or(Error::Thrown)?;
            let v = JsValue::undefined(cx);
            let _ = promise.resolve(cx, v);
            return Ok(promise);
        };
        let reps = item.representations.clone();
        let custom = reps.iter().filter(|(t, _)| !parse_web_custom_format(t).is_empty()).count();
        if custom > MAX_CUSTOM_FORMATS {
            return Err(dom_err("NotAllowedError", "Number of custom formats exceeds the max limit which is set to 100."));
        }
        let access = if custom == 0 { Access::Write } else { Access::WriteCustom };
        let w = validate(cx, access)?;
        if let Some((t, _)) = reps.iter().find(|(t, _)| !supports(t)) {
            // Тип проверяется после разрешения: при отказе — отказ разрешения.
            if permission(cx, w, access)? {
                return Err(dom_err("NotAllowedError", &format!("Type {t} not supported on write.")));
            }
            return start(cx, w, access, Action::Write(Vec::new()), WRITE);
        }
        start(cx, w, access, Action::Write(reps), WRITE)
    }

    fn write_text<'s>(_this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, data: String) -> Fallible<JsPromise<'s>> {
        let w = validate(cx, Access::Write)?;
        start(cx, w, Access::Write, Action::WriteText(data), ("writeText", "Clipboard"))
    }

    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        crate::events::event_handler(cx, &this.listeners, name)
    }

    fn set_event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: Option<JsObject<'s>>) {
        crate::events::set_event_handler(cx, &this.listeners, name, value);
    }
}

/// `ClipboardItem`: типы и снимок данных, прочитанный `clipboard.read()`.
#[derive(Trace)]
pub struct ClipboardItem {
    wrapper: WrapperSlot,
    /// Представления: тип и байты.
    #[no_trace]
    representations: Vec<(String, Vec<u8>)>,
    /// Номер записи буфера в момент чтения.
    #[no_trace]
    sequence: u64,
    /// Промисы `getType` по представлениям: повторный вызов отдаёт тот же объект.
    promises: MemberVec<Pending>,
}

impl ClipboardItem {
    fn create<'s>(cx: &mut Scope<'s, '_>, representations: Vec<(String, Vec<u8>)>, sequence: u64) -> Gc<'s, ClipboardItem> {
        let count = representations.len();
        let item = Gc::new(cx, ClipboardItem { wrapper: WrapperSlot::new(), representations, sequence, promises: MemberVec::new() });
        for _ in 0..count {
            let slot = Gc::new(cx, Pending { promise: TracedPromise::empty() });
            item.promises.push(cx, slot);
        }
        item
    }
}

impl Wrappable for ClipboardItem {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "ClipboardItem"
    }
}

impl ClipboardItemMethods<Dom> for ClipboardItem {
    fn types<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Vec<String> {
        this.representations.iter().map(|(t, _)| t.clone()).collect()
    }

    fn get_type<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, type_: String) -> Fallible<JsPromise<'s>> {
        // Blink `getType` (ленивый режим): смена буфера проверяется первой — и для кэша, и для отсутствующего типа.
        if this.sequence != sequence() {
            let promise = JsPromise::new(cx).ok_or(Error::Thrown)?;
            reject(cx, promise, "InvalidStateError", "Failed to execute 'getType' on 'ClipboardItem': Clipboard data has changed").map_err(|_| Error::Thrown)?;
            return Ok(promise);
        }
        let found = this.representations.iter().position(|(t, _)| *t == type_);
        if let Some(cached) = found.and_then(|i| this.promises.get(cx, i)).and_then(|p| p.promise.get(cx)) {
            return Ok(cached);
        }
        let promise = JsPromise::new(cx).ok_or(Error::Thrown)?;
        match found {
            None => reject(cx, promise, "NotFoundError", "Failed to execute 'getType' on 'ClipboardItem': The type was not found"),
            Some(i) => {
                let blob = Blob::new(cx, this.representations[i].1.clone(), &type_);
                let obj = untra_js::to_js(cx, blob);
                promise.resolve(cx, obj.into())
            }
        }
        .map_err(|_| Error::Thrown)?;
        if let Some(p) = found.and_then(|i| this.promises.get(cx, i)) {
            p.promise.set(cx, Some(promise));
        }
        Ok(promise)
    }

    fn static_supports<'s>(_cx: &mut Scope<'s, '_>, type_: String) -> bool {
        supports(&type_)
    }
}
