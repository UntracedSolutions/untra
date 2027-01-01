//! Журнал `console.*` для встраивающего (MCP `console_messages`, CDP
//! `Runtime.consoleAPICalled`): делегат консоли V8 (`v8::debug::ConsoleDelegate`,
//! как у Blink через инспектор, но без инспектора — ADR 006 п. 1, PLAN §7.6).
//! Встроенные функции `console` V8 остаются прежними: преобразования аргументов
//! по `%s`, `%d`… (`Formatter`) V8 делает сам до делегата, с делегатом и без, а
//! строку формата не раскрывает (как инспектор: раскрывает клиент). Методы
//! делегата — как `V8Console` инспектора V8 (`src/inspector/v8-console.cc`):
//! какие аргументы уходят в запись, тип записи, счётчики `count` и таймеры
//! `time` контекста, стек. JS страницы делегат исполняет там же, где его
//! исполняет `V8Console` (в Chrome это видно странице и без DevTools):
//! `ToString` метки `count`/`countReset`/`time`/`timeLog`/`timeEnd`/`profile`/
//! `profileEnd`/`timeStamp` и текст записи ([`TextBuilder`]) — `ToString`
//! ошибок, дат, функций и регулярных выражений, `Symbol.toStringTag` прочих
//! объектов, геттеры элементов массивов; ловушки `Proxy` не вызываются.

use crate::Scope;
use crate::glue::GlobalRef;
use std::ffi::c_void;
use std::time::SystemTime;
use v8::{Local, PinScope};

/// Кадр стека записи (V8 inspector `StackFrame`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StackFrame {
    /// Имя функции (`GetFunctionName`); у кода верхнего уровня — пусто.
    pub function_name: String,
    /// Номер скрипта V8 (`GetScriptId`).
    pub script_id: i32,
    /// Имя скрипта или `//# sourceURL` (`GetScriptNameOrSourceURL`).
    pub url: String,
    /// Строка и столбец с 0 (`GetLocation`).
    pub line: u32,
    pub column: u32,
}

/// Запись журнала консоли (V8 inspector `V8ConsoleMessage` с `kConsole`).
pub struct ConsoleEntry {
    /// Вызванный метод `console` (`"log"`, `"warn"`, `"count"`, `"timeEnd"`…).
    pub method: &'static str,
    /// Тип записи (V8 `ConsoleAPIType`, CDP `Runtime.consoleAPICalled.type`): `log`,
    /// `debug`, `info`, `error`, `warning`, `dir`, `dirxml`, `table`, `trace`, `clear`,
    /// `startGroup`, `startGroupCollapsed`, `endGroup`, `assert`, `count`, `timeEnd`.
    /// Предупреждения `countReset`/`time`/`timeLog`/`timeEnd` — `warning`.
    pub kind: &'static str,
    /// Аргументы через пробел (`V8ValueStringBuilder`, после преобразований `Formatter`
    /// V8, строка формата — как есть): строки — как есть, примитивы и их обёртки —
    /// `ToString` (у `BigInt` — с `n`), ошибки, даты, функции и регулярные выражения —
    /// `ToString` (JS страницы), массивы — элементы через запятую, `Proxy` —
    /// `[object Proxy]`, прочие объекты — `Object.prototype.toString`; аргумент, на
    /// котором JS страницы бросил исключение или превышен предел массивов, — пусто.
    pub text: String,
    /// Время записи (часы ОС, `currentTimeMS` клиента Blink).
    pub time: SystemTime,
    /// Аргументы записи (`V8ConsoleMessage::m_arguments`): после замены метода — у
    /// `count`/`timeEnd`/предупреждений одна строка, у `timeLog` строка вместо метки,
    /// у `assert` без условия, у `trace`/`group*`/`clear`/`assert` без аргументов —
    /// строка по умолчанию (`console.trace`…).
    pub args: Vec<GlobalRef<v8::Value>>,
    /// Оценка размера аргументов в куче V8 (`EstimatedValueSize`, `m_v8Size`).
    pub size: usize,
    /// Стек от места вызова (V8 `captureStackTrace`): у `trace` — до 200 кадров, у
    /// `timeEnd` — верхний, у остальных — до предела [`set_console_stack`], по умолчанию
    /// верхний.
    pub stack: Vec<StackFrame>,
    /// Консоль `console.context(name)`: `name#номер`; у глобальной `console` — пусто.
    pub console_context: String,
}

