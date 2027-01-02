//! Удалённые объекты для автоматизации (CDP `Runtime.RemoteObject`, V8 inspector
//! `InjectedScript`/`ValueMirror`): значение по значению или дескриптор объекта. Дескрипторы —
//! корни V8 (`glue::GlobalRef`) в таблице страницы, привязаны к контексту и снимаются вместе с
//! ним; в странице ничего не создаётся.

use crate::frames::Frames;
use crate::worlds::ContextId;
use crate::console::{created_stack, message_stack};
use crate::{CallFrame, EVAL_LIMITS, Page, interrupted, json};
use std::collections::BTreeMap;
use untra_js_core::glue::{self, GlobalRef};
use untra_js_core::v8::{self, Local};
use untra_js_core::{Args, Fallible, JsValue, Scope, ScriptPromise};

/// Номер удалённого объекта страницы (CDP `RemoteObjectId`): с 1, не повторяется.
pub type RemoteId = u64;

/// Результат для автоматизации (CDP `RemoteObject`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Remote {
    /// `undefined` (`type: "undefined"`).
    Undefined,
    /// Значение JSON (`value`): `kind` — `type` CDP (`null` — `object`, подтип `null`, как у V8).
    /// Примитив, а при `return_by_value` — и объект (`object`/`function`).
    Value { kind: &'static str, json: String },
    /// `unserializableValue`: `NaN`, `Infinity`, `-Infinity`, `-0` (`number`), `123n` (`bigint`).
    Unserializable { kind: &'static str, text: String },
    /// Объект, функция или символ по дескриптору.
    Object(RemoteObject),
}

/// Объект по дескриптору: описание — как у V8 inspector (`ValueMirror::create`, подтипы Blink
/// `ThreadDebuggerCommonImpl::valueSubtype`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteObject {
    pub handle: RemoteId,
    /// `object`, `function` или `symbol`.
    pub kind: &'static str,
    pub subtype: Option<&'static str>,
    /// Имя конструктора (`GetConstructorName`); у символа нет.
    pub class_name: Option<String>,
    /// `None` — описание V8 без отладочного API недоступно (SPEC, долги).
    pub description: Option<String>,
    /// Превью (`generatePreview`; у брошенного объекта — всегда) — у объектов, не у функций и символов.
    pub preview: Option<Box<crate::ObjectPreview>>,
}

/// Аргумент вызова (CDP `CallArgument`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CallArg {
    /// `value`: текст JSON.
    Json(String),
    /// `unserializableValue`.
    Unserializable(String),
    /// `objectId`.
    Handle(RemoteId),
    Undefined,
}

/// Как отдать результат (CDP `awaitPromise`, `returnByValue`, `objectGroup`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemoteOptions {
    pub await_promise: bool,
    pub return_by_value: bool,
    pub group: Option<String>,
}

/// Исключение страницы (CDP `exceptionDetails`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thrown {
    /// `Uncaught` или `Uncaught (in promise)…`.
    pub text: String,
    /// Место сообщения V8 (с 0; −1 — у сообщения нет скрипта). У отклонения — верхний кадр стека ошибки, как
    /// шлёт V8 (`V8StackTraceImpl::topLineNumber`): с 1; без стека — 0.
    pub line: i32,
    pub column: i32,
    /// Номер скрипта сообщения V8 десятичный, как [`CallFrame::script_id`]; у отклонения — верхнего кадра. `None` — нет сообщения (кадра): поле `scriptId` не шлётся.
    pub script_id: Option<String>,
    /// Стек сообщения V8: у нативной ошибки — места создания, у прочего значения — броска. Пуст, пока
    /// ни у одной сессии нет `Runtime.enable`, без кадров JS (ошибка разбора) и у отклонения не-ошибкой.
    pub stack: Vec<CallFrame>,
    /// Брошенное значение по дескриптору (в группе вызова).
    pub exception: Remote,
    /// Причина отклонения по опциям вызова — `result` ответа CDP (V8 `ProtocolPromiseHandler::catchCallback`). `None` — в
    /// `result` идёт `exception`.
    pub result: Option<Remote>,
}

/// Отказ: исключение страницы или ошибка протокола (текст — как у V8).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemoteError {
    /// В коробке: с превью дескриптор вырос, а итог `Result<Remote, RemoteError>` ходит по значению.
    Thrown(Box<Thrown>),
    Failed(String),
}

/// Отложенный исход команды с `await_promise` (V8 `EvaluateCallback`): промис завершён, или ждать его больше нечего.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settled {
    /// Номер ожидания, данный вызывающим.
    pub token: u64,
    pub context: ContextId,
    pub result: Result<Remote, RemoteError>,
}

/// Кому ответить, когда промис завершится: номер (у вызывающего не повторяется) и сессия инструмента.
#[derive(Clone, Copy, Debug)]
pub struct Later<'a> {
    pub token: u64,
    pub session: &'a str,
}

/// Ожидание промиса (V8 `ProtocolPromiseHandler`).
struct Wait {
    context: ContextId,
    session: String,
    opts: RemoteOptions,
    preview: bool,
}

struct Entry {
    context: ContextId,
    group: Option<String>,
    value: GlobalRef<v8::Value>,
}

/// Таблица дескрипторов страницы (V8 `InjectedScript::m_idToWrappedObject`).
#[derive(Default)]
pub(crate) struct Table {
    next: RemoteId,
    entries: BTreeMap<RemoteId, Entry>,
    waits: BTreeMap<u64, Wait>,
}

impl Table {
    fn bind(&mut self, context: ContextId, group: Option<&str>, value: GlobalRef<v8::Value>) -> RemoteId {
        self.next += 1;
        let group = group.filter(|g| !g.is_empty()).map(str::to_owned);
        self.entries.insert(self.next, Entry { context, group, value });
        self.next
    }

