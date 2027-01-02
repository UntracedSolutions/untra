//! Команды CDP (`cdpbackend.rs`) и ввода MCP (`broker::EnginePage`) странице: команда — тип с
//! полями, исполнение на `FullPage` и кодек кадра (ADR 070 п. 2). На потоке (`untra cdp`) команда исполняется без кодека; в процессе
//! движка (`--engine process`) — кадром вида [`Call::KIND`] (`u32` страница + поля) и ответом
//! `REPLY` с результатом. Исполнение одно и то же: клиент CDP разницы не видит.

use std::time::{Duration, Instant, SystemTime};

use serde_json::Value;
use untra_mcp::Navigated;
use untra_page::{
    CacheMode, CallArg, CallFrame, ConsoleMessage, KeyInput, Lifecycle, MouseInput, NetEntry, NodeBoxModel, NodeInfo,
    NodeRect, Properties, PropertyQuery, PrintError, PrintParams, Remote, RemoteError, RemoteOptions, RequestedNavigation, Rgba, ScreenshotError, ScreenshotParams,
    WheelInput,
};
// Нужны только кадру связи с движком (`--engine process`, unix).
#[cfg(unix)]
use std::sync::Arc;
#[cfg(unix)]
use std::time::UNIX_EPOCH;
#[cfg(unix)]
use untra_mcp::{Clicked, ConsoleEntry, Dialog, ElementState, InputMode, PageBackend, Scrolled, ShotFormat, ShotOptions};
#[cfg(unix)]
use untra_net::obstacle::Obstacle;
#[cfg(unix)]
use untra_profile::agent::AgentOverride;
#[cfg(unix)]
use untra_page::{
    ClipRect, DeviceMetrics, EntryPreview, InternalProperty, KeyAction, MouseAction, MouseButton, NavigationDisposition, NavigationKind,
    NavigationPost, NavigationReason, NetEvent, NetResponse, ObjectPreview, PropertyDescriptor, PropertyPreview, RemoteObject, ScreenshotFormat, Thrown,
    Url,
};
#[cfg(unix)]
use untra_profile::types::{Orientation, OrientationType, PermissionState};

#[cfg(unix)]
use crate::frame::{Dec, Enc};
use crate::cdpws::{Effective, SockRec};
use crate::fullpage::{CastFrame, Committed, Ctx, CtxEv, EmuOp, FrameEv, FrameInfo, FullPage, PageMetrics};
// CDP `Input.dispatchTouchEvent` (`cdptouch.rs`).
use crate::cdpbackend::cdptouch::TouchInput;
#[cfg(unix)]
use crate::cdpbackend::cdptouch::{TouchAction, TouchPoint};
// CDP `DOM`/`CSS` (`cdpdom.rs`).
use untra_page::{DomGroup, DomMaps, DomNode, DomPush};
use untra_page::{FileChooserMode, PermissionOverride};
#[cfg(unix)]
use untra_page::{DomBackendRef, DomDocument, DomRel};

pub(crate) mod capture;

#[cfg(unix)]
/// Значение поля кадра: запись и разбор (разбор порченого — ошибка, не паника).
pub trait Wire: Sized {
    fn put(&self, e: Enc) -> Enc;
    fn get(d: &mut Dec) -> Result<Self, String>;
}

#[cfg(unix)]
fn bad(what: &str) -> String {
    format!("engine link: malformed {what}")
}

