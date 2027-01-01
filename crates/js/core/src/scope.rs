//! Области уровня 3 (ADR 014 п. 4): обёртки над `v8::PinScope` без
//! разыменования в `Isolate` и `PinScope`. Через них нельзя добраться до
//! изолята (`set_data`, `set_slot`, смена контекста), только до API крейта.

use std::ops::{Deref, DerefMut};

/// Область V8 с контекстом. `&mut Scope` — доказательство исключительного
/// доступа к изоляту: пока оно занято, нельзя ни выделить объект, ни вызвать JS.
/// Разыменовывается только в [`RuntimeScope`].
#[repr(transparent)]
pub struct Scope<'s, 'i>(v8::PinScope<'s, 'i>);

/// Область изолята без контекста ([`crate::Runtime::scope`]). Ничего не
/// разыменовывает.
#[repr(transparent)]
pub struct RuntimeScope<'s, 'i>(v8::PinScope<'s, 'i, ()>);

impl<'s, 'i> Scope<'s, 'i> {
    pub(crate) fn from_pin<'a>(p: &'a mut v8::PinScope<'s, 'i>) -> &'a mut Self {
        // SAFETY: `Scope` — `repr(transparent)` над `v8::PinScope<'s, 'i>`:
        // та же раскладка, те же времена жизни; заимствование `'a` переходит
        // на результат.
        unsafe { &mut *(p as *mut v8::PinScope<'s, 'i>).cast::<Self>() }
    }

    pub(crate) fn pin(&mut self) -> &mut v8::PinScope<'s, 'i> {
        &mut self.0
    }

    pub(crate) fn pin_ref(&self) -> &v8::PinScope<'s, 'i> {
        &self.0
    }
}

impl<'s, 'i> RuntimeScope<'s, 'i> {
    pub(crate) fn from_pin<'a>(p: &'a mut v8::PinScope<'s, 'i, ()>) -> &'a mut Self {
        // SAFETY: `RuntimeScope` — `repr(transparent)` над
        // `v8::PinScope<'s, 'i, ()>`, см. `Scope::from_pin`.
        unsafe { &mut *(p as *mut v8::PinScope<'s, 'i, ()>).cast::<Self>() }
    }

    pub(crate) fn pin(&mut self) -> &mut v8::PinScope<'s, 'i, ()> {
        &mut self.0
    }
}

impl<'s, 'i> Deref for Scope<'s, 'i> {
    type Target = RuntimeScope<'s, 'i>;
    fn deref(&self) -> &RuntimeScope<'s, 'i> {
        let p: &v8::PinScope<'s, 'i, ()> = &self.0;
        // SAFETY: см. `RuntimeScope::from_pin`; `PinScope` с контекстом сам
        // разыменовывается в `PinScope<()>` (крейт `v8`).
        unsafe { &*(p as *const v8::PinScope<'s, 'i, ()>).cast::<RuntimeScope<'s, 'i>>() }
    }
}

impl DerefMut for Scope<'_, '_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        RuntimeScope::from_pin(&mut self.0)
    }
}