    /// CDP `Runtime.releaseObjectGroup`: все дескрипторы группы во всех контекстах.
    pub(crate) fn release_group(&mut self, group: &str) {
        self.entries.retain(|_, e| e.group.as_deref() != Some(group));
    }

    /// Группа дескриптора `id`.
    pub(crate) fn group_of(&self, id: RemoteId) -> Option<String> {
        self.entries.get(&id).and_then(|e| e.group.clone())
    }

    /// Снимает дескрипторы снятых контекстов; итог — их ожидания (V8 `InjectedScript::discardEvaluateCallbacks`).
    pub(crate) fn drop_contexts(&mut self, gone: &[ContextId]) -> Vec<Settled> {
        if gone.is_empty() {
            return Vec::new();
        }
        self.entries.retain(|_, e| !gone.contains(&e.context));
        self.end_waits(CONTEXT_DESTROYED, |w| gone.contains(&w.context))
    }

    /// Снимает ожидания `which` с ошибкой `error`.
    fn end_waits(&mut self, error: &str, which: impl Fn(&Wait) -> bool) -> Vec<Settled> {
        let ended = self.waits.extract_if(.., |_, w| which(w));
        ended.map(|(token, w)| Settled { token, context: w.context, result: Err(RemoteError::Failed(error.into())) }).collect()
    }

    /// Снимает все ожидания с ошибкой `error`.
    pub(crate) fn end_all(&mut self, error: &str) -> Vec<Settled> {
        self.end_waits(error, |_| true)
    }

    /// Ожидания закрытой сессии: отвечать некому.
    pub(crate) fn close_session(&mut self, session: &str) {
        self.waits.retain(|_, w| w.session != session);
    }
}

pub(crate) const NO_OBJECT: &str = "Could not find object with given id";
const NO_CONTEXT: &str = "Cannot find context with specified id";
const CONTEXT_DESTROYED: &str = "Execution context was destroyed.";

/// Первый шаг: исход скрипта или вызова.
enum Step<'s> {
    Value(Local<'s, v8::Value>),
    Thrown(Local<'s, v8::Value>, Place),
    Failed(String),
}

/// Исход первого шага: готово или ждём промис.
enum Started {
    Done(Result<Remote, RemoteError>),
    Pending(GlobalRef<v8::Promise>),
}

/// Место исключения по сообщению V8 (`InjectedScript::createExceptionDetails`): строка и столбец с 0,
/// скрипт, стек; без сообщения — пустое.
#[derive(Default)]
struct Place {
    line: i32,
    column: i32,
    script_id: Option<String>,
    stack: Vec<CallFrame>,
}

impl Place {
    fn of<'s>(scope: &mut v8::PinScope<'s, '_>, message: Option<Local<'s, v8::Message>>) -> Place {
        let Some(m) = message else { return Place::default() };
        Place {
            line: m.get_line_number(scope).map_or(0, |n| i32::try_from(n).unwrap_or(i32::MAX) - 1),
            // Крейт `v8` приводит `int` к `usize`: −1 (нет места) — обратно.
            column: i32::try_from(m.get_start_column().cast_signed()).unwrap_or(i32::MAX),
            script_id: Some(glue::message_script_id(scope, m).to_string()),
            stack: message_stack(scope, m),
        }
    }

    fn thrown(self, exception: Remote) -> Thrown {
        let Place { line, column, script_id, stack } = self;
        Thrown { text: "Uncaught".into(), line, column, script_id, stack, exception, result: None }
    }
}

/// Исход под `TryCatch` `$tc`: значение `$r`, исключение с его [`Place`] или прерывание.
macro_rules! caught {
    ($tc:ident, $r:expr) => {{
        let r = $r;
        match (r, $tc.exception()) {
            (Some(v), _) => Step::Value(v),
            (None, Some(e)) => {
                let message = $tc.message();
                Step::Thrown(e, Place::of($tc, message))
            }
            (None, None) => Step::Failed("execution terminated".into()),
        }
    }};
}

/// Компиляция и исполнение `source` в текущем контексте (без происхождения, как
/// `compileScript` инспектора) под `TryCatch`, затем контрольная точка микрозадач.
fn run<'s>(scope: &mut v8::PinScope<'s, '_>, source: &str) -> Step<'s> {
    let step = {
        v8::tc_scope!(let tc, scope);
        match v8::String::new(tc, source) {
            None => Step::Failed("source is too large".into()),
            Some(src) => caught!(tc, v8::Script::compile(tc, src, None).and_then(|s| s.run(tc))),
        }
    };
    glue::microtask_checkpoint(scope);
    step
}

/// Значение аргумента-JSON или `unserializableValue` (V8 `resolveCallArgument`: исходник
/// `(json)`; `NaN`/`Infinity`/`-Infinity` — `Number("…")`).
fn parse_value<'s>(scope: &mut v8::PinScope<'s, '_>, source: &str) -> Result<Local<'s, v8::Value>, String> {
    match run(scope, source) {
        Step::Value(v) => Ok(v),
        _ => Err("Couldn't parse value object in call argument".into()),
    }
}

/// Значение дескриптора `id` в контексте `ctx`.
pub(crate) fn lookup<'s>(scope: &mut v8::PinScope<'s, '_>, frames: &Frames, ctx: ContextId, id: RemoteId) -> Result<Local<'s, v8::Value>, String> {
    let st = frames.state();
    let e = st.remotes.entries.get(&id).ok_or(NO_OBJECT)?;
    if e.context != ctx {
        return Err("Argument should belong to the same JavaScript world as target object".into());
    }
    Ok(e.value.get(scope))
}

fn alive(frames: &Frames, ctx: ContextId) -> bool {
    frames.state().contexts.iter().any(|c| c.id == ctx)
}

