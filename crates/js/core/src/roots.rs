//! Стек корней: точное укоренение `Gc` (ADR 014 п. 1).
//!
//! Каждый `Gc`/`AnyGc` при создании кладёт указатель на объект в стек корней
//! потока. Сам стек — объект кучи cppgc под `Persistent` в `Runtime`, его
//! `trace` посещает все записи. Стек усекается только на границах, которые
//! время жизни `Gc` пересечь не может: выход из `Runtime::scope`, `guard`
//! и `nested` (их замыкания обобщены по времени жизни области).

use crate::Scope;
use crate::gc::{RawObj, unsafe_ptr};
use std::cell::{Cell, UnsafeCell};
use std::ffi::CStr;
use v8::cppgc;

pub(crate) struct RootStack {
    slots: UnsafeCell<Vec<RawObj>>,
}

impl RootStack {
    pub(crate) fn new() -> Self {
        RootStack {
            slots: UnsafeCell::new(Vec::new()),
        }
    }
}

// SAFETY: `trace` посещает каждую запись стека; записи — живые объекты кучи
// (запись появляется только для объекта, на который есть укоренённая ссылка
// или который только что выделен).
unsafe impl cppgc::GarbageCollected for RootStack {
    fn trace(&self, visitor: &mut cppgc::Visitor) {
        // SAFETY: маркировка атомарная, на потоке мутатора; пока она идёт,
        // `push`/`truncate` не исполняются (они не вызывают чужой код).
        for &p in unsafe { &*self.slots.get() } {
            // SAFETY: запись указывает на живой `GcBox<_>`; тип для обхода не
            // важен — cppgc посещает объект по своему заголовку.
            let m = cppgc::Member::new(&unsafe { unsafe_ptr::<()>(p) });
            visitor.trace(&m);
        }
    }
    fn get_name(&self) -> &'static CStr {
        c"untra roots"
    }
}

thread_local! {
    static STACK: Cell<*const RootStack> = const { Cell::new(std::ptr::null()) };
}

/// Устанавливает стек корней потока (`Runtime::new`) или снимает его (`null`).
pub(crate) fn install(p: *const RootStack) {
    STACK.with(|s| s.set(p));
}

#[inline]
fn with_stack<R>(f: impl FnOnce(&mut Vec<RawObj>) -> R) -> R {
    STACK.with(|s| {
        let p = s.get();
        assert!(!p.is_null(), "untra-js: нет Runtime на этом потоке");
        // SAFETY: `p` жив, пока установлен (его держит `Persistent` в
        // `Runtime`, снимается до освобождения); `f` — короткие операции над
        // вектором без чужого кода, повторного входа нет.
        f(unsafe { &mut *(*p).slots.get() })
    })
}

#[inline]
pub(crate) fn push(raw: RawObj) {
    with_stack(|v| v.push(raw));
}

#[inline]
pub(crate) fn height() -> usize {
    STACK.with(|s| {
        let p = s.get();
        if p.is_null() {
            0
        } else {
            // SAFETY: см. `with_stack`.
            unsafe { (*(*p).slots.get()).len() }
        }
    })
}

/// Усекает стек до `h`. Вызывается только на границах (см. описание модуля).
#[inline]
pub(crate) fn truncate(h: usize) {
    STACK.with(|s| {
        let p = s.get();
        if !p.is_null() {
            // SAFETY: см. `with_stack`.
            let v = unsafe { &mut *(*p).slots.get() };
            v.truncate(h);
            if h == 0 && v.capacity() > 4096 {
                shrink(v);
            }
        }
    });
}

#[cold]
#[inline(never)]
fn shrink(v: &mut Vec<RawObj>) {
    v.shrink_to(4096);
}

/// Усечение стека корней при выходе из области (и при раскрутке паники).
pub(crate) struct Mark(usize);

impl Mark {
    #[inline]
    pub(crate) fn new() -> Self {
        Mark(height())
    }
    pub(crate) fn outermost() -> Self {
        Mark(0)
    }
}

impl Drop for Mark {
    #[inline]
    fn drop(&mut self) {
        truncate(self.0);
    }
}

/// Вложенная область: ссылки `Gc`, полученные внутри, освобождаются из стека
/// корней на выходе (как `Local` во вложенной `HandleScope`).
pub fn nested<'s, 'i, R>(
    scope: &mut Scope<'s, 'i>,
    f: impl for<'g, 'j> FnOnce(&mut Scope<'g, 'j>) -> R,
) -> R {
    let _mark = Mark::new();
    let p = scope.pin();
    v8::scope!(let inner, p);
    f(Scope::from_pin(inner))
}
