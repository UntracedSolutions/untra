//! Члены `console`, которые в Chrome ставит не встроенный объект V8, а
//! инспектор V8 при создании контекста (`InspectedContext`): `createTask`
//! (`V8Console::installAsyncStackTaggingAPI`) и, у контекстов окна,
//! `memory` (`V8Console::installMemoryOnConsole`, `V8ContextInfo::
//! hasMemoryOnConsole` — Blink `MainThreadDebugger`). Инспектора без клиента
//! CDP у нас нет (ADR 006 п. 1), поэтому члены ставит ядро своими функциями,
//! с теми же свойствами, длиной, именами и текстами ошибок. Отладочной части
//! (`AsyncStackTagging` в отладчике) нет: без отладчика её не видно.

use crate::callback::guard;
use crate::{Error, Fallible};
use v8::{Local, PinScope};

/// Значение геттера `console.memory` (Blink `MainThreadDebugger::memoryInfo`:
/// новый `MemoryInfo` на каждое чтение). Его задаёт клей, определивший
/// интерфейс (уровень 2); без него геттер даёт `undefined`, как инспектор V8 без
/// `V8InspectorClient::memoryInfo`.
pub type MemoryInfoHook = for<'s, 'i> fn(&mut PinScope<'s, 'i>) -> Fallible<Local<'s, v8::Value>>;

/// Задаёт значение `console.memory` изолята (последний вызов действует).
pub fn set_memory_info_hook(scope: &mut PinScope<'_, '_, ()>, f: MemoryInfoHook) {
    crate::wrap::registry(scope).memory_info = Some(f);
}

/// Ставит члены на `console` контекста `ctx` сразу после его создания.
/// Изолят создателя снимка — ничего: функции ядра не входят в таблицу внешних
/// ссылок, их ставит запуск из снимка. Нет объекта `console` — ничего (как
/// `InspectedContext`).
pub(crate) fn install<'s>(scope: &mut PinScope<'s, '_, ()>, ctx: Local<'s, v8::Context>) {
    if crate::snapshot::building(scope) {
        return;
    }
    let memory = !crate::wrap::registry(scope).worker;
    let s = &mut v8::ContextScope::new(scope, ctx);
    let global = ctx.global(s);
    let Some(name) = v8::String::new(s, "console") else { return };
    let Some(console) = global.get(s, name.into()).and_then(|v| Local::<v8::Object>::try_from(v).ok()) else {
        return;
    };
    let f = v8::Function::builder(create_task)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(s)
        .expect("console.createTask");
    let key = v8::String::new(s, "createTask").expect("строка");
    f.set_name(key);
    console.create_data_property(s, key.into(), f.into());
    if memory {
        let get = v8::Function::builder(memory_get)
            .length(0)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(s)
            .expect("console.memory");
        let set = v8::Function::builder(memory_set)
            .length(1)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(s)
            .expect("console.memory");
        let key = v8::String::new(s, "memory").expect("строка");
        let mut d = v8::PropertyDescriptor::new_from_get_set(get.into(), set.into());
        d.set_enumerable(true);
        d.set_configurable(true);
        console.define_property(s, key.into(), &d);
    }
}

/// Ключ отметки задачи (`V8Console::taskInfoKey`): закрытый символ.
fn task_key<'s>(s: &mut PinScope<'s, '_>) -> Fallible<Local<'s, v8::Private>> {
    let name = v8::String::new(s, "untra.console_task").ok_or(Error::Thrown)?;
    Ok(v8::Private::for_api(s, Some(name)))
}

/// Шаблон задачи изолята — шаблон экземпляра безымянного `FunctionTemplate`
/// (`V8Console::taskTemplate`: `FunctionTemplate::New(isolate)->InstanceTemplate()`):
/// прототип задачи — свой объект `prototype` этой функции (в контексте один), а не
/// `Object.prototype`. Шаблон один на изолят, поэтому `run` у задач одного
/// контекста — одна функция (кэш экземпляров шаблона V8), как у инспектора.
fn task_template<'s>(s: &mut PinScope<'s, '_>) -> Fallible<Local<'s, v8::ObjectTemplate>> {
    if let Some(t) = crate::wrap::registry(s).console_task.clone() {
        return Ok(Local::new(s, t));
    }
    let ctor = v8::FunctionTemplate::new(s, task_ctor);
    let t = ctor.instance_template(s);
    let run = v8::FunctionTemplate::new(s, run_task);
    let key = v8::String::new(s, "run").ok_or(Error::Thrown)?;
    t.set(key.into(), run.into());
    let g = v8::Global::new(s, t);
    crate::wrap::registry(s).console_task = Some(g);
    Ok(t)
}

/// Тело безымянной функции шаблона задачи: у `FunctionTemplate::New(isolate)`
/// колбэка нет — вызов даёт `undefined`, `new` — новый объект.
fn task_ctor<'s>(_: &mut PinScope<'s, '_>, _: v8::FunctionCallbackArguments<'s>, _: v8::ReturnValue<'s, v8::Value>) {}

/// `console.createTask(name)`: непустая строка, иначе `Error`; задача —
/// экземпляр шаблона задачи с собственным методом `run` (`V8Console::taskTemplate`).
fn create_task<'s>(
    scope: &mut PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    guard(scope, args, &mut rv, |s, a| {
        if Local::<v8::String>::try_from(a.get(0)).is_ok_and(|n| n.length() == 0) || !a.get(0).is_string() {
            return Err(Error::Error("First argument must be a non-empty string.".into()));
        }
        let t = task_template(s)?;
        let task = t.new_instance(s).ok_or(Error::Thrown)?;
        let k = task_key(s)?;
        let yes = v8::Boolean::new(s, true);
        task.set_private(s, k, yes.into()).ok_or(Error::Thrown)?;
        Ok(Some(task.into()))
    });
}

/// `task.run(f)`: `f` — функция, получатель — задача `createTask`; `f`
/// вызывается без аргументов с `undefined`, её результат — результат `run`.
fn run_task<'s>(
    scope: &mut PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    guard(scope, args, &mut rv, |s, a| {
        let Ok(f) = Local::<v8::Function>::try_from(a.get(0)) else {
            return Err(Error::Error("First argument must be a function.".into()));
        };
        let k = task_key(s)?;
        let this = a.this();
        let marked = this.get_private(s, k).is_some_and(|v| v.is_true());
        if !marked {
            return Err(Error::Error("'run' called with illegal receiver.".into()));
        }
        let undefined = v8::undefined(s).into();
        f.call(s, undefined, &[]).map(Some).ok_or(Error::Thrown)
    });
}

fn memory_get<'s>(
    scope: &mut PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    guard(scope, args, &mut rv, |s, _| match crate::wrap::registry(s).memory_info {
        Some(f) => f(s).map(Some),
        None => Ok(None),
    });
}

/// Сеттер ничего не делает (`V8Console::memorySetterCallback`).
fn memory_set<'s>(
    scope: &mut PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    guard(scope, args, &mut rv, |_, _| Ok(None));
}
