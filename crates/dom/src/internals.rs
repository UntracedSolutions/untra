//! `ElementInternals` и участие элементов `formAssociated` в формах. Перенос из Blink 157
//! `core/html/custom/element_internals.cc`, `core/html/forms/listed_element.cc`,
//! `HTMLElement::attachInternals` (`html_element.cc`): Copyright (C) The Chromium Authors;
//! лицензия BSD (ADR 010 п. 5).

use crate::Dom;
use crate::custom_elements as ce;
use crate::node::{Node, dom_err};
use crate::validity::{Flags, ValidityState};
use untra_bindings::{
    CustomStateSetMethods, ElementInternalsMethods, FileOrString, FileOrFormDataOrString, FormDataMethods,
    ValidityStateFlags,
};
use untra_js::{Error, Fallible, Gc, GcCell, Member, Root, Scope, Trace, Wrappable, WrapperSlot};
use untra_web::{Blob, FormData, FormEntry};

macro_rules! wrappable {
    ($t:ty, $name:literal) => {
        impl Wrappable for $t {
            fn wrapper_slot(&self) -> &WrapperSlot {
                &self.wrapper
            }
            fn interface_name(&self) -> &'static str {
                $name
            }
        }
    };
}

/// Строковые отражения ARIA (миксины `AriaAttributes`, `AccessibilityRole`): у `ElementInternals` нет
/// атрибутов содержимого — значения хранятся в объекте.
macro_rules! aria_members {
    () => {
        aria_attrs! {
            role, set_role;
            aria_atomic, set_aria_atomic;
            aria_auto_complete, set_aria_auto_complete;
            aria_busy, set_aria_busy;
            aria_braille_label, set_aria_braille_label;
            aria_braille_role_description, set_aria_braille_role_description;
            aria_checked, set_aria_checked;
            aria_col_count, set_aria_col_count;
            aria_col_index, set_aria_col_index;
            aria_col_index_text, set_aria_col_index_text;
            aria_col_span, set_aria_col_span;
            aria_current, set_aria_current;
            aria_description, set_aria_description;
            aria_disabled, set_aria_disabled;
            aria_expanded, set_aria_expanded;
            aria_has_popup, set_aria_has_popup;
            aria_hidden, set_aria_hidden;
            aria_invalid, set_aria_invalid;
            aria_key_shortcuts, set_aria_key_shortcuts;
            aria_label, set_aria_label;
            aria_level, set_aria_level;
            aria_live, set_aria_live;
            aria_modal, set_aria_modal;
            aria_multi_line, set_aria_multi_line;
            aria_multi_selectable, set_aria_multi_selectable;
            aria_orientation, set_aria_orientation;
            aria_placeholder, set_aria_placeholder;
            aria_pos_in_set, set_aria_pos_in_set;
            aria_pressed, set_aria_pressed;
            aria_read_only, set_aria_read_only;
            aria_relevant, set_aria_relevant;
            aria_required, set_aria_required;
            aria_role_description, set_aria_role_description;
            aria_row_count, set_aria_row_count;
            aria_row_index, set_aria_row_index;
            aria_row_index_text, set_aria_row_index_text;
            aria_row_span, set_aria_row_span;
            aria_selected, set_aria_selected;
            aria_set_size, set_aria_set_size;
            aria_sort, set_aria_sort;
            aria_value_max, set_aria_value_max;
            aria_value_min, set_aria_value_min;
            aria_value_now, set_aria_value_now;
            aria_value_text, set_aria_value_text;
        }
    };
}

macro_rules! aria_attrs {
    ($($get:ident, $set:ident;)*) => {
        $(
            fn $get<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<String> {
                this.aria.with(cx, |a| a.iter().find(|(n, _)| *n == stringify!($get)).map(|(_, v)| v.clone()))
            }

            fn $set<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Option<String>) {
                this.aria.with(cx, |a| {
                    a.retain(|(n, _)| *n != stringify!($get));
                    if let Some(v) = value {
                        a.push((stringify!($get), v));
                    }
                });
            }
        )*
    };
}

/// Значение `setFormValue`.
#[derive(Clone)]
enum Value {
    Text(String),
    /// Файл или копия `FormData` — в `file`/`data`.
    File,
    Data,
}