impl std::fmt::Debug for ConsoleEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConsoleEntry")
            .field("method", &self.method)
            .field("kind", &self.kind)
            .field("text", &self.text)
            .field("args", &self.args.len())
            .field("stack", &self.stack)
            .field("console_context", &self.console_context)
            .finish_non_exhaustive()
    }
}

/// Приёмник записей изолята: область — в контексте вызова `console` (тот же, что у
/// `scope.get_current_context()`). Приёмник не исполняет JS страницы.
pub type ConsoleSink = Box<dyn Fn(&mut PinScope<'_, '_>, ConsoleEntry)>;

/// Задаёт приёмник журнала консоли изолята (последний вызов действует; `None` —
/// снять). Без приёмника делегат V8 не стоит.
pub fn set_console_sink(scope: &mut PinScope<'_, '_, ()>, sink: Option<ConsoleSink>) {
    let on = sink.is_some();
    crate::wrap::registry(scope).console_sink = sink;
    assert!(scope.get_cpp_heap().is_some(), "изолят без кучи cppgc");
    let isolate = raw(scope);
    // SAFETY: изолят текущий, его куча cppgc жива (проверено выше).
    unsafe {
        if on {
            untra_console_attach(isolate);
        } else {
            untra_console_detach(isolate);
        }
    }
}

/// Полный стек записей изолята (V8 `captureStackTrace(false)` при включённом домене
/// `Runtime` клиента: `maxCallStackSizeToCapture`, 200 кадров); `false` — верхний кадр.
pub fn set_console_full_stack(scope: &mut PinScope<'_, '_, ()>, on: bool) {
    set_console_stack(scope, if on { MAX_STACK } else { 1 });
}

/// Предел кадров стека записей изолята (у `trace` и `timeEnd` — свой). Стек снимается до
/// возврата в JS: чем больше предел, тем дольше для страницы вызов `console`.
pub fn set_console_stack(scope: &mut PinScope<'_, '_, ()>, frames: i32) {
    crate::wrap::registry(scope).console_frames = frames;
}

/// Снимает делегат с изолята, пока жива его куча cppgc (`Runtime` перед
/// уничтожением изолята; так же инспектор Blink в деструкторе `V8InspectorImpl`):
/// `Isolate::console_delegate_` — `cppgc::Persistent`, и его узел освобождается
/// в области персистентов кучи, найденной по странице объекта.
pub(crate) fn detach(isolate: &v8::Isolate) {
    // SAFETY: изолят текущий (вызов из `Runtime`), куча cppgc ещё жива.
    unsafe { untra_console_detach(raw(isolate)) };
}

fn raw(isolate: &v8::Isolate) -> *mut c_void {
    // SAFETY: `as_raw_isolate_ptr` — `repr(transparent)` над `v8::Isolate*`.
    unsafe { std::mem::transmute(isolate.as_raw_isolate_ptr()) }
}

/// Методы `console` в порядке объявления в `ConsoleDelegate` (номер метода
/// прослойки `console_delegate.cc`).
pub(crate) const METHODS: [&str; 22] = [
    "debug", "error", "info", "log", "warn", "dir", "dirxml", "table", "trace", "group", "groupCollapsed",
    "groupEnd", "clear", "count", "countReset", "assert", "profile", "profileEnd", "time", "timeLog", "timeEnd",
    "timeStamp",
];

/// Предел стека записи (V8 `V8StackTraceImpl::kDefaultMaxCallStackSizeToCapture`).
const MAX_STACK: i32 = 200;

/// Счётчики `count` и таймеры `time` контекста (V8 `V8ConsoleMessageStorage::m_data`
/// по контексту): ключ — номер консоли `console.context()` и метка.
#[derive(Default)]
pub(crate) struct Counters {
    counts: std::collections::HashMap<(i32, String), i32>,
    /// Начало таймера, мс Unix (`currentTimeMS`).
    timers: std::collections::HashMap<(i32, String), f64>,
}

