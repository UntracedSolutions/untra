//! Geometry Interfaces §2 «DOMRectReadOnly», «DOMRect» и CSSOM View «DOMRectList» (Blink
//! `DOMRectReadOnly`, `DOMRect`, `DOMRectList`): прямоугольники `getBoundingClientRect` и
//! `getClientRects`. Один тип Rust на оба интерфейса прямоугольника: `mutable` — `DOMRect`.

use crate::Dom;
use untra_bindings::{DOMRectInit, DOMRectListMethods, DOMRectMethods, DOMRectReadOnlyMethods};
use untra_js::{Fallible, Gc, GcCell, JsObject, JsValue, MemberVec, Scope, Trace, Wrappable, WrapperSlot};

#[derive(Trace)]
pub struct DomRect {
    wrapper: WrapperSlot,
    /// `DOMRect` (изменяемый), иначе `DOMRectReadOnly`.
    #[no_trace]
    mutable: bool,
    /// `x`, `y`, `width`, `height`.
    #[no_trace]
    v: GcCell<[f64; 4]>,
}

impl DomRect {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, mutable: bool, v: [f64; 4]) -> Gc<'s, DomRect> {
        Gc::new(
            cx,
            DomRect {
                wrapper: WrapperSlot::new(),
                mutable,
                v: GcCell::new(v),
            },
        )
    }

    fn get(&self, cx: &mut Scope<'_, '_>, i: usize) -> f64 {
        self.v.get(cx)[i]
    }

    fn set(&self, cx: &mut Scope<'_, '_>, i: usize, value: f64) {
        let mut v = self.v.get(cx);
        v[i] = value;
        self.v.set(cx, v);
    }

    /// Geometry §2.1: `top` = min(y, y + height) и т. п. (Blink `DOMRectReadOnly::top` —
    /// `geometry_util::NanSafeMin`/`NanSafeMax`): NaN в любом операнде — NaN, как `Math.min`.
    fn min_max(a: f64, b: f64, max: bool) -> f64 {
        let s = a + b;
        if a.is_nan() || s.is_nan() {
            f64::NAN
        } else if max {
            a.max(s)
        } else {
            a.min(s)
        }
    }
}

impl Wrappable for DomRect {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        if self.mutable {
            "DOMRect"
        } else {
            "DOMRectReadOnly"
        }
    }
}

/// `x`, `y`, `width`, `height` прямоугольника раскладки в CSS px.
pub(crate) fn rect_values(r: untra_layout::PhysicalRect) -> [f64; 4] {
    [r.offset.left.to_f64(), r.offset.top.to_f64(), r.size.width.to_f64(), r.size.height.to_f64()]
}

fn from_init(other: &DOMRectInit) -> [f64; 4] {
    [other.x, other.y, other.width, other.height]
}

/// HTML «serializable objects», Geometry §2.4: четыре числа в порядке `x`, `y`, `width`,
/// `height` (интерфейс — имя обёртки).
fn serialize(v: [f64; 4]) -> Vec<u8> {
    v.iter().flat_map(|f| f.to_le_bytes()).collect()
}

fn deserialize(data: &[u8]) -> Option<[f64; 4]> {
    let (chunks, rest) = data.as_chunks::<8>();
    if chunks.len() != 4 || !rest.is_empty() {
        return None;
    }
    let mut v = [0.0; 4];
    for (d, c) in v.iter_mut().zip(chunks) {
        *d = f64::from_le_bytes(*c);
    }
    Some(v)
}

