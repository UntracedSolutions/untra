// Copyright 2016 The Chromium Authors
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions are
// met:
//
//    * Redistributions of source code must retain the above copyright
// notice, this list of conditions and the following disclaimer.
//    * Redistributions in binary form must reproduce the above
// copyright notice, this list of conditions and the following disclaimer
// in the documentation and/or other materials provided with the
// distribution.
//    * Neither the name of Google LLC nor the names of its
// contributors may be used to endorse or promote products derived from
// this software without specific prior written permission.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
// "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
// LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
// A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
// OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
// SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
// LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
// DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
// THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
// (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
// OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
//
// Перенесено из Chromium 157.0.8103.78, third_party/blink/renderer/core/html/custom/
//   custom_element_registry.cc, custom_element_definition.cc, custom_element.cc и
//   bindings/core/v8/script_custom_element_definition{,_builder}.cc,
//   v8_html_constructor.cc (порядок проверок `define`, чтение свойств конструктора,
//   шаги обновления, проверки результата конструктора, тексты ошибок).

//! Пользовательские элементы (HTML §4.13): реестр окна `customElements`, определения,
//! состояние элемента, стек реакций `[CEReactions]` и резервная очередь, обновление и
//! синхронное создание, шаги `[HTMLConstructor]` реализации.
//!
//! Хуки дерева (`node.rs`, `tree.rs`, `mutation.rs`, `parser.rs`, `document.rs`) ничего не
//! делают, пока в потоке не было ни одного `define` ([`any`]): цена пустой страницы нулевая.
//! Здесь же `attachInternals`, участие `formAssociated`-элементов в формах и их колбэки (объект
//! `ElementInternals` — `internals.rs`). Скоупы реестров (`new CustomElementRegistry`,
//! `initialize`) — вне среза (ADR 100).

use crate::internals::ElementInternals;
use crate::microtask::Waiting;
use crate::node::{self, Node};
use crate::{Dom, Window};
use html5ever::{QualName, ns};
use std::cell::{Cell, RefCell};
use untra_bindings::{CustomElementRegistryMethods, ElementDefinitionOptions};
use untra_js::{
    Error, Fallible, Gc, GcCell, JsFunction, JsObject, JsPromise, JsValue, Member, MemberVec, Root, Scope, Trace,
    TracedPromise, TracedRef, Wrappable, WrapperSlot, event_loop,
};

thread_local! {
    /// Был ли в потоке хоть один `define` (до первого хуки дерева ничего не делают).
    static ANY: Cell<bool> = const { Cell::new(false) };
    /// Были ли определения с `formAssociated`.
    static FACE: Cell<bool> = const { Cell::new(false) };
    /// У `formAssociated`-элемента есть атрибут `form`: его форму меняют и чужие узлы.
    static FORM_ATTR: Cell<bool> = const { Cell::new(false) };
    /// HTML «custom element reactions stack»: очереди элементов областей `[CEReactions]`.
    static STACK: RefCell<Vec<Vec<Root<Node>>>> = const { RefCell::new(Vec::new()) };
}

/// Были ли определения в потоке.
pub(crate) fn any() -> bool {
    ANY.with(Cell::get)
}

/// DOM «custom element state» (Blink `CustomElementState`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum State {
    Undefined,
    Failed,
    Uncustomized,
    Precustomized,
    Custom,
}

/// Данные пользовательского элемента в `NodeRare` (Blink — флаги узла и `NodeRareData`).
#[derive(Trace)]
pub(crate) struct CeData {
    /// Явное состояние; `None` — по имени ([`default_state`]).
    #[no_trace]
    state: GcCell<Option<State>>,
    definition: Member<Definition>,
    /// DOM «is value».
    #[no_trace]
    is: GcCell<Option<String>>,
    /// Реестр элемента — явный `null` (Blink `CustomElementRegistryAssignment::Wait`): копия элемента
    /// без реестра в документе с реестром не обновляется до переноса в другой документ.
    #[no_trace]
    no_registry: GcCell<bool>,
    /// HTML «custom element reaction queue».
    reactions: MemberVec<Reaction>,
    /// Объект `attachInternals()` (один на элемент).
    internals: Member<ElementInternals>,
    /// Форма и выключенность `formAssociated`-элемента, о которых ему уже сообщено.
    form: Member<Node>,
    #[no_trace]
    disabled: GcCell<bool>,
    /// Теневой корень заведён до конструктора — `ElementInternals.shadowRoot` его не отдаёт.
    #[no_trace]
    shadow_unavailable: GcCell<bool>,
}

/// HTML «custom element definition».
#[derive(Trace)]
pub(crate) struct Definition {
    #[no_trace]
    name: String,
    #[no_trace]
    local_name: String,
    constructor: TracedRef,
    connected: TracedRef,
    disconnected: TracedRef,
    adopted: TracedRef,
    attribute_changed: TracedRef,
    #[no_trace]
    observed: Vec<String>,
    /// HTML «disable shadow»: `disabledFeatures` содержит `"shadow"`.
    #[no_trace]
    disable_shadow: bool,
    /// `static formAssociated` и колбэки форм (читаются только у них).
    #[no_trace]
    form_associated: bool,
    form_associated_callback: TracedRef,
    form_reset_callback: TracedRef,
    form_disabled_callback: TracedRef,
    /// `disabledFeatures` содержит `"internals"`.
    #[no_trace]
    disable_internals: bool,
    /// HTML «construction stack»: элементы; место «already constructed marker» — `marks`.
    stack: MemberVec<Node>,
    #[no_trace]
    marks: GcCell<Vec<bool>>,
}

/// Реакция в очереди элемента (HTML «upgrade reaction», «callback reaction»).
#[derive(Trace)]
struct Reaction {
    #[no_trace]
    kind: Kind,
    def: Member<Definition>,
    old_doc: Member<Node>,
    new_doc: Member<Node>,
}

enum Kind {
    Upgrade,
    Connected,
    Disconnected,
    Adopted,
    Attr { name: String, old: Option<String>, new: Option<String>, ns: Option<String> },
    /// Форма — в `old_doc` реакции.
    FormAssociated,
    FormReset,
    FormDisabled(bool),
}

/// Обещание `whenDefined` неопределённого имени.
#[derive(Trace)]
struct WhenDefined {
    #[no_trace]
    name: String,
    promise: TracedPromise,
}

/// `CustomElementRegistry` окна (HTML §4.13.4).
#[derive(Trace)]
pub struct CustomElementRegistry {
    wrapper: WrapperSlot,
    window: Member<Window>,
    defs: MemberVec<Definition>,
    when: MemberVec<WhenDefined>,
    /// HTML «is defining element» (Blink `element_definition_is_running_`).
    #[no_trace]
    running: GcCell<bool>,
    /// HTML «backup element queue» окна и признак поставленной микрозадачи.
    backup: MemberVec<Node>,
    #[no_trace]
    backup_queued: Waiting,
}

