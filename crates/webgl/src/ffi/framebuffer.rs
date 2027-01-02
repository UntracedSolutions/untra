//! Буферы кадра WebGL 2: `blitFramebuffer`, `framebufferTextureLayer`, `invalidate*Framebuffer`, `readBuffer`,
//! числа выборок формата.

use super::*;

fns!(FramebufferFns {
    framebuffer_texture_layer = "glFramebufferTextureLayer": fn(u32, u32, u32, i32, i32);
    invalidate_framebuffer = "glInvalidateFramebuffer": fn(u32, i32, *const u32);
    invalidate_sub_framebuffer = "glInvalidateSubFramebuffer": fn(u32, i32, *const u32, i32, i32, i32, i32);
    read_buffer = "glReadBuffer": fn(u32);
    get_internalformativ = "glGetInternalformativ": fn(u32, u32, u32, i32, *mut i32);
});

impl Angle {
    /// `glBlitFramebuffer`: `[x0, y0, x1, y1]` источника и приёмника.
    pub(crate) fn blit_framebuffer(&self, s: [i32; 4], d: [i32; 4], mask: u32, filter: u32) {
        // SAFETY: только числа и перечисления.
        unsafe { (self.gl.blit_framebuffer_es3)(s[0], s[1], s[2], s[3], d[0], d[1], d[2], d[3], mask, filter) }
    }

    pub(crate) fn framebuffer_texture_layer(&self, target: u32, attachment: u32, tex: u32, level: i32, layer: i32) {
        // SAFETY: только числа, перечисления и имя.
        unsafe { (self.framebuffers.framebuffer_texture_layer)(target, attachment, tex, level, layer) }
    }

    /// `glInvalidateFramebuffer`, с прямоугольником — `glInvalidateSubFramebuffer`.
    pub(crate) fn invalidate_framebuffer(&self, target: u32, attachments: &[u32], rect: Option<[i32; 4]>) {
        let n = i32::try_from(attachments.len()).unwrap_or(i32::MAX);
        // SAFETY: GL читает `n ≤ attachments.len()` перечислений.
        unsafe {
            match rect {
                None => (self.framebuffers.invalidate_framebuffer)(target, n, attachments.as_ptr()),
                Some([x, y, w, h]) => (self.framebuffers.invalidate_sub_framebuffer)(target, n, attachments.as_ptr(), x, y, w, h),
            }
        }
    }

    pub(crate) fn read_buffer(&self, mode: u32) {
        // SAFETY: только перечисление.
        unsafe { (self.framebuffers.read_buffer)(mode) }
    }
    /// `glGetInternalformativ`: `SAMPLES` формата буфера рисования; нет ни одного — пусто.
    pub(crate) fn internal_format_samples(&self, format: u32) -> Vec<i32> {
        const GL_RENDERBUFFER: u32 = 0x8D41;
        const GL_SAMPLES: u32 = 0x80A9;
        const GL_NUM_SAMPLE_COUNTS: u32 = 0x9380;
        let mut n = 0;
        // SAFETY: GL пишет одно число.
        unsafe { (self.framebuffers.get_internalformativ)(GL_RENDERBUFFER, format, GL_NUM_SAMPLE_COUNTS, 1, &mut n) };
        let n = n.max(0);
        let mut out = vec![0; n as usize];
        // SAFETY: GL пишет не больше `n` чисел, столько мест и есть.
        unsafe { (self.framebuffers.get_internalformativ)(GL_RENDERBUFFER, format, GL_SAMPLES, n, out.as_mut_ptr()) };
        out
    }
}
