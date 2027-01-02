//! Буферы кадра WebGL 2: `blitFramebuffer`, `framebufferTextureLayer`, `invalidate*Framebuffer`, `readBuffer`,
//! `renderbufferStorageMultisample`.

use crate::ffi::ObjectParam;
use crate::*;

const GL_COLOR: u32 = 0x1800;
const GL_DEPTH: u32 = 0x1801;
const GL_STENCIL: u32 = 0x1802;
const GL_DEPTH_ATTACHMENT: u32 = 0x8D00;
const GL_STENCIL_ATTACHMENT: u32 = 0x8D20;
const GL_MAX_COLOR_ATTACHMENTS: u32 = 0x8CDF;
const GL_TEXTURE_3D: u32 = 0x806F;
const GL_RENDERBUFFER: u32 = 0x8D41;
const GL_DEPTH_STENCIL: u32 = 0x84F9;
const GL_SAMPLES: u32 = 0x80A9;

/// Форматы буфера рисования с мультисэмплом: имя константы WebGL и значение.
const SAMPLED_FORMATS: [(&str, u32); 25] = [
    ("R8", 0x8229),
    ("RG8", 0x822B),
    ("RGB8", 0x8051),
    ("RGB565", 0x8D62),
    ("RGBA8", 0x8058),
    ("SRGB8_ALPHA8", 0x8C43),
    ("RGB5_A1", 0x8057),
    ("RGBA4", 0x8056),
    ("RGB10_A2", 0x8059),
    ("DEPTH_COMPONENT16", 0x81A5),
    ("DEPTH_COMPONENT24", 0x81A6),
    ("DEPTH_COMPONENT32F", 0x8CAC),
    ("DEPTH24_STENCIL8", 0x88F0),
    ("DEPTH32F_STENCIL8", 0x8CAD),
    ("STENCIL_INDEX8", 0x8D48),
    ("R16_EXT", 0x822A),
    ("RG16_EXT", 0x822C),
    ("RGBA16_EXT", 0x805B),
    ("R16F", 0x822D),
    ("RG16F", 0x822F),
    ("RGBA16F", 0x881A),
    ("R32F", 0x822E),
    ("RG32F", 0x8230),
    ("RGBA32F", 0x8814),
    ("R11F_G11F_B10F", 0x8C3A),
];

/// Формат буфера рисования с мультисэмплом по имени константы WebGL; целые и прочие — `None`.
pub fn sampled_format(name: &str) -> Option<u32> {
    SAMPLED_FORMATS.iter().find(|(n, _)| *n == name).map(|(_, v)| *v)
}

impl Context {
    /// `ValidateReadBufferAndGetInfo`: спор вложений WebGL1 — `INVALID_FRAMEBUFFER_OPERATION`, у буфера рисования
    /// чтение выключено (`readBuffer(NONE)`) — `INVALID_OPERATION`.
    pub(crate) fn valid_read_buffer(&mut self) -> bool {
        if self.attachments_refused() {
            return false;
        }
        let none = self.default_read_buffer_off();
        if none {
            self.synthesize(c::INVALID_OPERATION);
        }
        !none
    }

    /// Чтение идёт из буфера рисования, а оно выключено.
    pub(crate) fn default_read_buffer_off(&self) -> bool {
        self.read_framebuffer == 0 && self.default_read_buffer == GL_NONE
    }

    /// `readBuffer`. Выбор у буфера рисования держит контекст: сам внутренний буфер кадра нужен разрешению
    /// мультисэмпла и снимкам читаемым.
    pub fn read_buffer(&mut self, mode: u32) {
        if self.lost {
            return;
        }
        if mode != GL_BACK && mode != GL_NONE {
            let n = i64::from(mode) - i64::from(GL_COLOR_ATTACHMENT0);
            if !(0..32).contains(&n) {
                self.synthesize(c::INVALID_ENUM);
                return;
            }
            let (declared, real) = self.limit(GL_MAX_COLOR_ATTACHMENTS);
            if n >= declared {
                self.synthesize(c::INVALID_OPERATION);
                return;
            }
            if n >= real && self.read_framebuffer != 0 {
                self.decoder_error(c::OUT_OF_MEMORY);
                return;
            }
        }
        let default_fb = self.read_framebuffer == 0;
        let foreign = if default_fb { mode != GL_BACK && mode != GL_NONE } else { mode == GL_BACK };
        if foreign {
            self.synthesize(c::INVALID_OPERATION);
        } else if default_fb {
            self.default_read_buffer = mode;
        } else {
            self.with(|gl| gl.read_buffer(mode));
        }
    }

