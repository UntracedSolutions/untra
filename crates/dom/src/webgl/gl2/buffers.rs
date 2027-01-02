//! Буферы WebGL 2: `copyBufferSubData`, `getBufferSubData`, `bindBufferBase/Range`, блоки uniform.

use super::super::*;

const UNIFORM_BUFFER: u32 = 0x8A11;
pub(in crate::webgl) const TRANSFORM_FEEDBACK_BUFFER: u32 = 0x8C8E;

/// Ключ индексной привязки буфера; с `texture_key` и ключами массива вершин не пересекается.
fn indexed_key(target: u32, index: u32) -> u32 {
    (if target == UNIFORM_BUFFER { 0xFFFD_0000 } else { 0xFFFE_0000 }) | (index & 0xFFFF)
}

/// Ключ — индексная привязка transform feedback.
pub(in crate::webgl) fn is_feedback_key(key: u32) -> bool {
    key & 0xFFFF_0000 == indexed_key(TRANSFORM_FEEDBACK_BUFFER, 0)
}

macro_rules! gl2_buffers {
    () => {
        fn copy_buffer_sub_data<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, read: u32, write: u32, read_offset: i64, write_offset: i64, size: i64) {
            GlObject::copy_buffer(this, cx, (read, write), (read_offset, write_offset), size);
        }
        fn get_buffer_sub_data<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, offset: i64, dst: JsBuffer<'s>, dst_offset: i64, length: u32) {
            GlObject::read_buffer(this, cx, target, offset, dst, (dst_offset, length));
        }
        fn bind_buffer_base<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, index: u32, buffer: Option<Gc<'s, GlObject>>) {
            GlObject::bind_indexed(this, cx, target, index, buffer, None);
        }
        fn bind_buffer_range<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, index: u32, buffer: Option<Gc<'s, GlObject>>, offset: i64, size: i64) {
            GlObject::bind_indexed(this, cx, target, index, buffer, Some((offset, size)));
        }
        fn get_indexed_parameter<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, index: u32) -> JsValue<'s> {
            GlObject::indexed_parameter(this, cx, target, index)
        }
        fn get_uniform_indices<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, program: Gc<'s, GlObject>, names: Vec<String>) -> Option<Vec<u32>> {
            let p = GlObject::program(this, cx, program)?;
            Some(this.gl(|g| g.uniform_indices(p, &names)))
        }
        fn get_active_uniforms<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, program: Gc<'s, GlObject>, indices: Vec<u32>, pname: u32) -> JsValue<'s> {
            let values = GlObject::program(this, cx, program).and_then(|p| this.gl(|g| g.active_uniforms(p, &indices, pname)));
            let Some(values) = values else { return JsValue::null(cx) };
            let items: Vec<JsValue<'s>> = values.into_iter().map(|v| GlObject::value(cx, v)).collect();
            JsObject::array(cx, &items).into()
        }
        fn get_uniform_block_index<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, program: Gc<'s, GlObject>, name: String) -> u32 {
            GlObject::program(this, cx, program).map_or(0, |p| this.gl(|g| g.uniform_block_index(p, &name)))
        }
        fn get_active_uniform_block_parameter<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, program: Gc<'s, GlObject>, block: u32, pname: u32) -> JsValue<'s> {
            let v = GlObject::program(this, cx, program).and_then(|p| this.gl(|g| Some(g.uniform_block_parameter(p, block, pname))));
            GlObject::value(cx, v.unwrap_or(wg::Value::Null))
        }
        fn get_active_uniform_block_name<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, program: Gc<'s, GlObject>, block: u32) -> Option<String> {
            let p = GlObject::program(this, cx, program)?;
            this.gl(|g| g.uniform_block_name(p, block))
        }
        fn uniform_block_binding<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, program: Gc<'s, GlObject>, block: u32, binding: u32) {
            if let Some(p) = GlObject::program(this, cx, program) {
                this.gl(|g| g.uniform_block_binding(p, block, binding));
            }
        }
    };
}