/// Аргумент записи консоли (V8 `V8ConsoleMessage::wrapArguments`): дескриптор в группе `console`.
pub(crate) fn wrap_console<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    frames: &Frames,
    ctx: ContextId,
    v: Local<'s, v8::Value>,
) -> Result<Remote, String> {
    wrap(scope, frames, ctx, Some("console"), v, false)
}

/// Значение для автоматизации (V8 `InjectedScript::wrapObject`): примитивы — значением, объекты —
/// значением (`by_value`) или дескриптором в группе `group`.
pub(crate) fn wrap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    frames: &Frames,
    ctx: ContextId,
    group: Option<&str>,
    v: Local<'s, v8::Value>,
    by_value: bool,
) -> Result<Remote, String> {
    let value = |kind: &'static str, json: String| Ok(Remote::Value { kind, json });
    if v.is_undefined() {
        return Ok(Remote::Undefined);
    }
    if v.is_null() {
        return value("object", "null".into());
    }
    if v.is_boolean() {
        return value("boolean", v.boolean_value(scope).to_string());
    }
    if v.is_string() {
        let mut out = String::new();
        json::escape(&v.to_rust_string_lossy(scope), &mut out);
        return value("string", out);
    }
    if v.is_number() {
        let n = v.number_value(scope).unwrap_or(f64::NAN);
        let special = if n.is_nan() {
            Some("NaN")
        } else if n.is_infinite() {
            Some(if n < 0.0 { "-Infinity" } else { "Infinity" })
        } else if n == 0.0 && n.is_sign_negative() {
            Some("-0")
        } else {
            None
        };
        return match special {
            Some(t) => Ok(Remote::Unserializable { kind: "number", text: t.into() }),
            None => value("number", v.to_rust_string_lossy(scope)),
        };
    }
    if v.is_big_int() {
        let text = format!("{}n", v.to_rust_string_lossy(scope));
        return Ok(Remote::Unserializable { kind: "bigint", text });
    }
    if by_value {
        if v.is_symbol() {
            return Err("Object couldn't be returned by value".into());
        }
        let kind = if v.is_function() && !v.is_proxy() { "function" } else { "object" };
        let mut out = String::new();
        let r = {
            v8::tc_scope!(let tc, scope);
            json::write_protocol(tc, v, json::MAX_PROTOCOL_DEPTH, &mut out)
        };
        glue::microtask_checkpoint(scope);
        r?;
        return value(kind, out);
    }
    let d = {
        v8::tc_scope!(let tc, scope);
        describe(tc, v)
    };
    glue::microtask_checkpoint(scope);
    if !alive(frames, ctx) {
        return Err(NO_CONTEXT.into());
    }
    let g = GlobalRef::new(scope, v);
    let handle = frames.state().remotes.bind(ctx, group, g);
    Ok(Remote::Object(RemoteObject { handle, kind: d.kind, subtype: d.subtype, class_name: d.class_name, description: d.description, preview: None }))
}

pub(crate) struct Desc {
    pub(crate) kind: &'static str,
    pub(crate) subtype: Option<&'static str>,
    pub(crate) class_name: Option<String>,
    pub(crate) description: Option<String>,
}

/// Ошибка или `DOMException`: описание ([`describe`]) читает её свойства.
pub(crate) fn is_error<'s>(scope: &mut v8::PinScope<'s, '_>, v: Local<'s, v8::Value>) -> bool {
    let Ok(o) = Local::<v8::Object>::try_from(v) else { return false };
    o.is_native_error() || glue::unwrap_any(scope, o).is_some_and(|a| a.downcast::<untra_dom::DomException>().is_some())
}

/// Описание объекта или символа (V8 `ValueMirror::create`; клиентские подтипы — Blink
/// `ThreadDebuggerCommonImpl::valueSubtype`/`descriptionForValueSubtype`). Код страницы — только
/// там, где его исполняет и V8 (свойства ошибки не с геттером страницы); длина коллекций DOM — из
/// движка.
pub(crate) fn describe<'s>(scope: &mut v8::PinScope<'s, '_>, v: Local<'s, v8::Value>) -> Desc {
    if let Ok(sym) = Local::<v8::Symbol>::try_from(v) {
        let d = sym.description(scope);
        let d = if d.is_string() { d.to_rust_string_lossy(scope) } else { String::new() };
        return Desc { kind: "symbol", subtype: None, class_name: None, description: Some(format!("Symbol({d})")) };
    }
    let Ok(o) = Local::<v8::Object>::try_from(v) else {
        return Desc { kind: "object", subtype: None, class_name: None, description: None };
    };
    let class = o.get_constructor_name().to_rust_string_lossy(scope);
    let (kind, subtype, description) = describe_object(scope, o, &class);
    Desc { kind, subtype, class_name: Some(class), description }
}

type Described = (&'static str, Option<&'static str>, Option<String>);