impl Wrappable for CustomElementRegistry {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "CustomElementRegistry"
    }
}

/// `window.customElements` (создаётся первым обращением).
pub(crate) fn registry<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Gc<'s, CustomElementRegistry> {
    if let Some(r) = w.custom_elements.get(cx) {
        return r;
    }
    let r = Gc::new(
        cx,
        CustomElementRegistry {
            wrapper: WrapperSlot::new(),
            window: Member::empty(),
            defs: MemberVec::new(),
            when: MemberVec::new(),
            running: GcCell::new(false),
            backup: MemberVec::new(),
            backup_queued: Waiting::default(),
        },
    );
    r.window.set(cx, Some(w));
    w.custom_elements.set(cx, Some(r));
    r
}

impl CustomElementRegistry {
    fn by_name<'s>(&self, cx: &mut Scope<'s, '_>, name: &str) -> Option<Gc<'s, Definition>> {
        let mut i = 0;
        while let Some(d) = self.defs.get(cx, i) {
            if d.name == name {
                return Some(d);
            }
            i += 1;
        }
        None
    }

    fn by_constructor<'s>(&self, cx: &mut Scope<'s, '_>, c: JsValue<'s>) -> Option<Gc<'s, Definition>> {
        let mut i = 0;
        while let Some(d) = self.defs.get(cx, i) {
            if d.constructor.get(cx) == Some(c) {
                return Some(d);
            }
            i += 1;
        }
        None
    }

    /// HTML «look up a custom element definition» в реестре (Blink `DefinitionFor`).
    fn definition_for<'s>(&self, cx: &mut Scope<'s, '_>, local: &str, is: Option<&str>) -> Option<Gc<'s, Definition>> {
        if let Some(d) = self.by_name(cx, local).filter(|d| d.local_name == local) {
            return Some(d);
        }
        is.and_then(|is| self.by_name(cx, is)).filter(|d| d.local_name == local)
    }
}

// --- состояние элемента ---

fn data<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Gc<'s, CeData>> {
    el.rare(cx).and_then(|r| r.custom.get(cx))
}

fn ensure<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Gc<'s, CeData> {
    let rare = el.ensure_rare(cx);
    if let Some(d) = rare.custom.get(cx) {
        return d;
    }
    let d = Gc::new(
        cx,
        CeData {
            state: GcCell::new(None),
            definition: Member::empty(),
            is: GcCell::new(None),
            no_registry: GcCell::new(false),
            reactions: MemberVec::new(),
            internals: Member::empty(),
            form: Member::empty(),
            disabled: GcCell::new(false),
            shadow_unavailable: GcCell::new(false),
        },
    );
    rare.custom.set(cx, Some(d));
    d
}

/// Состояние элемента, созданного без определения (DOM «create an element», шаг 6):
/// HTML с допустимым именем — `undefined`, иначе — `uncustomized`.
fn default_state(el: &Node) -> State {
    match el.qual_name() {
        Some(q) if q.ns == ns!(html) && node::is_valid_custom_element_name(&q.local) => State::Undefined,
        _ => State::Uncustomized,
    }
}

pub(crate) fn state<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> State {
    data(cx, el).and_then(|d| d.state.get(cx)).unwrap_or_else(|| default_state(&el))
}

/// Blink `Node::SetCustomElementState`: смена «defined» — смена `:defined`.
fn set_state<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, s: State) {
    let was = state(cx, el);
    ensure(cx, el).state.set(cx, Some(s));
    if is_defined_state(was) != is_defined_state(s) {
        // Blink `PseudoStateChanged(kPseudoDefined)`; у отсоединённого стиля нет.
        const DEFINED: &[untra_style::DomState] = &[untra_style::DomState::Defined];
        let edit = node::bump_dirty(cx, node::TreeBump::Other, el, node::StyleDirt::State(DEFINED));
        crate::rendering::pseudo_class_changed(cx, el, DEFINED, edit);
    }
}

fn is_defined_state(s: State) -> bool {
    matches!(s, State::Custom | State::Uncustomized)
}

/// DOM «defined» (`:defined`).
pub(crate) fn is_defined<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    is_defined_state(state(cx, el))
}

pub(crate) fn is_value<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<String> {
    data(cx, el).and_then(|d| d.is.get(cx))
}

/// Реестр элемента: окна, чей документ — документ узла (HTML «look up a custom element
/// definition»: документ без контекста просмотра определений не имеет).
fn registry_of<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<Gc<'s, CustomElementRegistry>> {
    if !any() {
        return None;
    }
    node::window_of(cx, doc).and_then(|w| w.custom_elements.get(cx))
}

/// Реестр элемента — явный `null` ([`CeData::no_registry`]).
fn no_registry<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    data(cx, el).is_some_and(|d| d.no_registry.get(cx))
}

/// HTML «look up a custom element definition».
pub(crate) fn lookup<'s>(
    cx: &mut Scope<'s, '_>,
    doc: Gc<'s, Node>,
    name: &QualName,
    is: Option<&str>,
) -> Option<Gc<'s, Definition>> {
    if name.ns != ns!(html) {
        return None;
    }
    registry_of(cx, doc)?.definition_for(cx, &name.local, is)
}

/// HTML «attach a shadow root», шаг 3 (Blink `ErrorMessageForAttachShadow`): определение элемента
/// запрещает теневой корень (`disabledFeatures`).
pub(crate) fn shadow_disabled<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    let Some(name) = el.qual_name().cloned() else { return false };
    let is = is_value(cx, el);
    if !node::is_valid_custom_element_name(&name.local) && is.is_none() {
        return false;
    }
    if no_registry(cx, el) {
        return false;
    }
    let Some(doc) = node::doc_of(cx, el) else { return false };
    lookup(cx, doc, &name, is.as_deref()).is_some_and(|d| d.disable_shadow)
}

// --- реакции ---

/// Вход в область `[CEReactions]`: новая очередь элементов.
pub(crate) fn push() {
    STACK.with_borrow_mut(|s| s.push(Vec::new()));
}

/// Выход из области `[CEReactions]` (Blink `CustomElementReactionStack::PopInvokingReactions`):
/// реакции очереди исполняются, затем она снимается — реакция, поставленная без своей области во
/// время исполнения, встаёт в конец этой же очереди. Паника реакции очередь тоже снимает.
pub(crate) fn pop(cx: &mut Scope<'_, '_>) {
    struct Open;
    impl Drop for Open {
        fn drop(&mut self) {
            unstack();
        }
    }
    let _open = Open;
    let mut i = 0;
    while let Some(el) = STACK.with_borrow(|s| s.last().and_then(|q| q.get(i)).map(|r| r.get(cx))) {
        i += 1;
        invoke(cx, el);
    }
}

