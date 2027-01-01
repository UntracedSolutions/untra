//! Микробенчмарк горячего пути коллекции: `list[i]` у `NodeList` клея —
//! индексный перехватчик, снятие объекта с держателя, готовая обёртка
//! элемента (доводка формы клея — только у новой обёртки). Не ворота: запуск
//! `cargo test --release -p untra-js --test it -- --ignored hot_path:: --nocapture`.
#![forbid(unsafe_code)]

use std::time::Instant;
use untra_js::{Fallible, Gc, MemberVec, Trace, Wrappable, WrapperSlot};
use untra_js_core::glue;
use untra_js_core::v8::{self, FunctionCallbackArguments, Local, PinScope, Value};

#[derive(Trace)]
struct Node {
    wrapper: WrapperSlot,
}

impl Wrappable for Node {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "Node"
    }
}

#[derive(Trace)]
struct List {
    wrapper: WrapperSlot,
    items: MemberVec<Node>,
}

impl Wrappable for List {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "NodeList"
    }
}

fn list<'s>(scope: &mut PinScope<'s, '_>, holder: Local<'s, v8::Object>) -> Option<Gc<'s, List>> {
    glue::unwrap_any(scope, holder).and_then(|a| a.downcast::<List>())
}

struct NodeListColl;

impl glue::Collection for NodeListColl {
    const INTERFACE: &'static str = "NodeList";
    const INDEXED: bool = true;
    const NAMED: bool = false;

    fn length<'s>(scope: &mut PinScope<'s, '_>, holder: Local<'s, v8::Object>, _data: u32) -> Fallible<u32> {
        let Some(l) = list(scope, holder) else { return Ok(0) };
        Ok(l.items.len(glue::cx(scope)) as u32)
    }

    fn item<'s>(
        scope: &mut PinScope<'s, '_>,
        holder: Local<'s, v8::Object>,
        index: u32,
        _data: u32,
    ) -> Fallible<Option<Local<'s, Value>>> {
        let Some(l) = list(scope, holder) else { return Ok(None) };
        let Some(n) = l.items.get(glue::cx(scope), index as usize) else { return Ok(None) };
        // Как возврат объекта клеем: готовая обёртка — как есть, доводка формы —
        // только у новой (раз на контекст).
        let (o, created) = glue::try_to_js_created(scope, n)?;
        if created {
            glue::context_mark(scope, 3);
        }
        Ok(Some(o.into()))
    }
}

fn noop<'s>(
    _scope: &mut PinScope<'s, '_>,
    _args: FunctionCallbackArguments<'s>,
) -> Fallible<Option<Local<'s, Value>>> {
    Ok(None)
}

fn template(s: &mut PinScope<'_, '_>, name: &'static str, coll: bool) {
    let t = glue::function_template(s, noop, 0, None);
    t.set_class_name(v8::String::new(s, name).unwrap());
    if coll {
        let inst = t.instance_template(s);
        glue::collection::<NodeListColl>(s, inst, 0);
    }
    glue::register_interface(s, name, t);
}

const CALLS: u32 = 5_000_000;

#[test]
#[ignore = "микробенчмарк: запускать с --release -- --ignored --nocapture"]
fn node_list_index() {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let ctx = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, ctx);
        template(s, "Node", false);
        template(s, "NodeList", true);
        let l = Gc::new(glue::cx(s), List { wrapper: WrapperSlot::new(), items: MemberVec::new() });
        for _ in 0..8 {
            let n = Gc::new(glue::cx(s), Node { wrapper: WrapperSlot::new() });
            l.items.push(glue::cx(s), n);
        }
        let o = glue::to_js(s, l);
        let global = s.get_current_context().global(s);
        let k = v8::String::new(s, "l").unwrap();
        global.set(s, k.into(), o.into());
        let src = format!(
            "(() => {{ let n = 0; for (let i = 0; i < {CALLS}; i++) {{ if (l[i & 7]) n++; }} return n; }})()"
        );
        // Шумно: лучший из нескольких прогонов.
        let mut best = f64::INFINITY;
        for _ in 0..5 {
            let src = v8::String::new(s, &src).unwrap();
            let script = v8::Script::compile(s, src, None).unwrap();
            let t = Instant::now();
            let r = script.run(s).unwrap().to_rust_string_lossy(s);
            best = best.min(t.elapsed().as_nanos() as f64 / f64::from(CALLS));
            assert_eq!(r, CALLS.to_string());
        }
        eprintln!("NodeList[i]: {best:.1} нс на вызов (лучший из 5 по {CALLS} вызовов)");
    });
}