impl GlObject {
    /// `copyBufferSubData`: буфер индексов и прочие данные не смешиваются — смотрит на первую цель каждого
    /// буфера; приёмник без неё берёт её у источника.
    pub(in crate::webgl) fn copy_buffer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, targets: (u32, u32), (from, to): (i64, i64), size: i64) {
        if this.lost() {
            return;
        }
        let fit = |v| this.gl(|g| g.fit_int32(v));
        let Some(from) = fit(from) else { return };
        let Some(to) = fit(to) else { return };
        let Some(size) = fit(size) else { return };
        let Some(source) = Self::bound_buffer(this, cx, targets.0) else { return };
        let Some(dest) = Self::bound_buffer(this, cx, targets.1) else { return };
        if !this.gl(|g| g.copy_fits(targets, (from, to), size)) {
            return;
        }
        if (source.tag.get() == ELEMENT_ARRAY_BUFFER) != (dest.tag.get() == ELEMENT_ARRAY_BUFFER) {
            this.synthesize(wg::consts::INVALID_OPERATION);
            return;
        }
        if dest.tag.get() == 0 {
            dest.tag.set(source.tag.get());
        }
        this.gl(|g| g.copy_buffer_sub_data(targets, (from, to), size));
    }

    /// `getBufferSubData`: `dst_offset` и `length` — в элементах приёмника, `length` 0 — до конца.
    pub(in crate::webgl) fn read_buffer<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        target: u32,
        offset: i64,
        dst: JsBuffer<'s>,
        (dst_offset, length): (i64, u32),
    ) {
        if this.lost() {
            return;
        }
        let Some(offset) = this.gl(|g| g.fit_int32(offset)) else { return };
        if Self::bound_buffer(this, cx, target).is_none() {
            return;
        }
        let Some(range) = query::source_range(dst.byte_length(cx), dst.kind().element_size(), dst_offset, length) else {
            this.synthesize(wg::consts::INVALID_VALUE);
            return;
        };
        if this.gl(|g| g.fit_buffer_size(range.len() as i64)).is_none() || range.is_empty() {
            return;
        }
        let bytes = this.gl(|g| g.read_buffer_data(target, offset, range.len()));
        let Some(buffer) = dst.buffer(cx) else { return };
        if let Some(view) = JsBuffer::new_view(cx, BufferKind::Uint8, buffer, dst.byte_offset() + range.start, range.len()) {
            view.write(cx, &bytes);
        }
    }

    /// `bindBufferBase`, с `range` — `bindBufferRange`: меняет и общую привязку цели. Привязки Blink ведёт до
    /// GL: отказ ANGLE (выравнивание, нулевой размер) их не откатывает.
    pub(in crate::webgl) fn bind_indexed<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        target: u32,
        index: u32,
        buffer: Option<Gc<'s, GlObject>>,
        range: Option<(i64, i64)>,
    ) {
        let Some(buffer) = Self::bindable(this, cx, buffer) else { return };
        let range = match range {
            None => None,
            Some((offset, size)) => {
                let Some(offset) = this.gl(|g| g.fit_int32(offset)) else { return };
                let Some(size) = this.gl(|g| g.fit_int32(size)) else { return };
                Some((offset, size))
            }
        };
        if !this.gl(|g| g.valid_indexed_target(target))
            || buffer.is_some_and(|o| !this.buffer_target_ok(&o, target))
            || !this.gl(|g| g.valid_buffer_index(target, index))
        {
            return;
        }
        this.set_binding(cx, indexed_key(target, index), buffer);
        this.set_binding(cx, target, buffer);
        if let Some(o) = buffer
            && o.tag.get() == 0
        {
            o.tag.set(target);
        }
        let name = buffer.and_then(|o| match o.kind {
            Kind::Buffer(b) => Some(b),
            _ => None,
        });
        this.gl(|g| g.bind_buffer_indexed(target, index, name, range));
    }

    pub(in crate::webgl) fn indexed_parameter<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, pname: u32, index: u32) -> JsValue<'s> {
        let target = match pname {
            0x8A28 => UNIFORM_BUFFER,            // UNIFORM_BUFFER_BINDING
            0x8C8F => TRANSFORM_FEEDBACK_BUFFER, // TRANSFORM_FEEDBACK_BUFFER_BINDING
            _ => {
                let v = this.gl(|g| Some(g.indexed_parameter(pname, index))).unwrap_or(wg::Value::Null);
                return Self::value(cx, v);
            }
        };
        if this.lost() || !this.gl(|g| g.buffer_index_declared(target, index)) {
            return JsValue::null(cx);
        }
        match this.binding(cx, indexed_key(target, index)) {
            Some(o) => untra_js::to_js(cx, o).into(),
            None => JsValue::null(cx),
        }
    }
}