/// Снимает со стека очередь текущей области.
fn unstack() -> Vec<Root<Node>> {
    STACK.with_borrow_mut(Vec::pop).unwrap_or_default()
}

/// Выход из области `[CEReactions]` без исполнения JS: реакции её элементов отбрасываются (Blink
/// `CustomElementReactionQueue::InvokeReactions` обнуляет реакцию до вызова, а вызов под
/// прерыванием не исполняется).
pub(crate) fn abort(cx: &mut Scope<'_, '_>) {
    for r in unstack() {
        let el = r.get(cx);
        clear(cx, el);
    }
}

/// Blink `CustomElementReactionStack::ClearQueue`.
fn clear<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    let Some(d) = data(cx, el) else { return };
    while !d.reactions.is_empty(cx) {
        d.reactions.remove(cx, 0);
    }
}

/// HTML «invoke custom element reactions» элемента: реакции очереди по порядку,
/// поставленные во время исполнения — тоже.
fn invoke<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    let Some(d) = data(cx, el) else { return };
    while let Some(r) = d.reactions.get(cx, 0) {
        d.reactions.remove(cx, 0);
        let Some(def) = r.def.get(cx) else { continue };
        match &r.kind {
            Kind::Upgrade => upgrade(cx, el, def),
            Kind::Connected => call(cx, el, &def.connected, |_| Vec::new()),
            Kind::Disconnected => call(cx, el, &def.disconnected, |_| Vec::new()),
            Kind::Adopted => {
                let (old, new) = (r.old_doc.get(cx), r.new_doc.get(cx));
                call(cx, el, &def.adopted, |cx| vec![doc_value(cx, old), doc_value(cx, new)]);
            }
            Kind::Attr { name, old, new, ns } => call(cx, el, &def.attribute_changed, |cx| {
                vec![
                    JsValue::string(cx, name),
                    opt_string(cx, old.as_deref()),
                    opt_string(cx, new.as_deref()),
                    opt_string(cx, ns.as_deref()),
                ]
            }),
            Kind::FormAssociated => {
                let form = r.old_doc.get(cx);
                call(cx, el, &def.form_associated_callback, |cx| vec![doc_value(cx, form)]);
            }
            Kind::FormReset => call(cx, el, &def.form_reset_callback, |_| Vec::new()),
            Kind::FormDisabled(on) => {
                let on = *on;
                call(cx, el, &def.form_disabled_callback, |cx| vec![JsValue::boolean(cx, on)]);
            }
        }
    }
}

fn doc_value<'s>(cx: &mut Scope<'s, '_>, d: Option<Gc<'s, Node>>) -> JsValue<'s> {
    match d {
        Some(d) => untra_js::to_js(cx, d).into(),
        None => JsValue::null(cx),
    }
}

fn opt_string<'s>(cx: &mut Scope<'s, '_>, s: Option<&str>) -> JsValue<'s> {
    match s {
        Some(s) => JsValue::string(cx, s),
        None => JsValue::null(cx),
    }
}

/// Колбэк реакции с элементом как `this`; исключение — в отчёт (Blink
/// `InvokeAndReportException`).
fn call<'s>(
    cx: &mut Scope<'s, '_>,
    el: Gc<'s, Node>,
    f: &TracedRef,
    args: impl FnOnce(&mut Scope<'s, '_>) -> Vec<JsValue<'s>>,
) {
    let Some(f) = f.get(cx).and_then(JsValue::as_function) else { return };
    let args = args(cx);
    let this = untra_js::to_js(cx, el).into();
    if let Err(c) = f.call_caught(cx, this, &args) {
        event_loop::report_caught(cx, c);
    }
}

/// HTML «enqueue a custom element reaction»: в очередь элемента и элемент — в текущую
/// очередь стека, без области — в резервную.
fn enqueue<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, def: Gc<'s, Definition>, kind: Kind) {
    let r = Gc::new(cx, Reaction { kind, def: Member::empty(), old_doc: Member::empty(), new_doc: Member::empty() });
    r.def.set(cx, Some(def));
    enqueue_reaction(cx, el, r);
}

fn enqueue_reaction<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, r: Gc<'s, Reaction>) {
    ensure(cx, el).reactions.push(cx, r);
    let on_stack = STACK.with_borrow_mut(|s| match s.last_mut() {
        Some(q) => {
            q.push(Root::new(el));
            true
        }
        None => false,
    });
    if !on_stack {
        backup(cx, el);
    }
}

/// HTML «backup element queue»: окна текущего контекста (без него — окна документа
/// элемента); разбирается одной нативной микрозадачей.
fn backup<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    let w = match node::current_window(cx) {
        Some(w) => Some(w),
        None => node::doc_of(cx, el).and_then(|d| node::window_of(cx, d)),
    };
    let Some(w) = w else {
        let root = Root::new(el);
        event_loop::queue_native_microtask(cx, move |cx| {
            let el = root.get(cx);
            invoke(cx, el);
            Ok(())
        });
        return;
    };
    let reg = registry(cx, w);
    reg.backup.push(cx, el);
    if reg.backup_queued.is_set() {
        return;
    }
    let ticket = reg.backup_queued.start();
    let root = Root::new(reg);
    event_loop::queue_native_microtask(cx, move |cx| {
        let _ticket = ticket;
        let reg = root.get(cx);
        while let Some(el) = reg.backup.get(cx, 0) {
            reg.backup.remove(cx, 0);
            invoke(cx, el);
        }
        reg.backup_queued.clear();
        Ok(())
    });
}

/// HTML «enqueue a custom element callback reaction»: только у `custom` элемента с
/// колбэком в определении.
fn enqueue_callback<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, pick: fn(&Definition) -> &TracedRef, kind: Kind) {
    let Some(d) = data(cx, el) else { return };
    if d.state.get(cx) != Some(State::Custom) {
        return;
    }
    let Some(def) = d.definition.get(cx) else { return };
    if pick(&def).get(cx).is_none() {
        return;
    }
    enqueue(cx, el, def, kind);
}

/// HTML «try to upgrade an element» (элемент `undefined`).
fn try_upgrade<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    if no_registry(cx, el) {
        return;
    }
    let Some(name) = el.qual_name().cloned() else { return };
    let Some(doc) = node::doc_of(cx, el) else { return };
    let is = is_value(cx, el);
    if let Some(def) = lookup(cx, doc, &name, is.as_deref()) {
        enqueue(cx, el, def, Kind::Upgrade);
    }
}

