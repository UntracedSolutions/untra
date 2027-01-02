//! Рисование WebGL 2: целые uniform и атрибуты, экземпляры, `drawBuffers`, `clearBuffer*`.

use super::super::*;

macro_rules! gl2_draw {
    () => {
        fn get_frag_data_location<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, program: Gc<'s, GlObject>, name: String) -> i32 {
            match GlObject::program(this, cx, program) {
                Some(p) => this.gl(|g| g.frag_data_location(p, &name)),
                None => -1,
            }
        }
        fn uniform1ui<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, x: u32) {
            GlObject::uniform_u(this, cx, l, 1, &[x]);
        }
        fn uniform2ui<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, x: u32, y: u32) {
            GlObject::uniform_u(this, cx, l, 2, &[x, y]);
        }
        fn uniform3ui<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, x: u32, y: u32, z: u32) {
            GlObject::uniform_u(this, cx, l, 3, &[x, y, z]);
        }
        fn uniform4ui<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, x: u32, y: u32, z: u32, w: u32) {
            GlObject::uniform_u(this, cx, l, 4, &[x, y, z, w]);
        }
        fn uniform1uiv<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, v: SequenceUnsignedLongOrUint32Array<'s>, o: u32, n: u32) {
            GlObject::uniform_uv(this, cx, l, 1, v, (o, n));
        }
        fn uniform2uiv<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, v: SequenceUnsignedLongOrUint32Array<'s>, o: u32, n: u32) {
            GlObject::uniform_uv(this, cx, l, 2, v, (o, n));
        }
        fn uniform3uiv<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, v: SequenceUnsignedLongOrUint32Array<'s>, o: u32, n: u32) {
            GlObject::uniform_uv(this, cx, l, 3, v, (o, n));
        }
        fn uniform4uiv<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, v: SequenceUnsignedLongOrUint32Array<'s>, o: u32, n: u32) {
            GlObject::uniform_uv(this, cx, l, 4, v, (o, n));
        }
        fn uniform_matrix2x3fv<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, t: bool, v: Float32ArrayOrSequenceUnrestrictedFloat<'s>, o: u32, n: u32) {
            GlObject::uniform_fv2(this, cx, l, wg::UniformKind::Rect(2, 3), t, v, (o, n));
        }
        fn uniform_matrix3x2fv<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, t: bool, v: Float32ArrayOrSequenceUnrestrictedFloat<'s>, o: u32, n: u32) {
            GlObject::uniform_fv2(this, cx, l, wg::UniformKind::Rect(3, 2), t, v, (o, n));
        }
        fn uniform_matrix2x4fv<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, t: bool, v: Float32ArrayOrSequenceUnrestrictedFloat<'s>, o: u32, n: u32) {
            GlObject::uniform_fv2(this, cx, l, wg::UniformKind::Rect(2, 4), t, v, (o, n));
        }
        fn uniform_matrix4x2fv<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, t: bool, v: Float32ArrayOrSequenceUnrestrictedFloat<'s>, o: u32, n: u32) {
            GlObject::uniform_fv2(this, cx, l, wg::UniformKind::Rect(4, 2), t, v, (o, n));
        }
        fn uniform_matrix3x4fv<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, t: bool, v: Float32ArrayOrSequenceUnrestrictedFloat<'s>, o: u32, n: u32) {
            GlObject::uniform_fv2(this, cx, l, wg::UniformKind::Rect(3, 4), t, v, (o, n));
        }
        fn uniform_matrix4x3fv<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, t: bool, v: Float32ArrayOrSequenceUnrestrictedFloat<'s>, o: u32, n: u32) {
            GlObject::uniform_fv2(this, cx, l, wg::UniformKind::Rect(4, 3), t, v, (o, n));
        }
        fn vertex_attrib_i4i<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, i: u32, x: i32, y: i32, z: i32, w: i32) {
            this.gl(|g| g.vertex_attrib_i4(i, &[x, y, z, w]));
        }
        fn vertex_attrib_i4iv<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, i: u32, v: Int32ArrayOrSequenceLong<'s>) {
            let v = GlObject::ints(cx, v);
            this.gl(|g| g.vertex_attrib_i4(i, &v));
        }
        fn vertex_attrib_i4ui<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, i: u32, x: u32, y: u32, z: u32, w: u32) {
            this.gl(|g| g.vertex_attrib_i4u(i, &[x, y, z, w]));
        }
        fn vertex_attrib_i4uiv<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, i: u32, v: SequenceUnsignedLongOrUint32Array<'s>) {
            let v = GlObject::uints(cx, v);
            this.gl(|g| g.vertex_attrib_i4u(i, &v));
        }
        fn vertex_attrib_i_pointer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32, size: i32, ty: u32, stride: i32, offset: i64) {
            GlObject::attrib_pointer_with(this, cx, index, offset, |g, at| g.vertex_attrib_i_pointer(index, size, ty, stride, at));
        }
        fn vertex_attrib_divisor<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, index: u32, divisor: u32) {
            this.gl(|g| g.vertex_attrib_divisor_gl2(index, divisor));
        }
        fn draw_arrays_instanced<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, mode: u32, first: i32, count: i32, instances: i32) {
            this.gl(|g| g.draw_arrays_instanced_gl2(mode, first, count, instances));
            GlObject::drew(this, cx);
        }
        fn draw_elements_instanced<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, mode: u32, count: i32, ty: u32, offset: i64, instances: i32) {
            this.gl(|g| g.draw_elements_instanced_gl2(mode, count, ty, offset, instances));
            GlObject::drew(this, cx);
        }
        #[allow(clippy::too_many_arguments)]
        fn draw_range_elements<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, mode: u32, start: u32, end: u32, count: i32, ty: u32, offset: i64) {
            this.gl(|g| g.draw_range_elements(mode, (start, end), count, ty, offset));
            GlObject::drew(this, cx);
        }
        fn draw_buffers<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, buffers: Vec<u32>) {
            this.gl(|g| g.draw_buffers_gl2(&buffers));
        }
        fn clear_bufferiv<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, buffer: u32, drawbuffer: i32, v: Int32ArrayOrSequenceLong<'s>, o: u32) {
            let v = GlObject::ints(cx, v);
            this.gl(|g| g.clear_buffer_i(buffer, drawbuffer, &v, o));
        }
        fn clear_bufferuiv<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, buffer: u32, drawbuffer: i32, v: SequenceUnsignedLongOrUint32Array<'s>, o: u32) {
            let v = GlObject::uints(cx, v);
            this.gl(|g| g.clear_buffer_u(buffer, drawbuffer, &v, o));
        }
        fn clear_bufferfv<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, buffer: u32, drawbuffer: i32, v: Float32ArrayOrSequenceUnrestrictedFloat<'s>, o: u32) {
            let v = GlObject::floats(cx, v);
            this.gl(|g| g.clear_buffer_f(buffer, drawbuffer, &v, o));
            GlObject::drew(this, cx);
        }
        fn clear_bufferfi<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, buffer: u32, drawbuffer: i32, depth: f32, stencil: i32) {
            this.gl(|g| g.clear_buffer_fi(buffer, drawbuffer, depth, stencil));
        }
    };
}

