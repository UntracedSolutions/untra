//! Состояние ядра на контекст V8: отметки клея «уже сделано в этом контексте»
//! и интерфейсы, для которых поставщик шаблонов уже отработал в контексте.

use crate::wrap::{Registry, registry};
use std::cell::Cell;
use std::collections::HashSet;
use v8::{Context, Local, PinScope, Weak};

/// Состояния контекстов изолята — в реестре `Runtime` (слот изолята), не в
/// слоте контекста: `Context::set_slot` крейта `v8` держит слабый хендл с
/// гарантированным финализатором, который при уничтожении изолята освобождает
/// данные хендла раньше, чем V8 в финальной сборке зовёт его колбэк (чтение
/// освобождённой памяти). Здесь все слабые хендлы сбрасываются при снятии
/// реестра в `Runtime::drop`, пока изолят жив.
///
/// Контекст узнаётся по слабому хендлу: умерший не совпадает ни с каким
/// живым, поэтому новый контекст по тому же адресу начинает пустым.
#[derive(Default)]
pub(crate) struct Contexts {
    list: Vec<Entry>,
    next_id: u64,
    /// Место последнего найденного контекста — подсказка горячего пути (вызовы
    /// колбэков идут подряд в одном контексте); сверяется слабым хендлом.
    last: usize,
}

impl Contexts {
    /// Состояния живых контекстов.
    pub(crate) fn states_mut(&mut self) -> impl Iterator<Item = &mut ContextState> {
        self.list.iter_mut().map(|e| &mut e.state)
    }
}

struct Entry {
    id: u64,
    ctx: Weak<Context>,
    state: ContextState,
}

impl Contexts {
    fn find(&mut self, ctx: Local<'_, Context>) -> Option<usize> {
        if self.list.get(self.last).is_some_and(|e| e.ctx == ctx) {
            return Some(self.last);
        }
        let i = self.list.iter().position(|e| e.ctx == ctx)?;
        self.last = i;
        Some(i)
    }

    fn take(&mut self, id: u64) -> Option<Entry> {
        let i = self.list.iter().position(|e| e.id == id)?;
        Some(self.list.swap_remove(i))
    }
}

/// Отметки `context_mark`: ключи клея — малые номера (интерфейсы), поэтому
/// битовая карта без хеширования; ключи от [`Marks::DENSE`] — во множестве.
#[derive(Default)]
pub(crate) struct Marks {
    dense: Vec<u64>,
    sparse: HashSet<u32>,
}

impl Marks {
    /// Граница битовой карты (8 КиБ на контекст в худшем случае).
    const DENSE: u32 = 1 << 16;

    /// Ставит отметку; `true` — её не было.
    pub(crate) fn insert(&mut self, key: u32) -> bool {
        if key >= Self::DENSE {
            return self.sparse.insert(key);
        }
        let (word, bit) = ((key / 64) as usize, 1u64 << (key % 64));
        if word >= self.dense.len() {
            self.dense.resize(word + 1, 0);
        }
        let had = self.dense[word] & bit != 0;
        self.dense[word] |= bit;
        !had
    }

    /// Все отметки (порядок не задан).
    pub(crate) fn iter(&self) -> impl Iterator<Item = u32> + '_ {
        let dense = self.dense.iter().enumerate().flat_map(|(w, &bits)| {
            (0..64u32).filter(move |b| bits & (1u64 << b) != 0).map(move |b| w as u32 * 64 + b)
        });
        dense.chain(self.sparse.iter().copied())
    }
}

impl Extend<u32> for Marks {
    fn extend<I: IntoIterator<Item = u32>>(&mut self, keys: I) {
        for k in keys {
            self.insert(k);
        }
    }
}

pub(crate) struct ContextState {
    pub(crate) marks: Marks,
    /// Интерфейсы, чей поставщик отработал в этом контексте успешно.
    pub(crate) provided: crate::wrap::NameSet,
    /// Мир контекста (ADR 060): 0 — главный.
    pub(crate) world: u32,
    /// Счётчики и таймеры `console` контекста (`console_sink.rs`).
    pub(crate) console: crate::console_sink::Counters,
}

thread_local! {
    static LIVE: Cell<usize> = const { Cell::new(0) };
}

impl ContextState {
    fn new() -> Self {
        LIVE.with(|n| n.set(n.get() + 1));
        ContextState {
            marks: Marks::default(),
            provided: crate::wrap::NameSet::default(),
            world: 0,
            console: Default::default(),
        }
    }
}

impl Drop for ContextState {
    fn drop(&mut self) {
        // Может прийти при разрушении потока.
        let _ = LIVE.try_with(|n| n.set(n.get() - 1));
    }
}

/// Живые состояния контекстов на потоке (для тестов).
pub(crate) fn live() -> usize {
    LIVE.with(Cell::get)
}

/// Состояние текущего контекста; создаётся при первом обращении.
/// Освобождается финализатором слабого хендла после сборки контекста, при
/// создании следующего состояния (если финализатор ещё не пришёл) или вместе
/// с реестром.
pub(crate) fn current<'a>(scope: &'a mut PinScope<'_, '_>) -> &'a mut ContextState {
    let ctx = scope.get_current_context();
    state_of(scope, ctx)
}

