//@ уровень 2
// Контроль (уровень 2): разрешённые формы тех же операций компилируются.
#![forbid(unsafe_code)]
use untra_js_core::glue::{self, GlobalRef};
use untra_js_core::v8::{self, FunctionCallbackArguments, Local, PinScope, Value};
use untra_js::{Fallible, Gc, GcCell, Member, MemberVec, Root, Runtime, Scope, Trace, TracedRef};

#[derive(Trace)]
struct T {
    id: u32,
    #[no_trace]
    tag: std::sync::Arc<str>,
    data: GcCell<String>,
    next: Member<T>,
    list: MemberVec<T>,
    cb: TracedRef,
}

fn t<'s>(s: &mut Scope<'s, '_>, id: u32) -> Gc<'s, T> {
    Gc::new(
        s,
        T {
            id,
            tag: "t".into(),
            data: GcCell::new(String::new()),
            next: Member::empty(),
            list: MemberVec::new(),
            cb: TracedRef::empty(),
        },
    )
}

fn cb<'s>(
    scope: &mut PinScope<'s, '_>,
    args: FunctionCallbackArguments<'s>,
) -> Fallible<Option<Local<'s, Value>>> {
    let a = t(glue::cx(scope), args.length() as u32);
    Ok(Some(v8::Integer::new(scope, a.id as i32).into()))
}

fn main() {
    untra_js_core::glue::init_with_flags("");
    let mut rt = Runtime::new();
    let (root, ctx): (Root<T>, GlobalRef<v8::Context>) = rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let ctx = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, ctx);
        let g = GlobalRef::new(s, ctx);
        let s = glue::cx(s);
        let (a, b) = (t(s, 1), t(s, 2));
        let mut keep: Vec<Gc<'_, T>> = vec![a, b];
        a.next.set(s, Some(b));
        a.list.push(s, b);
        a.data.set(s, "x".into());
        let o = glue::js_object(v8::Object::new(glue::pin(s)));
        a.cb.set(s, Some(o.into()));
        let c = untra_js::nested(s, |s| t(s, 3).id);
        keep.push(t(s, c));
        let _ = glue::function(glue::pin(s), cb, 0);
        let _ = glue::function_template(glue::pin(s), cb, 0, None);
        (Root::new(a), g)
    });
    drop((root, ctx));
}
