//! `window.crashReport` (`CrashReportContext`, Blink `core/frame/crash_report_context.{idl,cc}`,
//! Crash Reporting Storage API). Хранилище ключ-значение окна, которое Chrome зеркалирует в общую
//! память для отчёта о падении. У Untra отчётов о падении нет: объём буфера и проверка размера
//! (`WriteToSharedMemory`) — как у Blink, запись в общую память — нет. Один объект на окно.

use crate::node::dom_err;
use crate::{Dom, Window};
use std::collections::BTreeMap;
use untra_bindings::CrashReportContextMethods;
use untra_js::event_loop::{TaskSource, post_task};
use untra_js::{Error, Fallible, Gc, GcCell, JsPromise, JsValue, Member, Root, Scope, Trace, TracedPromise, Wrappable, WrapperSlot};

/// `blink::mojom::kMaxCrashReportContextSize` (`frame.mojom`).
const MAX_SIZE: u64 = 65536;

#[derive(Default)]
struct State {
    /// `initialize()` вызван (Blink `resolver_`).
    called: bool,
    /// Размер буфера после `initialize()` (Blink `shm_mapping_.size()`: `length` + `uint32_t`).
    buffer: Option<u64>,
    /// Blink `storage_`.
    storage: BTreeMap<String, String>,
}

#[derive(Trace)]
pub struct CrashReportContext {
    wrapper: WrapperSlot,
    window: Member<Window>,
    /// Промис `initialize()` до ответа «браузера» (Blink `resolver_`).
    resolver: TracedPromise,
    #[no_trace]
    state: GcCell<State>,
}

impl CrashReportContext {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, Window>) -> Gc<'s, CrashReportContext> {
        let c = Gc::new(
            cx,
            CrashReportContext { wrapper: WrapperSlot::new(), window: Member::empty(), resolver: TracedPromise::empty(), state: GcCell::new(State::default()) },
        );
        c.window.set(cx, Some(window));
        c
    }

    /// `DomWindow()` не пуст: кадр не отсоединён.
    fn attached(&self, cx: &mut Scope<'_, '_>) -> bool {
        self.window.get(cx).is_some_and(|w| !w.is_closed(cx))
    }

    /// Общие проверки `set`/`delete` Blink: окно, затем инициализация.
    fn ready(&self, cx: &mut Scope<'_, '_>) -> Fallible<()> {
        if !self.attached(cx) {
            return Err(dom_err("InvalidStateError", "Cannot use CrashReportContext with a document that is not fully active."));
        }
        if self.state.with(cx, |s| s.buffer.is_none()) {
            return Err(dom_err(
                "InvalidStateError",
                "CrashReportContext is not initialized. Call initialize() and wait for it to resolve.",
            ));
        }
        Ok(())
    }

    /// Blink `WriteToSharedMemory`: размер JSON хранилища с `uint32_t` длины не больше буфера.
    fn check_size(&self, cx: &mut Scope<'_, '_>) -> bool {
        self.state.with(cx, |s| json_size(&s.storage) + 4 <= s.buffer.unwrap_or(0))
    }
}

/// Длина в байтах UTF-8 `JSONObject::ToJSONString` (`EscapeStringForJSON`: `\b \f \n \r \t \\ \"` —
/// два байта, прочие управляющие, `<` и `>` — `\uXXXX`).
fn json_size(m: &BTreeMap<String, String>) -> u64 {
    fn quoted(s: &str) -> u64 {
        2 + s
            .chars()
            .map(|c| match c {
                '\u{8}' | '\u{c}' | '\n' | '\r' | '\t' | '\\' | '"' => 2,
                c if c < ' ' || c == '<' || c == '>' => 6,
                c => c.len_utf8() as u64,
            })
            .sum::<u64>()
    }
    let body: u64 = m.iter().map(|(k, v)| quoted(k) + 1 + quoted(v)).sum();
    2 + body + m.len().saturating_sub(1) as u64
}

impl Wrappable for CrashReportContext {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "CrashReportContext"
    }
}

impl CrashReportContextMethods<Dom> for CrashReportContext {
    /// Blink `initialize`: однократно; длина больше предела — отклонение `NotAllowedError`
    /// сразу; иначе буфер появляется и промис разрешается позже, в задаче цикла (Blink: ответ
    /// браузера по Mojo, `OnCreateCrashReportContext`), до того `set`/`delete` — `InvalidStateError`.
    fn initialize<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, length: u64) -> Fallible<JsPromise<'s>> {
        if !this.attached(cx) {
            return Err(dom_err("InvalidStateError", "Cannot use CrashReportContext with a document that is not fully active."));
        }
        if this.state.with(cx, |s| std::mem::replace(&mut s.called, true)) {
            return Err(dom_err("InvalidStateError", "The initialize() method has already been called."));
        }
        let p = JsPromise::new(cx).ok_or(Error::Thrown)?;
        if length > MAX_SIZE {
            let e = Error::Dom { name: "NotAllowedError", message: "The requested size is too large.".into() }
                .into_value(cx)
                .unwrap_or_else(|| JsValue::undefined(cx));
            let _ = p.reject(cx, e);
            return Ok(p);
        }
        this.resolver.set(cx, Some(p));
        let root = Root::new(this);
        post_task(cx, TaskSource::DomManipulation, move |cx| {
            let c = root.get(cx);
            if !c.attached(cx) {
                return Ok(());
            }
            c.state.with(cx, |s| s.buffer = Some(length + 4));
            if let Some(p) = c.resolver.get(cx) {
                c.resolver.set(cx, None);
                let u = JsValue::undefined(cx);
                let _ = p.resolve(cx, u);
            }
            Ok(())
        });
        Ok(p)
    }

    fn set<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, key: String, value: String) -> Fallible<()> {
        this.ready(cx)?;
        this.state.with(cx, |s| s.storage.insert(key.clone(), value));
        if !this.check_size(cx) {
            // Blink `storage_.erase(key)`: ключ удаляется целиком, прежнее значение не возвращается.
            this.state.with(cx, |s| s.storage.remove(&key));
            return Err(dom_err("NotAllowedError", "The crash report data is too large to be stored in the requested buffer."));
        }
        Ok(())
    }

    fn delete<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, key: String) -> Fallible<()> {
        this.ready(cx)?;
        this.state.with(cx, |s| s.storage.remove(&key));
        Ok(())
    }
}