/// `v8::debug::ConsoleCallArguments` — непрозрачный: читается только через прослойку.
#[repr(C)]
struct CallArgs {
    _opaque: [u8; 0],
}

/// `v8::debug::ConsoleContext` — непрозрачный.
#[repr(C)]
struct ConsoleCtx {
    _opaque: [u8; 0],
}

// Прослойка C++ `console_delegate.cc` (собирается `build.rs`, ADR 057).
unsafe extern "C" {
    /// Выделяет делегат в куче cppgc изолята и ставит его (`SetConsoleDelegate`).
    fn untra_console_attach(isolate: *mut c_void);
    /// Снимает делегат изолята.
    fn untra_console_detach(isolate: *mut c_void);
    /// Текущий контекст изолята вызова (`Local` крейта `v8`) или null.
    fn untra_console_context(args: *const CallArgs) -> *const v8::Context;
    fn untra_console_length(args: *const CallArgs) -> i32;
    /// Аргумент вызова (`Local` крейта `v8`; вне границ — `undefined`).
    fn untra_console_arg(args: *const CallArgs, index: i32) -> *const v8::Value;
    fn untra_console_context_id(console: *const ConsoleCtx) -> i32;
    /// Имя консоли `console.context` (`Local` крейта `v8`) или null.
    fn untra_console_context_name(console: *const ConsoleCtx) -> *const v8::String;
    /// `v8::debug::EstimatedValueSize` значения (`Local` крейта `v8`).
    fn untra_console_value_size(value: *const v8::Value) -> i32;
    /// Примитив обёртки (`Local` крейта `v8`) или null, если значение — не обёртка.
    fn untra_console_unwrap(value: *const v8::Value) -> *const v8::Value;
    /// `ObjectProtoToString` (`Local` крейта `v8`) или null при исключении.
    fn untra_console_proto_string(value: *const v8::Value) -> *const v8::String;
    /// Текущий стек до `max` кадров (`Local` крейта `v8`) или null.
    fn untra_console_stack(max: i32) -> *const v8::StackTrace;
    /// Кадры ошибки (`Local` крейта `v8`) или null у не-объекта.
    fn untra_error_frames(error: *const v8::Value) -> *const v8::FixedArray;
    /// Кадр `index` (в границах массива); `false` — кадр встроенной функции.
    fn untra_error_frame(frames: *const v8::FixedArray, index: i32, out: *mut ErrorFrame) -> bool;
}

/// `UntraErrorFrame` прослойки: строки — `Local` крейта `v8` или null, место с 1.
#[repr(C)]
struct ErrorFrame {
    name: *const v8::String,
    url: *const v8::String,
    script_id: i32,
    line: i32,
    column: i32,
}

/// Вызов метода `METHODS[method]` делегата (`V8Console`): запись в приёмник изолята.
/// Паника не уходит в C++.
#[unsafe(no_mangle)]
unsafe extern "C" fn untra_console_call(method: i32, args: *const CallArgs, console: *const ConsoleCtx) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Some(&method) = usize::try_from(method).ok().and_then(|i| METHODS.get(i)) else { return };
        // SAFETY: V8 передаёт живые `ConsoleCallArguments` и `ConsoleContext` на время
        // вызова из встроенной функции на потоке изолята, внутри её `HandleScope`: хендлы
        // контекста, аргументов и имени консоли ложатся в эту область.
        let Some(ctx) = (unsafe { local(untra_console_context(args)) }) else { return };
        v8::callback_scope!(unsafe cb, ctx);
        v8::scope!(let s, cb);
        // Реестра нет (изолят уничтожается) или приёмника нет — ничего.
        if s.get_slot::<crate::wrap::Registry>().is_none_or(|r| r.console_sink.is_none()) {
            return;
        }
        // SAFETY: см. выше.
        let len = unsafe { untra_console_length(args) };
        // SAFETY: см. выше; `i` в границах.
        let info: Vec<Local<v8::Value>> = (0..len).filter_map(|i| unsafe { local(untra_console_arg(args, i)) }).collect();
        // SAFETY: см. выше.
        let (id, name) = unsafe { (untra_console_context_id(console), local(untra_console_context_name(console))) };
        let console_context = match name {
            Some(n) if id != 0 => format!("{}#{id}", n.to_rust_string_lossy(s)),
            _ => String::new(),
        };
        let call = Call { method, info, id, console_context };
        call.run(s);
    }));
}

