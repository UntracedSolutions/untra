//! HTML «prepare the script element» со стороны DOM (Blink `ScriptLoader`): флаги
//! элемента `script` («already started», «parser-inserted», «force async», «parser
//! document») и поводы подготовки элемента, который вставил не разборщик, — подключение
//! к документу («post-connection steps»), вставка ребёнка, запись `src`. Загрузку и
//! исполнение делает исполнитель документа ([`crate::ScriptHost::prepare_inserted`]).

use crate::mutation::NodeBag;
use crate::node::Node;
use html5ever::{QualName, local_name, ns};
use std::cell::Cell;
use untra_js::{Gc, MemberVec, Scope};

/// «already started».
const STARTED: u8 = 1;
/// «parser-inserted» (Blink `parser_inserted_`; «parser document» — в
/// `NodeRare::parser_document`).
const PARSER: u8 = 2;
/// «force async» снят (у созданного не разборщиком он изначально поставлен).
const NO_FORCE_ASYNC: u8 = 4;

thread_local! {
    /// На потоке создавался элемент `script`: без него вставка их не ищет.
    static SEEN: Cell<bool> = const { Cell::new(false) };
}

pub(crate) fn element_created_name(name: &QualName) {
    if crate::is_script_name(name) {
        SEEN.set(true);
    }
}

fn flags<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> u8 {
    el.rare(cx).map_or(0, |r| r.script.get(cx))
}

fn set_flags<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, f: u8) {
    if f != flags(cx, el) {
        el.ensure_rare(cx).script.set(cx, f);
    }
}

/// Вид создания `script` разборщиком.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Created {
    /// Разбор документа (HTML или XML): «parser-inserted», «parser document» — `doc`.
    Document,
    /// HTML «fragment parsing algorithm» (`innerHTML`, `outerHTML`,
    /// `insertAdjacentHTML`): ещё и «already started» (Blink
    /// `ShouldMarkScriptAlreadyStarted`, у SVG — `SvgScriptFragmentAlreadyStarted`).
    Fragment,
    /// `createContextualFragment`: без флагов (Blink
    /// `kAllowScriptingContentAndDoNotMarkAlreadyStarted`).
    Contextual,
}

/// Элемент `el` создал разборщик документа `doc`.
pub(crate) fn parser_created<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, doc: Gc<'s, Node>, how: Created) {
    if how == Created::Contextual || !el.qual_name().is_some_and(crate::is_script_name) {
        return;
    }
    let rare = el.ensure_rare(cx);
    let started = if how == Created::Fragment { STARTED } else { 0 };
    rare.script.set(cx, PARSER | NO_FORCE_ASYNC | started);
    rare.parser_document.set(cx, Some(doc));
}

/// HTML «cloning steps» `script`: копия получает «already started» оригинала.
pub(crate) fn cloned<'s>(cx: &mut Scope<'s, '_>, from: Gc<'s, Node>, copy: Gc<'s, Node>) {
    if flags(cx, from) & STARTED != 0 {
        set_flags(cx, copy, STARTED);
    }
}

/// «force async» (HTML: у разобранного снят, у созданного скриптом — поставлен, пока не
/// тронут `async`).
pub(crate) fn force_async<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    flags(cx, el) & NO_FORCE_ASYNC == 0
}

/// «parser-inserted» (Blink `ScriptLoader::IsParserInserted`).
pub(crate) fn parser_inserted<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    flags(cx, el) & PARSER != 0
}

fn has_async<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    el.is_html_element("script") && el.attribute(cx, "async").is_some()
}

/// Шаги «prepare the script element» до «already started» (Blink `PrepareScript` до
/// проверки «parser document»): `true` — элемент начат, дальше решает исполнитель
/// документа. Пустой без `src`, не подключённый и с чужим типом остаются не начатыми, но
/// теряют «parser-inserted» (и получают «force async», если нет `async`).
pub(crate) fn begin<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    let f = flags(cx, el);
    if f & STARTED != 0 {
        return false;
    }
    let was_parser = f & PARSER != 0;
    let mut f = f & !PARSER;
    if was_parser && !has_async(cx, el) {
        f &= !NO_FORCE_ASYNC;
    }
    let script = crate::parsed_script(cx, el);
    let usable = script.is_some_and(|s| s.src.is_some() || !s.text.is_empty()) && crate::shadow::is_connected(cx, el);
    if !usable {
        set_flags(cx, el, f);
        return false;
    }
    if was_parser {
        f |= PARSER | NO_FORCE_ASYNC;
    }
    set_flags(cx, el, f | STARTED);
    if was_parser {
        let doc = Node::owner_document(el, cx);
        let parser_doc = el.rare(cx).and_then(|r| r.parser_document.get(cx));
        if !matches!((doc, parser_doc), (Some(a), Some(b)) if Gc::ptr_eq(a, b)) {
            return false;
        }
    }
    // Шаг 16 «If scripting is disabled for el, then return» (Blink `PrepareScript`:
    // `CanExecuteScripts(kAboutToExecuteScript)`): элемент остаётся начатым.
    let window = Node::owner_document(el, cx).and_then(|d| crate::node::window_of(cx, d));
    match window {
        Some(w) => crate::frames::about_to_execute_script(cx, w),
        None => crate::emulation::scripting_enabled(),
    }
}