    /// `blitFramebuffer`: проверок у Blink нет, всё отвечает ANGLE.
    pub fn blit_framebuffer(&mut self, src: [i32; 4], dst: [i32; 4], mask: u32, filter: u32) {
        if self.lost {
            return;
        }
        self.clear_if_composited(ClearCaller::Other, 0);
        let off = self.default_read_buffer_off();
        self.with(|gl| {
            if off {
                gl.read_buffer(GL_NONE);
            }
            gl.blit_framebuffer(src, dst, mask, filter);
            if off {
                gl.read_buffer(GL_COLOR_ATTACHMENT0);
            }
        });
        self.mark_contents_changed();
    }

    /// `invalidateFramebuffer`, с прямоугольником `[x, y, w, h]` — `invalidateSubFramebuffer`. У буфера рисования
    /// вложения называются `COLOR`, `DEPTH`, `STENCIL` (`CheckAndTranslateAttachments`).
    pub fn invalidate_framebuffer(&mut self, target: u32, attachments: &[u32], rect: Option<[i32; 4]>) {
        if self.lost || !self.valid_framebuffer_target(target) {
            return;
        }
        let mut list = attachments.to_vec();
        if self.framebuffer_binding(target) == 0 {
            for a in &mut list {
                *a = match *a {
                    GL_COLOR => GL_COLOR_ATTACHMENT0,
                    GL_DEPTH => GL_DEPTH_ATTACHMENT,
                    GL_STENCIL => GL_STENCIL_ATTACHMENT,
                    _ => return self.synthesize(c::INVALID_ENUM),
                };
            }
        }
        // Вложение между настоящим и объявленным пределом ANGLE назвал бы ошибкой страницы.
        let (declared, real) = self.limit(GL_MAX_COLOR_ATTACHMENTS);
        let beyond = |a: &u32| (real..declared).contains(&(i64::from(*a) - i64::from(GL_COLOR_ATTACHMENT0)));
        if list.iter().any(beyond) {
            self.decoder_error(c::OUT_OF_MEMORY);
            return;
        }
        self.with(|gl| gl.invalidate_framebuffer(target, &list, rect));
    }

    /// Слой и уровень `framebufferTextureLayer` (`ValidateTexFuncLayer`, `ValidateTexFuncLevel`); `target` —
    /// цель текстуры.
    pub fn valid_texture_layer(&mut self, target: u32, level: i32, layer: i32) -> bool {
        let (layers, side) = if target == GL_TEXTURE_3D {
            (c::MAX_3D_TEXTURE_SIZE, c::MAX_3D_TEXTURE_SIZE)
        } else {
            (c::MAX_ARRAY_TEXTURE_LAYERS, c::MAX_TEXTURE_SIZE)
        };
        let levels = i64::from(self.limit(side).0.max(1).ilog2());
        if layer < 0 || i64::from(layer) >= self.limit(layers).0 || level < 0 || i64::from(level) > levels {
            self.synthesize(c::INVALID_VALUE);
            return false;
        }
        true
    }

    /// `framebufferTextureLayer` после [`Context::valid_texture_layer`]; `texture` — имя и цель. `false` — вложение
    /// осталось прежним.
    pub fn framebuffer_texture_layer(&mut self, target: u32, attachment: u32, texture: Option<(Texture, u32)>, level: i32, layer: i32) -> bool {
        if self.lost {
            return false;
        }
        if self.framebuffer_binding(target) == 0 {
            self.synthesize(c::INVALID_OPERATION);
            return false;
        }
        if let Some((_, of)) = texture {
            let (layers, side) = if of == GL_TEXTURE_3D {
                (c::MAX_3D_TEXTURE_SIZE, c::MAX_3D_TEXTURE_SIZE)
            } else {
                (c::MAX_ARRAY_TEXTURE_LAYERS, c::MAX_TEXTURE_SIZE)
            };
            let over = self.over(layers, i64::from(layer) + 1).or_else(|| self.over(side, 1i64 << level.clamp(0, 30)));
            if let Some(err) = over {
                self.decoder_error(err);
                return false;
            }
        }
        let Some(gl) = self.gl() else { return false };
        gl.framebuffer_texture_layer(target, attachment, texture.map_or(0, |(t, _)| t.0), level, layer);
        self.apply_depth_and_stencil_test(&gl);
        true
    }