/// Вызов `console` с прочитанными аргументами.
struct Call<'s> {
    method: &'static str,
    info: Vec<Local<'s, v8::Value>>,
    /// Номер консоли `console.context()`.
    id: i32,
    console_context: String,
}

impl<'s> Call<'s> {
    /// Метод `V8Console`.
    fn run(self, s: &mut PinScope<'s, '_>) {
        let kind = match self.method {
            "debug" => "debug",
            "error" => "error",
            "info" => "info",
            "log" => "log",
            "warn" => "warning",
            "dir" => "dir",
            "dirxml" => "dirxml",
            "table" => "table",
            // `reportCallWithDefaultArgument`.
            "trace" => return self.with_default(s, "trace", "console.trace"),
            "group" => return self.with_default(s, "startGroup", "console.group"),
            "groupCollapsed" => return self.with_default(s, "startGroupCollapsed", "console.groupCollapsed"),
            "groupEnd" => return self.with_default(s, "endGroup", "console.groupEnd"),
            "clear" => {
                // `V8ConsoleMessageStorage::clear`: счётчики всех контекстов.
                for st in crate::wrap::registry(s).contexts.states_mut() {
                    st.console.counts.clear();
                }
                return self.with_default(s, "clear", "console.clear");
            }
            "count" => {
                let label = self.label(s);
                let n = {
                    let c = &mut crate::context::current(s).console;
                    let n = c.counts.entry((self.id, label.clone())).or_insert(0);
                    *n = n.saturating_add(1);
                    *n
                };
                return self.report_text(s, "count", &format!("{label}: {n}"));
            }
            "countReset" => {
                let label = self.label(s);
                if crate::context::current(s).console.counts.remove(&(self.id, label.clone())).is_none() {
                    self.report_text(s, "warning", &format!("Count for '{label}' does not exist"));
                }
                return;
            }
            "assert" => {
                let mut args = self.info.get(1..).unwrap_or_default().to_vec();
                if self.info.len() < 2 {
                    args.push(string(s, "console.assert"));
                }
                return self.report(s, "assert", args);
            }
            "profile" | "profileEnd" | "timeStamp" => {
                // Только метка (профилировщика и трассировки нет).
                self.label(s);
                return;
            }
            "time" => {
                let label = self.label(s);
                let key = (self.id, label.clone());
                let now = now_ms();
                let exists = match crate::context::current(s).console.timers.entry(key) {
                    std::collections::hash_map::Entry::Occupied(_) => true,
                    std::collections::hash_map::Entry::Vacant(v) => {
                        v.insert(now);
                        false
                    }
                };
                if exists {
                    self.report_text(s, "warning", &format!("Timer '{label}' already exists"));
                }
                return;
            }
            "timeLog" | "timeEnd" => {
                let label = self.label(s);
                let key = (self.id, label.clone());
                let timers = &mut crate::context::current(s).console.timers;
                let start = if self.method == "timeEnd" { timers.remove(&key) } else { timers.get(&key).copied() };
                let Some(start) = start else {
                    return self.report_text(s, "warning", &format!("Timer '{label}' does not exist"));
                };
                let elapsed = v8::Number::new(s, now_ms() - start).to_rust_string_lossy(s);
                let message = format!("{label}: {elapsed} ms");
                if self.method == "timeEnd" {
                    return self.report_text(s, "timeEnd", &message);
                }
                // `reportCallAndReplaceFirstArgument`.
                let mut args = vec![string(s, &message)];
                args.extend(self.info.iter().skip(1).copied());
                return self.report(s, "log", args);
            }
            _ => return,
        };
        // `reportCall(type)`: без аргументов записи нет.
        if self.info.is_empty() {
            return;
        }
        let args = self.info.clone();
        self.report(s, kind, args);
    }

