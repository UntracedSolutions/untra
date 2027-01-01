//! Члены `WindowOrWorkerGlobalScope` (HTML) для окна и воркера (ADR 043 п. 4): одна
//! реализация над [`Global`] вместо копий.

use crate::Window;
use crate::worker::WorkerScope;
use crate::{Dom, abort};
use untra_bindings::{FunctionOrString, RequestInit, RequestMethods, RequestOrString};
use untra_js::event_loop::{self, Timers};
use untra_js::{Error, Fallible, Gc, JsPromise, JsValue, Scope};

/// Глобальный объект, к которому относится член.
#[derive(Clone, Copy)]
pub(crate) enum Global<'s> {
    Window(Gc<'s, Window>),
    Worker(Gc<'s, WorkerScope>),
}

impl<'s> Global<'s> {
    /// Контекст исполнения закрыт: снятый кадр или воркер, который закрывается.
    pub(crate) fn closed(self, cx: &mut Scope<'s, '_>) -> bool {
        match self {
            Global::Window(w) => w.is_closed(cx),
            Global::Worker(s) => s.is_closing(),
        }
    }

    fn timers(self, cx: &mut Scope<'s, '_>) -> Gc<'s, Timers> {
        match self {
            Global::Window(w) => Window::timers(w, cx),
            Global::Worker(s) => WorkerScope::timers(s, cx),
        }
    }

    fn timers_opt(self, cx: &Scope<'s, '_>) -> Option<Gc<'s, Timers>> {
        match self {
            Global::Window(w) => w.timers_opt(cx),
            Global::Worker(s) => s.timers_opt(cx),
        }
    }

    /// HTML «timer initialization steps»: функция — таймер цикла событий с
    /// аргументами; иное значение уже приведено к строке (WebIDL `DOMString`,
    /// `setTimeout({})` — "[object Object]") — строковый обработчик: скрипт в
    /// глобальной области при срабатывании, аргументы не передаются. Пустая
    /// строка — 0 без таймера, как Chrome `WindowOrWorkerGlobalScope::setTimeout`.
    /// Закрытый контекст исполнения: таймера нет, номер 0 (как Blink).
    pub(crate) fn set_timer(
        self,
        cx: &mut Scope<'s, '_>,
        handler: FunctionOrString<'s>,
        timeout: i32,
        arguments: &[JsValue<'s>],
        repeat: bool,
    ) -> i32 {
        if self.closed(cx) {
            return 0;
        }
        match handler {
            FunctionOrString::Function(f) => {
                let timers = self.timers(cx);
                event_loop::set_timer(cx, timers, f, arguments, timeout, repeat)
            }
            FunctionOrString::String(code) => {
                if code.is_empty() {
                    return 0;
                }
                let timers = self.timers(cx);
                event_loop::set_timer_source(cx, timers, &code, timeout, repeat)
            }
        }
    }

    pub(crate) fn clear_timer(self, cx: &mut Scope<'s, '_>, handle: i32) {
        if let Some(t) = self.timers_opt(cx) {
            event_loop::clear_timer(cx, t, handle);
        }
    }
}

/// Fetch «fetch(input, init)» окна и воркера: `Request` тем же конструктором, сеть — ядро
/// untra-web (ADR 033) в окружении потока (`install_thread`); сигнал запроса прерывает вызов
/// (шаги 9–11).
pub(crate) fn fetch<'s>(
    cx: &mut Scope<'s, '_>,
    input: RequestOrString<'s, Dom>,
    init: RequestInit<'s>,
) -> Fallible<JsPromise<'s>> {
    let request = <untra_web::Request as RequestMethods<Dom>>::constructor(cx, input, init)?;
    // Blink `GlobalFetch::fetch`: вызов следует за сигналом запроса (он следует за `init.signal`
    // или сигналом входного `Request`).
    let signal = untra_web::Request::abort_signal(request, cx).and_then(|g| g.downcast::<crate::AbortSignal>());
    if let Some(s) = signal.filter(|s| abort::aborted(cx, *s)) {
        let promise = JsPromise::new(cx).ok_or(Error::Thrown)?;
        let reason = abort::reason(cx, s);
        let _ = promise.reject(cx, reason);
        return Ok(promise);
    }
    let (promise, ctl) = untra_web::fetch(cx, request)?;
    if let Some(s) = signal {
        abort::follow_fetch(cx, s, ctl);
    }
    Ok(promise)
}

/// HTML «forgiving-base64 encode» (`btoa`): знаки U+0000–U+00FF.
pub(crate) fn btoa(data: &str) -> Fallible<String> {
    let mut bytes = Vec::with_capacity(data.len());
    for c in data.chars() {
        let Ok(b) = u8::try_from(u32::from(c)) else {
            return Err(Error::Dom {
                name: "InvalidCharacterError",
                message: "The string to be encoded contains characters outside of the Latin1 range.".into(),
            });
        };
        bytes.push(b);
    }
    Ok(base64(&bytes))
}

/// Base64 (RFC 4648 §4, с `=`) байт: `btoa` и `FileReader.readAsDataURL`.
pub(crate) fn base64(bytes: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |acc, (i, b)| acc | (u32::from(*b) << (16 - 8 * i)));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(A[((n >> (18 - 6 * i)) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// HTML «forgiving-base64 decode» (`atob`).
pub(crate) fn atob(data: &str) -> Fallible<String> {
    let bad = || Error::Dom {
        name: "InvalidCharacterError",
        message: "The string to be decoded is not correctly encoded.".into(),
    };
    if data.chars().any(|c| u32::from(c) > 0xFF) {
        return Err(Error::Dom {
            name: "InvalidCharacterError",
            message: "The string to be decoded contains characters outside of the Latin1 range.".into(),
        });
    }
    let mut s: Vec<u8> = data
        .bytes()
        .filter(|b| !matches!(b, b'\t' | b'\n' | 0x0c | b'\r' | b' '))
        .collect();
    if s.len().is_multiple_of(4) {
        for _ in 0..2 {
            if s.last() == Some(&b'=') {
                s.pop();
            }
        }
    }
    if s.len() % 4 == 1 {
        return Err(bad());
    }
    let mut out = String::new();
    let (mut acc, mut bits) = (0u32, 0u32);
    for b in s {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err(bad()),
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(char::from(((acc >> bits) & 0xFF) as u8));
        }
    }
    Ok(out)
}