impl GlObject {
    pub(in crate::webgl) fn uints<'s>(cx: &mut Scope<'s, '_>, v: SequenceUnsignedLongOrUint32Array<'s>) -> Vec<u32> {
        match v {
            SequenceUnsignedLongOrUint32Array::Uint32Array(b) => b.to_vec(cx).as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect(),
            SequenceUnsignedLongOrUint32Array::SequenceUnsignedLong(v) => v,
        }
    }

    pub(in crate::webgl) fn uniform_u<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, n: usize, v: &[u32]) {
        if let Some(l) = Self::location(this, cx, l) {
            this.gl(|g| g.uniform_u(n, l, v));
        }
    }

    pub(in crate::webgl) fn uniform_uv<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, n: usize, v: SequenceUnsignedLongOrUint32Array<'s>, (o, len): (u32, u32)) {
        let v = Self::uints(cx, v);
        if let Some((l, v)) = Self::uniform_slice(this, cx, l, v, (o, len)) {
            this.gl(|g| g.uniform_u(n, l, &v));
        }
    }

    /// `ValidateUniformMatrixParameters` до кратности: пустой массив — `INVALID_VALUE` даже без места, затем место,
    /// затем вырезка `srcOffset`/`srcLength`.
    pub(in crate::webgl) fn uniform_slice<'s, T: Copy>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, l: Option<Gc<'s, GlObject>>, v: Vec<T>, (o, len): (u32, u32)) -> Option<(i32, Vec<T>)> {
        if this.lost() {
            return None;
        }
        if v.is_empty() {
            this.synthesize(wg::consts::INVALID_VALUE);
            return None;
        }
        let l = Self::location(this, cx, l)?;
        Some((l, this.sub(v, o, len)?))
    }
}
