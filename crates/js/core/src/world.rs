//! Миры (Blink `DOMWrapperWorld`, ADR 060): у изолята, кроме главного мира,
//! могут быть изолированные — свои контексты на тот же DOM и свои обёртки его
//! объектов. Обёртка главного мира — в слоте объекта (`WrapperSlot`, Blink
//! `ScriptWrappable::wrapper_`), изолированных — в таблице потока по адресу слота
//! (Blink `DOMDataStore::wrapper_map_`). Пока на потоке нет изолированных миров,
//! мир контекста не ищется (Blink `NonMainWorldsExistInMainThread`): главный мир
//! работает как без миров.

use crate::gc::{Visitor, WrapperSlot};
use crate::wrap::registry;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use v8::{Context, Local, Object, PinScope, TracedReference};

/// Мир изолята: главный ([`WorldId::MAIN`], Blink `kMainWorldId`) или
/// изолированный ([`new_world`]). Номер странице не виден.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct WorldId(pub(crate) u32);

impl WorldId {
    /// Главный мир: контексты `new_context`, `new_context_reusing` и снимка.
    pub const MAIN: WorldId = WorldId(0);

    pub fn is_main(self) -> bool {
        self.0 == 0
    }
}

/// Обёртки одного объекта в изолированных мирах: (мир, обёртка). Хендл — в
/// своём `Box`: адрес не меняется после заполнения (`TracedReference` V8
/// заполняется на месте, как поля объекта кучи).
type Entries = Vec<(u32, Box<TracedReference<Object>>)>;

thread_local! {
    /// Изолированных миров у `Runtime` потока (живой `Runtime` на потоке один).
    static WORLDS: Cell<u32> = const { Cell::new(0) };
    /// Объектов с обёрткой в изолированном мире (ключей [`TABLE`]).
    static OBJECTS: Cell<usize> = const { Cell::new(0) };
    /// Обёртки изолированных миров по адресу слота объекта. Ребро «объект →
    /// обёртка» трассирует слот ([`trace`]), поэтому обёртка живёт, пока жив
    /// объект, а объект — пока достижима обёртка (`Object::wrap`), как у
    /// эфемерона Blink. Запись снимает финализатор объекта ([`forget`]).
    /// Под заимствованием — только хеш-таблица и создание хендла V8 (без
    /// выделений в куче V8 и cppgc, значит без сборки).
    static TABLE: RefCell<HashMap<usize, Entries>> = RefCell::new(HashMap::new());
}

/// Счётчик миров `Runtime`: снимается вместе с реестром изолята.
#[derive(Default)]
pub(crate) struct Worlds {
    count: u32,
}

impl Drop for Worlds {
    fn drop(&mut self) {
        let n = self.count;
        let _ = WORLDS.try_with(|w| w.set(w.get() - n));
    }
}

/// На потоке есть изолированные миры: обёртку ищут по миру контекста.
#[inline]
pub(crate) fn active() -> bool {
    WORLDS.with(Cell::get) != 0
}

/// Новый изолированный мир изолята (Blink `DOMWrapperWorld::Create`): номера
/// идут подряд с 1 и не переиспользуются; мир живёт, пока живёт `Runtime`.
/// Паника в изоляте построения снимка (обёрток в снимке нет, ADR 007 п. 4).
#[track_caller]
pub fn new_world(scope: &mut PinScope<'_, '_, ()>) -> WorldId {
    assert!(
        !crate::snapshot::building(scope),
        "снимок: изолированный мир при построении (обёрток в снимке нет, ADR 007 п. 4)"
    );
    let w = &mut registry(scope).worlds;
    w.count = w.count.checked_add(1).expect("миров больше u32");
    WORLDS.with(|n| n.set(n.get() + 1));
    WorldId(w.count)
}

/// Отмечает новый контекст `ctx` миром `world` (до первой обёртки в нём).
#[track_caller]
pub(crate) fn assign(scope: &mut PinScope<'_, '_, ()>, ctx: Local<'_, Context>, world: WorldId) {
    if world.is_main() {
        return;
    }
    assert!(
        world.0 <= registry(scope).worlds.count,
        "мир {} не создан в этом изоляте",
        world.0
    );
    crate::context::state_of(scope, ctx).world = world.0;
}

