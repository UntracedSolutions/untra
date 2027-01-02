//! Буферы кадра WebGL 2: `blitFramebuffer`, `framebufferTextureLayer`, `invalidate*Framebuffer`, `readBuffer`,
//! `renderbufferStorageMultisample`, `getInternalformatParameter`.

use super::super::*;

macro_rules! gl2_framebuffer {
    () => {
        #[allow(clippy::too_many_arguments)]
        fn blit_framebuffer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, sx0: i32, sy0: i32, sx1: i32, sy1: i32, dx0: i32, dy0: i32, dx1: i32, dy1: i32, mask: u32, filter: u32) {
            this.gl(|g| g.blit_framebuffer([sx0, sy0, sx1, sy1], [dx0, dy0, dx1, dy1], mask, filter));
            GlObject::drew(this, cx);
        }
        fn framebuffer_texture_layer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, attachment: u32, texture: Option<Gc<'s, GlObject>>, level: i32, layer: i32) {
            GlObject::attach_layer(this, cx, (target, attachment), texture, level, layer);
        }
        fn invalidate_framebuffer<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, target: u32, attachments: Vec<u32>) {
            this.gl(|g| g.invalidate_framebuffer(target, &attachments, None));
        }
        #[allow(clippy::too_many_arguments)]
        fn invalidate_sub_framebuffer<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, target: u32, attachments: Vec<u32>, x: i32, y: i32, w: i32, h: i32) {
            this.gl(|g| g.invalidate_framebuffer(target, &attachments, Some([x, y, w, h])));
        }
        fn read_buffer<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, mode: u32) {
            this.gl(|g| g.read_buffer(mode));
        }
        fn renderbuffer_storage_multisample<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, target: u32, samples: i32, internal: u32, w: i32, h: i32) {
            this.gl(|g| g.renderbuffer_storage_multisample(target, samples, internal, w, h));
        }
        fn get_internalformat_parameter<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, internal: u32, pname: u32) -> JsValue<'s> {
            let v = this.gl(|g| Some(g.internal_format_parameter(target, internal, pname)));
            GlObject::value(cx, v.unwrap_or(wg::Value::Null))
        }
    };
}

impl GlObject {
    /// `framebufferTextureLayer`: слой текстуры `TEXTURE_3D` или `TEXTURE_2D_ARRAY` (иначе, в том числе ни разу не
    /// привязанная, — `INVALID_OPERATION`).
    pub(in crate::webgl) fn attach_layer<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        (target, attachment): (u32, u32),
        t: Option<Gc<'s, GlObject>>,
        level: i32,
        layer: i32,
    ) {
        if this.lost() || !this.gl(|g| g.valid_attachment(target, attachment)) {
            return;
        }
        let Some(t) = Self::bindable(this, cx, t) else { return };
        let of = t.map_or(0, |o| o.tag.get());
        if t.is_some() {
            if !matches!(of, 0x806F | 0x8C1A) {
                this.synthesize(wg::consts::INVALID_OPERATION);
                return;
            }
            if !this.gl(|g| g.valid_texture_layer(of, level, layer)) {
                return;
            }
        }
        let name = t.and_then(|o| o.texture()).map(|n| (n, of));
        if this.gl(|g| g.framebuffer_texture_layer(target, attachment, name, level, layer)) {
            Self::attach_to_framebuffer(this, cx, target, attachment, t);
        }
    }
}