impl DOMRectReadOnlyMethods<Dom> for DomRect {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, x: f64, y: f64, width: f64, height: f64) -> Fallible<Gc<'s, Self>> {
        Ok(DomRect::new(cx, false, [x, y, width, height]))
    }
    fn from_rect<'s>(cx: &mut Scope<'s, '_>, other: DOMRectInit) -> Gc<'s, Self> {
        DomRect::new(cx, false, from_init(&other))
    }
    fn x<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        this.get(cx, 0)
    }
    fn y<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        this.get(cx, 1)
    }
    fn width<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        this.get(cx, 2)
    }
    fn height<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        this.get(cx, 3)
    }
    fn top<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        let v = this.v.get(cx);
        DomRect::min_max(v[1], v[3], false)
    }
    fn right<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        let v = this.v.get(cx);
        DomRect::min_max(v[0], v[2], true)
    }
    fn bottom<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        let v = this.v.get(cx);
        DomRect::min_max(v[1], v[3], true)
    }
    fn left<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        let v = this.v.get(cx);
        DomRect::min_max(v[0], v[2], false)
    }
    /// WebIDL «default toJSON steps»: атрибуты в порядке IDL.
    fn to_json<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsObject<'s> {
        let o = JsObject::object(cx);
        let names = ["x", "y", "width", "height", "top", "right", "bottom", "left"];
        let v = this.v.get(cx);
        let vals = [
            v[0],
            v[1],
            v[2],
            v[3],
            Self::top(this, cx),
            Self::right(this, cx),
            Self::bottom(this, cx),
            Self::left(this, cx),
        ];
        for (k, v) in names.into_iter().zip(vals) {
            let v = JsValue::number(cx, v);
            let _ = o.create_data_property(cx, k, v);
        }
        o
    }
    fn serialization_steps<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<u8> {
        serialize(this.v.get(cx))
    }
    fn deserialization_steps<'s>(cx: &mut Scope<'s, '_>, data: &[u8]) -> Option<Gc<'s, Self>> {
        Some(DomRect::new(cx, false, deserialize(data)?))
    }
}

impl DOMRectMethods<Dom> for DomRect {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, x: f64, y: f64, width: f64, height: f64) -> Fallible<Gc<'s, Self>> {
        Ok(DomRect::new(cx, true, [x, y, width, height]))
    }
    fn from_rect<'s>(cx: &mut Scope<'s, '_>, other: DOMRectInit) -> Gc<'s, Self> {
        DomRect::new(cx, true, from_init(&other))
    }
    fn x<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        this.get(cx, 0)
    }
    fn set_x<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: f64) {
        this.set(cx, 0, value);
    }
    fn y<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        this.get(cx, 1)
    }
    fn set_y<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: f64) {
        this.set(cx, 1, value);
    }
    fn width<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        this.get(cx, 2)
    }
    fn set_width<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: f64) {
        this.set(cx, 2, value);
    }
    fn height<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        this.get(cx, 3)
    }
    fn set_height<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: f64) {
        this.set(cx, 3, value);
    }
    fn serialization_steps<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<u8> {
        serialize(this.v.get(cx))
    }
    fn deserialization_steps<'s>(cx: &mut Scope<'s, '_>, data: &[u8]) -> Option<Gc<'s, Self>> {
        Some(DomRect::new(cx, true, deserialize(data)?))
    }
}

/// `DOMRectList` (CSSOM View §6.1): неизменяемый список `DOMRect`.
#[derive(Trace)]
pub struct DomRectList {
    wrapper: WrapperSlot,
    items: MemberVec<DomRect>,
}

impl DomRectList {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, rects: &[[f64; 4]]) -> Gc<'s, DomRectList> {
        let l = Gc::new(
            cx,
            DomRectList {
                wrapper: WrapperSlot::new(),
                items: MemberVec::new(),
            },
        );
        for &v in rects {
            let r = DomRect::new(cx, true, v);
            l.items.push(cx, r);
        }
        l
    }
}

impl Wrappable for DomRectList {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "DOMRectList"
    }
}

impl DOMRectListMethods<Dom> for DomRectList {
    fn length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        u32::try_from(this.items.len(cx)).unwrap_or(u32::MAX)
    }
    fn item<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<Gc<'s, DomRect>> {
        this.items.get(cx, index as usize)
    }
}