fn describe_object<'s>(scope: &mut v8::PinScope<'s, '_>, o: Local<'s, v8::Object>, class: &str) -> Described {
    let object = |subtype: Option<&'static str>, d: String| ("object", subtype, Some(d));
    let plain = || ("object", None, Some(class.to_owned()));
    if let Some(any) = glue::unwrap_any(scope, o) {
        if let Some(n) = any.downcast::<untra_dom::Node>() {
            return object(Some("node"), node_description(glue::cx(scope), n));
        }
        if let Some(n) = collection_length(glue::cx(scope), any) {
            return object(Some("array"), format!("{class}({n})"));
        }
        if any.downcast::<untra_dom::DomException>().is_some() {
            return object(Some("error"), error_description(scope, o, class));
        }
    }
    if o.is_reg_exp() {
        // Флаги (`RegExp::GetFlags`) крейту `v8` не выведены: описание — долг.
        return ("object", Some("regexp"), None);
    }
    if let Some(target) = glue::proxy_target(scope, o) {
        let d = match Local::<v8::Object>::try_from(target) {
            Ok(t) => format!("Proxy({})", t.get_constructor_name().to_rust_string_lossy(scope)),
            Err(_) => "Proxy".into(),
        };
        return object(Some("proxy"), d);
    }
    if o.is_function() {
        // Исходный текст функции (`debug::GetFunctionDescription`) крейту `v8` не выведен.
        return ("function", None, None);
    }
    if o.is_date() {
        // `debug::GetDateDescription` крейту `v8` не выведен.
        return ("object", Some("date"), None);
    }
    let sized = |subtype: &'static str, n: usize| object(Some(subtype), format!("{class}({n})"));
    if o.is_promise() {
        return object(Some("promise"), class.to_owned());
    }
    if o.is_native_error() {
        return object(Some("error"), error_description(scope, o, class));
    }
    if let Some(n) = glue::map_size(o) {
        return sized("map", n);
    }
    if let Some(n) = glue::set_size(o) {
        return sized("set", n);
    }
    if o.is_weak_map() {
        return object(Some("weakmap"), class.to_owned());
    }
    if o.is_weak_set() {
        return object(Some("weakset"), class.to_owned());
    }
    if o.is_map_iterator() || o.is_set_iterator() {
        return object(Some("iterator"), class.to_owned());
    }
    if o.is_generator_object() {
        return object(Some("generator"), class.to_owned());
    }
    if let Some(n) = glue::typed_array_length(o) {
        return sized("typedarray", n);
    }
    if (o.is_array_buffer() || o.is_shared_array_buffer())
        && let Some(n) = glue::byte_length(o)
    {
        return sized("arraybuffer", n);
    }
    if o.is_data_view()
        && let Some(n) = glue::byte_length(o)
    {
        return sized("dataview", n);
    }
    if o.is_wasm_memory_object() {
        // Описание с числом страниц памяти (`WasmMemoryObject::buffer`) не сделано — долг.
        return ("object", Some("webassemblymemory"), None);
    }
    if let Ok(a) = Local::<v8::Array>::try_from(o) {
        return sized("array", a.length() as usize);
    }
    if o.is_arguments_object()
        && let Some(n) = arguments_length(scope, o)
    {
        return sized("array", n as usize);
    }
    plain()
}

/// Длина коллекции с подтипом `array` (Blink `valueSubtype`: `NodeList` с `RadioNodeList`,
/// `HTMLCollection`, `DOMTokenList`) — из движка DOM, без чтения `length` (геттер страницы не
/// исполняется); иной объект — `None`.
fn collection_length<'s>(cx: &mut untra_js::Scope<'s, '_>, any: untra_js::AnyGc<'s>) -> Option<u32> {
    use untra_bindings::{DOMTokenListMethods, DomTypes, HTMLCollectionMethods, NodeListMethods};
    use untra_dom::{Dom, DomTokenList, HtmlCollection, NodeList};
    type RadioNodeList = <Dom as DomTypes>::RadioNodeList;
    if let Some(l) = any.downcast::<NodeList>() {
        return Some(<NodeList as NodeListMethods<Dom>>::length(l, cx));
    }
    if let Some(l) = any.downcast::<RadioNodeList>() {
        return Some(<RadioNodeList as NodeListMethods<Dom>>::length(l, cx));
    }
    if let Some(c) = any.downcast::<HtmlCollection>() {
        return Some(<HtmlCollection as HTMLCollectionMethods<Dom>>::length(c, cx));
    }
    any.downcast::<DomTokenList>().map(|t| <DomTokenList as DOMTokenListMethods<Dom>>::length(t, cx))
}

/// `length` объекта `arguments` — значение собственного дескриптора (V8 `isArrayLike`).
fn arguments_length<'s>(scope: &mut v8::PinScope<'s, '_>, o: Local<'s, v8::Object>) -> Option<u32> {
    let k = v8::String::new(scope, "length")?;
    let d = Local::<v8::Object>::try_from(o.get_own_property_descriptor(scope, k.into())?).ok()?;
    let vk = v8::String::new(scope, "value")?;
    let v = d.get(scope, vk.into())?;
    if v.is_uint32() { v.uint32_value(scope) } else { None }
}

/// Встроенный геттер (V8 `isBuiltinGetter`): без скрипта и не связанная функция.
fn builtin_getter<'s>(scope: &mut v8::PinScope<'s, '_>, f: Local<'s, v8::Function>) -> bool {
    f.script_id() == 0 && !f.get_name(scope).to_rust_string_lossy(scope).starts_with("bound ")
}

/// Свойство ошибки (V8 `getErrorProperty`): собственный геттер не встроенный — не читается.
fn error_property<'s>(scope: &mut v8::PinScope<'s, '_>, o: Local<'s, v8::Object>, name: &str) -> Option<Local<'s, v8::Value>> {
    let key = v8::String::new(scope, name)?;
    let desc = o.get_own_property_descriptor(scope, key.into()).and_then(|d| Local::<v8::Object>::try_from(d).ok());
    if let Some(d) = desc
        && let Some(g) = v8::String::new(scope, "get")
        && d.has_own_property(scope, g.into()) == Some(true)
        && let Some(getter) = d.get(scope, g.into())
        && let Ok(f) = Local::<v8::Function>::try_from(getter)
        && !builtin_getter(scope, f)
    {
        return None;
    }
    o.get(scope, key.into())
}