    /// `reportCallWithDefaultArgument`: без аргументов — строка `default`.
    fn with_default(&self, s: &mut PinScope<'s, '_>, kind: &'static str, default: &str) {
        let mut args = self.info.clone();
        if args.is_empty() {
            args.push(string(s, default));
        }
        self.report(s, kind, args);
    }

    /// `reportCallWithArgument`: одна строка.
    fn report_text(&self, s: &mut PinScope<'s, '_>, kind: &'static str, text: &str) {
        let arg = string(s, text);
        self.report(s, kind, vec![arg]);
    }

    /// `firstArgToString`: строка, `ToString` (кроме `undefined`; исключение остаётся
    /// за вызовом `console`, как у V8) или `default`.
    fn label(&self, s: &mut PinScope<'s, '_>) -> String {
        if let Some(&a) = self.info.first() {
            if a.is_string() {
                return a.to_rust_string_lossy(s);
            }
            if !a.is_undefined()
                && let Some(t) = a.to_string(s)
            {
                return t.to_rust_string_lossy(s);
            }
        }
        "default".into()
    }

    /// `reportCall(type, arguments)` → `V8ConsoleMessage::createForConsoleAPI` → приёмник.
    fn report(&self, s: &mut PinScope<'s, '_>, kind: &'static str, args: Vec<Local<'s, v8::Value>>) {
        let frames = crate::wrap::registry_ref(s).console_frames;
        let depth = match kind {
            "trace" => MAX_STACK,
            "timeEnd" => 1,
            _ => frames.max(1),
        };
        let stack = stack(s, depth);
        let time = SystemTime::now();
        // SAFETY: значения — хендлы текущей области на потоке изолята.
        let size = args.iter().map(|v| usize::try_from(unsafe { untra_console_value_size(&**v) }).unwrap_or(0)).sum();
        let held = args.iter().map(|&v| GlobalRef::new(s, v)).collect();
        // Последним, как `createForConsoleAPI`: исполняет JS страницы (записи, сделанные
        // им, уходят в приёмник раньше этой).
        let text = args.iter().map(|&v| TextBuilder::text(s, v)).collect::<Vec<_>>().join(" ");
        let entry = ConsoleEntry {
            method: self.method,
            kind,
            text,
            time,
            args: held,
            size,
            stack,
            console_context: self.console_context.clone(),
        };
        // Приёмник вынимается на время вызова (он получает область) и возвращается и при
        // панике, если его не сменили.
        let Some(sink) = crate::wrap::registry(s).console_sink.take() else { return };
        struct Back<'a, 'b, 'c>(&'a mut PinScope<'b, 'c>, Option<ConsoleSink>);
        impl Drop for Back<'_, '_, '_> {
            fn drop(&mut self) {
                if let Some(r) = self.0.get_slot_mut::<crate::wrap::Registry>()
                    && r.console_sink.is_none()
                {
                    r.console_sink = self.1.take();
                }
            }
        }
        let back = Back(s, Some(sink));
        if let Some(sink) = back.1.as_ref() {
            sink(back.0, entry);
        }
    }
}

/// Строка V8 (пустая, если не создалась).
fn string<'s>(s: &mut PinScope<'s, '_>, text: &str) -> Local<'s, v8::Value> {
    v8::String::new(s, text).unwrap_or_else(|| v8::String::empty(s)).into()
}

/// Часы ОС, мс Unix (Blink `ThreadDebuggerCommonImpl::currentTimeMS`).
fn now_ms() -> f64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64() * 1000.0)
}

