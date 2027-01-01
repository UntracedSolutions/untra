//! `BarProp` (HTML §7.2.2): панели окна — `locationbar`, `menubar`, `personalbar`,
//! `scrollbars`, `statusbar`, `toolbar`; по объекту на панель и окно.

use crate::Dom;
use untra_bindings::BarPropMethods;
use untra_js::{Gc, Scope, Trace, Wrappable, WrapperSlot};

#[derive(Trace)]
pub struct BarProp {
    wrapper: WrapperSlot,
}

impl BarProp {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>) -> Gc<'s, BarProp> {
        Gc::new(cx, BarProp { wrapper: WrapperSlot::new() })
    }
}

impl Wrappable for BarProp {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "BarProp"
    }
}

impl BarPropMethods<Dom> for BarProp {
    /// HTML «BarProp visible»: `true`, если навигируемое верхнего уровня не
    /// «is popup» (окон `window.open` со свойствами всплывающего у нас нет).
    fn visible<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        true
    }
}
