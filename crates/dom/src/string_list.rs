//! `DOMStringList` (HTML §2.7.3): неизменяемый список строк — коллекция
//! (WebIDL §3.9: индексный геттер `item`, `length`).

use crate::Dom;
use untra_bindings::DOMStringListMethods;
use untra_js::{Gc, Scope, Trace, Wrappable, WrapperSlot};

#[derive(Trace)]
pub struct DomStringList {
    wrapper: WrapperSlot,
    #[no_trace]
    items: Vec<String>,
}

impl DomStringList {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, items: Vec<String>) -> Gc<'s, DomStringList> {
        Gc::new(
            cx,
            DomStringList {
                wrapper: WrapperSlot::new(),
                items,
            },
        )
    }
}

impl Wrappable for DomStringList {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "DOMStringList"
    }
}

impl DOMStringListMethods<Dom> for DomStringList {
    fn length<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> u32 {
        u32::try_from(this.items.len()).unwrap_or(u32::MAX)
    }
    fn item<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>, index: u32) -> Option<String> {
        this.items.get(index as usize).cloned()
    }
    fn contains<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>, string: String) -> bool {
        this.items.contains(&string)
    }
}
