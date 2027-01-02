//! Запросы объектов контекста: `bufferSubData`, `getBufferParameter`, `getTexParameter`,
//! `getFramebufferAttachmentParameter`, `getUniform`, `getVertexAttrib`… Правила — Blink
//! (`webgl_rendering_context_base.cc`, `webgl2_rendering_context_base.cc`); значения — `untra-webgl`.

use super::gl2::buffers;
use super::*;

/// Привязка буфера атрибута `index` у массива вершин (Blink `array_buffer_list_`): блока текстур с
/// таким номером не бывает, с [`texture_key`] не пересекается.
fn attrib_key(index: u32) -> u32 {
    0xFFFF_0000 | (index & 0xFFFF)
}

/// Ключ — состояние массива вершин, а не контекста.
fn is_vertex_array_key(key: u32) -> bool {
    key == ELEMENT_ARRAY_BUFFER || key >= attrib_key(0)
}

const DEPTH_ATTACHMENT: u32 = 0x8D00;
const STENCIL_ATTACHMENT: u32 = 0x8D20;
const DEPTH_STENCIL_ATTACHMENT: u32 = 0x821A;
const ATTACHMENT_OBJECT_NAME: u32 = 0x8CD1;
const ATTRIB_BUFFER_BINDING: u32 = 0x889F;

impl GlObject {
    fn es3(&self) -> bool {
        self.version() == Some(wg::Version::WebGl2)
    }