/// HTML «upgrade an element» (Blink `CustomElementDefinition::Upgrade`).
fn upgrade<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, def: Gc<'s, Definition>) {
    if !matches!(state(cx, el), State::Undefined | State::Uncustomized) {
        return;
    }
    set_state(cx, el, State::Failed);
    if def.attribute_changed.get(cx).is_some() && !def.observed.is_empty() {
        let attrs: Vec<(QualName, String)> = el.with_attrs(cx, |a| a.iter().map(|x| (x.name.clone(), x.value.clone())).collect());
        for (name, value) in attrs {
            if def.observed.iter().any(|o| **o == *name.local) {
                let ns = (!name.ns.is_empty()).then(|| name.ns.to_string());
                enqueue(cx, el, def, Kind::Attr { name: name.local.to_string(), old: None, new: Some(value), ns });
            }
        }
    }
    if connected(cx, el) && def.connected.get(cx).is_some() {
        enqueue(cx, el, def, Kind::Connected);
    }
    def.stack.push(cx, el);
    def.marks.with(cx, |m| m.push(false));
    // Blink `ScriptCustomElementDefinition::RunConstructor`.
    set_state(cx, el, State::Precustomized);
    let ctor = def.constructor.get(cx).and_then(JsValue::as_function);
    let r = ctor.map(|c| untra_bindings::construct(cx, c));
    let n = def.stack.len(cx);
    if n > 0 {
        def.stack.remove(cx, n - 1);
        def.marks.with(cx, |m| m.pop());
    }
    let ok = match r {
        Some(Ok(v)) => {
            let same = v.downcast::<Node>(cx).is_some_and(|r| Gc::ptr_eq(r, el));
            if !same {
                report(
                    cx,
                    Error::Type(
                        "custom element constructors must call super() first and must not return a different object"
                            .into(),
                    ),
                );
            }
            same
        }
        Some(Err(c)) => {
            event_loop::report_caught(cx, c);
            false
        }
        None => false,
    };
    if !ok {
        clear(cx, el);
        return;
    }
    let d = ensure(cx, el);
    d.definition.set(cx, Some(def));
    set_state(cx, el, State::Custom);
    // Blink `ElementInternals::DidUpgrade`: только у элемента с родителем.
    if def.form_associated && el.parent(cx).is_some() {
        sync_form(cx, el);
        sync_disabled(cx, el);
        crate::collections::form_names::upgraded(cx, el);
    }
}

/// HTML «report an exception» для ошибки реализации.
fn report(cx: &mut Scope<'_, '_>, e: Error) {
    if let Some(v) = e.into_value(cx) {
        event_loop::report_exception(cx, v);
    }
}

fn connected<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
    crate::shadow::is_connected(cx, n)
}

// --- создание ---

/// Элемент `name` документа `doc` в состоянии по умолчанию с `is` (DOM «create an
/// element» без определения: `is` — `undefined`).
pub(crate) fn set_is<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, is: Option<String>) {
    let Some(is) = is else { return };
    let html = el.qual_name().is_some_and(|q| q.ns == ns!(html));
    let d = ensure(cx, el);
    d.is.set(cx, Some(is));
    if html {
        d.state.set(cx, Some(State::Undefined));
    }
}

/// DOM «create an element» с определением `def` (`sync` — «synchronous custom elements
/// flag», Blink `CustomElementDefinition::CreateElement`).
pub(crate) fn create<'s>(
    cx: &mut Scope<'s, '_>,
    doc: Gc<'s, Node>,
    def: Gc<'s, Definition>,
    name: QualName,
    sync: bool,
) -> Gc<'s, Node> {
    if def.name != def.local_name {
        let el = Node::new_element(cx, name, Vec::new());
        el.set_owner(cx, Some(doc));
        let d = ensure(cx, el);
        d.state.set(cx, Some(State::Undefined));
        d.is.set(cx, Some(def.name.clone()));
        if sync {
            upgrade(cx, el, def);
        } else {
            enqueue(cx, el, def, Kind::Upgrade);
        }
        return el;
    }
    if !sync {
        let el = Node::new_element(cx, name, Vec::new());
        el.set_owner(cx, Some(doc));
        ensure(cx, el).state.set(cx, Some(State::Undefined));
        enqueue(cx, el, def, Kind::Upgrade);
        return el;
    }
    // Blink `ScriptCustomElementDefinition::CreateAutonomousCustomElementSync`.
    let ctor = def.constructor.get(cx).and_then(JsValue::as_function);
    let r = match ctor {
        Some(c) => untra_bindings::construct(cx, c),
        None => return failed(cx, doc, name),
    };
    let v = match r {
        Ok(v) => v,
        Err(c) => {
            event_loop::report_caught(cx, c);
            return failed(cx, doc, name);
        }
    };
    match check_result(cx, v, doc, &name) {
        Ok(el) => el,
        Err(e) => {
            report(cx, e);
            failed(cx, doc, name)
        }
    }
}

/// DOM «create an element» (синхронный) с `is`: определение — по имени и `is`; иначе элемент
/// `undefined`, если имя допустимо для автономного или `is` задан (Blink
/// `CreateUncustomizedOrUndefinedElementTemplate`).
pub(crate) fn create_element<'s>(
    cx: &mut Scope<'s, '_>,
    doc: Gc<'s, Node>,
    name: QualName,
    is: Option<String>,
) -> Gc<'s, Node> {
    if let Some(def) = lookup(cx, doc, &name, is.as_deref()) {
        return create(cx, doc, def, name, true);
    }
    let html = name.ns == ns!(html);
    let el = Node::new_element(cx, name, Vec::new());
    el.set_owner(cx, Some(doc));
    // Значение `is` — у элемента любого пространства имён; `undefined` — только у HTML.
    if let Some(is) = is {
        let d = ensure(cx, el);
        if html {
            d.state.set(cx, Some(State::Undefined));
        }
        d.is.set(cx, Some(is));
    }
    el
}

/// Blink `CustomElement::CreateFailedElement` (интерфейс — по имени, ADR 100).
fn failed<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, name: QualName) -> Gc<'s, Node> {
    let el = Node::new_failed_element(cx, name);
    el.set_owner(cx, Some(doc));
    ensure(cx, el).state.set(cx, Some(State::Failed));
    el
}