#[derive(Trace)]
pub struct ElementInternals {
    wrapper: WrapperSlot,
    target: Member<Node>,
    #[no_trace]
    value: GcCell<Option<Value>>,
    file: Member<Blob>,
    data: Member<FormData>,
    #[no_trace]
    flags: GcCell<Flags>,
    #[no_trace]
    message: GcCell<String>,
    /// Элемент, которому показывать проверку (`setValidity`, третий аргумент).
    anchor: Member<Node>,
    states: Member<CustomStateSet>,
    /// Отражения ARIA: имя свойства → значение.
    #[no_trace]
    aria: GcCell<Vec<(&'static str, String)>>,
}
wrappable!(ElementInternals, "ElementInternals");

/// `ElementInternals.states`: `setlike<DOMString>` в порядке добавления.
#[derive(Trace)]
pub struct CustomStateSet {
    wrapper: WrapperSlot,
    /// Элемент с этими состояниями.
    target: Member<Node>,
    #[no_trace]
    list: GcCell<Vec<String>>,
}
wrappable!(CustomStateSet, "CustomStateSet");

const NOT_FORM_ASSOCIATED: &str = "The target element is not a form-associated custom element.";

impl ElementInternals {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, target: Gc<'s, Node>) -> Gc<'s, ElementInternals> {
        let i = Gc::new(
            cx,
            ElementInternals {
                wrapper: WrapperSlot::new(),
                target: Member::empty(),
                value: GcCell::new(None),
                file: Member::empty(),
                data: Member::empty(),
                flags: GcCell::new(Flags::default()),
                message: GcCell::new(String::new()),
                anchor: Member::empty(),
                states: Member::empty(),
                aria: GcCell::new(Vec::new()),
            },
        );
        i.target.set(cx, Some(target));
        i
    }

    fn target<'s>(&self, cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Node>> {
        self.target.get(cx).ok_or_else(|| dom_err("InvalidStateError", "The target element is gone."))
    }

    /// Цель — элемент `formAssociated`, иначе `NotSupportedError`.
    fn form_target<'s>(&self, cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Node>> {
        let t = self.target(cx)?;
        if ce::internals_form_associated(cx, t) {
            return Ok(t);
        }
        Err(dom_err("NotSupportedError", NOT_FORM_ASSOCIATED))
    }

    /// То же для атрибутов: префикс к тексту их исключений мост не добавляет.
    fn form_read<'s>(&self, cx: &mut Scope<'s, '_>, member: &str) -> Fallible<Gc<'s, Node>> {
        self.form_target(cx).map_err(|_| {
            let why = format!("Failed to read the '{member}' property from 'ElementInternals': {NOT_FORM_ASSOCIATED}");
            dom_err("NotSupportedError", why)
        })
    }

    /// Флаги `setValidity` и сообщение проверки.
    pub(crate) fn flags<'s>(&self, cx: &mut Scope<'s, '_>) -> Flags {
        self.flags.get(cx)
    }

    /// `validationMessage`: сообщение автора, пока есть хоть один флаг.
    pub(crate) fn message<'s>(&self, cx: &mut Scope<'s, '_>) -> String {
        if self.flags(cx).any() { self.message.get(cx) } else { String::new() }
    }

    /// `anchor` из `setValidity`, иначе сам элемент.
    pub(crate) fn anchor<'s>(&self, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        self.anchor.get(cx)
    }

    pub(crate) fn has_state<'s>(&self, cx: &mut Scope<'s, '_>, state: &str) -> bool {
        self.states.get(cx).is_some_and(|s| s.list.with(cx, |l| l.iter().any(|x| x == state)))
    }

    /// Blink `AppendToFormData`: записи значения под именем `name` элемента.
    pub(crate) fn append_entries<'s>(&self, cx: &mut Scope<'s, '_>, name: &str, out: &mut Vec<FormEntry>) {
        let Some(value) = self.value.get(cx) else { return };
        match value {
            Value::Data => {
                let Some(data) = self.data.get(cx) else { return };
                let mut i = 0;
                while let Some((name, v)) = <FormData as FormDataMethods<Dom>>::iter_pair(data, cx, i) {
                    out.push(match v {
                        FileOrString::String(value) => FormEntry::Text { name, value },
                        FileOrString::File(f) => FormEntry::File { name, file: Root::new(f) },
                    });
                    i += 1;
                }
            }
            _ if name.is_empty() => {}
            Value::Text(value) => out.push(FormEntry::Text { name: name.to_string(), value }),
            Value::File => {
                if let Some(f) = self.file.get(cx) {
                    out.push(FormEntry::File { name: name.to_string(), file: Root::new(f) });
                }
            }
        }
    }
}

/// Копия `FormData` (Blink `MakeGarbageCollected<FormData>(*other)`).
fn copy_data<'s>(cx: &mut Scope<'s, '_>, src: Gc<'s, FormData>) -> Fallible<Gc<'s, FormData>> {
    let fd = <FormData as FormDataMethods<Dom>>::constructor(cx, None, None)?;
    let mut i = 0;
    while let Some((name, v)) = <FormData as FormDataMethods<Dom>>::iter_pair(src, cx, i) {
        match v {
            FileOrString::String(s) => <FormData as FormDataMethods<Dom>>::append(fd, cx, name, s),
            FileOrString::File(f) => <FormData as FormDataMethods<Dom>>::append_2(fd, cx, name, f, None),
        }
        i += 1;
    }
    Ok(fd)
}

/// DOM «shadow-including inclusive ancestor».
fn is_including_ancestor<'s>(cx: &mut Scope<'s, '_>, anc: Gc<'s, Node>, n: Gc<'s, Node>) -> bool {
    let mut cur = Some(n);
    while let Some(c) = cur {
        if Gc::ptr_eq(c, anc) {
            return true;
        }
        cur = c.parent(cx).or_else(|| crate::shadow::host_of(cx, c));
    }
    false
}

