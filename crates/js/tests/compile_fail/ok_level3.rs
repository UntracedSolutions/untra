// Контроль (уровень 3, как `untra-dom`): работа с деревом, обёртками и
// функциями JS без единого имени из крейта `v8`.
#![forbid(unsafe_code)]
use untra_js::{
    Fallible, Gc, JsObject, JsValue, Member, MemberVec, Scope, Trace, TracedRef, Wrappable,
    WrapperSlot,
};

#[derive(Trace)]
struct Listener {
    cb: TracedRef,
}

#[derive(Trace)]
struct Node {
    wrapper: WrapperSlot,
    parent: Member<Node>,
    listeners: MemberVec<Listener>,
}

impl Wrappable for Node {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "Node"
    }
}

fn add<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, cb: JsObject<'s>) {
    let l = Gc::new(cx, Listener { cb: TracedRef::empty() });
    l.cb.set(cx, Some(cb.into()));
    n.listeners.push(cx, l);
}

fn fire<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Fallible<()> {
    let this: JsValue<'s> = untra_js::to_js(cx, n).into();
    for i in 0..n.listeners.len(cx) {
        let Some(l) = n.listeners.get(cx, i) else { continue };
        let f = l.cb.get(cx).and_then(JsValue::as_object).and_then(|o| {
            o.as_function()
                .or_else(|| o.get(cx, "handleEvent").ok().and_then(JsValue::as_function))
        });
        if let Some(f) = f
            && let Err(e) = f.call(cx, this, &[this])
        {
            eprintln!("Uncaught {}", e.to_string_lossy(cx));
        }
    }
    let _ = n.parent.get(cx);
    Ok(())
}

fn main() {
    let _ = (add, fire);
    let mut rt = untra_js::Runtime::new();
    rt.scope(untra_js::testing::collect_garbage);
}