/// Blink `CustomElementDefinition::CheckConstructorResult`.
fn check_result<'s>(cx: &mut Scope<'s, '_>, v: JsValue<'s>, doc: Gc<'s, Node>, name: &QualName) -> Fallible<Gc<'s, Node>> {
    let Some(el) = v.downcast::<Node>(cx).filter(|e| e.qual_name().is_some_and(|q| q.ns == ns!(html))) else {
        return Err(Error::Type("The result must implement HTMLElement interface".into()));
    };
    let msg = if el.with_attrs(cx, |a| !a.is_empty()) {
        "The result must not have attributes"
    } else if el.first_child(cx).is_some() {
        "The result must not have children"
    } else if el.parent(cx).is_some() {
        "The result must not have a parent"
    } else if !Node::owner_document(el, cx).is_some_and(|d| Gc::ptr_eq(d, doc)) {
        "The result must be in the same document"
    } else if el.qual_name().is_none_or(|q| q.local != name.local) {
        "The result must have the same localName"
    } else {
        return Ok(el);
    };
    Err(node::dom_err("NotSupportedError", msg))
}

/// HTML «create an element for a token», «will execute script» (шаги 6–9 без счётчика
/// документа — его ведёт разборщик): контрольная точка микрозадач, своя очередь реакций,
/// синхронное создание, атрибуты токена с их шагами и реакциями.
pub(crate) fn parser_create<'s>(
    cx: &mut Scope<'s, '_>,
    doc: Gc<'s, Node>,
    def: Gc<'s, Definition>,
    name: QualName,
    attrs: Vec<node::Attr>,
    line: u32,
) -> Gc<'s, Node> {
    untra_bindings::microtask_checkpoint(cx);
    push();
    let el = create(cx, doc, def, name, true);
    let names: Vec<QualName> = attrs.iter().map(|a| a.name.clone()).collect();
    el.with_attrs(cx, |a| a.extend(attrs));
    for n in &names {
        crate::base_element::attr_changed(cx, el, &n.local);
        crate::handlers::attr_changed(cx, el, n, Some(line));
        attr_changed(cx, el, n, None);
    }
    crate::subresources::element_created(cx, el);
    pop(cx);
    el
}

// --- хуки дерева ---

/// DOM «insert», шаги для вставленного (Blink `Element::InsertedInto`): у подключённых
/// элементов — `connectedCallback` или попытка обновления.
pub(crate) fn inserted<'s>(cx: &mut Scope<'s, '_>, child: Gc<'s, Node>) {
    let react = any() && connected(cx, child);
    let face = FACE.with(Cell::get);
    let mut cur = (react || face).then_some(child);
    // Как Blink `InsertedInto`: на каждом узле — сначала `connectedCallback`, потом форма.
    while let Some(n) = cur {
        if n.is_element() {
            if react {
                match state(cx, n) {
                    State::Custom => enqueue_callback(cx, n, |d| &d.connected, Kind::Connected),
                    State::Undefined => try_upgrade(cx, n),
                    _ => {}
                }
            }
            if face {
                sync_form(cx, n);
                sync_disabled(cx, n);
            }
        }
        cur = crate::shadow::next_including(cx, n, child);
    }
    form_tree_changed(cx, child, None);
}

/// DOM «remove», шаги для удалённого (Blink `Element::RemovedFrom`): `disconnectedCallback`.
pub(crate) fn removed<'s>(cx: &mut Scope<'s, '_>, parent: Gc<'s, Node>, child: Gc<'s, Node>) {
    let react = any() && connected(cx, parent);
    let face = FACE.with(Cell::get);
    let mut cur = (react || face).then_some(child);
    while let Some(n) = cur {
        if n.is_element() {
            if react && state(cx, n) == State::Custom {
                enqueue_callback(cx, n, |d| &d.disconnected, Kind::Disconnected);
            }
            if face {
                sync_form(cx, n);
                sync_disabled(cx, n);
            }
        }
        cur = crate::shadow::next_including(cx, n, child);
    }
    form_tree_changed(cx, child, Some(parent));
}

/// DOM «adopt», шаг для каждого потомка: `adoptedCallback(old, new)`; реестр — глобальный нового
/// документа (Blink `TreeScopeAdopter::MoveTreeToNewScope`).
pub(crate) fn adopted<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, old: Option<Gc<'s, Node>>, new: Gc<'s, Node>) {
    if !n.is_element() {
        return;
    }
    let Some(d) = data(cx, n) else { return };
    d.no_registry.set(cx, false);
    if !any() || d.state.get(cx) != Some(State::Custom) {
        return;
    }
    let Some(def) = d.definition.get(cx) else { return };
    if def.adopted.get(cx).is_none() {
        return;
    }
    let r = Gc::new(cx, Reaction { kind: Kind::Adopted, def: Member::empty(), old_doc: Member::empty(), new_doc: Member::empty() });
    r.def.set(cx, Some(def));
    r.old_doc.set(cx, old);
    r.new_doc.set(cx, Some(new));
    enqueue_reaction(cx, n, r);
}

/// DOM «handle attribute changes», шаг 2: `attributeChangedCallback` наблюдаемого
/// атрибута (новое значение — уже записанное).
pub(crate) fn attr_changed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, name: &QualName, old: Option<&str>) {
    if !any() {
        return;
    }
    observed_attr_changed(cx, el, name, old);
    form_attr_changed(cx, el, name);
}

fn observed_attr_changed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, name: &QualName, old: Option<&str>) {
    let Some(d) = data(cx, el) else { return };
    if d.state.get(cx) != Some(State::Custom) {
        return;
    }
    let Some(def) = d.definition.get(cx) else { return };
    if def.attribute_changed.get(cx).is_none() || !def.observed.iter().any(|o| **o == *name.local) {
        return;
    }
    let new = el.with_attrs(cx, |a| a.iter().find(|x| node::same_name(&x.name, name)).map(|x| x.value.clone()));
    let ns = (!name.ns.is_empty()).then(|| name.ns.to_string());
    enqueue(cx, el, def, Kind::Attr { name: name.local.to_string(), old: old.map(str::to_owned), new, ns });
}

/// DOM «clone a node» элемента (Blink `Element::Clone`): `is` копии и, если в реестре копии есть
/// определение, — обновление (создание без «synchronous custom elements flag»). Реестр копии —
/// глобальный её документа, если реестр есть у оригинала или задан запасной (`fallback`); иначе —
/// `null`.
pub(crate) fn cloned<'s>(cx: &mut Scope<'s, '_>, src: Gc<'s, Node>, copy: Gc<'s, Node>, fallback: bool) {
    let is = is_value(cx, src);
    set_is(cx, copy, is.clone());
    let Some(name) = copy.qual_name().cloned() else { return };
    if name.ns != ns!(html) || (is.is_none() && !node::is_valid_custom_element_name(&name.local)) {
        return;
    }
    let Some(doc) = node::doc_of(cx, copy) else { return };
    let has = fallback
        || !no_registry(cx, src) && node::doc_of(cx, src).is_some_and(|d| node::window_of(cx, d).is_some());
    if !has {
        if node::window_of(cx, doc).is_some() {
            ensure(cx, copy).no_registry.set(cx, true);
        }
        return;
    }
    if let Some(def) = lookup(cx, doc, &name, is.as_deref()) {
        ensure(cx, copy).state.set(cx, Some(State::Undefined));
        enqueue(cx, copy, def, Kind::Upgrade);
    }
}