/// Мир контекста `ctx` (Blink `DOMWrapperWorld::World(context)`).
pub fn context_world(scope: &mut PinScope<'_, '_, ()>, ctx: Local<'_, Context>) -> WorldId {
    WorldId(world_of(scope, ctx))
}

pub(crate) fn world_of(scope: &mut PinScope<'_, '_, ()>, ctx: Local<'_, Context>) -> u32 {
    if !active() {
        return 0;
    }
    crate::context::state_of(scope, ctx).world
}

/// Мир текущего контекста.
#[inline]
pub(crate) fn current(scope: &mut PinScope<'_, '_>) -> u32 {
    if !active() {
        return 0;
    }
    crate::context::current(scope).world
}

fn key(slot: &WrapperSlot) -> usize {
    slot as *const WrapperSlot as usize
}

/// Обёртка объекта слота `slot` в мире `world`.
#[inline]
pub(crate) fn get<'s>(slot: &WrapperSlot, scope: &PinScope<'s, '_>, world: u32) -> Option<Local<'s, Object>> {
    if world == 0 {
        return slot.get(scope);
    }
    TABLE.with(|t| {
        let t = t.borrow();
        let (_, r) = t.get(&key(slot))?.iter().find(|(w, _)| *w == world)?;
        r.get(scope)
    })
}

/// Ставит обёртку объекта слота `slot` в мире `world` (прежняя заменяется).
pub(crate) fn set<'s>(slot: &WrapperSlot, scope: &mut PinScope<'s, '_>, world: u32, obj: Local<'s, Object>) {
    if world == 0 {
        slot.set(scope, obj);
        return;
    }
    TABLE.with(|t| {
        let mut t = t.borrow_mut();
        let list = t.entry(key(slot)).or_insert_with(|| {
            OBJECTS.with(|n| n.set(n.get() + 1));
            Vec::new()
        });
        let i = match list.iter().position(|(w, _)| *w == world) {
            Some(i) => i,
            None => {
                list.push((world, Box::new(TracedReference::empty())));
                list.len() - 1
            }
        };
        // Хендл заполняется на месте; V8 при этом не собирает мусор.
        list[i].1.reset(scope, Some(obj));
    });
}

/// Снимает обёртку объекта слота `slot` в мире `world`.
pub(crate) fn clear(slot: &WrapperSlot, scope: &mut PinScope<'_, '_>, world: u32) {
    if world == 0 {
        slot.clear(scope);
        return;
    }
    let gone = TABLE.with(|t| {
        let mut t = t.borrow_mut();
        let k = key(slot);
        let list = t.get_mut(&k)?;
        let i = list.iter().position(|(w, _)| *w == world)?;
        let e = list.swap_remove(i);
        if list.is_empty() {
            t.remove(&k);
            OBJECTS.with(|n| n.set(n.get() - 1));
        }
        Some(e)
    });
    // Деструктор `TracedReference` V8 ничего не делает: узел освободит сборка.
    drop(gone);
}

/// Рёбра «объект → обёртки изолированных миров» слота `slot`.
#[inline]
pub(crate) fn trace(slot: &WrapperSlot, v: &mut Visitor<'_>) {
    if OBJECTS.with(Cell::get) == 0 {
        return;
    }
    TABLE.with(|t| {
        if let Some(list) = t.borrow().get(&key(slot)) {
            for (_, r) in list {
                v.traced(r);
            }
        }
    });
}

/// Финализатор объекта: его обёртки изолированных миров больше не нужны
/// (адрес слота могут занять другие объекты). Вызывается и при разрушении
/// потока — тогда таблицы уже может не быть.
#[inline]
pub(crate) fn forget(slot: &WrapperSlot) {
    if OBJECTS.try_with(Cell::get).unwrap_or(0) == 0 {
        return;
    }
    let gone = TABLE.try_with(|t| {
        let e = t.borrow_mut().remove(&key(slot));
        if e.is_some() {
            OBJECTS.with(|n| n.set(n.get() - 1));
        }
        e
    });
    drop(gone);
}

/// Объектов с обёрткой в изолированном мире на потоке (для тестов).
pub(crate) fn objects() -> usize {
    OBJECTS.with(Cell::get)
}