/// Описание ошибки (V8 `descriptionForError`): `имя: сообщение` и стек со строки `    at`.
fn error_description<'s>(scope: &mut v8::PinScope<'s, '_>, o: Local<'s, v8::Object>, class: &str) -> String {
    let string = |scope: &mut v8::PinScope<'s, '_>, v: Option<Local<'s, v8::Value>>| {
        v.filter(|v| v.is_string()).map(|v| v.to_rust_string_lossy(scope))
    };
    let mut d = class.to_owned();
    let name = error_property(scope, o, "name");
    if let Some(n) = string(scope, name).filter(|n| !n.is_empty() && n != "Error") {
        d = n;
    }
    let stack = error_property(scope, o, "stack");
    let stack = string(scope, stack).and_then(|s| s.find("\n    at ").map(|i| s[i..].to_owned()));
    let message = error_property(scope, o, "message");
    if let Some(m) = string(scope, message).filter(|m| !m.is_empty()) {
        d.push_str(": ");
        d.push_str(&m);
    }
    if let Some(s) = stack {
        d.push_str(&s);
    }
    d
}

/// Описание узла (Blink `descriptionForValueSubtype`): элемент — `имя#id.класс…`, тип документа —
/// `<!DOCTYPE имя>`, прочие — `nodeName`.
fn node_description<'s>(cx: &mut untra_js::Scope<'s, '_>, n: untra_js::Gc<'s, untra_dom::Node>) -> String {
    use untra_dom::NodeKind;
    match n.kind() {
        NodeKind::Element { name, .. } => {
            let mut d = match &name.prefix {
                Some(p) => format!("{}:{}", &**p, &*name.local),
                None => name.local.to_string(),
            };
            if let Some(id) = n.attribute(cx, "id").filter(|id| !id.is_empty()) {
                d.push('#');
                d.push_str(&id);
            }
            if let Some(class) = n.attribute(cx, "class") {
                let mut seen: Vec<&str> = Vec::new();
                for c in class.split_ascii_whitespace() {
                    if !seen.contains(&c) {
                        seen.push(c);
                        d.push('.');
                        d.push_str(c);
                    }
                }
            }
            d
        }
        NodeKind::Doctype { name } => format!("<!DOCTYPE {name}>"),
        NodeKind::Document { .. } => "#document".into(),
        NodeKind::Text => "#text".into(),
        NodeKind::CData => "#cdata-section".into(),
        NodeKind::Comment => "#comment".into(),
        NodeKind::Pi { target } => target.clone(),
        NodeKind::Fragment => "#document-fragment".into(),
        NodeKind::Attr { name } => match &name.prefix {
            Some(p) => format!("{}:{}", &**p, &*name.local),
            None => name.local.to_string(),
        },
    }
}

/// Итог или исключение для ответа: по значению (`return_by_value`), с превью (`preview`, V8
/// `WrapMode::kPreview`) или дескриптором.
fn wrap_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    frames: &Frames,
    ctx: ContextId,
    opts: &RemoteOptions,
    preview: bool,
    v: Local<'s, v8::Value>,
    by_value: bool,
) -> Result<Remote, String> {
    let group = opts.group.as_deref();
    if preview && !by_value {
        crate::remote_preview::wrap_preview(scope, frames, ctx, group, v)
    } else {
        wrap(scope, frames, ctx, group, v, by_value)
    }
}

/// `exceptionDetails.exception` (V8 `InjectedScript::addExceptionToDetails`): по дескриптору, превью — у всего, кроме
/// нативной ошибки; `returnByValue` и `generatePreview` не при чём.
fn wrap_exception<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    frames: &Frames,
    ctx: ContextId,
    opts: &RemoteOptions,
    e: Local<'s, v8::Value>,
) -> Result<Remote, String> {
    wrap_result(scope, frames, ctx, opts, !e.is_native_error(), e, false)
}

/// Первый шаг → готовый результат или промис для ожидания (V8 `ProtocolPromiseHandler`:
/// объект — через новый промис, разрешённый им, — так ждутся и thenable).
fn start<'s>(scope: &mut v8::PinScope<'s, '_>, frames: &Frames, ctx: ContextId, opts: &RemoteOptions, preview: bool, step: Step<'s>) -> Started {
    match step {
        Step::Failed(e) => Started::Done(Err(RemoteError::Failed(e))),
        Step::Thrown(e, place) => Started::Done(match wrap_exception(scope, frames, ctx, opts, e) {
            Ok(exception) => Err(RemoteError::Thrown(Box::new(place.thrown(exception)))),
            Err(f) => Err(RemoteError::Failed(f)),
        }),
        Step::Value(v) if opts.await_promise && v.is_object() => {
            let Some(r) = v8::PromiseResolver::new(scope) else {
                return Started::Done(Err(RemoteError::Failed("Internal error".into())));
            };
            r.resolve(scope, v);
            let p = r.get_promise(scope);
            p.mark_as_handled();
            glue::microtask_checkpoint(scope);
            Started::Pending(GlobalRef::new(scope, p))
        }
        Step::Value(v) => Started::Done(wrap_result(scope, frames, ctx, opts, preview, v, opts.return_by_value).map_err(RemoteError::Failed)),
    }
}

/// Исход отклонённого промиса (V8 `ProtocolPromiseHandler::catchCallback`): причина — дважды, в `result` по опциям вызова
/// (не вышло — отказ команды) и в `exception`; у нативной ошибки — её строка и стек.
fn rejected<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    frames: &Frames,
    ctx: ContextId,
    opts: &RemoteOptions,
    preview: bool,
    reason: Local<'s, v8::Value>,
) -> Result<Remote, RemoteError> {
    let result = wrap_result(scope, frames, ctx, opts, preview, reason, opts.return_by_value).map_err(RemoteError::Failed)?;
    let mut text = String::from("Uncaught (in promise)");
    let mut stack = Vec::new();
    if reason.is_native_error() {
        if let Some(s) = reason.to_detail_string(scope) {
            text.push(' ');
            text.push_str(&s.to_rust_string_lossy(scope));
        }
        stack = created_stack(scope, reason);
    }
    let from_one = |n: u32| i32::try_from(n).unwrap_or(i32::MAX).saturating_add(1);
    let (line, column) = stack.first().map_or((0, 0), |f| (from_one(f.line), from_one(f.column)));
    let script_id = stack.first().map(|f| f.script_id.clone());
    let exception = wrap_exception(scope, frames, ctx, opts, reason).map_err(RemoteError::Failed)?;
    Err(RemoteError::Thrown(Box::new(Thrown { text, line, column, script_id, stack, exception, result: Some(result) })))
}