impl ElementInternalsMethods<Dom> for ElementInternals {
    fn set_form_value<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        value: Option<FileOrFormDataOrString<'s, Dom>>,
        _state: Option<Option<FileOrFormDataOrString<'s, Dom>>>,
    ) -> Fallible<()> {
        // `state` восстанавливается только из истории форм, которой в срезе нет.
        this.form_target(cx)?;
        this.file.set(cx, None);
        this.data.set(cx, None);
        let v = match value {
            None => None,
            Some(FileOrFormDataOrString::String(s)) => Some(Value::Text(s)),
            Some(FileOrFormDataOrString::File(f)) => {
                this.file.set(cx, Some(f));
                Some(Value::File)
            }
            Some(FileOrFormDataOrString::FormData(d)) => {
                let copy = copy_data(cx, d)?;
                this.data.set(cx, Some(copy));
                Some(Value::Data)
            }
        };
        this.value.set(cx, v);
        Ok(())
    }

    fn form<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Option<Gc<'s, Node>>> {
        let t = this.form_read(cx, "form")?;
        let form = crate::forms::form_owner(cx, t);
        Ok(form.map(|f| crate::shadow::retarget(cx, f, t)))
    }

    fn set_validity<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        flags: ValidityStateFlags,
        message: Option<String>,
        anchor: Option<Gc<'s, Node>>,
    ) -> Fallible<()> {
        let t = this.form_target(cx)?;
        let flags = Flags::from_dict(&flags);
        let message = message.unwrap_or_default();
        if flags.any() && message.is_empty() {
            return Err(Error::Type(
                "The second argument should not be empty if one or more flags in the first argument are true.".into(),
            ));
        }
        if let Some(a) = anchor
            && !is_including_ancestor(cx, t, a)
        {
            return Err(dom_err(
                "NotFoundError",
                "The Element argument should be a shadow-including inclusive descendant of the target element.",
            ));
        }
        this.anchor.set(cx, anchor);
        this.flags.set(cx, flags);
        // Blink `SetCustomValidationMessage`: `\r\n` и `\r` — в `\n`.
        this.message.set(cx, crate::forms::normalize_newlines(&message));
        // Проверка формы и `:state()` читают дерево по версии.
        crate::node::bump_version().silent("`:valid`, `:invalid` и `:user-*` правил не дают (`PseudoClass::Never`)");
        Ok(())
    }

    fn will_validate<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<bool> {
        let t = this.form_read(cx, "willValidate")?;
        Ok(crate::forms::candidate(cx, t))
    }

    fn validity<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, ValidityState>> {
        let t = this.form_read(cx, "validity")?;
        Ok(ValidityState::of(cx, t))
    }

    fn validation_message<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<String> {
        this.form_read(cx, "validationMessage")?;
        Ok(this.message(cx))
    }

    fn check_validity<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<bool> {
        let t = this.form_target(cx)?;
        Ok(crate::validity::check_validity(cx, t))
    }

    fn report_validity<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<bool> {
        let t = this.form_target(cx)?;
        Ok(crate::validity::report_validity(cx, t))
    }

    fn labels<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, crate::collections::NodeList>> {
        let t = this.form_read(cx, "labels")?;
        Ok(crate::collections::NodeList::labels_of(cx, t))
    }

    fn states<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, CustomStateSet> {
        if let Some(s) = this.states.get(cx) {
            return s;
        }
        let s = Gc::new(
            cx,
            CustomStateSet { wrapper: WrapperSlot::new(), target: Member::empty(), list: GcCell::new(Vec::new()) },
        );
        s.target.set(cx, this.target.get(cx));
        this.states.set(cx, Some(s));
        s
    }

    fn shadow_root<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        let t = this.target.get(cx)?;
        ce::internals_shadow_root(cx, t)
    }

    aria_members!();
}

impl CustomStateSet {
    /// Набор записан: `:state()` — вход стиля элемента.
    fn changed<'s>(&self, cx: &mut Scope<'s, '_>) {
        let edit = crate::node::bump_version();
        match self.target.get(cx) {
            Some(el) => crate::rendering::element_state_changed(cx, el, edit),
            None => edit.silent("набор состояний без элемента"),
        }
    }
}

impl CustomStateSetMethods<Dom> for CustomStateSet {
    fn size<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        this.list.with(cx, |l| u32::try_from(l.len()).unwrap_or(u32::MAX))
    }

    fn has<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> bool {
        this.list.with(cx, |l| l.contains(&value))
    }

    fn add<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        this.list.with(cx, |l| {
            if !l.contains(&value) {
                l.push(value);
            }
        });
        this.changed(cx);
        Ok(())
    }

    fn delete<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> bool {
        let found = this.list.with(cx, |l| {
            let n = l.len();
            l.retain(|x| *x != value);
            l.len() != n
        });
        this.changed(cx);
        found
    }

    fn clear<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        this.list.with(cx, Vec::clear);
        this.changed(cx);
    }

    fn iter_value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<String> {
        this.list.with(cx, |v| v.get(index as usize).cloned())
    }
}