    /// `renderbufferStorageMultisample`. Выборок больше, чем умеет рендерер, но в объявленном пределе — не ошибка:
    /// хранилище берёт его наибольшее число, страница видит объявленное (ADR 159, п. 3).
    pub fn renderbuffer_storage_multisample(&mut self, target: u32, samples: i32, internal: u32, w: i32, h: i32) {
        if self.lost {
            return;
        }
        if target != GL_RENDERBUFFER {
            return self.synthesize(c::INVALID_ENUM);
        }
        if self.renderbuffer == 0 {
            return self.synthesize(c::INVALID_OPERATION);
        }
        if w < 0 || h < 0 || samples < 0 {
            return self.synthesize(c::INVALID_VALUE);
        }
        // Целые: R/RG 8/16/32, RGBA 8/16/32, RGB10_A2UI; `DEPTH_STENCIL` — наследие WebGL 1.
        let single = matches!(internal, 0x8231..=0x823C | 0x8D70 | 0x8D76 | 0x8D7C | 0x8D82 | 0x8D88 | 0x8D8E | 0x906F | GL_DEPTH_STENCIL);
        if samples > 0 && single {
            return self.synthesize(c::INVALID_OPERATION);
        }
        let Some(format) = self.renderbuffer_format(internal) else { return };
        self.renderbuffer_formats.insert(self.renderbuffer, internal);
        if self.renderbuffer_over(target, format, w, h) {
            return;
        }
        let (declared, real) = self.limit(c::MAX_SAMPLES);
        let wanted = i64::from(samples);
        // Устройство хранит наименьшее из своих чисел выборок формата, не меньшее запрошенного.
        let listed = match &self.api.samples {
            Some(all) if samples > 0 => all.iter().find(|(f, _)| *f == internal).map(|(_, list)| list.iter().map(|&n| i64::from(n)).filter(|&n| n >= wanted).min()),
            _ => None,
        };
        if wanted > declared || listed == Some(None) {
            self.decoder_error(c::INVALID_OPERATION);
            return;
        }
        let stored = wanted.min(real);
        let Some(gl) = self.gl() else { return };
        gl.renderbuffer_storage(stored as i32, false, true, format, w, h);
        match listed.flatten().or((stored < wanted).then_some(declared)) {
            Some(n) => self.renderbuffer_samples.insert(self.renderbuffer, n),
            None => self.renderbuffer_samples.remove(&self.renderbuffer),
        };
        if self.framebuffer != 0 {
            self.apply_depth_and_stencil_test(&gl);
        }
    }

    /// Объявленное число выборок буфера кадра `target`, у которого есть хранилище с таким числом
    /// ([`Context::renderbuffer_storage_multisample`]), и совпадает ли оно у всех вложений.
    pub(crate) fn declared_samples(&mut self, target: u32) -> Option<(i64, bool)> {
        const TYPE: u32 = 0x8CD0;
        const NAME: u32 = 0x8CD1;
        if self.renderbuffer_samples.is_empty() || self.framebuffer_binding(target) == 0 {
            return None;
        }
        let colors = self.limit(GL_MAX_COLOR_ATTACHMENTS).1 as u32;
        let gl = self.gl()?;
        let (mut first, mut same) = (None, true);
        for a in (0..colors).map(|n| GL_COLOR_ATTACHMENT0 + n).chain([GL_DEPTH_ATTACHMENT, GL_STENCIL_ATTACHMENT]) {
            if gl.object_param(ObjectParam::Attachment(target, a, TYPE)) as u32 != GL_RENDERBUFFER {
                continue;
            }
            let name = gl.object_param(ObjectParam::Attachment(target, a, NAME)) as u32;
            let n = self.renderbuffer_samples.get(&name).copied();
            same &= *first.get_or_insert(n) == n;
        }
        // Вложения разошлись — буфер неполный, а у неполного `SAMPLES` — 0 (ANGLE `Framebuffer::getSamples`).
        if same { first.flatten().map(|n| (n, true)) } else { Some((0, false)) }
    }

    /// `getInternalformatParameter`. Числа выборок — из описания устройства; там их нет — как у рендерера
    /// (у SwiftShader это он и есть).
    pub fn internal_format_parameter(&mut self, target: u32, internal: u32, pname: u32) -> Value {
        if self.lost {
            return Value::Null;
        }
        let known = target == GL_RENDERBUFFER
            && match internal {
                // RGB, RGBA и целые: мультисэмпла нет, `pname` не смотрится.
                0x1907 | 0x1908 | 0x8231..=0x823C | 0x8D70 | 0x8D76 | 0x8D7C | 0x8D82 | 0x8D88 | 0x8D8E | 0x906F => return Value::Ints(Vec::new()),
                // R16, RG16, RGBA16.
                0x822A | 0x822C | 0x805B => self.extension_enabled("EXT_texture_norm16"),
                // R16F, RG16F, RGBA16F.
                0x822D | 0x822F | 0x881A => self.extension_enabled("EXT_color_buffer_float") || self.extension_enabled("EXT_color_buffer_half_float"),
                // R32F, RG32F, RGBA32F, R11F_G11F_B10F.
                0x822E | 0x8230 | 0x8814 | 0x8C3A => self.extension_enabled("EXT_color_buffer_float"),
                _ => SAMPLED_FORMATS.iter().any(|(_, f)| *f == internal),
            };
        if !known || pname != GL_SAMPLES {
            self.synthesize(c::INVALID_ENUM);
            return Value::Null;
        }
        if let Some(samples) = &self.api.samples {
            return Value::Ints(samples.iter().find(|(f, _)| *f == internal).map(|(_, v)| v.clone()).unwrap_or_default());
        }
        self.gl().map_or(Value::Null, |gl| Value::Ints(gl.internal_format_samples(internal)))
    }
}
