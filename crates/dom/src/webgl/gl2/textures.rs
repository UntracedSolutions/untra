//! Текстуры WebGL 2: `texStorage2D/3D`, `texImage3D`, `texSubImage3D`, `copyTexSubImage3D`. Сама загрузка — `tex.rs`.

macro_rules! gl2_textures {
    () => {
        fn tex_storage2_d<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, target: u32, levels: i32, internal: u32, w: i32, h: i32) {
            this.gl(|g| g.tex_storage(target, levels, internal, (w, h, None)));
        }
        #[allow(clippy::too_many_arguments)]
        fn tex_storage3_d<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, target: u32, levels: i32, internal: u32, w: i32, h: i32, d: i32) {
            this.gl(|g| g.tex_storage(target, levels, internal, (w, h, Some(d))));
        }
        #[allow(clippy::too_many_arguments)]
        fn copy_tex_sub_image3_d<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, xo: i32, yo: i32, zo: i32, x: i32, y: i32, w: i32, h: i32) {
            if !this.lost() && tex::texture_3d_bound(this, cx, target) {
                this.gl(|g| g.copy_tex_sub_image_3d(target, level, [xo, yo, zo], (x, y, w, h)));
            }
        }
        #[allow(clippy::too_many_arguments)]
        fn tex_image3_d<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, internal: i32, w: i32, h: i32, d: i32, border: i32, format: u32, ty: u32, offset: i64) {
            tex::TexCall { sub: None, target, level, internal, size: Some((w, h)), border, format, ty, volume: Some((0, d)) }.unpack_buffer(this, cx, offset);
        }
        #[allow(clippy::too_many_arguments)]
        fn tex_image3_d_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, internal: i32, w: i32, h: i32, d: i32, _: i32, format: u32, ty: u32, src: Gc<'s, crate::canvas::ImageData>) {
            tex::TexCall { sub: None, target, level, internal, size: Some((w, h)), border: 0, format, ty, volume: Some((0, d)) }.image_data(this, cx, src);
        }
        #[allow(clippy::too_many_arguments)]
        fn tex_image3_d_3<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, internal: i32, w: i32, h: i32, d: i32, _: i32, format: u32, ty: u32, src: Gc<'s, Node>) -> Fallible<()> {
            tex::TexCall { sub: None, target, level, internal, size: Some((w, h)), border: 0, format, ty, volume: Some((0, d)) }.image(this, cx, src)
        }
        #[allow(clippy::too_many_arguments)]
        fn tex_image3_d_4<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, internal: i32, w: i32, h: i32, d: i32, _: i32, format: u32, ty: u32, src: Gc<'s, Node>) -> Fallible<()> {
            tex::TexCall { sub: None, target, level, internal, size: Some((w, h)), border: 0, format, ty, volume: Some((0, d)) }.canvas(this, cx, tex::CanvasSource::Element(src))
        }
        #[allow(clippy::too_many_arguments)]
        fn tex_image3_d_5<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, internal: i32, w: i32, h: i32, d: i32, _: i32, format: u32, ty: u32, src: Gc<'s, crate::offscreen_canvas::OffscreenCanvas>) -> Fallible<()> {
            tex::TexCall { sub: None, target, level, internal, size: Some((w, h)), border: 0, format, ty, volume: Some((0, d)) }.canvas(this, cx, tex::CanvasSource::Offscreen(src))
        }
        #[allow(clippy::too_many_arguments)]
        fn tex_image3_d_6<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, target: u32, level: i32, internal: i32, w: i32, h: i32, d: i32, _: i32, format: u32, ty: u32, _: Gc<'s, Node>) -> Fallible<()> {
            tex::TexCall { sub: None, target, level, internal, size: Some((w, h)), border: 0, format, ty, volume: Some((0, d)) }.video(this);
            Ok(())
        }
        #[allow(clippy::too_many_arguments)]
        fn tex_image3_d_7<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, internal: i32, w: i32, h: i32, d: i32, _: i32, format: u32, ty: u32, _: JsObject<'s>) -> Fallible<()> {
            tex::TexCall { sub: None, target, level, internal, size: Some((w, h)), border: 0, format, ty, volume: Some((0, d)) }.video_frame(this, cx);
            Ok(())
        }
        #[allow(clippy::too_many_arguments)]
        fn tex_image3_d_8<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, internal: i32, w: i32, h: i32, d: i32, _: i32, format: u32, ty: u32, src: Gc<'s, crate::bitmap::ImageBitmap>) -> Fallible<()> {
            tex::TexCall { sub: None, target, level, internal, size: Some((w, h)), border: 0, format, ty, volume: Some((0, d)) }.bitmap(this, cx, src)
        }
        #[allow(clippy::too_many_arguments)]
        fn tex_image3_d_9<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, internal: i32, w: i32, h: i32, d: i32, border: i32, format: u32, ty: u32, data: Option<JsBuffer<'s>>) {
            tex::TexCall { sub: None, target, level, internal, size: Some((w, h)), border, format, ty, volume: Some((0, d)) }.volume_view(this, cx, data, None);
        }
        #[allow(clippy::too_many_arguments)]
        fn tex_image3_d_10<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, internal: i32, w: i32, h: i32, d: i32, border: i32, format: u32, ty: u32, data: JsBuffer<'s>, offset: u32) {
            tex::TexCall { sub: None, target, level, internal, size: Some((w, h)), border, format, ty, volume: Some((0, d)) }.volume_view(this, cx, Some(data), Some(i64::from(offset)));
        }
        #[allow(clippy::too_many_arguments)]
        fn tex_sub_image3_d<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, x: i32, y: i32, z: i32, w: i32, h: i32, d: i32, format: u32, ty: u32, offset: i64) {
            tex::TexCall { sub: Some((x, y)), target, level, internal: 0, size: Some((w, h)), border: 0, format, ty, volume: Some((z, d)) }.unpack_buffer(this, cx, offset);
        }
        #[allow(clippy::too_many_arguments)]
        fn tex_sub_image3_d_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, x: i32, y: i32, z: i32, w: i32, h: i32, d: i32, format: u32, ty: u32, src: Gc<'s, crate::canvas::ImageData>) {
            tex::TexCall { sub: Some((x, y)), target, level, internal: 0, size: Some((w, h)), border: 0, format, ty, volume: Some((z, d)) }.image_data(this, cx, src);
        }
        #[allow(clippy::too_many_arguments)]
        fn tex_sub_image3_d_3<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, x: i32, y: i32, z: i32, w: i32, h: i32, d: i32, format: u32, ty: u32, src: Gc<'s, Node>) -> Fallible<()> {
            tex::TexCall { sub: Some((x, y)), target, level, internal: 0, size: Some((w, h)), border: 0, format, ty, volume: Some((z, d)) }.image(this, cx, src)
        }
        #[allow(clippy::too_many_arguments)]
        fn tex_sub_image3_d_4<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, x: i32, y: i32, z: i32, w: i32, h: i32, d: i32, format: u32, ty: u32, src: Gc<'s, Node>) -> Fallible<()> {
            tex::TexCall { sub: Some((x, y)), target, level, internal: 0, size: Some((w, h)), border: 0, format, ty, volume: Some((z, d)) }.canvas(this, cx, tex::CanvasSource::Element(src))
        }
        #[allow(clippy::too_many_arguments)]
        fn tex_sub_image3_d_5<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, x: i32, y: i32, z: i32, w: i32, h: i32, d: i32, format: u32, ty: u32, src: Gc<'s, crate::offscreen_canvas::OffscreenCanvas>) -> Fallible<()> {
            tex::TexCall { sub: Some((x, y)), target, level, internal: 0, size: Some((w, h)), border: 0, format, ty, volume: Some((z, d)) }.canvas(this, cx, tex::CanvasSource::Offscreen(src))
        }
        #[allow(clippy::too_many_arguments)]
        fn tex_sub_image3_d_6<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>, target: u32, level: i32, x: i32, y: i32, z: i32, w: i32, h: i32, d: i32, format: u32, ty: u32, _: Gc<'s, Node>) -> Fallible<()> {
            tex::TexCall { sub: Some((x, y)), target, level, internal: 0, size: Some((w, h)), border: 0, format, ty, volume: Some((z, d)) }.video(this);
            Ok(())
        }
        #[allow(clippy::too_many_arguments)]
        fn tex_sub_image3_d_7<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, x: i32, y: i32, z: i32, w: i32, h: i32, d: i32, format: u32, ty: u32, _: JsObject<'s>) -> Fallible<()> {
            tex::TexCall { sub: Some((x, y)), target, level, internal: 0, size: Some((w, h)), border: 0, format, ty, volume: Some((z, d)) }.video_frame(this, cx);
            Ok(())
        }
        #[allow(clippy::too_many_arguments)]
        fn tex_sub_image3_d_8<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, x: i32, y: i32, z: i32, w: i32, h: i32, d: i32, format: u32, ty: u32, src: Gc<'s, crate::bitmap::ImageBitmap>) -> Fallible<()> {
            tex::TexCall { sub: Some((x, y)), target, level, internal: 0, size: Some((w, h)), border: 0, format, ty, volume: Some((z, d)) }.bitmap(this, cx, src)
        }
        #[allow(clippy::too_many_arguments)]
        fn tex_sub_image3_d_9<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: u32, level: i32, x: i32, y: i32, z: i32, w: i32, h: i32, d: i32, format: u32, ty: u32, data: JsBuffer<'s>, offset: u32) {
            tex::TexCall { sub: Some((x, y)), target, level, internal: 0, size: Some((w, h)), border: 0, format, ty, volume: Some((z, d)) }.volume_view(this, cx, Some(data), Some(i64::from(offset)));
        }
    };
}