#[cfg(unix)]
/// Строка из закрытого перечня протокола (`&'static str` полей `page`); чужая — порча кадра.
fn intern(s: &str, table: &[&'static str], what: &str) -> Result<&'static str, String> {
    table.iter().find(|t| **t == s).copied().ok_or_else(|| bad(what))
}

#[cfg(unix)]
impl Wire for bool {
    fn put(&self, e: Enc) -> Enc {
        e.bool(*self)
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        d.bool()
    }
}

#[cfg(unix)]
impl Wire for u8 {
    fn put(&self, e: Enc) -> Enc {
        e.u8(*self)
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        d.u8()
    }
}

#[cfg(unix)]
impl Wire for u16 {
    fn put(&self, e: Enc) -> Enc {
        e.u32(u32::from(*self))
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        u16::try_from(d.u32()?).map_err(|_| bad("u16"))
    }
}

#[cfg(unix)]
impl Wire for u32 {
    fn put(&self, e: Enc) -> Enc {
        e.u32(*self)
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        d.u32()
    }
}

#[cfg(unix)]
impl Wire for u64 {
    fn put(&self, e: Enc) -> Enc {
        e.u64(*self)
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        d.u64()
    }
}

#[cfg(unix)]
impl Wire for usize {
    fn put(&self, e: Enc) -> Enc {
        e.u64(*self as u64)
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        usize::try_from(d.u64()?).map_err(|_| bad("usize"))
    }
}

#[cfg(unix)]
impl Wire for i32 {
    fn put(&self, e: Enc) -> Enc {
        e.u32(u32::from_le_bytes(self.to_le_bytes()))
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        Ok(i32::from_le_bytes(d.u32()?.to_le_bytes()))
    }
}

#[cfg(unix)]
impl Wire for f32 {
    fn put(&self, e: Enc) -> Enc {
        e.u32(self.to_bits())
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        Ok(f32::from_bits(d.u32()?))
    }
}

#[cfg(unix)]
impl Wire for f64 {
    fn put(&self, e: Enc) -> Enc {
        e.u64(self.to_bits())
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        Ok(f64::from_bits(d.u64()?))
    }
}

#[cfg(unix)]
impl Wire for String {
    fn put(&self, e: Enc) -> Enc {
        e.str(self)
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        d.str()
    }
}

#[cfg(unix)]
impl Wire for () {
    fn put(&self, e: Enc) -> Enc {
        e
    }
    fn get(_: &mut Dec) -> Result<Self, String> {
        Ok(())
    }
}

#[cfg(unix)]
impl Wire for Url {
    fn put(&self, e: Enc) -> Enc {
        e.str(self.as_str())
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        d.url()
    }
}

#[cfg(unix)]
impl Wire for Duration {
    fn put(&self, e: Enc) -> Enc {
        e.u64(u64::try_from(self.as_nanos()).unwrap_or(u64::MAX))
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        Ok(Duration::from_nanos(d.u64()?))
    }
}

/// Часы системы, на которых стоит `Instant`.
#[cfg(target_vendor = "apple")]
const INSTANT_CLOCK: nix::time::ClockId = nix::time::ClockId::from_raw(nix::libc::CLOCK_UPTIME_RAW);
#[cfg(all(unix, not(target_vendor = "apple")))]
const INSTANT_CLOCK: nix::time::ClockId = nix::time::ClockId::CLOCK_MONOTONIC;

/// Одна и та же точка по `Instant` и по часам системы, на которых он стоит (общим для процессов); из восьми проб — самая
/// точная.
#[cfg(unix)]
static CLOCK: std::sync::LazyLock<(Instant, Duration)> = std::sync::LazyLock::new(|| {
    let probe = || {
        let at = Instant::now();
        let system = INSTANT_CLOCK.now().map(Duration::from).unwrap_or_default();
        (at.elapsed(), at, system)
    };
    let (_, at, system) = (1..8).map(|_| probe()).fold(probe(), |a, b| if b.0 < a.0 { b } else { a });
    (at, system)
});

#[cfg(unix)]
/// В кадре — показание часов системы ([`CLOCK`]): расстояния между отметками, пришедшими в разных кадрах, прежние. Отметка
/// из будущего (ошибка [`CLOCK`], чужой кадр) — нынешний момент.
impl Wire for Instant {
    fn put(&self, e: Enc) -> Enc {
        let (at, system) = *CLOCK;
        self.checked_duration_since(at).map_or_else(|| system.saturating_sub(at.duration_since(*self)), |d| system + d).put(e)
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        let (at, system) = *CLOCK;
        let t = Duration::get(d)?;
        let now = Instant::now();
        let moment = t.checked_sub(system).map_or_else(|| at.checked_sub(system - t), |d| at.checked_add(d));
        Ok(moment.map_or(now, |m| m.min(now)))
    }
}

#[cfg(unix)]
impl Wire for SystemTime {
    fn put(&self, e: Enc) -> Enc {
        self.duration_since(UNIX_EPOCH).unwrap_or_default().put(e)
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        Ok(UNIX_EPOCH + Duration::get(d)?)
    }
}

#[cfg(unix)]
/// JSON-значение текстом (неглубокие ответы: метрики раскладки).
impl Wire for Value {
    fn put(&self, e: Enc) -> Enc {
        e.str(&self.to_string())
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        serde_json::from_str(&d.str()?).map_err(|_| bad("json"))
    }
}

#[cfg(unix)]
impl<T: Wire> Wire for Option<T> {
    fn put(&self, e: Enc) -> Enc {
        match self {
            None => e.bool(false),
            Some(v) => v.put(e.bool(true)),
        }
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        Ok(if d.bool()? { Some(T::get(d)?) } else { None })
    }
}

#[cfg(unix)]
impl<T: Wire> Wire for Vec<T> {
    fn put(&self, e: Enc) -> Enc {
        self.iter().fold(e.len(self.len()), |e, v| v.put(e))
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        // Число элементов не больше остатка кадра (`Dec::len`); память — по мере разбора.
        let n = d.len()?;
        let mut v = Vec::new();
        for _ in 0..n {
            v.push(T::get(d)?);
        }
        Ok(v)
    }
}

#[cfg(unix)]
impl Wire for Arc<Vec<u8>> {
    fn put(&self, e: Enc) -> Enc {
        e.bytes(self)
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        Ok(Arc::new(d.bytes()?))
    }
}

#[cfg(unix)]
impl Wire for [f64; 8] {
    fn put(&self, e: Enc) -> Enc {
        self.iter().fold(e, |e, v| v.put(e))
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        let mut q = [0.0; 8];
        for v in &mut q {
            *v = f64::get(d)?;
        }
        Ok(q)
    }
}

#[cfg(unix)]
impl<A: Wire, B: Wire> Wire for (A, B) {
    fn put(&self, e: Enc) -> Enc {
        self.1.put(self.0.put(e))
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        Ok((A::get(d)?, B::get(d)?))
    }
}

#[cfg(unix)]
impl<A: Wire, B: Wire, C: Wire> Wire for (A, B, C) {
    fn put(&self, e: Enc) -> Enc {
        self.2.put(self.1.put(self.0.put(e)))
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        Ok((A::get(d)?, B::get(d)?, C::get(d)?))
    }
}

#[cfg(unix)]
impl<A: Wire, B: Wire, C: Wire, D: Wire> Wire for (A, B, C, D) {
    fn put(&self, e: Enc) -> Enc {
        self.3.put(self.2.put(self.1.put(self.0.put(e))))
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        Ok((A::get(d)?, B::get(d)?, C::get(d)?, D::get(d)?))
    }
}

#[cfg(unix)]
impl<T: Wire, E: Wire> Wire for Result<T, E> {
    fn put(&self, e: Enc) -> Enc {
        match self {
            Ok(v) => v.put(e.u8(0)),
            Err(x) => x.put(e.u8(1)),
        }
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        match d.u8()? {
            0 => Ok(Ok(T::get(d)?)),
            1 => Ok(Err(E::get(d)?)),
            _ => Err(bad("result")),
        }
    }
}

#[cfg(unix)]
/// Поля структуры по порядку: `wire_struct!(Тип { поле, … })`.
macro_rules! wire_struct {
    ($t:ident { $($f:ident),* $(,)? }) => {
        impl Wire for $t {
            fn put(&self, e: Enc) -> Enc {
                $(let e = self.$f.put(e);)*
                e
            }
            fn get(d: &mut Dec) -> Result<Self, String> {
                Ok($t { $($f: Wire::get(d)?),* })
            }
        }
    };
}

#[cfg(unix)]
/// Перечисление без данных номером варианта: `wire_enum!(Тип [A, B, …])`; полнота — проверкой `match`.
macro_rules! wire_enum {
    ($t:ident [$($v:ident),* $(,)?]) => {
        impl Wire for $t {
            fn put(&self, e: Enc) -> Enc {
                // Новый вариант без места в перечне — ошибка сборки.
                match self { $($t::$v)|* => {} }
                let me = std::mem::discriminant(self);
                let n = [$($t::$v),*].iter().position(|v| std::mem::discriminant(v) == me).unwrap_or(0);
                e.u8(n as u8)
            }
            fn get(d: &mut Dec) -> Result<Self, String> {
                let n = usize::from(d.u8()?);
                [$($t::$v),*].into_iter().nth(n).ok_or_else(|| bad(stringify!($t)))
            }
        }
    };
}

#[cfg(unix)]
wire_enum!(Lifecycle[Opened, DomContentLoaded, Load, NetworkAlmostIdle, NetworkIdle]);
#[cfg(unix)]
wire_enum!(CacheMode[Default, ValidateCache, BypassCache, NoStore]);
#[cfg(unix)]
wire_enum!(NavigationKind[Push, Replace, Reload]);
#[cfg(unix)]
wire_enum!(NavigationReason[AnchorClick, FormSubmissionGet, FormSubmissionPost, ScriptInitiated, Reload]);
#[cfg(unix)]
wire_enum!(NavigationDisposition[CurrentTab, NewForegroundTab, NewBackgroundTab, NewWindow, SplitView]);
#[cfg(unix)]
wire_enum!(MouseAction[Move, Down, Up]);
#[cfg(unix)]
wire_enum!(MouseButton[None, Left, Middle, Right, Back, Forward]);
#[cfg(unix)]
wire_enum!(KeyAction[RawKeyDown, KeyDown, KeyUp, Char]);
#[cfg(unix)]
wire_enum!(OrientationType[LandscapePrimary, LandscapeSecondary, PortraitPrimary, PortraitSecondary]);
#[cfg(unix)]
wire_enum!(InputMode[Human, Fast]);
#[cfg(unix)]
wire_enum!(ShotFormat[Png, Jpeg]);
#[cfg(unix)]
wire_enum!(ElementState[Absent, Hidden, Visible]);
#[cfg(unix)]
wire_enum!(PermissionState[Granted, Denied, Prompt]);

#[cfg(unix)]
wire_struct!(PermissionOverride { origins, kind, state });
#[cfg(unix)]
wire_struct!(NavigationPost { body, content_type });
#[cfg(unix)]
wire_struct!(RequestedNavigation { url, kind, reason, initiator_url, initiator_origin, post, no_referrer, disposition, window_name, opener, user_activation, post_from_history, skipped });
#[cfg(unix)]
wire_struct!(Navigated { url, status, title, errors, settled, obstacle });
/// Без `tabs`: вкладки открывает брокер ([`TakeTabRequests`]), движок их не знает.
#[cfg(unix)]
impl Wire for Clicked {
    fn put(&self, e: Enc) -> Enc {
        self.dialogs.put(self.url.put(self.navigated.put(e)))
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        Ok(Clicked { navigated: Wire::get(d)?, url: Wire::get(d)?, dialogs: Wire::get(d)?, tabs: Vec::new() })
    }
}

#[cfg(unix)]
wire_struct!(SockRec { id, at, kind, opcode, mask, data, part, more });

#[cfg(unix)]
wire_struct!(Effective { headers, sockets });
#[cfg(unix)]
wire_struct!(Scrolled { x, y, page, inner, end });
#[cfg(unix)]
wire_struct!(Dialog { kind, message });
#[cfg(unix)]
wire_struct!(ConsoleEntry { level, text });
#[cfg(unix)]
wire_struct!(ShotOptions { format, quality, full_page });

#[cfg(unix)]
impl Wire for Obstacle {
    fn put(&self, e: Enc) -> Enc {
        crate::frame::put_obstacle(e, self)
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        crate::frame::get_obstacle(d)
    }
}
#[cfg(unix)]
wire_struct!(Ctx { id, origin, world, frame });
#[cfg(unix)]
wire_struct!(FileChooserMode { suppress, cancel, report });
#[cfg(unix)]
wire_struct!(FileChooser { frame, backend, multiple });

/// Открытое окно выбора файлов (`untra_page::FileChooserOpening`, кадр — номером).
#[derive(Clone)]
pub struct FileChooser {
    pub frame: u64,
    pub backend: u32,
    pub multiple: bool,
}
#[cfg(unix)]
wire_struct!(FrameInfo { id, parent, url, origin, mime, name, document, navigating });
#[cfg(unix)]
wire_struct!(Committed { contexts, frames, at });
#[cfg(unix)]
wire_struct!(RemoteOptions { await_promise, return_by_value, group });
#[cfg(unix)]
wire_struct!(Thrown { text, line, column, script_id, stack, exception, result });
#[cfg(unix)]
wire_struct!(NodeRect { x, y, width, height });
#[cfg(unix)]
wire_struct!(NodeBoxModel { content, padding, border, margin, width, height });
#[cfg(unix)]
wire_struct!(MouseInput { action, x, y, button, buttons, click_count, modifiers, force });
#[cfg(unix)]
wire_struct!(WheelInput { x, y, delta_x, delta_y, ticks_x, ticks_y, buttons, modifiers });
#[cfg(unix)]
wire_enum!(TouchAction[Start, Move, End, Cancel]);
#[cfg(unix)]
wire_struct!(TouchPoint { id, x, y, radius_x, radius_y, rotation_angle, force, tangential_pressure, tilt_x, tilt_y, twist });
#[cfg(unix)]
wire_struct!(TouchInput { action, points, modifiers });
#[cfg(unix)]
wire_struct!(KeyInput { action, key, code, key_code, text, location, repeat, modifiers, commands });
#[cfg(unix)]
wire_struct!(Rgba { r, g, b, a });
#[cfg(unix)]
wire_struct!(CastFrame { data, hash, width, height, scroll_x, scroll_y });
#[cfg(unix)]
wire_struct!(PageMetrics { at, layouts, heap_used, heap_total, navigation_start });
#[cfg(unix)]
wire_struct!(ClipRect { x, y, width, height });
#[cfg(unix)]
wire_struct!(ScreenshotParams { clip, scale, format, capture_beyond_viewport, background_override });
#[cfg(unix)]
wire_struct!(PrintParams {
    landscape,
    print_background,
    scale,
    paper_width,
    paper_height,
    margin_top,
    margin_bottom,
    margin_left,
    margin_right,
    page_ranges
});
#[cfg(unix)]
wire_struct!(Orientation { kind, angle });
#[cfg(unix)]
wire_struct!(DeviceMetrics {
    width,
    height,
    device_scale_factor,
    mobile,
    scale,
    screen_width,
    screen_height,
    position_x,
    position_y,
    screen_orientation
});
#[cfg(unix)]
wire_struct!(NetResponse { url, status, status_text, headers, body });
#[cfg(unix)]
wire_struct!(NetEvent { revision, at, event, id, data, received });

#[cfg(unix)]
impl Wire for Arc<NetEvent> {
    fn put(&self, e: Enc) -> Enc {
        (**self).put(e)
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        Ok(Arc::new(Wire::get(d)?))
    }
}

/// Загрузка, запрошенная страницей (`untra_page::RequestedDownload`).
pub struct DownloadRec {
    pub url: untra_page::Url,
    /// Имя из атрибута `download`; `None` — пустой атрибут.
    pub name: Option<String>,
    /// Кадр ссылки (`FrameId::get`).
    pub frame: u64,
    /// URL документа ссылки.
    pub initiator_url: untra_page::Url,
    /// Происхождение этого документа (`untra_page::RequestedDownload::initiator_origin`).
    pub initiator_origin: String,
    /// Готовое значение `Referer`.
    pub referrer: Option<String>,
    /// У кадра ссылки была активация пользователя.
    pub user_activation: bool,
    /// Тело `blob:` на момент щелчка: номер для [`ReadDownload`] и тип; `None` — другая схема или адрес уже отозван.
    pub blob: Option<(u64, String)>,
}
#[cfg(unix)]
wire_struct!(DownloadRec { url, name, frame, initiator_url, initiator_origin, referrer, user_activation, blob });

/// Байты одним полем (снимок экрана), без разбора по элементу.
pub struct Bytes(pub Vec<u8>);

#[cfg(unix)]
impl Wire for Bytes {
    fn put(&self, e: Enc) -> Enc {
        e.bytes(&self.0)
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        Ok(Bytes(d.bytes()?))
    }
}

#[cfg(unix)]
/// `typeof` V8 (CDP `Runtime.RemoteObject.type`).
const JS_TYPES: &[&str] = &["undefined", "object", "function", "string", "number", "boolean", "symbol", "bigint"];
#[cfg(unix)]
/// CDP `Runtime.RemoteObject.subtype`.
const SUBTYPES: &[&str] = &[
    "array", "null", "node", "regexp", "date", "map", "set", "weakmap", "weakset", "iterator", "generator", "error", "proxy",
    "promise", "typedarray", "arraybuffer", "dataview", "webassemblymemory", "wasmvalue", "trustedtype",
];
#[cfg(unix)]
/// Методы пространства имён `console` (WHATWG Console).
const CONSOLE_METHODS: &[&str] = &[
    "assert", "clear", "count", "countReset", "debug", "dir", "dirxml", "error", "group", "groupCollapsed", "groupEnd", "info",
    "log", "profile", "profileEnd", "table", "time", "timeEnd", "timeLog", "timeStamp", "trace", "warn",
];
#[cfg(unix)]
/// CDP `Runtime.consoleAPICalled.type`.
const CONSOLE_TYPES: &[&str] = &[
    "log", "debug", "info", "error", "warning", "dir", "dirxml", "table", "trace", "clear", "startGroup", "startGroupCollapsed",
    "endGroup", "assert", "profile", "profileEnd", "count", "timeEnd",
];
#[cfg(unix)]
/// CDP `Network.ResourceType` строчными (журнал сети страницы).
const RESOURCE_TYPES: &[&str] = &[
    "document", "stylesheet", "image", "media", "font", "script", "texttrack", "xhr", "fetch", "prefetch", "eventsource",
    "websocket", "manifest", "signedexchange", "ping", "cspviolationreport", "preflight", "fedcm", "other",
];

#[cfg(unix)]
fn put_static(e: Enc, s: &str) -> Enc {
    e.str(s)
}

#[cfg(unix)]
fn get_static(d: &mut Dec, table: &[&'static str], what: &str) -> Result<&'static str, String> {
    intern(&d.str()?, table, what)
}

#[cfg(unix)]
impl Wire for RemoteObject {
    fn put(&self, e: Enc) -> Enc {
        let e = put_static(self.handle.put(e), self.kind);
        let e = self.subtype.map(|s| s.to_string()).put(e);
        let e = self.description.put(self.class_name.put(e));
        self.preview.put(e)
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        let handle = u64::get(d)?;
        let kind = get_static(d, JS_TYPES, "remote type")?;
        let subtype = get_subtype(d)?;
        let (class_name, description) = (Wire::get(d)?, Wire::get(d)?);
        Ok(RemoteObject { handle, kind, subtype, class_name, description, preview: Wire::get(d)? })
    }
}

#[cfg(unix)]
fn get_subtype(d: &mut Dec) -> Result<Option<&'static str>, String> {
    Option::<String>::get(d)?.map(|s| intern(&s, SUBTYPES, "remote subtype")).transpose()
}

#[cfg(unix)]
/// CDP `Runtime.PropertyPreview.type`: типы JS и `accessor`.
const PREVIEW_TYPES: &[&str] = &["undefined", "object", "function", "string", "number", "boolean", "symbol", "bigint", "accessor"];

#[cfg(unix)]
/// Предел вложенности превью при разборе: у V8 превью значения (`valuePreview`, записи коллекций)
/// идёт на уровень вглубь, не дальше; глубже — порча кадра (стек брокера не растёт от кадра движка).
const PREVIEW_DEPTH: usize = 4;

#[cfg(unix)]
fn put_preview(p: &ObjectPreview, e: Enc) -> Enc {
    let e = p.subtype.map(str::to_string).put(put_static(e, p.kind));
    let e = p.overflow.put(p.description.put(e));
    let e = p.properties.iter().fold(e.len(p.properties.len()), |e, q| {
        let e = put_static(q.name.put(e), q.kind);
        let e = q.value.put(e);
        let e = match &q.value_preview {
            None => e.bool(false),
            Some(v) => put_preview(v, e.bool(true)),
        };
        q.subtype.map(str::to_string).put(e)
    });
    match &p.entries {
        None => e.bool(false),
        Some(list) => list.iter().fold(e.bool(true).len(list.len()), |e, x| {
            let e = match &x.key {
                None => e.bool(false),
                Some(k) => put_preview(k, e.bool(true)),
            };
            put_preview(&x.value, e)
        }),
    }
}

#[cfg(unix)]
fn get_preview(d: &mut Dec, depth: usize) -> Result<ObjectPreview, String> {
    if depth >= PREVIEW_DEPTH {
        return Err(bad("preview depth"));
    }
    let kind = get_static(d, JS_TYPES, "preview type")?;
    let subtype = get_subtype(d)?;
    let description = Wire::get(d)?;
    let overflow = Wire::get(d)?;
    let mut properties = Vec::new();
    for _ in 0..d.len()? {
        properties.push(PropertyPreview {
            name: Wire::get(d)?,
            kind: get_static(d, PREVIEW_TYPES, "preview property type")?,
            value: Wire::get(d)?,
            value_preview: if d.bool()? { Some(Box::new(get_preview(d, depth + 1)?)) } else { None },
            subtype: get_subtype(d)?,
        });
    }
    let entries = if d.bool()? {
        let mut list = Vec::new();
        for _ in 0..d.len()? {
            let key = if d.bool()? { Some(get_preview(d, depth + 1)?) } else { None };
            list.push(EntryPreview { key, value: get_preview(d, depth + 1)? });
        }
        Some(list)
    } else {
        None
    };
    Ok(ObjectPreview { kind, subtype, description, overflow, properties, entries })
}

#[cfg(unix)]
impl Wire for Box<ObjectPreview> {
    fn put(&self, e: Enc) -> Enc {
        put_preview(self, e)
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        get_preview(d, 0).map(Box::new)
    }
}

#[cfg(unix)]
wire_struct!(PropertyDescriptor { name, value, writable, get, set, configurable, enumerable, was_thrown, is_own, symbol });
#[cfg(unix)]
wire_struct!(InternalProperty { name, value });
#[cfg(unix)]
wire_struct!(Properties { result, internal, exception });
#[cfg(unix)]
wire_struct!(PropertyQuery { own, accessor_only, non_indexed, preview });

#[cfg(unix)]
impl Wire for Remote {
    fn put(&self, e: Enc) -> Enc {
        match self {
            Remote::Undefined => e.u8(0),
            Remote::Value { kind, json } => json.put(put_static(e.u8(1), kind)),
            Remote::Unserializable { kind, text } => text.put(put_static(e.u8(2), kind)),
            Remote::Object(o) => o.put(e.u8(3)),
        }
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        Ok(match d.u8()? {
            0 => Remote::Undefined,
            1 => Remote::Value { kind: get_static(d, JS_TYPES, "remote type")?, json: d.str()? },
            2 => Remote::Unserializable { kind: get_static(d, JS_TYPES, "remote type")?, text: d.str()? },
            3 => Remote::Object(RemoteObject::get(d)?),
            _ => return Err(bad("remote")),
        })
    }
}

#[cfg(unix)]
impl Wire for RemoteError {
    fn put(&self, e: Enc) -> Enc {
        match self {
            RemoteError::Thrown(t) => t.put(e.u8(0)),
            RemoteError::Failed(m) => m.put(e.u8(1)),
        }
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        Ok(match d.u8()? {
            0 => RemoteError::Thrown(Box::new(Thrown::get(d)?)),
            1 => RemoteError::Failed(d.str()?),
            _ => return Err(bad("remote error")),
        })
    }
}

#[cfg(unix)]
impl Wire for CallArg {
    fn put(&self, e: Enc) -> Enc {
        match self {
            CallArg::Json(s) => s.put(e.u8(0)),
            CallArg::Unserializable(s) => s.put(e.u8(1)),
            CallArg::Handle(h) => h.put(e.u8(2)),
            CallArg::Undefined => e.u8(3),
        }
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        Ok(match d.u8()? {
            0 => CallArg::Json(d.str()?),
            1 => CallArg::Unserializable(d.str()?),
            2 => CallArg::Handle(d.u64()?),
            3 => CallArg::Undefined,
            _ => return Err(bad("call argument")),
        })
    }
}

/// Запись консоли страницы (`untra_page::ConsoleMessage`) для кадра: контекст — номером
/// (`ContextId::get`), уровень и тип — из закрытых перечней; `args` — аргументы CDP
/// (`Page::console_args_preview`, дескрипторы — в контексте записи).
#[derive(Clone, Debug, PartialEq)]
pub struct Console {
    pub seq: u64,
    pub level: &'static str,
    pub kind: Option<&'static str>,
    pub text: String,
    pub time: SystemTime,
    pub context: Option<u64>,
    pub stack: Vec<CallFrame>,
    pub console_context: Option<String>,
    pub worker: Option<u64>,
    pub args: Vec<Remote>,
}

/// Сообщение браузера для `Log.entryAdded` (CDP `Log.LogEntry`): источник и уровень — как в журнале страницы.
#[derive(Clone, Debug, PartialEq)]
pub struct LogRec {
    pub source: String,
    pub level: String,
    pub text: String,
    pub time: SystemTime,
    pub url: Option<String>,
    /// Запрос сетевого сообщения (`NetEntry::seq`).
    pub request: Option<u64>,
}

#[cfg(unix)]
wire_struct!(LogRec { source, level, text, time, url, request });

/// Вызов привязки для `Runtime.bindingCalled`.
#[derive(Clone, Debug, PartialEq)]
pub struct BindingRec {
    pub name: String,
    pub payload: String,
    pub context: u64,
    /// Сессии, получающие событие.
    pub sessions: Vec<String>,
    /// Номер последней записи консоли на момент вызова и порядок среди вызовов и исключений.
    pub after: u64,
    pub order: u64,
}

#[cfg(unix)]
wire_struct!(BindingRec { name, payload, context, sessions, after, order });

/// Необработанное исключение для `Runtime.exceptionThrown` (`untra_page::PageException`).
#[derive(Clone, Debug, PartialEq)]
pub struct ThrownRec {
    pub text: String,
    pub line: u32,
    pub column: u32,
    pub url: String,
    pub context: Option<u64>,
    pub time: SystemTime,
    pub stack: Vec<CallFrame>,
    pub exception: Option<Remote>,
    pub after: u64,
    pub order: u64,
}

#[cfg(unix)]
wire_struct!(ThrownRec { text, line, column, url, context, time, stack, exception, after, order });

/// Исход отложенной команды с `awaitPromise` (`untra_page::Settled`).
#[derive(Clone, Debug, PartialEq)]
pub struct SettledRec {
    /// Номер команды.
    pub token: u64,
    pub context: u64,
    pub result: Result<Remote, RemoteError>,
}

#[cfg(unix)]
wire_struct!(SettledRec { token, context, result });

/// Новое в журналах страницы для домена `Runtime`; события — по (`after`, `order`) между записями консоли.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ConsoleBatch {
    pub console: Vec<Console>,
    /// Контекст главного мира главного кадра — запасной.
    pub context: Option<u64>,
    pub bindings: Vec<BindingRec>,
    pub thrown: Vec<ThrownRec>,
}

#[cfg(unix)]
wire_struct!(ConsoleBatch { console, context, bindings, thrown });

/// Отрезок журналов страницы (`untra_page::Turn`): случившееся до исхода `settled`, а без него — всё последнее.
#[derive(Clone)]
pub struct Turn {
    /// Страница отрезка заменена следующей.
    pub retired: bool,
    /// `location.href` и записи истории документа.
    pub document: Option<(String, (Vec<String>, usize))>,
    pub frames: Vec<CtxEv>,
    pub console: ConsoleBatch,
    pub log: Vec<LogRec>,
    pub files: Vec<FileChooser>,
    pub life: Vec<Life>,
    /// Конец отрезка в журнале сети (`NetWatch::revision`) и в журнале сокетов.
    pub net: u64,
    pub at: SystemTime,
    pub settled: Option<SettledRec>,
}

#[cfg(unix)]
wire_struct!(Turn { retired, document, frames, console, log, files, life, net, at, settled });

impl From<ConsoleMessage> for Console {
    fn from(m: ConsoleMessage) -> Console {
        Console {
            seq: m.seq,
            level: m.level,
            kind: m.kind,
            text: m.text,
            time: m.time,
            context: m.context.map(|c| c.get()),
            stack: m.stack,
            console_context: m.console_context,
            worker: m.worker,
            args: Vec::new(),
        }
    }
}

#[cfg(unix)]
wire_struct!(CallFrame { function_name, script_id, url, line, column });

#[cfg(unix)]
impl Wire for Console {
    fn put(&self, e: Enc) -> Enc {
        let e = put_static(self.seq.put(e), self.level);
        let e = self.kind.map(str::to_string).put(e);
        let e = self.context.put(self.time.put(self.text.put(e)));
        self.args.put(self.worker.put(self.console_context.put(self.stack.put(e))))
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        Ok(Console {
            seq: Wire::get(d)?,
            level: get_static(d, CONSOLE_METHODS, "console method")?,
            kind: Option::<String>::get(d)?.map(|k| intern(&k, CONSOLE_TYPES, "console type")).transpose()?,
            text: Wire::get(d)?,
            time: Wire::get(d)?,
            context: Wire::get(d)?,
            stack: Wire::get(d)?,
            console_context: Wire::get(d)?,
            worker: Wire::get(d)?,
            args: Wire::get(d)?,
        })
    }
}

#[cfg(unix)]
impl Wire for NetEntry {
    fn put(&self, e: Enc) -> Enc {
        let e = self.referrer.put(self.request_headers.put(self.seq.put(e)));
        let e = self.response.put(self.responded.put(self.wall_time_us.put(self.started.put(e))));
        let e = put_static(self.status.put(self.url.put(self.method.put(e))), self.resource_type);
        let e = self.import_scripts.put(e);
        self.events.put(self.duration_ms.put(self.start_ms.put(self.bytes.put(self.failed.put(e)))))
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        Ok(NetEntry {
            seq: Wire::get(d)?,
            request_headers: Wire::get(d)?,
            referrer: Wire::get(d)?,
            started: Wire::get(d)?,
            wall_time_us: Wire::get(d)?,
            responded: Wire::get(d)?,
            response: Wire::get(d)?,
            method: Wire::get(d)?,
            url: Wire::get(d)?,
            status: Wire::get(d)?,
            resource_type: get_static(d, RESOURCE_TYPES, "resource type")?,
            import_scripts: Wire::get(d)?,
            failed: Wire::get(d)?,
            bytes: Wire::get(d)?,
            start_ms: Wire::get(d)?,
            duration_ms: Wire::get(d)?,
            events: Wire::get(d)?,
        })
    }
}

#[cfg(unix)]
impl Wire for ScreenshotFormat {
    fn put(&self, e: Enc) -> Enc {
        match self {
            ScreenshotFormat::Png => e.u8(0),
            ScreenshotFormat::Jpeg { quality } => e.u8(1).u8(*quality),
            ScreenshotFormat::Webp { quality } => e.u8(2).u8(*quality),
        }
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        Ok(match d.u8()? {
            0 => ScreenshotFormat::Png,
            1 => ScreenshotFormat::Jpeg { quality: d.u8()? },
            2 => ScreenshotFormat::Webp { quality: d.u8()? },
            _ => return Err(bad("screenshot format")),
        })
    }
}

#[cfg(unix)]
impl Wire for PrintError {
    fn put(&self, e: Enc) -> Enc {
        e.u8(PRINT_ERRORS.iter().position(|x| x == self).unwrap_or(PRINT_ERRORS.len() - 1) as u8)
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        PRINT_ERRORS.get(d.u8()? as usize).copied().ok_or_else(|| bad("print error"))
    }
}

#[cfg(unix)]
const PRINT_ERRORS: [PrintError; 13] = [
    PrintError::Scale,
    PrintError::MarginLeft,
    PrintError::MarginRight,
    PrintError::MarginTop,
    PrintError::MarginBottom,
    PrintError::PaperWidth,
    PrintError::PaperHeight,
    PrintError::ContentArea,
    PrintError::RangeSyntax,
    PrintError::RangeInvalid,
    PrintError::RangeExceeds,
    PrintError::TooManySheets,
    PrintError::Failed,
];

#[cfg(unix)]
impl Wire for ScreenshotError {
    fn put(&self, e: Enc) -> Enc {
        match self {
            ScreenshotError::InvalidParams => e.u8(0),
            ScreenshotError::NoLayout => e.u8(1),
            ScreenshotError::TooLarge { width, height } => e.u8(2).u64(*width).u64(*height),
            ScreenshotError::Raster(m) => m.put(e.u8(3)),
            ScreenshotError::Encode => e.u8(4),
        }
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        Ok(match d.u8()? {
            0 => ScreenshotError::InvalidParams,
            1 => ScreenshotError::NoLayout,
            2 => ScreenshotError::TooLarge { width: d.u64()?, height: d.u64()? },
            3 => ScreenshotError::Raster(d.str()?),
            4 => ScreenshotError::Encode,
            _ => return Err(bad("screenshot error")),
        })
    }
}

#[cfg(unix)]
impl Wire for CtxEv {
    fn put(&self, e: Enc) -> Enc {
        match self {
            CtxEv::Created(c) => c.put(e.u8(0)),
            CtxEv::Destroyed(id) => id.put(e.u8(1)),
            CtxEv::Frame(f) => f.put(e.u8(2)),
        }
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        Ok(match d.u8()? {
            0 => CtxEv::Created(Ctx::get(d)?),
            1 => CtxEv::Destroyed(d.u64()?),
            2 => CtxEv::Frame(FrameEv::get(d)?),
            _ => return Err(bad("context event")),
        })
    }
}

#[cfg(unix)]
impl Wire for FrameEv {
    fn put(&self, e: Enc) -> Enc {
        match self {
            FrameEv::Attached { frame, parent } => parent.put(frame.put(e.u8(0))),
            FrameEv::StartedLoading(f) => f.put(e.u8(1)),
            FrameEv::Navigated(f) => f.put(e.u8(2)),
            FrameEv::Detached(f) => f.put(e.u8(3)),
        }
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        Ok(match d.u8()? {
            0 => FrameEv::Attached { frame: d.u64()?, parent: d.u64()? },
            1 => FrameEv::StartedLoading(d.u64()?),
            2 => FrameEv::Navigated(FrameInfo::get(d)?),
            3 => FrameEv::Detached(d.u64()?),
            _ => return Err(bad("frame event")),
        })
    }
}

#[cfg(unix)]
impl Wire for EmuOp {
    fn put(&self, e: Enc) -> Enc {
        match self {
            EmuOp::SetMetrics(m) => m.put(e.u8(0)),
            EmuOp::ClearMetrics => e.u8(1),
            EmuOp::Media(t, f) => f.put(t.put(e.u8(2))),
            EmuOp::Touch(on, n) => n.put(on.put(e.u8(3))),
            EmuOp::Focus(on) => on.put(e.u8(4)),
            EmuOp::Scripts(off) => off.put(e.u8(5)),
            EmuOp::Agent(a) => e.u8(6).str(&serde_json::to_string(&a.as_deref()).unwrap_or_default()),
            EmuOp::Timezone(z) => z.put(e.u8(7)),
        }
    }
    fn get(d: &mut Dec) -> Result<Self, String> {
        Ok(match d.u8()? {
            0 => EmuOp::SetMetrics(DeviceMetrics::get(d)?),
            1 => EmuOp::ClearMetrics,
            2 => EmuOp::Media(d.str()?, Wire::get(d)?),
            3 => EmuOp::Touch(d.bool()?, Wire::get(d)?),
            4 => EmuOp::Focus(d.bool()?),
            5 => EmuOp::Scripts(d.bool()?),
            6 => EmuOp::Agent(serde_json::from_str::<Option<AgentOverride>>(&d.str()?).map_err(|_| bad("user agent"))?.map(Arc::new)),
            7 => EmuOp::Timezone(Wire::get(d)?),
            _ => return Err(bad("emulation")),
        })
    }
}

/// Событие жизненного цикла кадра: номер кадра (`FrameId::get`, 0 — главный), номер его документа, вид и отметка.
#[derive(Clone)]
pub struct Life {
    pub frame: u64,
    pub document: u64,
    pub kind: Lifecycle,
    pub at: Instant,
    /// Подкадр после `document.open()`.
    pub opened: Option<FrameInfo>,
}

#[cfg(unix)]
wire_struct!(Life { frame, document, kind, at, opened });

/// Узел для `DOM.describeNode` (`NodeInfo` и URL документа): кадр — номером.
pub struct Described {
    pub node_type: u16,
    pub node_name: String,
    pub local_name: String,
    pub node_value: String,
    pub attributes: Vec<String>,
    pub child_node_count: u32,
    pub frame: Option<u64>,
    pub document_url: String,
}

impl Described {
    fn new(i: NodeInfo, document_url: String) -> Described {
        let d = i.description;
        Described {
            node_type: d.node_type,
            node_name: d.node_name,
            local_name: d.local_name,
            node_value: d.node_value,
            attributes: d.attributes,
            child_node_count: d.child_node_count,
            frame: i.frame_id.map(|f| f.get()),
            document_url,
        }
    }
}

#[cfg(unix)]
wire_struct!(Described { node_type, node_name, local_name, node_value, attributes, child_node_count, frame, document_url });
#[cfg(unix)]
wire_enum!(DomRel[Child, ContentDocument, ShadowRoot, TemplateContent]);
#[cfg(unix)]
wire_struct!(DomBackendRef { node_type, node_name, backend });
#[cfg(unix)]
wire_struct!(DomDocument { url, base_url, xml_version, compatibility_mode });
#[cfg(unix)]
wire_struct!(DomNode {
    backend, parent, rel, node_type, node_name, local_name, node_value, is_svg, attributes, frame, xml_version, document, doctype,
    shadow_root_type, assigned_slot, distributed_nodes, child_node_count, children,
});
#[cfg(unix)]
wire_struct!(DomGroup { map, parent, nodes });
#[cfg(unix)]
wire_struct!(DomPush { groups, found });
#[cfg(unix)]
wire_struct!(DomMaps { bound, requested, whitespace });

/// Навигация CDP: итог, живые контексты (после `Runtime.enable`), события жизненного цикла и статусы редиректов.
pub type Navigation = (Navigated, Committed, Vec<Life>, Vec<u16>);
/// Итог скрипта и номер его контекста.
pub type Evaluation = (Result<Remote, RemoteError>, u64);
/// То же у команды, не ждущей промис; `None` — исход придёт в [`Turn::settled`].
pub type LaterEvaluation = (Option<Result<Remote, RemoteError>>, u64);

/// Кому ответить, когда промис завершится (`untra_page::Later`), и вид итога.
#[derive(Clone, Debug, PartialEq)]
pub struct LaterTo {
    pub token: u64,
    pub session: String,
    pub preview: bool,
}

#[cfg(unix)]
wire_struct!(LaterTo { token, session, preview });

impl<'a> From<&'a LaterTo> for untra_page::Later<'a> {
    fn from(to: &'a LaterTo) -> untra_page::Later<'a> {
        untra_page::Later { token: to.token, session: &to.session }
    }
}

/// Команда странице: поля — кадр, исполнение — на потоке страницы.
#[cfg(unix)]
pub trait Call: Send + Sized + 'static {
    const KIND: u16;
    type Out: Wire + Send + 'static;
    fn put(&self, e: Enc) -> Enc;
    fn get(d: &mut Dec) -> Result<Self, String>;
    fn exec(self, f: &mut FullPage) -> Self::Out;
}

/// Команда странице: исполнение на потоке страницы (кадра связи с движком нет не на unix).
#[cfg(not(unix))]
pub trait Call: Send + Sized + 'static {
    type Out: Send + 'static;
    fn exec(self, f: &mut FullPage) -> Self::Out;
}