/// Подписывает ожидание `later` на промис значения `v` (V8 `ProtocolPromiseHandler::add`): реакции — прямо на промисе
/// страницы, у остального — на новом, разрешённом значением. Контрольной точки нет.
fn subscribe<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    frames: &Frames,
    ctx: ContextId,
    v: Local<'s, v8::Value>,
    later: Later<'_>,
    opts: &RemoteOptions,
    preview: bool,
) -> Result<(), &'static str> {
    // Скрипт мог снять свой контекст.
    if !alive(frames, ctx) {
        return Err(NO_CONTEXT);
    }
    let wait = Wait { context: ctx, session: later.session.to_owned(), opts: opts.clone(), preview };
    frames.state().remotes.waits.insert(later.token, wait);
    let cx = glue::cx(scope);
    let token = JsValue::number(cx, later.token as f64);
    let done = ScriptPromise::resolved(cx, glue::js_value(v)).is_some_and(|p| p.then(cx, on_fulfilled, on_rejected, token).is_ok());
    // Код страницы (`then`, `constructor`) мог снять контекст: тогда исход ожидания уже в отрезке.
    if !done && frames.state().remotes.waits.remove(&later.token).is_some() {
        return Err("Internal error");
    }
    Ok(())
}

fn on_fulfilled<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    settle(cx, a, |scope, frames, ctx, w, v| wrap_result(scope, frames, ctx, &w.opts, w.preview, v, w.opts.return_by_value).map_err(RemoteError::Failed));
    Ok(JsValue::undefined(cx))
}

fn on_rejected<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    settle(cx, a, |scope, frames, ctx, w, v| rejected(scope, frames, ctx, &w.opts, w.preview, v));
    Ok(JsValue::undefined(cx))
}

/// Реакция промиса: ожидание снимается, исход закрывает отрезок журналов. Ожидания нет (сессия закрыта) — ничего.
fn settle<'s>(
    cx: &mut Scope<'s, '_>,
    a: &Args<'s>,
    render: impl FnOnce(&mut v8::PinScope<'s, '_>, &Frames, ContextId, &Wait, Local<'s, v8::Value>) -> Result<Remote, RemoteError>,
) {
    let Ok(token) = a.data().to_number(cx) else { return };
    let (token, value) = (token as u64, glue::value_local(a.get(0)));
    let scope = glue::pin(cx);
    let Some((_, frames)) = crate::console::page() else { return };
    let Some(wait) = frames.state().remotes.waits.remove(&token) else { return };
    let ctx = wait.context;
    let mut result = render(scope, &frames, ctx, &wait, value);
    // Сериализация исполняет код страницы: она могла снять контекст.
    if !alive(&frames, ctx) {
        result = Err(RemoteError::Failed(CONTEXT_DESTROYED.into()));
    }
    frames.close_turn(glue::cx(scope), Settled { token, context: ctx, result });
}

impl Page {
    /// CDP `Runtime.evaluate` с `contextId` без `returnByValue` по умолчанию: `source` — скрипт в
    /// контексте `ctx` (главный или изолированный мир кадра) под сторожем; результат — значение
    /// или дескриптор ([`Remote`]), исключение — [`RemoteError::Thrown`]. `await_promise` —
    /// ждать промис (и thenable) в пределах [`EVAL_LIMITS`]. Нет контекста — `Cannot find
    /// context with specified id`; снят во время ожидания — `Execution context was destroyed.`.
    pub fn evaluate_remote(&mut self, ctx: ContextId, source: &str, opts: &RemoteOptions) -> Result<Remote, RemoteError> {
        self.evaluate_remote_preview(ctx, source, opts, false)
    }

    /// [`Page::evaluate_remote`] с `generatePreview`: `preview` — у объекта-итога и [`Thrown::result`]
    /// есть [`RemoteObject::preview`] (V8 `WrapMode::kPreview`; при `return_by_value` — нет). У [`Thrown::exception`]-объекта
    /// превью есть и без него, у ошибки — нет и с ним.
    pub fn evaluate_remote_preview(&mut self, ctx: ContextId, source: &str, opts: &RemoteOptions, preview: bool) -> Result<Remote, RemoteError> {
        let frames = self.frames.clone();
        self.remote_core(ctx, opts, preview, |scope| {
            let step = run(scope, source);
            start(scope, &frames, ctx, opts, preview, step)
        })
    }

    /// CDP `Runtime.callFunctionOn`: `function` — объявление функции (компилируется `(function)`),
    /// вызов с `this` — объектом дескриптора `this` (того же контекста) или глобальным объектом
    /// контекста, аргументы — [`CallArg`] (дескрипторы — только того же контекста: `Argument
    /// should belong to the same JavaScript world as target object`). Группа по умолчанию —
    /// группа `this`. Не функция — `Given expression does not evaluate to a function`; нет
    /// дескриптора — `Could not find object with given id`.
    pub fn call_on(
        &mut self,
        ctx: ContextId,
        this: Option<RemoteId>,
        function: &str,
        args: &[CallArg],
        opts: &RemoteOptions,
    ) -> Result<Remote, RemoteError> {
        self.call_on_preview(ctx, this, function, args, opts, false)
    }

    /// [`Page::call_on`] с `generatePreview` (как [`Page::evaluate_remote_preview`]).
    pub fn call_on_preview(
        &mut self,
        ctx: ContextId,
        this: Option<RemoteId>,
        function: &str,
        args: &[CallArg],
        opts: &RemoteOptions,
        preview: bool,
    ) -> Result<Remote, RemoteError> {
        let frames = self.frames.clone();
        let opts = &self.call_options(this, opts);
        self.remote_core(ctx, opts, preview, |scope| {
            let step = call(scope, &frames, ctx, this, function, args);
            start(scope, &frames, ctx, opts, preview, step)
        })
    }