// --- [HTMLConstructor] ---

fn illegal(msg: &str) -> Error {
    Error::Type(msg.into())
}

fn constructor_definition<'s>(cx: &mut Scope<'s, '_>, new_target: JsObject<'s>) -> Option<Gc<'s, Definition>> {
    let w = node::current_window(cx)?;
    let reg = w.custom_elements.get(cx)?;
    reg.by_constructor(cx, new_target.into())
}

/// `[HTMLConstructor]`, шаги 3–5 (Blink `V8HTMLConstructor::HtmlConstructor`).
pub(crate) fn constructor_check<'s>(cx: &mut Scope<'s, '_>, iface: &'static str, new_target: JsObject<'s>) -> Fallible<()> {
    let Some(def) = constructor_definition(cx, new_target) else {
        return Err(illegal("Illegal constructor"));
    };
    if def.local_name == def.name {
        if iface != "HTMLElement" {
            return Err(illegal("Illegal constructor: autonomous custom elements must extend HTMLElement"));
        }
    } else if node::html_interface(&def.local_name) != iface {
        return Err(illegal("Illegal constructor: localName does not match the HTML element interface"));
    }
    Ok(())
}

/// `[HTMLConstructor]`, шаг 8: новый элемент (стек пуст) или верхний стека.
pub(crate) fn constructor_element<'s>(cx: &mut Scope<'s, '_>, new_target: JsObject<'s>) -> Fallible<Gc<'s, Node>> {
    let Some(def) = constructor_definition(cx, new_target) else {
        return Err(illegal("Illegal constructor"));
    };
    let n = def.stack.len(cx);
    if n == 0 {
        // Blink `CustomElementDefinition::CreateElementForConstructor`.
        let Some(doc) = node::current_window(cx).map(|w| w.document(cx)) else {
            return Err(illegal("Illegal constructor"));
        };
        let el = Node::new_element(cx, crate::document::html_qual(&def.local_name), Vec::new());
        el.set_owner(cx, Some(doc));
        let d = ensure(cx, el);
        if def.local_name != def.name {
            d.is.set(cx, Some(def.name.clone()));
        }
        d.state.set(cx, Some(State::Undefined));
        d.definition.set(cx, Some(def));
        set_state(cx, el, State::Custom);
        return Ok(el);
    }
    if def.marks.with(cx, |m| m.last().copied().unwrap_or(false)) {
        return Err(illegal("This instance is already constructed"));
    }
    let el = def.stack.get(cx, n - 1).expect("верх стека");
    def.marks.with(cx, |m| {
        if let Some(l) = m.last_mut() {
            *l = true;
        }
    });
    Ok(el)
}

// --- CustomElementRegistry ---

/// Свойство `key` прототипа: `undefined` или функция (Blink
/// `CallbackMethodRetriever::GetMethodOrUndefined`).
fn method<'s>(cx: &mut Scope<'s, '_>, proto: JsObject<'s>, key: &str) -> Fallible<Option<JsFunction<'s>>> {
    let v = proto.get(cx, key).map_err(|e| Error::value(cx, e))?;
    if v.is_undefined() {
        return Ok(None);
    }
    match v.as_function() {
        Some(f) => Ok(Some(f)),
        None => Err(Error::Type(format!("\"{key}\" is not a function"))),
    }
}

/// Прочитанные свойства конструктора (Blink `RememberOriginalProperties`).
struct Original<'s> {
    connected: Option<JsFunction<'s>>,
    disconnected: Option<JsFunction<'s>>,
    adopted: Option<JsFunction<'s>>,
    attribute_changed: Option<JsFunction<'s>>,
    observed: Vec<String>,
    disable_shadow: bool,
    disable_internals: bool,
    form_associated: bool,
    form_callbacks: [Option<JsFunction<'s>>; 3],
}

fn original<'s>(cx: &mut Scope<'s, '_>, ctor: JsFunction<'s>) -> Fallible<Original<'s>> {
    let c: JsObject<'s> = ctor.into();
    let proto = c.get(cx, "prototype").map_err(|e| Error::value(cx, e))?;
    let Some(proto) = proto.as_object() else {
        return Err(Error::Type("constructor prototype is not an object".into()));
    };
    let connected = method(cx, proto, "connectedCallback")?;
    let disconnected = method(cx, proto, "disconnectedCallback")?;
    // `moveBefore` в срезе нет: колбэк только проверяется.
    method(cx, proto, "connectedMoveCallback")?;
    let adopted = method(cx, proto, "adoptedCallback")?;
    let attribute_changed = method(cx, proto, "attributeChangedCallback")?;
    let mut observed = Vec::new();
    if attribute_changed.is_some() {
        let v = c.get(cx, "observedAttributes").map_err(|e| Error::value(cx, e))?;
        if !v.is_undefined() {
            observed = untra_bindings::string_sequence(cx, v, "CustomElementRegistry", "define")?;
        }
    }
    let v = c.get(cx, "disabledFeatures").map_err(|e| Error::value(cx, e))?;
    let (mut disable_shadow, mut disable_internals) = (false, false);
    if !v.is_undefined() {
        let features = untra_bindings::string_sequence(cx, v, "CustomElementRegistry", "define")?;
        disable_shadow = features.iter().any(|f| f == "shadow");
        disable_internals = features.iter().any(|f| f == "internals");
    }
    let v = c.get(cx, "formAssociated").map_err(|e| Error::value(cx, e))?;
    let form_associated = !v.is_undefined() && untra_bindings::to_boolean(cx, v);
    let mut form_callbacks = [None; 3];
    if form_associated {
        form_callbacks = [
            method(cx, proto, "formAssociatedCallback")?,
            method(cx, proto, "formResetCallback")?,
            method(cx, proto, "formDisabledCallback")?,
        ];
        // Восстановления состояния из истории и WebMCP в срезе нет: колбэки только проверяются.
        for key in ["formStateRestoreCallback", "toolFillCallback"] {
            method(cx, proto, key)?;
        }
    }
    Ok(Original {
        connected,
        disconnected,
        adopted,
        attribute_changed,
        observed,
        disable_shadow,
        disable_internals,
        form_associated,
        form_callbacks,
    })
}

