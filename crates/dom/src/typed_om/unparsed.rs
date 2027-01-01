// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/css/cssom/):
//   css_unparsed_value.cc, css_style_variable_reference_value.cc

//! `CSSUnparsedValue` и `CSSVariableReferenceValue`.

use super::{Data, StyleValue};
use crate::Dom;
use untra_bindings::{CSSUnparsedValueMethods, CSSVariableReferenceValueMethods, CSSVariableReferenceValueOrString};
use untra_css::{self as css, Segment, Value};
use untra_js::{Error, Fallible, Gc, GcCell, Member, MemberVec, Scope, Trace, Wrappable, WrapperSlot};

/// `CSSUnparsedSegment`.
type SegmentArg<'s> = CSSVariableReferenceValueOrString<'s, Dom>;

/// Пределы сериализации. Страница строит цепочку запасных значений любой глубины, а общее
/// запасное значение удваивает текст на каждом уровне; за пределом текст пуст, как у цикла.
const MAX_DEPTH: usize = 1024;
const MAX_TEXT: usize = 1 << 26;

/// `CSSVariableReferenceValue`.
#[derive(Trace)]
pub struct VariableReference {
    wrapper: WrapperSlot,
    #[no_trace]
    variable: GcCell<String>,
    fallback: Member<StyleValue>,
}

/// Место в списке `CSSUnparsedValue`: текст или ссылка на переменную.
#[derive(Trace)]
pub(crate) struct SegmentSlot {
    #[no_trace]
    text: GcCell<String>,
    reference: Member<VariableReference>,
}

impl Wrappable for VariableReference {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "CSSVariableReferenceValue"
    }
}

impl VariableReference {
    fn create<'s>(
        cx: &mut Scope<'s, '_>,
        variable: String,
        fallback: Option<Gc<'s, StyleValue>>,
    ) -> Fallible<Gc<'s, VariableReference>> {
        check_name(&variable)?;
        let v = Gc::new(
            cx,
            VariableReference {
                wrapper: WrapperSlot::new(),
                variable: GcCell::new(variable),
                fallback: Member::empty(),
            },
        );
        v.fallback.set(cx, fallback);
        Ok(v)
    }
}

fn check_name(name: &str) -> Fallible<()> {
    if name.starts_with("--") {
        return Ok(());
    }
    Err(Error::Type("Invalid custom property name".into()))
}

impl SegmentSlot {
    fn write<'s>(&self, cx: &mut Scope<'s, '_>, v: SegmentArg<'s>) {
        match v {
            SegmentArg::String(text) => {
                self.text.set(cx, text);
                self.reference.set(cx, None);
            }
            SegmentArg::CSSVariableReferenceValue(r) => {
                self.text.set(cx, String::new());
                self.reference.set(cx, Some(r));
            }
        }
    }
}

impl StyleValue {
    fn segments(&self) -> Option<&MemberVec<SegmentSlot>> {
        match &self.data {
            Data::Unparsed(v) => Some(v),
            _ => None,
        }
    }

    fn push_segment<'s>(&self, cx: &mut Scope<'s, '_>, v: SegmentArg<'s>) {
        if let Some(list) = self.segments() {
            let slot = Gc::new(cx, SegmentSlot { text: GcCell::new(String::new()), reference: Member::empty() });
            slot.write(cx, v);
            list.push(cx, slot);
        }
    }

    /// `CSSUnparsedValue::FromCSSVariableData`.
    pub(crate) fn unparsed_from_text<'s>(cx: &mut Scope<'s, '_>, text: &str) -> Gc<'s, StyleValue> {
        StyleValue::unparsed_from_segments(cx, css::unparsed_segments(text))
    }

    fn unparsed_from_segments<'s>(cx: &mut Scope<'s, '_>, segments: Vec<Segment>) -> Gc<'s, StyleValue> {
        let out = StyleValue::new(cx, Data::Unparsed(MemberVec::new()));
        for segment in segments {
            let v = match segment {
                Segment::Text(text) => SegmentArg::String(text),
                Segment::Var(name, fallback) => {
                    let fallback = fallback.map(|f| StyleValue::unparsed_from_segments(cx, f));
                    match VariableReference::create(cx, name, fallback) {
                        Ok(r) => SegmentArg::CSSVariableReferenceValue(r),
                        Err(_) => break,
                    }
                }
            };
            out.push_segment(cx, v);
        }
        out
    }

    /// `CSSUnparsedValue::toString`; у прочих видов — `None`.
    pub(super) fn unparsed_text(&self, cx: &mut Scope<'_, '_>) -> Option<String> {
        self.segments()?;
        let mut raw = String::new();
        if !self.append_unparsed(cx, 0, &mut raw) {
            return Some(String::new());
        }
        Some(css::serialize_unparsed(&raw))
    }

    /// `AppendUnparsedString`: `false` — цикл (он же превышает предел глубины).
    fn append_unparsed(&self, cx: &mut Scope<'_, '_>, depth: usize, out: &mut String) -> bool {
        let Some(list) = self.segments() else { return true };
        if depth > MAX_DEPTH {
            return false;
        }
        for i in 0..list.len(cx) {
            if i > 0 {
                out.push_str("/**/");
            }
            let Some(slot) = list.get(cx, i) else { continue };
            if let Some(r) = slot.reference.get(cx) {
                out.push_str("var(");
                r.variable.with(cx, |name| css::serialize_identifier(name, out));
                if let Some(fallback) = r.fallback.get(cx) {
                    out.push(',');
                    if !fallback.append_unparsed(cx, depth + 1, out) {
                        return false;
                    }
                }
                out.push(')');
            } else {
                slot.text.with(cx, |t| out.push_str(t));
            }
            if out.len() > MAX_TEXT {
                return false;
            }
        }
        true
    }

    /// `CSSUnparsedValue::ToCSSValue`; допустимость текста проверяет `property_can_take`.
    pub(super) fn unparsed_to_value(&self, cx: &mut Scope<'_, '_>) -> Option<Value> {
        self.unparsed_text(cx).map(Value::Unparsed)
    }
}

impl CSSUnparsedValueMethods<Dom> for StyleValue {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, members: Vec<SegmentArg<'s>>) -> Fallible<Gc<'s, Self>> {
        let out = StyleValue::new(cx, Data::Unparsed(MemberVec::new()));
        for v in members {
            out.push_segment(cx, v);
        }
        Ok(out)
    }
    fn length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        this.segments().map_or(0, |v| v.len(cx) as u32)
    }
}

impl CSSVariableReferenceValueMethods<Dom> for VariableReference {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        variable: String,
        fallback: Option<Gc<'s, StyleValue>>,
    ) -> Fallible<Gc<'s, Self>> {
        VariableReference::create(cx, variable, fallback)
    }
    fn variable<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.variable.with(cx, |v| v.clone())
    }
    fn set_variable<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        check_name(&value)?;
        this.variable.set(cx, value);
        Ok(())
    }
    fn fallback<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, StyleValue>> {
        this.fallback.get(cx)
    }
}