    /// `ValidateBufferDataTarget`: неверная цель — `INVALID_ENUM`, буфера у неё нет или он стоит и в индексной
    /// привязке transform feedback, и в другой точке — `INVALID_OPERATION`.
    pub(super) fn bound_buffer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32) -> Option<Gc<'s, GlObject>> {
        if this.lost() || !this.gl(|g| g.valid_buffer_target(target)) {
            return None;
        }
        let holder = if target == ELEMENT_ARRAY_BUFFER { Self::vertex_array_holder(this, cx) } else { this };
        let bound = holder.binding(cx, target);
        let bound = bound.filter(|&o| !Self::feedback_conflict(this, cx, o));
        if bound.is_none() {
            this.synthesize(wg::consts::INVALID_OPERATION);
        }
        bound
    }

    /// Атрибуты смотрятся только у привязанного массива вершин.
    fn feedback_conflict<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, o: Gc<'s, GlObject>) -> bool {
        this.holds(cx, o, buffers::is_feedback_key)
            && (this.holds(cx, o, |k| !is_vertex_array_key(k) && !buffers::is_feedback_key(k) && k != buffers::TRANSFORM_FEEDBACK_BUFFER)
                || Self::vertex_array_holder(this, cx).holds(cx, o, is_vertex_array_key))
    }

    pub(super) fn sub_data<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, offset: i64, data: JsBuffer<'s>) {
        if Self::bound_buffer(this, cx, target).is_some() {
            let bytes = data.to_vec(cx);
            this.gl(|g| g.buffer_sub_data(target, offset, &bytes));
        }
    }

    /// WebGL2 `bufferSubData(…, srcOffset, length)`: вне источника — `INVALID_VALUE` раньше остального.
    pub(super) fn sub_data_range<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        target: u32,
        offset: i64,
        data: JsBuffer<'s>,
        (src_offset, length): (i64, u32),
    ) {
        if this.lost() {
            return;
        }
        let size = data.kind().element_size();
        let bytes = data.to_vec(cx);
        let Some(range) = source_range(bytes.len(), size, src_offset, length) else {
            this.synthesize(wg::consts::INVALID_VALUE);
            return;
        };
        if Self::bound_buffer(this, cx, target).is_some() {
            this.gl(|g| g.buffer_sub_data(target, offset, &bytes[range]));
        }
    }

    pub(super) fn buffer_parameter<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, pname: u32) -> JsValue<'s> {
        let v = this.gl(|g| Some(g.buffer_parameter(target, pname))).unwrap_or(wg::Value::Null);
        Self::value(cx, v)
    }

    pub(super) fn renderbuffer_parameter<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, pname: u32) -> JsValue<'s> {
        let v = this.gl(|g| Some(g.renderbuffer_parameter(target, pname))).unwrap_or(wg::Value::Null);
        Self::value(cx, v)
    }

    pub(super) fn tex_parameter<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, pname: u32) -> JsValue<'s> {
        if this.lost() || !this.gl(|g| g.valid_texture_target(target)) {
            return JsValue::null(cx);
        }
        if this.binding(cx, texture_key(this.tag.get(), target)).is_none() {
            this.synthesize(wg::consts::INVALID_OPERATION);
            return JsValue::null(cx);
        }
        let v = this.gl(|g| Some(g.tex_parameter(target, pname))).unwrap_or(wg::Value::Null);
        Self::value(cx, v)
    }

    /// Буфер кадра, привязанный к `target`.
    fn bound_framebuffer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32) -> Option<Gc<'s, GlObject>> {
        this.binding(cx, if target == READ_FRAMEBUFFER_KEY { READ_FRAMEBUFFER_KEY } else { FRAMEBUFFER_KEY })
    }

    /// `SetAttachmentForBoundFramebuffer`: вложение запоминает буфер кадра. WebGL2 раскладывает
    /// `DEPTH_STENCIL_ATTACHMENT` на глубину и трафарет, WebGL1 держит отдельно.
    pub(super) fn attach_to_framebuffer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, attachment: u32, o: Option<Gc<'s, GlObject>>) {
        let Some(fb) = Self::bound_framebuffer(this, cx, target) else { return };
        if this.es3() && attachment == DEPTH_STENCIL_ATTACHMENT {
            fb.set_binding(cx, DEPTH_ATTACHMENT, o);
            fb.set_binding(cx, STENCIL_ATTACHMENT, o);
        } else {
            fb.set_binding(cx, attachment, o);
        }
    }

    pub(super) fn attach_texture<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        (target, attachment, textarget): (u32, u32, u32),
        t: Option<Gc<'s, GlObject>>,
        level: i32,
    ) {
        if this.lost() || !this.gl(|g| g.valid_attachment(target, attachment)) {
            return;
        }
        let Some(t) = Self::bindable(this, cx, t) else { return };
        Self::attach_to_framebuffer(this, cx, target, attachment, t);
        let name = t.and_then(|o| o.texture());
        this.gl(|g| g.framebuffer_texture_2d(target, attachment, textarget, name, level));
    }

    /// `framebufferRenderbuffer`: цель не `RENDERBUFFER` — `INVALID_ENUM`, ни разу не привязанный
    /// рендербуфер — `INVALID_OPERATION`.
    pub(super) fn attach_renderbuffer<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        (target, attachment, rb_target): (u32, u32, u32),
        r: Option<Gc<'s, GlObject>>,
    ) {
        if this.lost() || !this.gl(|g| g.valid_attachment(target, attachment)) {
            return;
        }
        if rb_target != RENDERBUFFER_KEY {
            this.synthesize(wg::consts::INVALID_ENUM);
            return;
        }
        let Some(r) = Self::bindable(this, cx, r) else { return };
        if r.is_some_and(|o| o.tag.get() == 0) {
            this.synthesize(wg::consts::INVALID_OPERATION);
            return;
        }
        Self::attach_to_framebuffer(this, cx, target, attachment, r);
        let name = r.and_then(|o| o.renderbuffer());
        this.gl(|g| g.framebuffer_renderbuffer(target, attachment, rb_target, name));
    }

    /// Удаление текстуры или рендербуфера: снять с привязок контекста и вложений привязанных буферов
    /// кадра (`RemoveAttachmentFromBoundFramebuffer`; в GL это делает само удаление). У непривязанных
    /// буферов кадра вложение остаётся.
    pub(super) fn forget_image<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, o: Gc<'s, GlObject>) {
        this.unbind_everywhere(cx, o);
        for key in [FRAMEBUFFER_KEY, READ_FRAMEBUFFER_KEY] {
            if let Some(fb) = this.binding(cx, key) {
                fb.unbind_everywhere(cx, o);
            }
        }
    }

    /// Привязка буфера к текущему массиву вершин (`SetArrayBufferForAttrib`, `SetElementArrayBuffer`): массив
    /// держит буфер, отмеченный к удалению прежний без других держателей удаляется.
    pub(super) fn hold_buffer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, key: u32, buffer: Option<Gc<'s, GlObject>>) {
        let holder = Self::vertex_array_holder(this, cx);
        let old = holder.binding(cx, key);
        if let Some(b) = buffer {
            b.attachments.set(b.attachments.get() + 1);
        }
        holder.set_binding(cx, key, buffer);
        if let Some(old) = old {
            Self::on_detached(this, cx, old);
        }
    }

    /// Удаление буфера (`RemoveBoundBuffer`): снять с привязок контекста и текущего массива вершин; другие массивы
    /// вершин, в том числе массив по умолчанию, держат его дальше (`WebGLVertexArrayObjectBase::UnbindBuffer`).
    pub(super) fn forget_buffer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, o: Gc<'s, GlObject>) {
        this.unbind_where(cx, o, |key| !is_vertex_array_key(key));
        if let Kind::Buffer(n) = o.kind {
            this.gl(|g| g.forget_attrib_buffer(n));
        }
        let holder = Self::vertex_array_holder(this, cx);
        for _ in 0..holder.unbind_where(cx, o, is_vertex_array_key) {
            Self::on_detached(this, cx, o);
        }
    }

    /// Спорят ли вложения глубины и трафарета привязанного буфера кадра WebGL1
    /// (`CommitWebGL1DepthStencilIfConsistent`: больше одного из трёх).
    pub(super) fn note_depth_stencil<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let fb = if this.es3() { None } else { this.binding(cx, FRAMEBUFFER_KEY) };
        let conflict = fb.is_some_and(|fb| {
            [DEPTH_ATTACHMENT, STENCIL_ATTACHMENT, DEPTH_STENCIL_ATTACHMENT].into_iter().filter(|&a| fb.binding(cx, a).is_some()).count() > 1
        });
        this.gl(|g| g.set_depth_stencil_conflict(conflict));
    }

    pub(super) fn attachment_parameter<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, attachment: u32, pname: u32) -> JsValue<'s> {
        if this.lost() {
            return JsValue::null(cx);
        }
        let fb = Self::bound_framebuffer(this, cx, target);
        let (object, same) = match fb {
            Some(fb) if this.es3() && attachment == DEPTH_STENCIL_ATTACHMENT => {
                let (d, s) = (fb.binding(cx, DEPTH_ATTACHMENT), fb.binding(cx, STENCIL_ATTACHMENT));
                let same = match (d, s) {
                    (Some(d), Some(s)) => Gc::ptr_eq(d, s),
                    (d, s) => d.is_none() && s.is_none(),
                };
                (d, same)
            }
            Some(fb) => (fb.binding(cx, attachment), true),
            None => (None, true),
        };
        if !this.gl(|g| g.valid_attachment_query(target, attachment, same)) {
            return JsValue::null(cx);
        }
        if let Some(o) = object
            && pname == ATTACHMENT_OBJECT_NAME
        {
            return untra_js::to_js(cx, o).into();
        }
        let attached = match object.as_ref().map(|o| &o.kind) {
            Some(Kind::Texture(_)) => wg::Attached::Texture,
            Some(_) => wg::Attached::Renderbuffer,
            None => wg::Attached::None,
        };
        let v = this.gl(|g| Some(g.attachment_parameter(target, attachment, pname, attached))).unwrap_or(wg::Value::Null);
        Self::value(cx, v)
    }

    pub(super) fn shader_source_text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, shader: Gc<'s, GlObject>) -> Option<String> {
        let s = Self::shader(this, cx, shader)?;
        Some(this.gl(|g| g.shader_source_text(s)))
    }

    /// `getAttachedShaders`: вершинный, затем фрагментный.
    pub(super) fn attached_shaders<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, program: Gc<'s, GlObject>) -> Option<Vec<untra_js::AnyGc<'s>>> {
        Self::program(this, cx, program)?;
        Some([wg::consts::VERTEX_SHADER, wg::consts::FRAGMENT_SHADER].into_iter().filter_map(|slot| program.binding(cx, slot)).map(untra_js::AnyGc::from).collect())
    }

    /// `getUniform`: место не этой программы или прежней её компоновки — `INVALID_OPERATION`.
    pub(super) fn uniform_value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, program: Gc<'s, GlObject>, loc: Gc<'s, GlObject>) -> JsValue<'s> {
        let Some(p) = Self::program(this, cx, program) else { return JsValue::null(cx) };
        let Kind::UniformLocation(l, link) = loc.kind else { return JsValue::null(cx) };
        if link != program.tag.get() || !loc.binding(cx, PROGRAM_KEY).is_some_and(|o| Gc::ptr_eq(o, program)) {
            this.synthesize(wg::consts::INVALID_OPERATION);
            return JsValue::null(cx);
        }
        let v = this.gl(|g| Some(g.uniform(p, l))).unwrap_or(wg::Value::Null);
        Self::value(cx, v)
    }

    /// `getVertexAttrib`: `VERTEX_ATTRIB_ARRAY_BUFFER_BINDING` — буфер, заданный `vertexAttribPointer`.
    pub(super) fn vertex_attrib<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32, pname: u32) -> JsValue<'s> {
        if this.lost() || !this.gl(|g| g.valid_attrib_index(index)) {
            return JsValue::null(cx);
        }
        if pname == ATTRIB_BUFFER_BINDING {
            return match Self::vertex_array_holder(this, cx).binding(cx, attrib_key(index)) {
                Some(o) => untra_js::to_js(cx, o).into(),
                None => JsValue::null(cx),
            };
        }
        let v = this.gl(|g| Some(g.vertex_attrib_parameter(index, pname))).unwrap_or(wg::Value::Null);
        Self::value(cx, v)
    }

    /// `vertexAttribPointer` до GL: номер вне предела — `INVALID_VALUE`, смещение — `fit_int32`;
    /// смещение без `ARRAY_BUFFER` — `INVALID_OPERATION`. Буфер атрибута запоминает текущий массив вершин.
    pub(super) fn attrib_pointer<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        index: u32,
        (size, ty, normalized, stride): (i32, u32, bool, i32),
        offset: i64,
    ) {
        Self::attrib_pointer_with(this, cx, index, offset, |g, at| g.vertex_attrib_pointer(index, size, ty, normalized, stride, at));
    }

    /// Проверки и буфер атрибута, общие с `vertexAttribIPointer`; `set` — сам вызов.
    pub(super) fn attrib_pointer_with<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32, offset: i64, set: impl FnOnce(&mut wg::Context, u32)) {
        if this.lost() || !this.gl(|g| g.valid_attrib_index(index)) {
            return;
        }
        let Some(at) = this.gl(|g| g.fit_int32(offset)) else { return };
        let buffer = this.binding(cx, wg::consts::ARRAY_BUFFER);
        if buffer.is_none() && at != 0 {
            this.synthesize(wg::consts::INVALID_OPERATION);
            return;
        }
        Self::hold_buffer(this, cx, attrib_key(index), buffer);
        this.gl(|g| set(g, at as u32));
    }

    pub(super) fn attrib_values(&self, index: u32, n: usize, v: &[f32]) {
        self.gl(|g| g.vertex_attrib(index, n, v));
    }
}

/// Байты `[srcOffset, srcOffset + length)` источника в элементах размера `size` (`length` 0 — до конца);
/// `None` — вне источника (`ValidateSubSourceAndGetData`).
pub(super) fn source_range(len: usize, size: usize, offset: i64, length: u32) -> Option<std::ops::Range<usize>> {
    let start = usize::try_from(offset).ok()?.checked_mul(size).filter(|&s| s <= len)?;
    let end = if length == 0 { len } else { (length as usize).checked_mul(size)?.checked_add(start)? };
    (end <= len).then_some(start..end)
}