/// Стек до `max` кадров (`V8StackTraceImpl::capture`, `V8Debugger::symbolize`).
fn stack(s: &mut PinScope<'_, '_>, max: i32) -> Vec<StackFrame> {
    // SAFETY: вызов на потоке изолята внутри области; хендл ложится в неё.
    let Some(trace) = (unsafe { local::<v8::StackTrace>(untra_console_stack(max)) }) else { return Vec::new() };
    let n = trace.get_frame_count().min(usize::try_from(max).unwrap_or(0));
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let Some(f) = trace.get_frame(s, i) else { continue };
        let function_name = f.get_function_name(s).map_or_else(String::new, |v| v.to_rust_string_lossy(s));
        let url = f.get_script_name_or_source_url(s).map_or_else(String::new, |v| v.to_rust_string_lossy(s));
        out.push(StackFrame {
            function_name,
            script_id: i32::try_from(f.get_script_id()).unwrap_or(0),
            url,
            line: u32::try_from(f.get_line_number().saturating_sub(1)).unwrap_or(u32::MAX),
            column: u32::try_from(f.get_column().saturating_sub(1)).unwrap_or(u32::MAX),
        });
    }
    out
}

/// Верхний кадр исполняемого сейчас JS (V8 inspector `captureStackTrace(false)`, верх стека
/// Blink `CaptureSourceLocation`); JS не исполняется — `None`. Код страницы не исполняется.
pub fn current_script_frame(cx: &mut Scope<'_, '_>) -> Option<StackFrame> {
    let p = cx.pin();
    v8::scope!(let s, p);
    stack(s, 1).into_iter().next()
}

/// Кадры, которые V8 сохранил при создании ошибки (не больше `Error.stackTraceLimit`, с
/// ожидающими `async`-функциями). Пусто: не ошибка, предел 0, `stack` уже прочитан.
/// Странице не видно: её код не исполняется, `error.stack` остаётся прежним. Имя — из
/// кода функции, а не из свойства `name`.
pub fn error_frames(scope: &mut PinScope<'_, '_>, error: Local<'_, v8::Value>) -> Vec<StackFrame> {
    v8::scope!(let s, scope);
    // SAFETY: вызов на потоке изолята внутри области `s`; хендл массива ложится в неё.
    let Some(frames) = (unsafe { local::<v8::FixedArray>(untra_error_frames(&*error)) }) else { return Vec::new() };
    let mut out = Vec::new();
    for i in 0..i32::try_from(frames.length()).unwrap_or(0) {
        let mut f = ErrorFrame { name: std::ptr::null(), url: std::ptr::null(), script_id: 0, line: 0, column: 0 };
        // SAFETY: массив — из `untra_error_frames`, номер в его границах, `f` живёт до конца вызова.
        if !unsafe { untra_error_frame(&*frames, i, &raw mut f) } {
            // Встроенная функция без скрипта: кадр пропущен, остальные — по порядку.
            continue;
        }
        // SAFETY: строки — хендлы области `s`.
        let (name, url) = unsafe { (local(f.name), local(f.url)) };
        out.push(StackFrame {
            function_name: name.map_or_else(String::new, |v| v.to_rust_string_lossy(s)),
            script_id: f.script_id,
            url: url.map_or_else(String::new, |v| v.to_rust_string_lossy(s)),
            line: u32::try_from(f.line.saturating_sub(1)).unwrap_or(0),
            column: u32::try_from(f.column.saturating_sub(1)).unwrap_or(0),
        });
    }
    out
}