impl CustomElementRegistryMethods<Dom> for CustomElementRegistry {
    /// HTML «define» (Blink `CustomElementRegistry::DefineInternal`).
    fn define<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        name: String,
        constructor: JsFunction<'s>,
        options: ElementDefinitionOptions,
    ) -> Fallible<()> {
        if !untra_bindings::is_constructor(constructor) {
            return Err(Error::Type("constructor argument is not a constructor".into()));
        }
        if !node::is_valid_custom_element_name(&name) {
            return Err(node::dom_err("SyntaxError", format!("\"{name}\" is not a valid custom element name")));
        }
        if this.by_name(cx, &name).is_some() {
            return Err(node::dom_err(
                "NotSupportedError",
                format!("the name \"{name}\" has already been used with this registry"),
            ));
        }
        if this.by_constructor(cx, constructor.into()).is_some() {
            return Err(node::dom_err("NotSupportedError", "this constructor has already been used with this registry"));
        }
        let mut local_name = name.clone();
        if let Some(extends) = options.extends {
            if node::is_valid_custom_element_name(&extends) {
                return Err(node::dom_err("NotSupportedError", format!("\"{extends}\" is a valid custom element name")));
            }
            if node::html_interface(&extends) == untra_bindings::HTML_FALLBACK_INTERFACE {
                return Err(node::dom_err("NotSupportedError", format!("\"{extends}\" is an HTMLUnknownElement")));
            }
            local_name = extends;
        }
        if this.running.get(cx) {
            return Err(node::dom_err("NotSupportedError", "an element definition is already being processed"));
        }
        this.running.set(cx, true);
        let props = original(cx, constructor);
        this.running.set(cx, false);
        let props = props?;
        let def = Gc::new(
            cx,
            Definition {
                name: name.clone(),
                local_name,
                constructor: TracedRef::empty(),
                connected: TracedRef::empty(),
                disconnected: TracedRef::empty(),
                adopted: TracedRef::empty(),
                attribute_changed: TracedRef::empty(),
                observed: props.observed,
                disable_shadow: props.disable_shadow,
                form_associated: props.form_associated,
                form_associated_callback: TracedRef::empty(),
                form_reset_callback: TracedRef::empty(),
                form_disabled_callback: TracedRef::empty(),
                disable_internals: props.disable_internals,
                stack: MemberVec::new(),
                marks: GcCell::new(Vec::new()),
            },
        );
        def.constructor.set(cx, Some(constructor.into()));
        let [associated, reset, disabled] = props.form_callbacks;
        def.form_associated_callback.set(cx, associated.map(Into::into));
        def.form_reset_callback.set(cx, reset.map(Into::into));
        def.form_disabled_callback.set(cx, disabled.map(Into::into));
        if def.form_associated {
            FACE.with(|a| a.set(true));
        }
        def.connected.set(cx, props.connected.map(Into::into));
        def.disconnected.set(cx, props.disconnected.map(Into::into));
        def.adopted.set(cx, props.adopted.map(Into::into));
        def.attribute_changed.set(cx, props.attribute_changed.map(Into::into));
        this.defs.push(cx, def);
        ANY.with(|a| a.set(true));
        // Кандидаты — элементы документа окна в порядке дерева (Blink `CollectCandidates`).
        if let Some(w) = this.window.get(cx) {
            let doc = w.document(cx);
            let mut cur = Some(doc);
            while let Some(n) = cur {
                if n.qual_name().is_some_and(|q| q.ns == ns!(html) && *q.local == *def.local_name)
                    && state(cx, n) == State::Undefined
                    && !no_registry(cx, n)
                    && (def.name == def.local_name || is_value(cx, n).as_deref() == Some(&*def.name))
                {
                    enqueue(cx, n, def, Kind::Upgrade);
                }
                cur = crate::shadow::next_including(cx, n, doc);
            }
        }
        let mut i = 0;
        while let Some(wd) = this.when.get(cx, i) {
            if wd.name == name {
                this.when.remove(cx, i);
                if let Some(p) = wd.promise.get(cx) {
                    let _ = p.resolve(cx, constructor.into());
                }
                break;
            }
            i += 1;
        }
        Ok(())
    }

    fn get<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> JsValue<'s> {
        match this.by_name(cx, &name).and_then(|d| d.constructor.get(cx)) {
            Some(c) => c,
            None => JsValue::undefined(cx),
        }
    }

    fn get_name<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, constructor: JsFunction<'s>) -> Option<String> {
        this.by_constructor(cx, constructor.into()).map(|d| d.name.clone())
    }

    fn when_defined<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Fallible<JsPromise<'s>> {
        if !node::is_valid_custom_element_name(&name) {
            return Err(node::dom_err("SyntaxError", format!("\"{name}\" is not a valid custom element name")));
        }
        if let Some(c) = this.by_name(cx, &name).and_then(|d| d.constructor.get(cx)) {
            let p = JsPromise::new(cx).ok_or(Error::Thrown)?;
            let _ = p.resolve(cx, c);
            return Ok(p);
        }
        let mut i = 0;
        while let Some(wd) = this.when.get(cx, i) {
            if wd.name == name
                && let Some(p) = wd.promise.get(cx)
            {
                return Ok(p);
            }
            i += 1;
        }
        let p = JsPromise::new(cx).ok_or(Error::Thrown)?;
        let wd = Gc::new(cx, WhenDefined { name, promise: TracedPromise::empty() });
        wd.promise.set(cx, Some(p));
        this.when.push(cx, wd);
        Ok(p)
    }

    /// HTML `upgrade(root)` (Blink `CollectUpgradeCandidateInNode`: потомки — только HTML).
    fn upgrade<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, root: Gc<'s, Node>) {
        let mut out = Vec::new();
        collect(cx, this, root, &mut out);
        for el in out {
            let el = el.get(cx);
            try_upgrade(cx, el);
        }
    }
}

fn collect<'s>(cx: &mut Scope<'s, '_>, reg: Gc<'s, CustomElementRegistry>, root: Gc<'s, Node>, out: &mut Vec<Root<Node>>) {
    if root.is_element()
        && state(cx, root) == State::Undefined
        && !no_registry(cx, root)
        && node::doc_of(cx, root).and_then(|d| registry_of(cx, d)).is_some_and(|r| Gc::ptr_eq(r, reg))
    {
        out.push(Root::new(root));
    }
    let mut c = root.first_child(cx);
    while let Some(n) = c {
        if n.qual_name().is_some_and(|q| q.ns == ns!(html)) {
            collect(cx, reg, n, out);
        }
        c = n.next_sibling(cx);
    }
}

// --- ElementInternals и участие в формах ---

/// Определение элемента по его имени в реестре окна (Blink `DefinitionForName(localName())`).
fn named_definition<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Gc<'s, Definition>> {
    let name = el.qual_name().filter(|q| q.ns == ns!(html))?.local.to_string();
    let doc = node::doc_of(cx, el)?;
    let reg = registry_of(cx, doc)?;
    reg.by_name(cx, &name)
}