    /// Группа по умолчанию у вызова — группа `this`.
    fn call_options(&self, this: Option<RemoteId>, opts: &RemoteOptions) -> RemoteOptions {
        let mut opts = opts.clone();
        if opts.group.is_none()
            && let Some(id) = this
        {
            opts.group = self.frames.state().remotes.group_of(id);
        }
        opts
    }

    /// [`Page::evaluate_remote_preview`] с `await_promise`, не ждущее промис: исход до него (исключение, отказ) — сразу,
    /// `None` — исход отдаст [`Page::take_turn`], когда промис завершится в ходе цикла событий; предела времени нет.
    pub fn evaluate_later(&mut self, ctx: ContextId, source: &str, opts: &RemoteOptions, preview: bool, later: Later<'_>) -> Option<Result<Remote, RemoteError>> {
        self.later_core(ctx, opts, preview, later, |scope, _| run(scope, source))
    }

    /// [`Page::call_on_preview`] так же, как [`Page::evaluate_later`].
    #[allow(clippy::too_many_arguments)]
    pub fn call_on_later(
        &mut self,
        ctx: ContextId,
        this: Option<RemoteId>,
        function: &str,
        args: &[CallArg],
        opts: &RemoteOptions,
        preview: bool,
        later: Later<'_>,
    ) -> Option<Result<Remote, RemoteError>> {
        let opts = &self.call_options(this, opts);
        self.later_core(ctx, opts, preview, later, |scope, frames| call(scope, frames, ctx, this, function, args))
    }

    /// CDP `Runtime.awaitPromise`: ожидание промиса по дескриптору, исход — как у [`Page::evaluate_later`], группа итога
    /// — группа дескриптора. Не промис — `Could not find promise with given id`.
    pub fn await_later(&mut self, handle: RemoteId, opts: &RemoteOptions, preview: bool, later: Later<'_>) -> Option<Result<Remote, RemoteError>> {
        let Some(ctx) = self.remote_context(handle) else {
            return Some(Err(RemoteError::Failed(NO_OBJECT.into())));
        };
        let opts = &self.call_options(Some(handle), &RemoteOptions { group: None, ..opts.clone() });
        self.later_core(ctx, opts, preview, later, |scope, frames| match lookup(scope, frames, ctx, handle) {
            Ok(v) if v.is_promise() => Step::Value(v),
            Ok(_) => Step::Failed("Could not find promise with given id".into()),
            Err(e) => Step::Failed(e),
        })
    }

    /// Первый шаг под сторожем, затем подписка на промис и контрольная точка (реакция завершённого промиса — в ней).
    fn later_core(
        &mut self,
        ctx: ContextId,
        opts: &RemoteOptions,
        preview: bool,
        later: Later<'_>,
        first: impl for<'s, 'i> FnOnce(&mut v8::PinScope<'s, 'i>, &Frames) -> Step<'s>,
    ) -> Option<Result<Remote, RemoteError>> {
        let timeout = self.script_timeout;
        let frames = self.frames.clone();
        let done = self.with_scope_in(Some(ctx), |scope| {
            glue::watched(scope, |scope| match first(scope, &frames) {
                Step::Value(v) => {
                    let subscribed = subscribe(scope, &frames, ctx, v, later, opts, preview);
                    glue::microtask_checkpoint(scope);
                    subscribed.err().map(|e| Err(RemoteError::Failed(e.into())))
                }
                step => match start(scope, &frames, ctx, opts, preview, step) {
                    Started::Done(r) => Some(r),
                    Started::Pending(_) => None,
                },
            })
        });
        match done {
            Err(e) => Some(Err(RemoteError::Failed(e))),
            Ok((done, false)) => done,
            Ok((done, true)) => {
                for h in done.iter().flat_map(handles_of) {
                    self.release(h);
                }
                // Прерванный шаг: ожидание могло завершиться до прерывания — тогда исход уже в журнале.
                let waiting = self.frames.state().remotes.waits.remove(&later.token).is_some();
                (waiting || done.is_some()).then(|| Err(RemoteError::Failed(interrupted("evaluate", timeout))))
            }
        }
    }

    /// CDP `backendNodeId` узла, на который указывает дескриптор `handle` (`DOM.describeNode`):
    /// номер из таблицы ссылок страницы, один на узел. `None` дескриптора нет — `Could not find
    /// object with given id`; не узел — `Object id doesn't reference a Node`. Код страницы не
    /// исполняется.
    pub fn remote_backend_node_id(&mut self, handle: RemoteId) -> Result<u32, String> {
        let ctx = self.remote_context(handle).ok_or(NO_OBJECT)?;
        let frames = self.frames.clone();
        let mut refs = std::mem::take(&mut self.refs);
        let r = self.with_scope_in(Some(ctx), |scope| {
            let v = lookup(scope, &frames, ctx, handle)?;
            let node = Local::<v8::Object>::try_from(v)
                .ok()
                .and_then(|o| glue::unwrap_any(scope, o))
                .and_then(|a| a.downcast::<untra_dom::Node>())
                .ok_or("Object id doesn't reference a Node")?;
            Ok::<u32, String>(refs.id_of(glue::cx(scope), node))
        });
        self.refs = refs;
        r?
    }