/// `Local` крейта `v8` из указателя `local_to_ptr` (null — нет значения).
///
/// # Safety
/// `p` — null или хендл, живой на время `'s` (здесь — в `HandleScope`
/// встроенной функции `console`).
pub(crate) unsafe fn local<'s, T>(p: *const T) -> Option<Local<'s, T>> {
    let nn = std::ptr::NonNull::new(p.cast_mut())?;
    // SAFETY: `Local` крейта — `#[repr(C)]` из `NonNull` (то же, что `ptr_to_local`
    // его `binding.cc`); время жизни — контракт функции.
    Some(unsafe { std::mem::transmute_copy::<std::ptr::NonNull<T>, Local<'s, T>>(&nn) })
}

/// Пределы текста аргумента (V8 `maxArrayItemsLimit`, `maxStackDepthLimit`).
const MAX_ARRAY_ITEMS: u32 = 10_000;
const MAX_ARRAY_DEPTH: usize = 32;

/// Область с перехватом исключений JS страницы.
type Caught<'a, 't, 's, 'i> = v8::PinnedRef<'a, v8::TryCatch<'t, 's, v8::HandleScope<'i>>>;

/// Прерывание текста аргумента: он пуст (`append` → `false`).
struct Failed;

/// Текст аргумента записи — `V8ValueStringBuilder` инспектора V8
/// (`src/inspector/v8-console-message.cc:74-190`): исполняет JS страницы там же и в
/// том же порядке; исключения странице не видны.
struct TextBuilder<'s> {
    out: String,
    /// Сколько ещё элементов массивов можно обойти.
    array_limit: u32,
    /// Массивы, внутри которых идёт обход.
    visited: Vec<Local<'s, v8::Array>>,
}

impl<'s> TextBuilder<'s> {
    fn text(s: &mut PinScope<'s, '_>, v: Local<'s, v8::Value>) -> String {
        v8::tc_scope!(let tc, s);
        let mut b = TextBuilder { out: String::new(), array_limit: MAX_ARRAY_ITEMS, visited: Vec::new() };
        match b.value(tc, v) {
            Ok(()) if !tc.has_caught() => b.out,
            _ => String::new(),
        }
    }

    fn value(&mut self, tc: &mut Caught<'_, '_, 's, '_>, v: Local<'s, v8::Value>) -> Result<(), Failed> {
        // SAFETY: значение — хендл текущей области на потоке изолята; примитив ложится в неё.
        let v = unsafe { local(untra_console_unwrap(&*v)) }.unwrap_or(v);
        if v.is_string() {
            let t = v.to_string(tc);
            return self.string(tc, t);
        }
        if v.is_big_int() {
            let t = v.to_string(tc);
            self.string(tc, t)?;
            self.out.push('n');
            return Ok(());
        }
        if let Ok(sym) = Local::<v8::Symbol>::try_from(v) {
            self.out.push_str("Symbol(");
            let d = sym.description(tc);
            if !d.is_undefined() {
                self.value(tc, d)?;
            }
            self.out.push(')');
            return Ok(());
        }
        if let Ok(array) = Local::<v8::Array>::try_from(v) {
            return self.array(tc, array);
        }
        if v.is_proxy() {
            self.out.push_str("[object Proxy]");
            return Ok(());
        }
        if v.is_object() && !v.is_date() && !v.is_function() && !v.is_native_error() && !v.is_reg_exp() {
            // SAFETY: см. выше; контекст вызова — текущий.
            let t = unsafe { local(untra_console_proto_string(&*v)) };
            if t.is_some() {
                return self.string(tc, t);
            }
            // Геттер `Symbol.toStringTag` бросил: V8 идёт дальше, к `ToString`.
        }
        let t = v.to_string(tc);
        self.string(tc, t)
    }

    fn array(&mut self, tc: &mut Caught<'_, '_, 's, '_>, array: Local<'s, v8::Array>) -> Result<(), Failed> {
        if self.visited.contains(&array) {
            return Ok(());
        }
        let len = array.length();
        if len > self.array_limit || self.visited.len() > MAX_ARRAY_DEPTH {
            return Err(Failed);
        }
        self.array_limit -= len;
        self.visited.push(array);
        for i in 0..len {
            if i > 0 {
                self.out.push(',');
            }
            // Геттер бросил: текст уже пуст, но обход идёт до первой строки, как у V8.
            let Some(v) = array.get_index(tc, i) else { continue };
            if !v.is_null_or_undefined() {
                self.value(tc, v)?;
            }
        }
        self.visited.pop();
        Ok(())
    }

    /// Строка `t` (`None` — `ToString` бросил); после любого исключения — отказ.
    fn string(&mut self, tc: &mut Caught<'_, '_, 's, '_>, t: Option<Local<'s, v8::String>>) -> Result<(), Failed> {
        match t {
            Some(t) if !tc.has_caught() => {
                self.out.push_str(&t.to_rust_string_lossy(tc));
                Ok(())
            }
            _ => Err(Failed),
        }
    }
}