#[cfg(unix)]
fn serve_one<C: Call>(fp: &mut FullPage, d: &mut Dec) -> Result<Vec<u8>, String> {
    let c = C::get(d)?;
    d.end()?;
    Ok(c.exec(fp).put(Enc::new()).done())
}

macro_rules! ops {
    ($($(#[$m:meta])* $name:ident = $kind:literal { $($field:ident: $ty:ty),* $(,)? } -> $out:ty, |$s:ident, $f:ident| $body:expr;)*) => {
        $(
            $(#[$m])*
            pub struct $name { $(pub $field: $ty),* }

            $(#[$m])*
            impl Call for $name {
                #[cfg(unix)]
                const KIND: u16 = $kind;
                type Out = $out;
                #[cfg(unix)]
                fn put(&self, e: Enc) -> Enc {
                    $(let e = self.$field.put(e);)*
                    e
                }
                #[cfg(unix)]
                #[allow(unused_variables)]
                fn get(d: &mut Dec) -> Result<Self, String> {
                    Ok($name { $($field: Wire::get(d)?),* })
                }
                #[allow(unused_variables)]
                fn exec(self, $f: &mut FullPage) -> $out {
                    let $s = self;
                    $body
                }
            }
        )*

        /// Команда CDP странице движка по виду кадра; `None` — вид не из этого перечня.
        #[cfg(unix)]
        pub fn serve(k: u16, fp: &mut FullPage, d: &mut Dec) -> Option<Result<Vec<u8>, String>> {
            Some(match k {
                $($(#[$m])* $kind => serve_one::<$name>(fp, d),)*
                _ => return None,
            })
        }

        /// Виды кадров команд CDP.
        #[cfg(unix)]
        pub const KINDS: &[u16] = &[$($kind),*];
    };
}

ops! {
    // Записи журнала сети, какими были на отметке `until` (`NetWatch::revision`); `None` — сейчас, но не дальше исхода,
    // ответ на который не отправлен.
    // Ответ — отметка журнала для следующего `seen` и записи ([`FullPage::net_entries`]).
    NetEntries = 32 { seen: Option<(u64, u64)>, until: Option<u64> } -> ((u64, u64), Vec<NetEntry>), |s, f| f.net_entries(s.seen, s.until);
    DocumentHistory = 33 {} -> Option<(String, (Vec<String>, usize))>, |s, f| f.document_url().zip(f.history_entries());
    // Журналы страницы отрезками; `acked` — номер последнего полученного: до подтверждения отрезок отдаётся снова.
    TakeTurns = 34 { acked: u64, collect: bool } -> (u64, Vec<Turn>), |s, f| f.take_turns(s.acked, s.collect);
    // Новые вкладки, о которых просила страница (`PageBackend::take_tab_requests`), и загрузка такого запроса в новую вкладку.
    TakeTabRequests = 164 {} -> Vec<RequestedNavigation>, |s, f| f.take_popups();
    OpenTabRequest = 165 { nav: RequestedNavigation, wait: Duration } -> Result<Navigated, String>, |s, f| f.follow(&s.nav, s.wait);
    // Загрузки — одной командой с навигацией и после неё: `take_navigation` исполняет готовые задачи, а сменить документ
    // может только вызывающий, уже забрав их.
    TakeNavigation = 36 {} -> (Option<RequestedNavigation>, Vec<DownloadRec>), |s, f| (f.take_navigation(), f.take_downloads());
    ReadDownload = 35 { body: u64 } -> Result<(Bytes, bool), String>, |s, f| f.read_download(s.body);
    DropDownload = 80 { body: u64 } -> (), |s, f| f.drop_download(s.body);
    NavigateCdp = 37 { url: String, settle: Duration, activation: bool, cache: CacheMode } -> Result<Navigation, String>, |s, f| {
        crate::parse_url(&s.url)
            .and_then(|u| f.navigate_cdp(&u, s.settle, s.activation, s.cache))
    };
    NavigateRequest = 62 { nav: RequestedNavigation, settle: Duration } -> Result<Navigation, String>, |s, f| {
        f.navigate_request(&s.nav, s.settle)
    };
    EvaluateRemote = 38 { context: Option<u64>, expression: String, opts: RemoteOptions } -> Evaluation,
        |s, f| f.evaluate_remote(s.context, &s.expression, &s.opts);
    CallRemote = 39 { context: Option<u64>, this: Option<(u64, u64)>, function: String, args: Vec<CallArg>, opts: RemoteOptions } -> Evaluation,
        |s, f| f.call_remote(s.context, s.this, &s.function, &s.args, &s.opts);
    BackendNodeId = 40 { context: u64, handle: u64 } -> Result<u32, String>, |s, f| f.backend_node_id(s.context, s.handle);
    DescribeNode = 41 { backend: u32 } -> Result<Described, String>, |s, f| {
        f.with_page(|pg| -> Result<Described, String> {
            let frame = pg.cdp_element_frame(s.backend)?;
            let mut d = pg.describe_backend_node(s.backend).map(|i| Described::new(i, pg.document_url().to_string()))?;
            d.frame = frame.or(d.frame);
            Ok(d)
        }).and_then(|r| r)
    };
    ResolveNode = 42 { backend: u32, context: Option<u64>, group: Option<String> } -> Evaluation,
        |s, f| f.resolve_node(s.backend, s.context, s.group.as_deref());
    ScrollIntoView = 43 { backend: u32, rect: Option<NodeRect> } -> Result<(), String>,
        |s, f| f.with_page(|pg| pg.scroll_into_view(s.backend, s.rect)).and_then(|r| r);
    NodeQuads = 44 { backend: u32 } -> Result<Vec<[f64; 8]>, String>, |s, f| f.with_page(|pg| pg.node_quads(s.backend)).and_then(|r| r);
    BoxModel = 45 { backend: u32 } -> Result<NodeBoxModel, String>, |s, f| f.with_page(|pg| pg.node_box_model(s.backend)).and_then(|r| r);
    // CDP `DOM`/`CSS`/`Overlay` (`cdpdom.rs`). Виды 90–96: 100–127 — кадры движка брокеру (`frame.rs`).
    DomGetDocument = 90 { depth: i32, pierce: bool, whitespace: bool } -> Result<Vec<DomNode>, String>,
        |s, f| f.with_page(|pg| pg.cdp_document(s.depth, s.pierce, s.whitespace)).and_then(|r| r);
    DomChildNodes = 91 { backend: u32, depth: i32, pierce: bool, maps: DomMaps } -> Result<Vec<DomGroup>, String>,
        |s, f| f.with_page(|pg| pg.cdp_child_nodes(s.backend, s.depth, s.pierce, &s.maps)).and_then(|r| r);
    DomPushNodes = 92 { targets: Vec<u32>, maps: DomMaps } -> Result<DomPush, String>,
        |s, f| f.with_page(|pg| pg.cdp_push_nodes(&s.targets, &s.maps)).and_then(|r| r);
    DomQuery = 93 { root: u32, selectors: String, all: bool, maps: DomMaps } -> Result<DomPush, String>,
        |s, f| f.with_page(|pg| pg.cdp_query(s.root, &s.selectors, s.all, &s.maps)).and_then(|r| r);
    DomOuterHtml = 94 { backend: u32, shadow: bool } -> Result<String, String>,
        |s, f| f.with_page(|pg| pg.cdp_outer_html(s.backend, s.shadow)).and_then(|r| r);
    CssComputedStyle = 95 { backend: u32 } -> Result<Vec<(String, String)>, String>,
        |s, f| f.with_page(|pg| pg.cdp_computed_style(s.backend)).and_then(|r| r);
    OverlayNodeCheck = 96 { backend: u32 } -> Result<(), String>, |s, f| f.with_page(|pg| pg.cdp_highlight_check(s.backend)).and_then(|r| r);
    // Выбор файлов (`cdpfiles.rs`).
    SetFileChooserMode = 75 { mode: FileChooserMode } -> (), |s, _fp| {
        untra_page::set_file_chooser_mode(s.mode);
    };
    SetFileInputFiles = 77 { backend: u32, files: Vec<String> } -> Result<(), String>, |s, f| {
        let paths: Vec<std::path::PathBuf> = s.files.iter().map(Into::into).collect();
        f.with_page(|pg| pg.set_file_input_files(s.backend, &paths)).and_then(|r| r)
    };
    // Область сдвига точки нажатия (`Page::press_area`): `(x, y, ширина, высота)`.
    PressArea = 163 { x: f64, y: f64, at: Option<(f64, f64)> } -> Option<(f64, f64, f64, f64)>,
        |s, f| f.with_page(|pg| pg.press_area(s.x, s.y, s.at)).ok().flatten().map(|r| (r.x, r.y, r.w, r.h));
    DispatchMouse = 46 { input: MouseInput } -> Result<(), String>, |s, f| f.with_page(|pg| pg.dispatch_mouse(&s.input));
    DispatchKey = 47 { input: KeyInput } -> Result<bool, String>, |s, f| f.with_page(|pg| pg.dispatch_key(&s.input));
    InsertText = 48 { text: String } -> Result<(), String>, |s, f| f.with_page(|pg| pg.insert_text(&s.text));
    DisableRuntime = 49 { session: String } -> (), |s, f| f.set_runtime_events(&s.session, false);
    SetKeepBodies = 50 { on: bool } -> (), |s, f| f.set_keep_bodies(s.on);
    // Отрезки случившегося до включения (с номером последнего), снимок контекстов и весь буфер сообщений.
    EnableRuntime = 51 { session: String, acked: u64 } -> ((u64, Vec<Turn>), Vec<Ctx>, ConsoleBatch), |s, f| f.enable_runtime(&s.session, s.acked);
    LayoutMetrics = 52 {} -> Result<Value, String>, |s, f| f.layout_metrics();
    ReleaseRemote = 53 { context: u64, handle: u64 } -> Result<(), RemoteError>, |s, f| f.release_remote(s.context, s.handle);
    ReleaseGroup = 54 { group: String } -> (), |s, f| f.release_remote_group(&s.group);
    CreateWorld = 55 { frame: u64, name: String, grant: bool } -> Result<u64, String>, |s, f| f.create_world(s.frame, &s.name, s.grant);
    AddScript = 56 { source: String, world: Option<String>, immediately: bool } -> Result<u64, String>,
        |s, f| f.add_script(&s.source, s.world.as_deref(), s.immediately);
    RemoveScript = 57 { id: u64 } -> Result<(), String>, |s, f| f.remove_script(s.id);
    SetBackground = 58 { color: Option<Rgba> } -> (), |s, f| f.set_default_background(s.color);
    Screenshot = 59 { params: ScreenshotParams } -> Result<Bytes, ScreenshotError>, |s, f| f.screenshot(s.params).map(Bytes);
    PrintPdf = 79 { params: PrintParams } -> Result<Bytes, PrintError>, |s, f| f.print_pdf(s.params).map(Bytes);
    Emulate = 60 { op: EmuOp } -> Result<(), String>, |s, f| f.emulate(s.op);
    SetTimezone = 147 { id: String } -> Result<Option<String>, String>, |s, f| f.set_timezone(s.id);
    SetPermissions = 144 { list: Vec<PermissionOverride> } -> (), |s, f| f.set_permissions(s.list);
    DispatchWheel = 61 { input: WheelInput } -> Result<(), String>, |s, f| f.with_page(|pg| {
        pg.dispatch_wheel(&s.input);
    });
    DispatchTouch = 78 { inputs: Vec<TouchInput> } -> Result<(), String>, |s, f| f.with_page(|pg| s.inputs.iter().for_each(|i| i.deliver(pg)));
    // Ввод инструментов MCP (`PageBackend` страницы движка): то же исполнение, что на потоке.
    #[cfg(unix)]
    Click = 63 { ref_id: u32 } -> Result<Clicked, String>, |s, f| PageBackend::click(f, s.ref_id);
    #[cfg(unix)]
    Fill = 64 { ref_id: u32, text: String, mode: InputMode } -> Result<Clicked, String>,
        |s, f| PageBackend::fill(f, s.ref_id, &s.text, s.mode);
    #[cfg(unix)]
    TypeText = 65 { ref_id: Option<u32>, text: String, submit: bool, mode: InputMode } -> Result<Clicked, String>,
        |s, f| PageBackend::type_text(f, s.ref_id, &s.text, s.submit, s.mode);
    #[cfg(unix)]
    PressKey = 66 { key: String, mode: InputMode } -> Result<Clicked, String>, |s, f| PageBackend::press_key(f, &s.key, s.mode);
    #[cfg(unix)]
    SelectOption = 67 { ref_id: u32, values: Vec<String>, mode: InputMode } -> Result<Clicked, String>,
        |s, f| PageBackend::select_option(f, s.ref_id, &s.values, s.mode);
    #[cfg(unix)]
    Hover = 68 { ref_id: u32, mode: InputMode } -> Result<Clicked, String>, |s, f| PageBackend::hover(f, s.ref_id, s.mode);
    #[cfg(unix)]
    Upload = 81 { ref_id: u32, paths: Vec<String>, mode: InputMode } -> Result<Clicked, String>,
        |s, f| PageBackend::upload(f, s.ref_id, &s.paths, s.mode);
    #[cfg(unix)]
    Scroll = 69 { ref_id: Option<u32>, dx: f64, dy: f64, mode: InputMode } -> Result<Scrolled, String>,
        |s, f| PageBackend::scroll(f, s.ref_id, s.dx, s.dy, s.mode);
    #[cfg(unix)]
    ConsoleEntries = 168 {} -> Result<Option<Vec<ConsoleEntry>>, String>, |s, f| PageBackend::console_entries(f);
    #[cfg(unix)]
    DomVersion = 166 {} -> Option<u64>, |s, f| PageBackend::dom_version(f);
    #[cfg(unix)]
    QuerySelector = 167 { selector: String } -> Result<ElementState, String>, |s, f| PageBackend::query_selector(f, &s.selector);
    // Обход истории вкладки (`Page.navigateToHistoryEntry`): `true` — внутри документа (`Page::traverse_history`),
    // обход и его задачи (`popstate`, `hashchange`) исполнены не дольше `settle`; `false` — запись другого документа.
    TraverseHistory = 70 { delta: i32, settle: Duration } -> Result<bool, String>, |s, f| f.with_page(|pg| {
        let same = pg.traverse_history(s.delta) == untra_page::HistoryTraversal::SameDocument;
        if same {
            pg.run_until_idle(untra_page::RunLimits { max_tasks: crate::IDLE_TASKS, max_time: s.settle });
        }
        same
    });
    // Снимок инструмента MCP `screenshot`: то же преобразование параметров и съёмка, что на потоке.
    #[cfg(unix)]
    Shot = 71 { opts: ShotOptions } -> Result<(Bytes, Vec<(String, String)>), String>, |s, f| PageBackend::screenshot(f, s.opts).map(|x| (Bytes(x.bytes), x.unloaded));
    // Заголовки сессий и журнал сокетов страницы (`cdpws.rs`).
    SetTap = 73 { effective: Effective } -> (), |s, f| f.set_tap(s.effective);
    TakeSockets = 74 { until: Option<SystemTime> } -> (Vec<SockRec>, bool), |s, f| f.take_sockets(s.until);
    NetworkQuietTimes = 72 {} -> (Option<Instant>, Option<Instant>), |s, f| f.with_page(|pg| pg.network_quiet_times()).unwrap_or_default();
    // Виды 97–99: брифом отведены 100–119, но это виды кадров движок → брокер (`frame::kind`, ADR 070 п. 2).
    GetProperties = 97 { context: u64, handle: u64, query: PropertyQuery } -> Result<Properties, RemoteError>,
        |s, f| f.get_properties(s.context, s.handle, s.query);
    EvaluatePreview = 98 { context: Option<u64>, expression: String, opts: RemoteOptions } -> Evaluation,
        |s, f| f.evaluate_preview(s.context, &s.expression, &s.opts);
    CallPreview = 99 { context: Option<u64>, this: Option<(u64, u64)>, function: String, args: Vec<CallArg>, opts: RemoteOptions } -> Evaluation,
        |s, f| f.call_preview(s.context, s.this, &s.function, &s.args, &s.opts);
    // Команды `Runtime` с `awaitPromise` без ожидания промиса: виды 141–143.
    EvaluateLater = 141 { context: Option<u64>, expression: String, opts: RemoteOptions, to: LaterTo } -> LaterEvaluation,
        |s, f| f.evaluate_later(s.context, &s.expression, &s.opts, &s.to);
    CallLater = 142 { context: Option<u64>, this: Option<(u64, u64)>, function: String, args: Vec<CallArg>, opts: RemoteOptions, to: LaterTo } -> LaterEvaluation,
        |s, f| f.call_later(s.context, s.this, &s.function, &s.args, &s.opts, &s.to);
    AwaitLater = 143 { promise: (u64, u64), opts: RemoteOptions, to: LaterTo } -> LaterEvaluation, |s, f| f.await_later(s.promise, &s.opts, &s.to);
    // Журнал `Log.entryAdded` (`cdpruntime.rs`).
    // Отрезки — как у `EnableRuntime`, и всё накопленное.
    EnableLog = 85 { session: String, acked: u64 } -> ((u64, Vec<Turn>), Vec<LogRec>), |s, f| f.enable_log(&s.session, s.acked);
    DisableLog = 76 { session: String } -> (), |s, f| f.disable_log(&s.session);
    // Привязки `Runtime.addBinding` (`cdpruntime.rs`): виды 87–88.
    AddBinding = 87 { session: String, name: String, context: Option<u64>, context_name: Option<String> } -> Result<(), String>,
        |s, f| f.add_binding(&s.session, &s.name, s.context, s.context_name.as_deref());
    RemoveBinding = 88 { session: String, name: String } -> (), |s, f| f.remove_binding(&s.session, &s.name);
    CloseSession = 89 { session: String } -> (), |s, f| f.close_session(&s.session);
    // Кадр потока `Page.startScreencast` (`cdpscreencast.rs`); виды 140–149.
    ScreencastFrame = 140 { params: ScreenshotParams, max_width: i32, max_height: i32, last: Option<u64>, encode: bool } -> Result<Option<CastFrame>, ScreenshotError>,
        |s, f| f.screencast_frame(s.params, s.max_width, s.max_height, s.last, s.encode);
    // Домен `Performance` (`cdpmisc.rs`): виды 145–146.
    SetPerformance = 145 { session: String, on: bool } -> (), |s, f| f.set_performance(&s.session, s.on);
    Metrics = 146 { session: String } -> Result<PageMetrics, String>, |s, f| f.metrics(&s.session);
    // Кадры (s/cdp-frames): 160-169.
    FrameTree = 160 {} -> Vec<FrameInfo>, |s, f| f.frame_tree();
    FrameOwner = 161 { frame: u64 } -> Result<u32, String>, |s, f| f.frame_owner(s.frame);
    // Дерево доступности (`cdpax.rs`): кадр `frame` (0 — главный) или документ узла `node`.
    AxTree = 169 { frame: u64, node: Option<u32> } -> Result<Value, String>, |s, f| crate::cdpbackend::cdpax::tree(f, s.frame, s.node);
}

// Тесты кадра связи с движком (unix).
#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn round<T: Wire>(v: &T) -> T {
        let b = v.put(Enc::new()).done();
        let mut d = Dec::new(&b);
        let r = T::get(&mut d).unwrap();
        d.end().unwrap();
        r
    }

    #[test]
    fn kinds_are_unique_and_in_broker_range() {
        let mut k = KINDS.to_vec();
        k.sort_unstable();
        k.dedup();
        assert_eq!(k.len(), KINDS.len());
        assert!(KINDS.iter().all(|k| (32..100).contains(k) || (140..150).contains(k) || (160..170).contains(k)));
    }

    #[test]
    fn remote_values_round_trip() {
        let obj = Remote::Object(RemoteObject {
            handle: 7,
            kind: "object",
            subtype: Some("node"),
            class_name: Some("HTMLDivElement".into()),
            description: Some("div#a".into()),
            preview: None,
        });
        for r in [Remote::Undefined, Remote::Value { kind: "number", json: "1.5".into() }, Remote::Unserializable { kind: "bigint", text: "1n".into() }, obj] {
            assert_eq!(round(&r), r);
        }
        let value = Remote::Value { kind: "object", json: "{}".into() };
        for (line, column, script_id, result) in [(1, 2, None, Some(value)), (-1, -1, Some("1".to_string()), None)] {
            let thrown = Thrown { text: "x".into(), line, column, script_id, stack: Vec::new(), exception: Remote::Undefined, result };
            let t: Evaluation = (Err(RemoteError::Thrown(Box::new(thrown))), 3);
            assert_eq!(round(&t), t);
        }
        let args = vec![CallArg::Json("{}".into()), CallArg::Handle(4), CallArg::Undefined, CallArg::Unserializable("NaN".into())];
        assert_eq!(round(&args), args);
    }

    /// Запрос навигации доходит до другого процесса целиком, с происхождением инициатора.
    #[test]
    fn requested_navigation_round_trip() {
        let nav = RequestedNavigation {
            url: untra_page::Url::parse("https://b.test/p").unwrap(),
            kind: untra_page::NavigationKind::Push,
            reason: NavigationReason::FormSubmissionPost,
            initiator_url: untra_page::Url::parse("about:blank").unwrap(),
            initiator_origin: "https://a.test".into(),
            post: Some(NavigationPost { body: b"q=1".to_vec(), content_type: "text/plain".into() }),
            no_referrer: true,
            disposition: untra_page::NavigationDisposition::NewWindow,
            window_name: "w".into(),
            opener: true,
            user_activation: true,
            post_from_history: false,
            skipped: 3,
        };
        assert_eq!(round(&nav), nav);
    }

    /// Запись консоли со всеми полями `untra_page::ConsoleMessage` — туда и обратно; тип записи
    /// не из перечня CDP — порча кадра.
    #[test]
    fn console_round_trip() {
        let frame = CallFrame { function_name: "f".into(), script_id: "12".into(), url: "https://a.test/x.js".into(), line: 3, column: 9 };
        let full = Console {
            seq: 42,
            level: "warn",
            kind: Some("warning"),
            text: "Count for 'x' does not exist".into(),
            time: UNIX_EPOCH + Duration::from_millis(1_700_000_000_123),
            context: Some(5),
            stack: vec![frame.clone(), CallFrame { url: String::new(), ..frame }],
            console_context: Some("ctx#1".into()),
            worker: Some(2),
            args: vec![Remote::Value { kind: "string", json: "\"x\"".into() }, Remote::Undefined],
        };
        let browser = Console { seq: 43, level: "error", kind: None, context: None, stack: Vec::new(), console_context: None, worker: None, args: Vec::new(), ..full.clone() };
        for m in [full.clone(), browser] {
            assert_eq!(round(&m), m);
        }
        let mut forged = full.put(Enc::new()).done();
        let at = forged.windows(7).position(|w| w == b"warning").unwrap();
        forged[at] = b'W';
        assert!(Console::get(&mut Dec::new(&forged)).is_err());
    }

    fn preview(kind: &'static str, description: &str) -> ObjectPreview {
        ObjectPreview { kind, subtype: None, description: Some(description.into()), overflow: false, properties: Vec::new(), entries: None }
    }

    /// Превью со всеми видами полей (свойство-аксессор, вложенное превью, записи коллекции) и ответ
    /// `getProperties` — туда и обратно; превью глубже предела — порча кадра.
    #[test]
    fn previews_round_trip() {
        let leaf = PropertyPreview { name: "a".into(), kind: "number", value: Some("1".into()), value_preview: None, subtype: None };
        let table = PropertyPreview { name: "0".into(), kind: "object", value: Some("Object".into()), value_preview: Some(Box::new(preview("object", "Object"))), subtype: None };
        let getter = PropertyPreview { name: "g".into(), kind: "accessor", value: None, value_preview: None, subtype: None };
        let map = ObjectPreview {
            subtype: Some("map"),
            overflow: true,
            properties: vec![leaf, table, getter],
            entries: Some(vec![EntryPreview { key: Some(preview("string", "k")), value: preview("number", "2") }]),
            ..preview("object", "Map(6)")
        };
        let obj = Remote::Object(RemoteObject { handle: 3, kind: "object", subtype: Some("map"), class_name: Some("Map".into()), description: Some("Map(6)".into()), preview: Some(Box::new(map.clone())) });
        assert_eq!(round(&obj), obj);
        let desc = PropertyDescriptor {
            name: "size".into(), value: None, writable: None, get: Some(obj.clone()), set: Some(Remote::Undefined), configurable: true,
            enumerable: false, was_thrown: false, is_own: false, symbol: None,
        };
        let props: Result<Properties, RemoteError> = Ok(Properties { result: vec![desc], internal: vec![InternalProperty { name: "[[Prototype]]".into(), value: obj }], exception: None });
        assert_eq!(round(&props), props);
        let q = PropertyQuery { own: true, accessor_only: false, non_indexed: true, preview: true };
        assert_eq!(round(&q), q);
        let mut deep = map;
        for _ in 0..PREVIEW_DEPTH {
            deep = ObjectPreview { entries: Some(vec![EntryPreview { key: None, value: deep }]), ..preview("object", "Set(1)") };
        }
        let b = Box::new(deep).put(Enc::new()).done();
        assert!(Box::<ObjectPreview>::get(&mut Dec::new(&b)).is_err());
    }

    #[test]
    fn unknown_static_strings_are_frame_errors() {
        let b = Remote::Value { kind: "number", json: "1".into() }.put(Enc::new()).done();
        let mut forged = b.clone();
        // «number» → «numbes»: строка не из перечня — ошибка разбора, не новая строка процесса брокера.
        let at = forged.windows(6).position(|w| w == b"number").unwrap();
        forged[at + 5] = b's';
        assert!(Remote::get(&mut Dec::new(&forged)).is_err());
        assert!(Remote::get(&mut Dec::new(&b)).is_ok());
    }

    #[test]
    fn input_and_screenshot_round_trip() {
        let m = MouseInput {
            action: MouseAction::Down,
            x: 1.25,
            y: -3.0,
            button: MouseButton::Right,
            buttons: 2,
            click_count: 1,
            modifiers: 8,
            force: Some(0.5),
        };
        let k = KeyInput {
            action: KeyAction::KeyDown,
            key: "a".into(),
            code: "KeyA".into(),
            key_code: 65,
            text: "a".into(),
            location: 0,
            repeat: false,
            modifiers: 0,
            commands: vec!["selectAll".into()],
        };
        let m2 = round(&m);
        assert_eq!((m2.x, m2.y, m2.force, m2.buttons, m2.click_count), (m.x, m.y, m.force, m.buttons, m.click_count));
        assert!(matches!((m2.action, m2.button), (MouseAction::Down, MouseButton::Right)));
        let k2 = round(&k);
        assert_eq!((k2.key, k2.code, k2.commands), (k.key, k.code, k.commands));
        let p = ScreenshotParams {
            clip: Some(ClipRect { x: 1.0, y: 2.0, width: 3.0, height: 4.0 }),
            scale: 2.0,
            format: ScreenshotFormat::Jpeg { quality: 80 },
            capture_beyond_viewport: true,
            background_override: Some(Rgba { r: 1, g: 2, b: 3, a: 4 }),
        };
        let p2 = round(&p);
        assert!(matches!(p2.format, ScreenshotFormat::Jpeg { quality: 80 }));
        assert_eq!(p2.background_override.map(|c| (c.r, c.a)), Some((1, 4)));
        let webp = ScreenshotFormat::Webp { quality: 100 };
        assert_eq!(round(&webp), webp);
        assert_eq!(round(&ScreenshotError::Encode), ScreenshotError::Encode);
        let e: Result<Bytes, ScreenshotError> = Err(ScreenshotError::TooLarge { width: 5, height: 6 });
        assert!(matches!(round(&e), Err(ScreenshotError::TooLarge { width: 5, height: 6 })));
    }

    #[test]
    fn mcp_input_round_trip() {
        let c: Result<Clicked, String> = Ok(Clicked {
            navigated: true,
            url: "http://a.test/x".into(),
            dialogs: vec![Dialog { kind: "alert".into(), message: "hi".into() }],
            ..Default::default()
        });
        assert_eq!(round(&c), c);
        assert_eq!(round(&InputMode::Fast), InputMode::Fast);
        assert_eq!(round(&InputMode::Human), InputMode::Human);
        let o = ShotOptions { format: ShotFormat::Jpeg, quality: Some(40), full_page: true };
        assert_eq!(round(&o), o);
        let s: Result<Scrolled, String> = Ok(Scrolled { x: 0.0, y: 812.5, page: true, inner: false, end: true });
        assert_eq!(round(&s), s);
        let t = TypeText { ref_id: Some(7), text: "hi".into(), submit: true, mode: InputMode::Fast };
        let b = t.put(Enc::new()).done();
        let mut d = Dec::new(&b);
        let t2 = TypeText::get(&mut d).unwrap();
        d.end().unwrap();
        assert_eq!((t2.ref_id, t2.text, t2.submit, t2.mode), (Some(7), "hi".to_string(), true, InputMode::Fast));
    }

    /// В кадре — показание общих для процессов часов: другой процесс поймёт отметку так же, когда бы ни прочёл.
    #[cfg(unix)]
    #[test]
    fn instant_travels_as_system_clock() {
        let clock = || Duration::from(INSTANT_CLOCK.now().unwrap());
        let before = clock();
        let b = Instant::now().put(Enc::new()).done();
        let after = clock();
        let sent = Duration::get(&mut Dec::new(&b)).unwrap();
        let slack = Duration::from_millis(1);
        assert!(before <= sent + slack && sent <= after + slack, "{before:?} {sent:?} {after:?}");
    }

    #[test]
    fn net_entry_keeps_its_times() {
        let started = Instant::now() - Duration::from_secs(5);
        let e = NetEntry {
            seq: 1,
            request_headers: vec![("a".into(), "b".into())],
            referrer: None,
            started,
            wall_time_us: 9,
            responded: Some(started + Duration::from_secs(1)),
            response: Some(NetResponse { url: "u".into(), status: 200, status_text: "OK".into(), headers: vec![], body: Some(Arc::new(vec![1, 2])) }),
            method: "GET".into(),
            url: "u".into(),
            status: Some(200),
            resource_type: "script",
            import_scripts: true,
            failed: None,
            bytes: 2,
            start_ms: 0,
            duration_ms: Some(1000),
            events: vec![Arc::new(NetEvent { revision: 4, at: started, event: Some("tick".into()), id: "7".into(), data: "а\nб".into(), received: 9 })],
        };
        let r = round(&e);
        assert_eq!(r.events, e.events);
        assert_eq!((r.started, r.responded), (e.started, e.responded));
        assert_eq!((r.resource_type, r.import_scripts, r.response.unwrap().body.unwrap().as_slice()), ("script", true, &[1u8, 2][..]));
    }

    /// Длинный поток `EventSource`: проход по журналу с отметкой прошлого переносит от движка только новое, и каждое событие —
    /// один раз; с отметки 0 — каждый раз всё.
    #[test]
    fn journal_pass_carries_only_new_events() {
        use untra_page::{BodySink, Reply, Request, ResourceLoader, Response};
        const EVENTS: usize = 5000;
        const STEP: usize = 25;
        #[derive(Clone, Default)]
        struct Sse(Arc<std::sync::Mutex<Option<BodySink>>>);
        impl ResourceLoader for Sse {
            fn start(&self, request: Request, reply: Reply) {
                let sse = request.url.path() == "/sse";
                let kind = if sse { "text/event-stream" } else { "text/html" };
                let sink = reply.stream(Response {
                    nav: None,
                    status: 200,
                    status_text: String::new(),
                    headers: vec![("Content-Type".into(), kind.into())],
                    body: Vec::new(),
                    url: request.url,
                    redirects: vec![],
                    tainting: Default::default(),
                });
                match sse {
                    true => *self.0.lock().unwrap() = Some(sink),
                    false => sink.finish(Ok(())),
                }
            }
        }
        let wire = Sse::default();
        let mut f = crate::engine::tests::page(wire.clone());
        f.navigate(&Url::parse("http://a.test/").unwrap(), Duration::from_secs(20)).unwrap();
        SetKeepBodies { on: true }.exec(&mut f);
        let eval = |f: &mut FullPage, src: &str| {
            let r = f.evaluate_remote(None, src, &RemoteOptions { await_promise: true, ..RemoteOptions::default() }).0;
            assert!(r.is_ok(), "{r:?}");
        };
        eval(&mut f, "globalThis.n = 0; globalThis.es = new EventSource('/sse'); es.onmessage = () => { n++; globalThis.go?.(); }; new Promise(r => es.onopen = r)");
        let pass = |f: &mut FullPage, seen: (u64, u64)| {
            let at = Instant::now();
            let b = NetEntries { seen: Some(seen), until: None }.exec(f).put(Enc::new()).done();
            let (mark, entries) = <((u64, u64), Vec<NetEntry>)>::get(&mut Dec::new(&b)).unwrap();
            let events: Vec<String> = entries.iter().flat_map(|e| &e.events).filter(|m| m.event.is_some()).map(|m| m.data.clone()).collect();
            (mark, events, b.len(), at.elapsed())
        };
        let mut mark = pass(&mut f, (0, 0)).0;
        let (mut told, mut new, mut all) = (Vec::new(), (0, Duration::ZERO), (0, Duration::ZERO));
        for i in (0..EVENTS).step_by(STEP) {
            let chunk: String = (i..i + STEP).map(|i| format!("data: {i}\n\n")).collect();
            wire.0.lock().unwrap().as_mut().unwrap().push(chunk.into_bytes());
            eval(&mut f, &format!("new Promise(r => {{ globalThis.go = () => n >= {} && r(); go(); }})", i + STEP));
            let (now, events, bytes, took) = pass(&mut f, mark);
            mark = now;
            told.extend(events);
            new = (new.0 + bytes, new.1 + took);
            let (_, events, bytes, took) = pass(&mut f, (mark.0, 0));
            assert_eq!(events.len(), i + STEP);
            all = (all.0 + bytes, all.1 + took);
        }
        eprintln!("{EVENTS} событий, проход на {STEP}: с отметкой {new:?}, с начала {all:?}");
        assert!(told.iter().map(|d| d.parse::<usize>().unwrap()).eq(0..EVENTS));
        assert!(new.0 * 20 < all.0, "{new:?} {all:?}");
        // Отметка чужого документа не годится: журнал — с начала; полный снимок — без событий.
        assert_eq!(pass(&mut f, (mark.0 + 1, mark.1)).1.len(), EVENTS);
        assert!(NetEntries { seen: None, until: None }.exec(&mut f).1.iter().all(|e| e.events.is_empty()));
    }

    #[test]
    fn truncated_frames_are_errors() {
        let b = EvaluateRemote { context: Some(1), expression: "1+1".into(), opts: RemoteOptions::default() }.put(Enc::new()).done();
        for n in 0..b.len() {
            assert!(EvaluateRemote::get(&mut Dec::new(&b[..n])).is_err(), "prefix {n}");
        }
        assert!(EvaluateRemote::get(&mut Dec::new(&b)).is_ok());
    }
}