/// «prepare the script element» элемента, который вставил не разборщик (Blink
/// `ScriptLoader::PrepareScript` с `kDeny`).
fn prepare<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    if flags(cx, el) & PARSER != 0 || !begin(cx, el) {
        return;
    }
    let doc = crate::shadow::including_root(cx, el);
    let Some(host) = crate::parser::host_for(cx, doc).and_then(|h| h.upgrade()) else { return };
    let src = crate::parsed_script(cx, el).is_some_and(|s| s.src.is_some());
    let in_order = src && !has_async(cx, el) && !force_async(cx, el);
    host.prepare_inserted(cx, el, in_order);
}

/// DOM «insert» в `parent` узлов от `first` до `until` (не включая): «children changed
/// steps» `script`-родителя (Blink `ScriptLoader::ChildrenChanged` — вставка ребёнка в
/// подключённый), затем «post-connection steps» в порядке дерева — `iframe`
/// ([`crate::frames::connect`]) и `script` (Blink `DidNotifySubtreeInsertionsToDocument`),
/// каждый — после предыдущего.
pub(crate) fn inserted<'s>(
    cx: &mut Scope<'s, '_>,
    parent: Gc<'s, Node>,
    first: Option<Gc<'s, Node>>,
    until: Option<Gc<'s, Node>>,
) {
    let scripts = SEEN.get();
    let frames = crate::frames::seen();
    if !scripts && !frames {
        return;
    }
    let Some(first) = first else { return };
    if !crate::shadow::is_connected(cx, first) {
        return;
    }
    if scripts && parent.qual_name().is_some_and(crate::is_script_name) {
        prepare(cx, parent);
    }
    let bag = Gc::new(cx, NodeBag { v: MemberVec::new() });
    let mut root = Some(first);
    while let Some(r) = root.filter(|r| !until.is_some_and(|u| Gc::ptr_eq(*r, u))) {
        let mut cur = Some(r);
        while let Some(n) = cur {
            let wanted = if frames && n.is_html_element("iframe") {
                true
            } else {
                scripts && n.qual_name().is_some_and(crate::is_script_name)
            };
            if wanted {
                bag.v.push(cx, n);
            }
            cur = crate::shadow::next_including(cx, n, r);
        }
        root = r.next_sibling(cx);
    }
    let mut i = 0;
    while let Some(n) = bag.v.get(cx, i) {
        if n.is_html_element("iframe") {
            crate::frames::connect(cx, n);
        } else {
            prepare(cx, n);
        }
        i += 1;
    }
}

/// «attribute change steps» `script` (после записи): `async` снимает «force async»
/// (Blink `HandleAsyncAttribute`); непустой `src` (у SVG — `href`) подключённого
/// элемента не от разборщика — подготовка (Blink `HandleSourceAttribute`).
pub(crate) fn attr_changed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, name: &QualName) {
    let Some(q) = el.qual_name() else { return };
    if !crate::is_script_name(q) {
        return;
    }
    let html = q.ns == ns!(html);
    if html && name.ns == ns!() && name.local == local_name!("async") {
        let f = flags(cx, el);
        set_flags(cx, el, f | NO_FORCE_ASYNC);
        return;
    }
    let source = if html {
        name.ns == ns!() && name.local == local_name!("src")
    } else {
        name.local == local_name!("href") && (name.ns == ns!() || name.ns == ns!(xlink))
    };
    if !source || flags(cx, el) & PARSER != 0 || !crate::shadow::is_connected(cx, el) {
        return;
    }
    let value = el.with_attrs(cx, |a| a.iter().find(|x| x.name == *name).map(|x| !x.value.is_empty()));
    if value == Some(true) {
        prepare(cx, el);
    }
}
