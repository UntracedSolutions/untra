//! Методы объектов расширений (`getExtension`): Blink `webgl_multi_draw.cc`, `webgl_draw_buffers.cc`… Проверки и
//! вызовы GL — `untra-webgl`; объект расширения держит свой контекст (`owner`), без него вызов — без действия.

use super::*;

/// Массив `Int32List` с начальным смещением в нём.
type List<'s> = (Int32ArrayOrSequenceLong<'s>, u32);

impl GlObject {
    /// `f` над контекстом ANGLE объекта расширения; затем — заказ кадра, если рисовали в буфер.
    fn ext_draw<'s, R: Default>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, f: impl FnOnce(&mut wg::Context) -> R) {
        if let Some(c) = this.owner.get(cx) {
            GlObject::note_depth_stencil(c, cx);
            c.gl(f);
            GlObject::drew(c, cx);
        }
    }

    fn ext_gl<'s, R: Default>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, f: impl FnOnce(&mut wg::Context) -> R) -> R {
        this.owner.get(cx).map(|c| c.gl(f)).unwrap_or_default()
    }
}

impl untra_bindings::ANGLEInstancedArraysMethods<Dom> for GlObject {
    fn draw_arrays_instanced_angle<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, mode: u32, first: i32, count: i32, instances: i32) {
        Self::ext_draw(this, cx, |g| g.draw_arrays_instanced(mode, first, count, instances));
    }
    fn draw_elements_instanced_angle<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, mode: u32, count: i32, ty: u32, offset: i64, instances: i32) {
        Self::ext_draw(this, cx, |g| g.draw_elements_instanced(mode, count, ty, offset, instances));
    }
    fn vertex_attrib_divisor_angle<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32, divisor: i32) {
        Self::ext_gl(this, cx, |g| g.vertex_attrib_divisor(index, divisor as u32));
    }
}

impl untra_bindings::EXTClipControlMethods<Dom> for GlObject {
    fn clip_control_ext<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, origin: u32, depth: u32) {
        Self::ext_gl(this, cx, |g| g.clip_control(origin, depth));
    }
}

impl untra_bindings::EXTPolygonOffsetClampMethods<Dom> for GlObject {
    fn polygon_offset_clamp_ext<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, factor: f32, units: f32, clamp: f32) {
        Self::ext_gl(this, cx, |g| g.polygon_offset_clamp(factor, units, clamp));
    }
}

impl untra_bindings::WebGLCompressedTextureASTCMethods<Dom> for GlObject {
    fn get_supported_profiles<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<String> {
        Self::ext_gl(this, cx, |g| if g.is_context_lost() { Vec::new() } else { g.astc_profiles() })
    }
}

impl untra_bindings::WebGLDebugShadersMethods<Dom> for GlObject {
    /// Потерянный контекст — `null`, негодный шейдер — ошибка и пустая строка.
    fn get_translated_shader_source<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, shader: Gc<'s, GlObject>) -> Option<String> {
        let c = this.owner.get(cx).filter(|c| !c.lost())?;
        Some(Self::shader(c, cx, shader).map(|s| c.gl(|g| g.translated_shader_source(s))).unwrap_or_default())
    }
}

impl untra_bindings::WebGLDrawBuffersMethods<Dom> for GlObject {
    fn draw_buffers_webgl<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, buffers: Vec<u32>) {
        Self::ext_gl(this, cx, |g| g.draw_buffers(&buffers));
    }
}

impl untra_bindings::WebGLPolygonModeMethods<Dom> for GlObject {
    fn polygon_mode_webgl<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, face: u32, mode: u32) {
        Self::ext_gl(this, cx, |g| g.polygon_mode(face, mode));
    }
}

impl GlObject {
    fn multi_arrays<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, mode: u32, firsts: List<'s>, counts: List<'s>, instances: Option<List<'s>>, n: i32) {
        let (f, c) = (Self::ints(cx, firsts.0), Self::ints(cx, counts.0));
        let i = instances.map(|(v, at)| (Self::ints(cx, v), at));
        let i = i.as_ref().map(|(v, at)| (v.as_slice(), *at));
        Self::ext_draw(this, cx, |g| g.multi_draw_arrays(mode, (&f, firsts.1), (&c, counts.1), i, n));
    }

    #[allow(clippy::too_many_arguments)]
    fn multi_elements<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, mode: u32, counts: List<'s>, ty: u32, offsets: List<'s>, instances: Option<List<'s>>, n: i32) {
        let (c, o) = (Self::ints(cx, counts.0), Self::ints(cx, offsets.0));
        let i = instances.map(|(v, at)| (Self::ints(cx, v), at));
        let i = i.as_ref().map(|(v, at)| (v.as_slice(), *at));
        Self::ext_draw(this, cx, |g| g.multi_draw_elements(mode, (&c, counts.1), ty, (&o, offsets.1), i, n));
    }
}

#[allow(clippy::too_many_arguments)]
impl untra_bindings::WebGLMultiDrawMethods<Dom> for GlObject {
    fn multi_draw_arrays_webgl<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        mode: u32,
        firsts: Int32ArrayOrSequenceLong<'s>,
        firsts_at: u32,
        counts: Int32ArrayOrSequenceLong<'s>,
        counts_at: u32,
        n: i32,
    ) {
        Self::multi_arrays(this, cx, mode, (firsts, firsts_at), (counts, counts_at), None, n);
    }
    fn multi_draw_elements_webgl<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        mode: u32,
        counts: Int32ArrayOrSequenceLong<'s>,
        counts_at: u32,
        ty: u32,
        offsets: Int32ArrayOrSequenceLong<'s>,
        offsets_at: u32,
        n: i32,
    ) {
        Self::multi_elements(this, cx, mode, (counts, counts_at), ty, (offsets, offsets_at), None, n);
    }
    fn multi_draw_arrays_instanced_webgl<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        mode: u32,
        firsts: Int32ArrayOrSequenceLong<'s>,
        firsts_at: u32,
        counts: Int32ArrayOrSequenceLong<'s>,
        counts_at: u32,
        instances: Int32ArrayOrSequenceLong<'s>,
        instances_at: u32,
        n: i32,
    ) {
        Self::multi_arrays(this, cx, mode, (firsts, firsts_at), (counts, counts_at), Some((instances, instances_at)), n);
    }
    fn multi_draw_elements_instanced_webgl<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        mode: u32,
        counts: Int32ArrayOrSequenceLong<'s>,
        counts_at: u32,
        ty: u32,
        offsets: Int32ArrayOrSequenceLong<'s>,
        offsets_at: u32,
        instances: Int32ArrayOrSequenceLong<'s>,
        instances_at: u32,
        n: i32,
    ) {
        Self::multi_elements(this, cx, mode, (counts, counts_at), ty, (offsets, offsets_at), Some((instances, instances_at)), n);
    }
}