/// Состояние контекста `ctx`; создаётся при первом обращении (см. [`current`]).
pub(crate) fn state_of<'a>(
    scope: &'a mut PinScope<'_, '_, ()>,
    ctx: Local<'_, Context>,
) -> &'a mut ContextState {
    let found = registry(scope).contexts.find(ctx);
    let i = match found {
        Some(i) => i,
        None => {
            let cs = &mut registry(scope).contexts;
            let id = cs.next_id;
            cs.next_id += 1;
            // Собранные, чей финализатор ещё не пришёл.
            cs.list.retain(|e| !e.ctx.is_empty());
            let weak = Weak::with_finalizer(
                scope,
                ctx,
                Box::new(move |isolate: &mut v8::Isolate| {
                    // Второй проход колбэков V8; запись вынимается под
                    // коротким заимствованием реестра и освобождается после.
                    let dead = isolate
                        .get_slot_mut::<Registry>()
                        .and_then(|r| r.contexts.take(id));
                    drop(dead);
                }),
            );
            let cs = &mut registry(scope).contexts;
            cs.list.push(Entry {
                id,
                ctx: weak,
                state: ContextState::new(),
            });
            cs.last = cs.list.len() - 1;
            cs.last
        }
    };
    &mut registry(scope).contexts.list[i].state
}

/// Отметка `key` в текущем контексте: возвращает, стояла ли она, и ставит её.
pub fn context_mark(scope: &mut PinScope<'_, '_>, key: u32) -> bool {
    !current(scope).marks.insert(key)
}

unsafe extern "C" {
    /// `v8::Context::DetachGlobal()` через прослойку `v8_api.cc` (ADR 057): крейт
    /// `v8` 152.2.0 его не связывает. `this` — `*const Context`, адрес хендла (как
    /// у `v8__Context__*` крейта).
    fn untra_context_detach_global(this: *const Context);
}

/// Глобальный прокси `ctx` сейчас ведёт к глобальному объекту `ctx`: контекст
/// создания прокси (метакарта его карты) — `ctx`. После [`detach_global`] — нет
/// (у прокси нет контекста), после переиспользования прокси новым контекстом —
/// тоже (прокси у нового). Свойства «за глобальным объектом» (привязка окна, карта
/// модулей, кэш функций realm) у такого контекста через прокси не ищутся: прокси
/// ведёт к чужому realm или ни к какому.
pub(crate) fn owns_global(scope: &PinScope<'_, '_>, ctx: Local<'_, Context>) -> bool {
    let global = ctx.global(scope);
    global.get_creation_context(scope).is_some_and(|c| c == ctx)
}

/// V8 `Context::DetachGlobal` (Blink `ScriptState::DetachGlobalObject` при
/// `LocalWindowProxy::DisposeContext` перед переиспользованием прокси): прокси
/// `ctx` отсоединяется от его глобального объекта (прототип прокси — `null`,
/// карта без контекста), маркер безопасности `ctx` — снова уникальный, очередь
/// микрозадач `ctx` снята. Повторный вызов и контекст, чей прокси уже у другого
/// контекста, — ничего (V8 сам проверяет `IsDetached`).
pub(crate) fn detach_global(_scope: &mut PinScope<'_, '_, ()>, ctx: Local<'_, Context>) {
    // SAFETY: `ctx` — живой хендл; область `_scope` — изолят вошёл, область хендлов
    // для внутренних хендлов V8 есть; прослойка — метод V8 с сигнатурой выше. Исключений и JS нет
    // (`EnterV8NoScriptNoExceptionScope`).
    unsafe { untra_context_detach_global(&*ctx) };
}

/// Прокси `old` для нового контекста, у которого глобальный объект займёт
/// `fields` внутренних полей: V8 требует того же размера прокси
/// (`ReinitializeJSGlobalProxy` сверяет его только `DCHECK`, в выпуске — порча
/// кучи), поэтому несовпадение — паника до вызова V8. Прокси, ещё ведущий к
/// `old`, отсоединяется ([`detach_global`]); прокси у другого контекста — паника
/// (новый контекст отнял бы его у живого realm).
#[track_caller]
pub(crate) fn reusable_global<'s>(
    scope: &mut PinScope<'s, '_, ()>,
    old: Local<'s, Context>,
    fields: usize,
) -> Local<'s, v8::Object> {
    let proxy = old.global(scope);
    // Проверки — до отсоединения: паника оставляет `old` как был.
    let have = proxy.internal_field_count();
    assert_eq!(
        have, fields,
        "глобальный прокси: {have} внутренних полей, у нового глобального объекта {fields}"
    );
    // Контекст создания спрашивается в области контекста; JS не исполняется.
    let owner = proxy.get_creation_context(&v8::ContextScope::new(scope, old));
    match owner {
        Some(c) if c == old => detach_global(scope, old),
        Some(_) => panic!("глобальный прокси уже у другого контекста: переиспользовать можно прокси последнего"),
        None => {}
    }
    proxy
}