/// Обновлённый `formAssociated`-элемент (Blink `IsFormAssociatedCustomElement`).
pub(crate) fn is_face<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    if !FACE.with(Cell::get) || !el.is_element() {
        return false;
    }
    let Some(d) = data(cx, el) else { return false };
    d.state.get(cx) == Some(State::Custom) && d.definition.get(cx).is_some_and(|d| d.form_associated)
}

/// Blink `ElementInternals::IsTargetFormAssociated`: ещё и элемент в конструкторе.
pub(crate) fn internals_form_associated<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    if is_face(cx, el) {
        return true;
    }
    matches!(state(cx, el), State::Undefined | State::Failed | State::Precustomized)
        && named_definition(cx, el).is_some_and(|d| d.form_associated)
}

/// `ElementInternals` элемента, если `attachInternals` вызывался.
pub(crate) fn internals_of<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Gc<'s, ElementInternals>> {
    if !any() || !el.is_element() {
        return None;
    }
    data(cx, el)?.internals.get(cx)
}

/// `HTMLElement.attachInternals()` (Blink `HTMLElement::attachInternals`).
pub(crate) fn attach_internals<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Fallible<Gc<'s, ElementInternals>> {
    let refuse = |m: &str| Err(node::dom_err("NotSupportedError", m));
    if is_value(cx, el).is_some() {
        return refuse("Unable to attach ElementInternals to a customized built-in element.");
    }
    let Some(def) = named_definition(cx, el) else {
        return refuse("Unable to attach ElementInternals to non-custom elements.");
    };
    if def.disable_internals {
        return refuse("ElementInternals is disabled by disabledFeature static field.");
    }
    if internals_of(cx, el).is_some() {
        return refuse("ElementInternals for the specified element was already attached.");
    }
    if !matches!(state(cx, el), State::Custom | State::Precustomized) {
        return refuse("The attachInternals() function cannot be called prior to the execution of the custom element constructor.");
    }
    let i = ElementInternals::new(cx, el);
    ensure(cx, el).internals.set(cx, Some(i));
    Ok(i)
}

/// DOM «attach a shadow root»: корень, заведённый до конструктора своего элемента, от
/// `ElementInternals` скрыт (Blink `SetAvailableToElementInternals`).
pub(crate) fn shadow_attached<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>) {
    let custom_name = default_state(&host) == State::Undefined || is_value(cx, host).is_some();
    if custom_name && !matches!(state(cx, host), State::Custom | State::Precustomized) {
        ensure(cx, host).shadow_unavailable.set(cx, true);
    }
}

pub(crate) fn internals_shadow_root<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    if data(cx, el).is_some_and(|d| d.shadow_unavailable.get(cx)) {
        return None;
    }
    crate::shadow::root_at(cx, el)
}

/// Сверяет владельца-форму и при смене ставит `formAssociatedCallback` (Blink `DidChangeForm`).
fn sync_form<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    if !is_face(cx, el) {
        return;
    }
    if el.attribute(cx, "form").is_some() {
        FORM_ATTR.with(|a| a.set(true));
    }
    let Some(d) = data(cx, el) else { return };
    let new = crate::forms::form_owner(cx, el);
    let old = d.form.get(cx);
    if match (old, new) {
        (Some(a), Some(b)) => Gc::ptr_eq(a, b),
        (a, b) => a.is_none() && b.is_none(),
    } {
        return;
    }
    d.form.set(cx, new);
    let Some(def) = d.definition.get(cx) else { return };
    if def.form_associated_callback.get(cx).is_none() {
        return;
    }
    let r = Gc::new(cx, Reaction { kind: Kind::FormAssociated, def: Member::empty(), old_doc: Member::empty(), new_doc: Member::empty() });
    r.def.set(cx, Some(def));
    r.old_doc.set(cx, new);
    enqueue_reaction(cx, el, r);
}

/// Сверяет выключенность и при смене ставит `formDisabledCallback`.
fn sync_disabled<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    if !is_face(cx, el) {
        return;
    }
    let Some(d) = data(cx, el) else { return };
    let new = crate::html_element::is_disabled_form_control(cx, el);
    if d.disabled.get(cx) == new {
        return;
    }
    d.disabled.set(cx, new);
    enqueue_callback(cx, el, |d| &d.form_disabled_callback, Kind::FormDisabled(new));
}

/// `formResetCallback` (сброс формы-владельца).
pub(crate) fn form_reset<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    enqueue_callback(cx, el, |d| &d.form_reset_callback, Kind::FormReset);
}

/// Сверка всех `formAssociated`-элементов поддерева.
fn sync_subtree<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, only_form_attr: bool) {
    let mut cur = Some(root);
    while let Some(n) = cur {
        if n.is_element() && (!only_form_attr || n.attribute(cx, "form").is_some()) {
            sync_form(cx, n);
            sync_disabled(cx, n);
        }
        cur = crate::shadow::next_including(cx, n, root);
    }
}

/// Кого ещё задели вставка (`removed_from` — `None`) или снятие `child`, кроме его поддерева.
fn form_tree_changed<'s>(cx: &mut Scope<'s, '_>, child: Gc<'s, Node>, removed_from: Option<Gc<'s, Node>>) {
    if !FACE.with(Cell::get) || !child.is_element() {
        return;
    }
    // Первый `legend` меняет выключенность соседей по `fieldset`.
    let parent = removed_from.or_else(|| child.parent(cx));
    if child.is_html_element("legend")
        && let Some(p) = parent.filter(|p| p.is_html_element("fieldset"))
    {
        sync_subtree(cx, p, false);
    }
    // Элемент с `form=` мог получить или потерять форму по `id`.
    if FORM_ATTR.with(Cell::get)
        && let Some(p) = parent
    {
        let mut top = p;
        while let Some(up) = top.parent(cx) {
            top = up;
        }
        sync_subtree(cx, top, true);
    }
}

fn form_attr_changed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, name: &QualName) {
    if !FACE.with(Cell::get) || !name.ns.is_empty() {
        return;
    }
    match &*name.local {
        "form" => sync_form(cx, el),
        "disabled" if el.is_html_element("fieldset") => sync_subtree(cx, el, false),
        "disabled" => sync_disabled(cx, el),
        "id" if FORM_ATTR.with(Cell::get) => {
            let mut top = el;
            while let Some(up) = top.parent(cx) {
                top = up;
            }
            sync_subtree(cx, top, true);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Снятие при раскрутке убирает только свою очередь: внешняя область остаётся открытой.
    #[test]
    fn unstack_drops_own_queue_only() {
        push();
        push();
        unstack();
        assert_eq!(STACK.with_borrow(Vec::len), 1);
        unstack();
        assert_eq!(STACK.with_borrow(Vec::len), 0);
    }
}
