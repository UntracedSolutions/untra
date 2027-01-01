//! `window.styleMedia` (`StyleMedia`, Blink `core/css/style_media.idl`): устаревший доступ к
//! типу носителя и проверке запроса. Один объект на окно (`LocalDOMWindow::styleMedia`).

use crate::{Dom, Window};
use untra_bindings::StyleMediaMethods;
use untra_js::{Gc, Member, Scope, Trace, Wrappable, WrapperSlot};

#[derive(Trace)]
pub struct StyleMedia {
    wrapper: WrapperSlot,
    window: Member<Window>,
}

impl StyleMedia {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, Window>) -> Gc<'s, StyleMedia> {
        let s = Gc::new(cx, StyleMedia { wrapper: WrapperSlot::new(), window: Member::empty() });
        s.window.set(cx, Some(window));
        s
    }
}

impl Wrappable for StyleMedia {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "StyleMedia"
    }
}

impl StyleMediaMethods<Dom> for StyleMedia {
    fn type_<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.window.get(cx).map(|w| crate::match_media::media_type(cx, w)).unwrap_or_default()
    }
    fn match_medium<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, mediaquery: String) -> bool {
        this.window.get(cx).is_some_and(|w| crate::match_media::match_medium(cx, w, &mediaquery))
    }
}