    /// CDP `DOM.resolveNode`: дескриптор узла `backend_id` в контексте `ctx` (обёртка мира
    /// контекста). Узла нет или он вне документа — `No node with given id found`.
    pub fn resolve_backend_node(&mut self, backend_id: u32, ctx: ContextId, group: Option<&str>) -> Result<Remote, RemoteError> {
        let frames = self.frames.clone();
        let mut refs = std::mem::take(&mut self.refs);
        let r = self.with_scope_in(Some(ctx), |scope| {
            let cx = glue::cx(scope);
            let node = refs.get(cx, backend_id).ok_or("No node with given id found")?;
            let mut root = node;
            while let Some(p) = root.parent(cx) {
                root = p;
            }
            if !matches!(root.kind(), untra_dom::NodeKind::Document { .. }) {
                return Err("No node with given id found".to_string());
            }
            let obj = glue::to_js(scope, node);
            wrap(scope, &frames, ctx, group, obj.into(), false)
        });
        self.refs = refs;
        r.map_err(RemoteError::Failed)?.map_err(RemoteError::Failed)
    }

    /// CDP `Runtime.releaseObject`: `false` — такого дескриптора нет.
    pub fn release(&mut self, handle: RemoteId) -> bool {
        self.frames.state().remotes.entries.remove(&handle).is_some()
    }

    /// CDP `Runtime.releaseObjectGroup`: все дескрипторы группы во всех контекстах.
    pub fn release_group(&mut self, group: &str) {
        self.frames.state().remotes.release_group(group);
    }

    /// Контекст дескриптора (`None` — снят или не было).
    pub fn remote_context(&self, handle: RemoteId) -> Option<ContextId> {
        self.frames.state().remotes.entries.get(&handle).map(|e| e.context)
    }

    /// Первый шаг под сторожем в контексте `ctx`, затем при надобности ожидание промиса.
    fn remote_core(
        &mut self,
        ctx: ContextId,
        opts: &RemoteOptions,
        preview: bool,
        first: impl for<'s, 'i> FnOnce(&mut v8::PinScope<'s, 'i>) -> Started,
    ) -> Result<Remote, RemoteError> {
        let timeout = self.script_timeout;
        let fail = |e: String| RemoteError::Failed(e);
        let started = self.with_scope_in(Some(ctx), |scope| glue::watched(scope, first)).map_err(fail)?;
        let promise = match started {
            (out, false) => match out {
                Started::Done(r) => return r,
                Started::Pending(p) => p,
            },
            (out, true) => {
                if let Started::Done(r) = &out {
                    for h in handles_of(r) {
                        self.release(h);
                    }
                }
                return Err(fail(interrupted("evaluate", timeout)));
            }
        };
        let frames = self.frames.clone();
        let out = self.wait(EVAL_LIMITS, |p| {
            let settled = p.with_scope_in(Some(ctx), |scope| {
                let pr = promise.get(scope);
                glue::watched(scope, |scope| match pr.state() {
                    v8::PromiseState::Pending => None,
                    v8::PromiseState::Fulfilled => {
                        let v = pr.result(scope);
                        Some(wrap_result(scope, &frames, ctx, opts, preview, v, opts.return_by_value).map_err(fail))
                    }
                    v8::PromiseState::Rejected => {
                        let r = pr.result(scope);
                        Some(rejected(scope, &frames, ctx, opts, preview, r))
                    }
                })
            });
            match settled {
                Ok((out, false)) => out,
                Ok((out, true)) => {
                    for h in out.iter().flat_map(handles_of) {
                        p.release(h);
                    }
                    Some(Err(fail(interrupted("evaluate", timeout))))
                }
                Err(_) => Some(Err(fail(CONTEXT_DESTROYED.into()))),
            }
        });
        out.map_err(fail)?
    }
}

/// Дескрипторы, которые несёт итог (объект; брошенный объект и причина отклонения): итог, отброшенный прерыванием
/// сторожа, снимает их — без утечки.
fn handles_of(r: &Result<Remote, RemoteError>) -> impl Iterator<Item = RemoteId> + use<> {
    let held = match r {
        Ok(r) => [Some(r), None],
        Err(RemoteError::Thrown(t)) => [Some(&t.exception), t.result.as_ref()],
        Err(RemoteError::Failed(_)) => [None, None],
    };
    held.map(|r| match r {
        Some(Remote::Object(o)) => Some(o.handle),
        _ => None,
    })
    .into_iter()
    .flatten()
}

/// Вызов функции `function` (V8 `innerCallFunctionOn`): аргументы, компиляция `(function)`,
/// вызов с `this` под `TryCatch`, затем контрольная точка микрозадач.
fn call<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    frames: &Frames,
    ctx: ContextId,
    this: Option<RemoteId>,
    function: &str,
    args: &[CallArg],
) -> Step<'s> {
    let recv = match this {
        Some(id) => match lookup(scope, frames, ctx, id) {
            Ok(v) => v,
            Err(_) => return Step::Failed(NO_OBJECT.into()),
        },
        None => scope.get_current_context().global(scope).into(),
    };
    let mut argv = Vec::with_capacity(args.len());
    for a in args {
        let v = match a {
            CallArg::Handle(id) => lookup(scope, frames, ctx, *id),
            CallArg::Json(t) => parse_value(scope, &format!("({t})")),
            CallArg::Unserializable(t) if matches!(t.as_str(), "NaN" | "Infinity" | "-Infinity") => {
                parse_value(scope, &format!("Number(\"{t}\")"))
            }
            CallArg::Unserializable(t) => parse_value(scope, t),
            CallArg::Undefined => Ok(v8::undefined(scope).into()),
        };
        match v {
            Ok(v) => argv.push(v),
            Err(e) => return Step::Failed(e),
        }
    }
    let f = match run(scope, &format!("({function})")) {
        Step::Value(f) => f,
        other => return other,
    };
    let Ok(f) = Local::<v8::Function>::try_from(f) else {
        return Step::Failed("Given expression does not evaluate to a function".into());
    };
    let step = {
        v8::tc_scope!(let tc, scope);
        caught!(tc, f.call(tc, recv, &argv))
    };
    glue::microtask_checkpoint(scope);
    step
}
