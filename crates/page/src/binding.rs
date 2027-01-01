//! Привязки инструмента (CDP `Runtime.addBinding`; V8 `V8RuntimeAgentImpl`,
//! `v8-runtime-agent-impl.cc:908-1215`): нативная функция на глобальном объекте контекста, вызов которой с одной
//! строкой сообщается сессиям, добавившим привязку этого имени. Без исходника и без следов, кроме свойства,
//! заданного самим инструментом.

use std::collections::{BTreeMap, BTreeSet};

use untra_js_core::glue;
use untra_js_core::v8;
use untra_js_core::{Error, Fallible};

use crate::console::Side;
use crate::{ContextId, FrameId};

/// Вызов привязки (CDP `Runtime.bindingCalled`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BindingCall {
    pub name: String,
    pub payload: String,
    /// Контекст, в котором создана вызванная функция.
    pub context: ContextId,
    /// Сессии, получающие событие.
    pub sessions: Vec<String>,
    /// Номер последней записи журнала консоли на момент вызова.
    pub after: u64,
    /// Порядковый номер среди вызовов и исключений страницы.
    pub order: u64,
}

/// Необработанное исключение или отклонение промиса страницы (CDP `Runtime.exceptionThrown`).
#[derive(Clone, Debug, PartialEq)]
pub struct PageException {
    /// `Uncaught`, `Uncaught (in promise)`; у приглушённой ошибки — полный текст сообщения.
    pub text: String,
    /// Место с 0.
    pub line: u32,
    pub column: u32,
    pub url: String,
    pub context: Option<ContextId>,
    pub time: std::time::SystemTime,
    pub stack: Vec<crate::CallFrame>,
    /// Брошенное значение (группа `console`); `None` — приглушённая ошибка или контекст снят.
    pub exception: Option<crate::Remote>,
    /// Номер последней записи консоли на момент броска.
    pub after: u64,
    /// Порядковый номер среди вызовов и исключений страницы.
    pub order: u64,
}

/// Состояние агента `Runtime` сессии в части привязок.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Session {
    /// Действует `Runtime.enable`: только тогда запомненные привязки получают новые контексты.
    enabled: bool,
    /// Для всех контекстов.
    global: BTreeSet<String>,
    /// Для контекстов мира: (имя мира, имя привязки).
    named: BTreeSet<(String, String)>,
    /// V8 `m_activeBindings`: имена, вызовы которых сессия получает.
    active: BTreeSet<String>,
    /// Где функция уже поставлена этой сессией (повторный `addBinding` её не заменяет).
    installed: BTreeSet<(u64, Option<usize>, String)>,
}

impl Session {
    fn claim(&mut self, frame: FrameId, world: Option<usize>, name: &str) -> bool {
        self.active.insert(name.to_owned());
        self.installed.insert((frame.get(), world, name.to_owned()))
    }
}

/// Привязки всех сессий вкладки.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Bindings(BTreeMap<String, Session>);

impl Bindings {
    pub(crate) fn set_runtime(&mut self, session: &str, on: bool) {
        let s = self.0.entry(session.to_owned()).or_default();
        // `disable` без `enable` ничего не делает; иначе запомненное забывается, поставленное остаётся.
        if !on && s.enabled {
            s.global.clear();
            s.named.clear();
        }
        s.enabled = on;
    }

    /// `Runtime.enable` действует хотя бы у одной сессии.
    pub(crate) fn runtime_enabled(&self) -> bool {
        self.0.values().any(|s| s.enabled)
    }

    /// Запоминает привязку для следующих контекстов.
    pub(crate) fn persist(&mut self, session: &str, name: &str, context_name: Option<&str>) {
        let s = self.0.entry(session.to_owned()).or_default();
        match context_name {
            Some(c) => s.named.insert((c.to_owned(), name.to_owned())),
            None => s.global.insert(name.to_owned()),
        };
    }

    /// Явный `addBinding` в живой контекст: `true` — функцию надо поставить.
    pub(crate) fn claim(&mut self, session: &str, frame: FrameId, world: Option<usize>, name: &str) -> bool {
        self.0.entry(session.to_owned()).or_default().claim(frame, world, name)
    }

    /// Новый контекст мира `world_name`: имена, функции которых надо поставить.
    pub(crate) fn new_context(&mut self, frame: FrameId, world: Option<usize>, world_name: &str) -> Vec<String> {
        let mut out = Vec::new();
        for s in self.0.values_mut() {
            s.installed.retain(|(f, w, _)| (*f, *w) != (frame.get(), world));
            if !s.enabled {
                continue;
            }
            let names: BTreeSet<String> = s.global.iter().chain(s.named.iter().filter(|(c, _)| c == world_name).map(|(_, n)| n)).cloned().collect();
            for name in names {
                if s.claim(frame, world, &name) {
                    out.push(name);
                }
            }
        }
        out
    }

    pub(crate) fn remove(&mut self, session: &str, name: &str) {
        if let Some(s) = self.0.get_mut(session) {
            s.global.remove(name);
            s.named.retain(|(_, n)| n != name);
            s.active.remove(name);
            s.installed.retain(|(_, _, n)| n != name);
        }
    }

    pub(crate) fn close(&mut self, session: &str) {
        self.0.remove(session);
    }

    /// Контексты прежней страницы: следующая нумерует кадры и миры заново.
    pub(crate) fn forget_contexts(&mut self) {
        for s in self.0.values_mut() {
            s.installed.clear();
        }
    }

    pub(crate) fn listeners(&self, name: &str) -> Vec<String> {
        self.0.iter().filter(|(_, s)| s.active.contains(name)).map(|(k, _)| k.clone()).collect()
    }
}

/// Ставит функцию `name` на глобальный объект `context` (`global->Set`, как V8: сеттер страницы исполняется).
pub(crate) fn install<'s>(scope: &mut v8::PinScope<'s, '_>, context: v8::Local<'s, v8::Context>, name: &str) {
    let scope = &mut v8::ContextScope::new(scope, context);
    let Some(key) = v8::String::new(scope, name) else { return };
    v8::tc_scope!(let tc, scope);
    // Как `v8::Function::New` у V8: функция конструируемая (`new` и `prototype`), `length` 0.
    let Some(f) = glue::function_with_value(tc, callback, key.into(), 0) else { return };
    let global = context.global(tc);
    let _ = global.set(tc, key.into(), f.into());
}

fn callback<'s, 'i>(scope: &mut v8::PinScope<'s, 'i>, args: v8::FunctionCallbackArguments<'s>) -> Fallible<Option<v8::Local<'s, v8::Value>>> {
    let payload = args.get(0);
    if args.length() != 1 || !payload.is_string() {
        return Err(Error::Error("Invalid arguments: should be exactly one string.".into()));
    }
    let name = args.data().to_rust_string_lossy(scope);
    let payload = payload.to_rust_string_lossy(scope);
    // Контекст функции: колбэк исполняется в её realm.
    crate::console::record(scope, |_, _, context| context.map(|context| Side::Binding { name, payload, context }));
    Ok(None)
}
