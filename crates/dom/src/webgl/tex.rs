//! Загрузка текстур `texImage2D`/`texSubImage2D` (Blink
//! `modules/webgl/webgl_rendering_context_base.cc`, `TexImageHelper*`, `TexImageSkImage`,
//! `ValidateTexFunc*`; точки входа WebGL2 — `webgl2_rendering_context_base.cc`). Порядок проверок —
//! как у Blink: потерянный контекст и привязанный `PIXEL_UNPACK_BUFFER` (точка входа), источник
//! (`INVALID_VALUE`, `SecurityError`), привязка текстуры, формат, тип и размеры, подпрямоугольник.

use super::convert;
use super::{GlObject, texture_key, wg};
use crate::bitmap::ImageBitmap;
use crate::canvas::ImageData;
use crate::image_size::{self, Content, ImageSize};
use crate::node::{Node, dom_err};
use crate::offscreen_canvas::{self, OffscreenCanvas};
use untra_bindings::HTMLImageElementMethods;
use untra_gfx::Pixels;
use untra_js::{BufferKind, Fallible, Gc, JsBuffer, Scope};
use wg::consts::{INVALID_ENUM, INVALID_OPERATION, INVALID_VALUE};

const TEXTURE_2D: u32 = 0x0DE1;
const TEXTURE_3D: u32 = 0x806F;
const TEXTURE_2D_ARRAY: u32 = 0x8C1A;
const FLOAT: u32 = 0x1406;
const HALF_FLOAT_OES: u32 = 0x8D61;
const UNSIGNED_INT_10F_11F_11F_REV: u32 = 0x8C3B;

/// Аргументы вызова (Blink `TexImageParams`).
#[derive(Clone, Copy)]
pub(super) struct TexCall {
    /// Смещение `texSubImage2D`; `None` — `texImage2D`.
    pub sub: Option<(i32, i32)>,
    pub target: u32,
    pub level: i32,
    /// `internalformat`; у `texSubImage2D` — 0.
    pub internal: i32,
    /// Явные ширина и высота; `None` — размер источника.
    pub size: Option<(i32, i32)>,
    /// `border` данных представления и `PIXEL_UNPACK_BUFFER` (≠ 0 — `INVALID_VALUE`); у `TexImageSource` — 0:
    /// аргумент WebGL2 не смотрится (`webgl2_rendering_context_base.cc:1279`, crbug.com/1313604), у WebGL1
    /// его нет.
    pub border: i32,
    pub format: u32,
    pub ty: u32,
    /// `zoffset` и глубина `texImage3D`/`texSubImage3D`; `None` — двумерный вызов.
    pub volume: Option<(i32, i32)>,
}

/// Холст-источник (`CanvasRenderingContextHost`).
#[derive(Clone, Copy)]
pub(super) enum CanvasSource<'s> {
    Element(Gc<'s, Node>),
    Offscreen(Gc<'s, OffscreenCanvas>),
}

/// Наборы `kSupported*` (webgl_rendering_context_base.cc:1150–1330).
mod formats {
    pub const ES2: [u32; 5] = [0x1907, 0x1908, 0x190A, 0x1909, 0x1906];
    pub const DEPTH: [u32; 2] = [0x1902, 0x84F9];
    pub const SRGB: [u32; 2] = [0x8C40, 0x8C42];
    /// RED, RED_INTEGER, RG, RG_INTEGER, RGB, RGB_INTEGER, RGBA, RGBA_INTEGER.
    pub const ES3: [u32; 8] = [0x1903, 0x8D94, 0x8227, 0x8228, 0x1907, 0x8D98, 0x1908, 0x8D99];
    pub const TYPES_ES2: [u32; 4] = [0x1401, 0x8363, 0x8033, 0x8034];
    pub const TYPES_DEPTH: [u32; 3] = [0x1403, 0x1405, 0x84FA];
    pub const TYPES_ES3: [u32; 12] = [0x1400, 0x1403, 0x1402, 0x1405, 0x1404, 0x140B, 0x1406, 0x8368, 0x8C3B, 0x8C3E, 0x84FA, 0x8DAD];
    pub const TYPES_SOURCE_ES3: [u32; 4] = [0x140B, 0x1406, 0x8C3B, 0x8368];
    /// `kSupportedInternalFormatsES3` и `kSupportedInternalFormatsTexImageES3`.
    pub const INTERNAL_ES3: [u32; 54] = [
        0x8229, 0x822B, 0x8D62, 0x8051, 0x8056, 0x8057, 0x8058, 0x8059, 0x906F, 0x8C41, 0x8C43, 0x8231, 0x8232, 0x8233, 0x8234, 0x8235, 0x8236,
        0x8237, 0x8238, 0x8239, 0x823A, 0x823B, 0x823C, 0x8D8E, 0x8D7C, 0x8D88, 0x8D76, 0x8D82, 0x8D70, 0x8D83, 0x8D71, 0x8D8F, 0x8D7D, 0x8D89,
        0x8D77, 0x8F94, 0x822D, 0x822E, 0x8F95, 0x822F, 0x8230, 0x8F96, 0x8C3A, 0x8C3D, 0x881B, 0x8815, 0x8F97, 0x881A, 0x8814, 0x81A5, 0x81A6,
        0x8CAC, 0x88F0, 0x8CAD,
    ];
    /// `kSupportedInternalFormatsTexImageSourceES3`.
    pub const INTERNAL_SOURCE_ES3: [u32; 24] = [
        0x8229, 0x822D, 0x822E, 0x8232, 0x822B, 0x822F, 0x8230, 0x8238, 0x8051, 0x8C41, 0x8D62, 0x8C3A, 0x8C3D, 0x881B, 0x8815, 0x8D7D, 0x8058,
        0x8C43, 0x8057, 0x8056, 0x881A, 0x8814, 0x8D7C, 0x8059,
    ];
    /// `EXT_texture_norm16`: R16, RG16, RGB16, RGBA16 и `_SNORM`.
    pub const INTERNAL_NORM16: [u32; 8] = [0x822A, 0x822C, 0x8054, 0x805B, 0x8F98, 0x8F99, 0x8F9A, 0x8F9B];
}

/// Точка входа: потерянный контекст — без действия, привязанный `PIXEL_UNPACK_BUFFER` —
/// `INVALID_OPERATION` (только WebGL2, проверяется до источника).
fn enter(this: &GlObject) -> bool {
    if this.lost() {
        return false;
    }
    if this.gl(|g| g.pixel_unpack_buffer_bound()) {
        this.synthesize(INVALID_OPERATION);
        return false;
    }
    true
}

fn int(this: &GlObject, pname: u32) -> i32 {
    this.gl(|g| match g.get_parameter(pname) {
        wg::Value::Int(v) => i32::try_from(v).unwrap_or(i32::MAX),
        _ => 0,
    })
}

/// `ValidateTexture3DBinding`: цель `TEXTURE_3D` или `TEXTURE_2D_ARRAY` (иначе `INVALID_ENUM`), текстура
/// привязана (иначе `INVALID_OPERATION`).
pub(super) fn texture_3d_bound<'s>(this: Gc<'s, GlObject>, cx: &mut Scope<'s, '_>, target: u32) -> bool {
    let err = match target {
        TEXTURE_3D | TEXTURE_2D_ARRAY if this.binding(cx, texture_key(this.tag.get(), target)).is_some() => return true,
        TEXTURE_3D | TEXTURE_2D_ARRAY => INVALID_OPERATION,
        _ => INVALID_ENUM,
    };
    this.synthesize(err);
    false
}

/// `ValidateTexture2DBinding`: цель `TEXTURE_2D` или грань кубической карты (иначе `INVALID_ENUM`),
/// текстура привязана к цели активного блока (иначе `INVALID_OPERATION`).
pub(super) fn texture_bound<'s>(this: Gc<'s, GlObject>, cx: &mut Scope<'s, '_>, target: u32) -> bool {
    if !this.gl(|g| g.valid_texture_target_2d(target)) {
        return false;
    }
    let key = if target == TEXTURE_2D { TEXTURE_2D } else { 0x8513 };
    if this.binding(cx, texture_key(this.tag.get(), key)).is_none() {
        this.synthesize(INVALID_OPERATION);
        return false;
    }
    true
}

impl TexCall {
    fn fail(&self, this: &GlObject, err: u32) -> bool {
        this.synthesize(err);
        false
    }

    fn bound<'s>(&self, this: Gc<'s, GlObject>, cx: &mut Scope<'s, '_>) -> bool {
        if self.volume.is_some() { texture_3d_bound(this, cx, self.target) } else { texture_bound(this, cx, self.target) }
    }

    /// Вызов `texImage3D`/`texSubImage3D` размером `w × h`; `None` — двумерный.
    fn to_volume(self, w: i32, h: i32, ty: u32) -> Option<wg::Volume> {
        let (z, d) = self.volume?;
        let TexCall { sub, target, level, internal, format, .. } = self;
        Some(wg::Volume { target, level, internal, size: [w, h, d], border: 0, format, ty, at: sub.map(|(x, y)| [x, y, z]) })
    }

    /// `ValidateTexFuncFormatAndType` (`source` ложно) и `ValidateTexImageSourceFormatAndType`: наборы
    /// форматов и типов версии и включённых расширений.
    fn formats_valid(&self, this: &GlObject, source: bool) -> bool {
        let es3 = this.version() == Some(wg::Version::WebGl2);
        let ext = |name: &str| this.gl(|g| g.is_extension_enabled(name));
        let has = |set: &[u32], v: u32| set.contains(&v);
        let internal = self.internal as u32;
        let known = internal == 0
            || has(&formats::ES2, internal)
            || match (es3, source) {
                (true, false) => has(&formats::INTERNAL_ES3, internal),
                (true, true) => has(&formats::INTERNAL_SOURCE_ES3, internal),
                (false, _) => (has(&formats::DEPTH, internal) && ext("WEBGL_depth_texture")) || (has(&formats::SRGB, internal) && ext("EXT_sRGB")),
            }
            || (es3 && has(&formats::INTERNAL_NORM16, internal) && ext("EXT_texture_norm16"));
        if !known {
            return self.fail(this, INVALID_VALUE);
        }
        let known = has(&formats::ES2, self.format)
            || if es3 {
                has(&formats::ES3, self.format) || (!source && has(&formats::DEPTH, self.format))
            } else {
                (has(&formats::DEPTH, self.format) && ext("WEBGL_depth_texture")) || (has(&formats::SRGB, self.format) && ext("EXT_sRGB"))
            };
        if !known {
            return self.fail(this, INVALID_ENUM);
        }
        let known = has(&formats::TYPES_ES2, self.ty)
            || match (es3, source) {
                (true, false) => has(&formats::TYPES_ES3, self.ty),
                (true, true) => has(&formats::TYPES_SOURCE_ES3, self.ty),
                (false, _) => {
                    (self.ty == FLOAT && ext("OES_texture_float"))
                        || (self.ty == HALF_FLOAT_OES && ext("OES_texture_half_float"))
                        || (has(&formats::TYPES_DEPTH, self.ty) && ext("WEBGL_depth_texture"))
                }
            };
        if !known {
            return self.fail(this, INVALID_ENUM);
        }
        if !source && !es3 && has(&formats::DEPTH, self.format) && self.level > 0 {
            return self.fail(this, INVALID_OPERATION);
        }
        true
    }

    /// `ValidateTexFunc`: уровень, формат и тип, размеры (`ValidateTexFuncDimensions`), `border`; у
    /// источников и `texSubImage2D` — ещё формат глубины WebGL1 (`ValidateSettableTexFormat`), у
    /// `texSubImage2D` — смещения.
    fn valid(&self, this: &GlObject, source: bool, (w, h): (i32, i32)) -> bool {
        let cube = self.volume.is_none() && self.target != TEXTURE_2D;
        let max = match self.target {
            TEXTURE_3D => wg::consts::MAX_3D_TEXTURE_SIZE,
            _ if cube => wg::consts::MAX_CUBE_MAP_TEXTURE_SIZE,
            _ => wg::consts::MAX_TEXTURE_SIZE,
        };
        let max = int(this, max);
        let levels = max.max(1).ilog2() as i32 + 1;
        if self.level < 0 || self.level >= levels {
            return self.fail(this, INVALID_VALUE);
        }
        if !self.formats_valid(this, source) {
            return false;
        }
        let max = max >> self.level;
        let square = !cube || self.sub.is_some() || w == h;
        let layers = if self.target == TEXTURE_2D_ARRAY { int(this, wg::consts::MAX_ARRAY_TEXTURE_LAYERS) } else { max };
        let deep = self.volume.is_some_and(|(_, d)| d < 0 || d > layers);
        if w < 0 || h < 0 || w > max || (!cube && h > max) || deep || !square || self.border != 0 {
            return self.fail(this, INVALID_VALUE);
        }
        if (source || self.sub.is_some()) && !self.settable(this) {
            return false;
        }
        if self.sub.is_some_and(|(x, y)| x < 0 || y < 0 || self.volume.is_some_and(|(z, _)| z < 0)) {
            return self.fail(this, INVALID_VALUE);
        }
        true
    }

    /// `ValidateSettableTexFormat`: у WebGL1 текстуру глубины можно только рисовать.
    fn settable(&self, this: &GlObject) -> bool {
        this.version() == Some(wg::Version::WebGl2) || !formats::DEPTH.contains(&self.format) || self.fail(this, INVALID_OPERATION)
    }

    /// `texImage2D(…, ArrayBufferView? pixels)` и `(…, pixels, srcOffset)` (`TexImageHelperDOMArrayBufferView`,
    /// `ValidateTexFuncData`). `null` у `texSubImage2D` — `INVALID_VALUE`.
    pub fn view<'s>(self, this: Gc<'s, GlObject>, cx: &mut Scope<'s, '_>, pixels: Option<JsBuffer<'s>>, offset: i64) {
        let (w, h) = self.size.unwrap_or_default();
        if !enter(&this) || !texture_bound(this, cx, self.target) || !self.valid(&this, false, (w, h)) {
            return;
        }
        let TexCall { sub, target, level, internal, format, ty, .. } = self;
        let Some(px) = pixels else {
            match sub {
                None => this.gl(|g| g.tex_image_2d(target, level, internal, w, h, 0, format, ty, None)),
                Some(_) => this.synthesize(INVALID_VALUE),
            }
            return;
        };
        if !self.settable(&this) {
            return;
        }
        let es3 = this.version() == Some(wg::Version::WebGl2);
        // UNPACK_ALIGNMENT, UNPACK_ROW_LENGTH, UNPACK_SKIP_ROWS, UNPACK_SKIP_PIXELS.
        let params = [0x0CF5, 0x0CF2, 0x0CF3, 0x0CF4].map(|p| if es3 || p == 0x0CF5 { int(&this, p) } else { 0 });
        let Some(start) = self.data_start(&this, cx, px, offset, wg::image_size(format, ty, w, h, params)) else { return };
        let bytes = px.to_vec(cx);
        let data = &bytes[start as usize..];
        let (flip, premultiply) = this.gl(|g| g.unpack_flags());
        if data.is_empty() || w == 0 || h == 0 || !(flip || premultiply) {
            match sub {
                None => this.gl(|g| g.tex_image_2d(target, level, internal, w, h, 0, format, ty, Some(data))),
                Some((x, y)) => this.gl(|g| g.tex_sub_image_2d(target, level, x, y, w, h, format, ty, data)),
            }
            return;
        }
        let [alignment, row_length, skip_rows, skip_pixels] = params.map(i64::from);
        let row = if row_length > 0 { row_length } else { i64::from(w) };
        let packed = (skip_pixels + i64::from(w) <= row)
            .then(|| wg::bytes_per_pixel(format, ty))
            .flatten()
            .and_then(|group| {
                let stride = (row as usize * group).next_multiple_of(alignment.max(1) as usize);
                let skip = stride * skip_rows as usize + group * skip_pixels as usize;
                convert::extract(data.get(skip..)?, (w as usize, h as usize), stride, format, ty, flip, premultiply)
            });
        match packed {
            Some(data) => this.gl(|g| g.tex_image_2d_packed(sub, target, level, internal, w, h, format, ty, &data)),
            None => this.synthesize(INVALID_OPERATION),
        }
    }

    /// `ValidateTexFuncData`: вид представления по типу, затем нужный объём `need` от элемента `offset`; отдаёт
    /// начало данных в байтах.
    fn data_start<'s>(&self, this: &GlObject, cx: &mut Scope<'s, '_>, px: JsBuffer<'s>, offset: i64, need: Result<u64, u32>) -> Option<u64> {
        let matches = match self.ty {
            0x1400 => px.kind() == BufferKind::Int8,
            0x1401 => matches!(px.kind(), BufferKind::Uint8 | BufferKind::Uint8Clamped),
            0x1402 => px.kind() == BufferKind::Int16,
            0x1403 | 0x8033 | 0x8034 | 0x8363 | 0x140B | HALF_FLOAT_OES => px.kind() == BufferKind::Uint16,
            0x1404 => px.kind() == BufferKind::Int32,
            0x1405 | 0x8368 | UNSIGNED_INT_10F_11F_11F_REV | 0x8C3E | 0x84FA => px.kind() == BufferKind::Uint32,
            FLOAT => px.kind() == BufferKind::Float32,
            // FLOAT_32_UNSIGNED_INT_24_8_REV — только `null`.
            _ => false,
        };
        if !matches {
            this.synthesize(INVALID_OPERATION);
            return None;
        }
        let need = match need {
            Ok(n) => n,
            Err(e) => {
                this.synthesize(e);
                return None;
            }
        };
        let start = u64::try_from(offset).ok().and_then(|o| o.checked_mul(px.kind().element_size() as u64));
        let start = start.filter(|&s| s.checked_add(need).is_some_and(|end| end <= px.byte_length(cx) as u64));
        if start.is_none() {
            this.synthesize(INVALID_OPERATION);
        }
        start
    }

    /// Данные `ArrayBufferView` у `texImage3D`/`texSubImage3D` (`TexImageHelperDOMArrayBufferView`); `offset` —
    /// в элементах, у перегрузки `texImage3D` без него — `None`: она одна не смотрит на `PIXEL_UNPACK_BUFFER`.
    /// Флаги `UNPACK_*_WEBGL` с данными — `INVALID_OPERATION`.
    pub fn volume_view<'s>(self, this: Gc<'s, GlObject>, cx: &mut Scope<'s, '_>, pixels: Option<JsBuffer<'s>>, offset: Option<i64>) {
        if offset.is_some() && !enter(&this) {
            return;
        }
        let (flip, premultiply) = this.gl(|g| g.unpack_flags());
        if (flip || premultiply) && pixels.is_some() {
            this.synthesize(INVALID_OPERATION);
            return;
        }
        let (w, h) = self.size.unwrap_or_default();
        if this.lost() || !self.bound(this, cx) || !self.valid(&this, false, (w, h)) {
            return;
        }
        let Some(volume) = self.to_volume(w, h, self.ty) else { return };
        // С привязанным `PIXEL_UNPACK_BUFFER` указатель для GL — смещение в нём: пустой — его начало, адрес
        // данных — далеко за концом.
        let unpack_buffer = this.gl(|g| g.pixel_unpack_buffer_bound());
        let Some(px) = pixels else {
            let data = if unpack_buffer { wg::VolumeData::Buffer(0) } else { wg::VolumeData::Empty };
            return this.gl(|g| g.tex_image_3d(&volume, data));
        };
        // UNPACK_ALIGNMENT, ROW_LENGTH, SKIP_ROWS, SKIP_PIXELS, IMAGE_HEIGHT, SKIP_IMAGES.
        let params = [0x0CF5, 0x0CF2, 0x0CF3, 0x0CF4, 0x806E, 0x806D].map(|p| int(&this, p));
        let need = wg::volume_size(self.format, self.ty, volume.size, params);
        let Some(start) = self.data_start(&this, cx, px, offset.unwrap_or_default(), need) else { return };
        if unpack_buffer {
            this.synthesize(INVALID_OPERATION);
            return;
        }
        let bytes = px.to_vec(cx);
        this.gl(|g| g.tex_image_3d(&volume, wg::VolumeData::Bytes(&bytes[start as usize..])));
    }

    /// WebGL2 `tex(Sub)Image2D(…, offset)` и `tex(Sub)Image3D(…, offset)` из `PIXEL_UNPACK_BUFFER`: привязка текстуры, привязанный буфер
    /// и флаги `UNPACK_*_WEBGL` (`INVALID_OPERATION`), формат и размеры, смещение
    /// (`ValidateValueFitNonNegInt32`).
    pub fn unpack_buffer<'s>(self, this: Gc<'s, GlObject>, cx: &mut Scope<'s, '_>, offset: i64) {
        if this.lost() || !self.bound(this, cx) {
            return;
        }
        let (w, h) = self.size.unwrap_or_default();
        let (flip, premultiply) = this.gl(|g| g.unpack_flags());
        if !this.gl(|g| g.pixel_unpack_buffer_bound()) || flip || premultiply {
            this.synthesize(INVALID_OPERATION);
        } else if self.valid(&this, false, (w, h)) {
            if let Some(volume) = self.to_volume(w, h, self.ty) {
                return this.gl(|g| g.tex_image_3d(&volume, wg::VolumeData::Buffer(offset)));
            }
            let TexCall { sub, target, level, internal, format, ty, .. } = self;
            this.gl(|g| g.tex_image_2d_from_unpack_buffer(sub, target, level, internal, w, h, 0, format, ty, offset));
        }
    }

    /// `ImageData` (`TexImageHelperImageData`): отсоединённый буфер — `INVALID_VALUE`.
    pub fn image_data<'s>(self, this: Gc<'s, GlObject>, cx: &mut Scope<'s, '_>, d: Gc<'s, ImageData>) {
        if !enter(&this) {
            return;
        }
        let Some(px) = d.pixels(cx) else { return this.synthesize(INVALID_VALUE) };
        if self.bound(this, cx) && self.valid(&this, true, (px.width() as i32, px.height() as i32)) {
            self.upload(&this, &px, this.gl(|g| g.unpack_flags()));
        }
    }

    /// `HTMLImageElement` (`TexImageHelperHTMLImageElement`, `ValidateHTMLImageElement`): нет ответа или
    /// картинка не декодирована — `INVALID_VALUE`, чужая — `SecurityError`. SVG рисуется в растр
    /// `width`×`height` элемента (`DrawImageIntoBufferForTexImage`).
    pub fn image<'s>(self, this: Gc<'s, GlObject>, cx: &mut Scope<'s, '_>, img: Gc<'s, Node>) -> Fallible<()> {
        if !enter(&this) {
            return Ok(());
        }
        let size = match image_size::content_of(cx, img) {
            Content::Empty | Content::Pending | Content::Error => {
                this.synthesize(INVALID_VALUE);
                return Ok(());
            }
            Content::Loaded(size) => size,
        };
        let Some(src) = crate::paint_images::element_source(cx, img) else {
            this.synthesize(INVALID_VALUE);
            return Ok(());
        };
        if !src.origin_clean && !src.data {
            return Err(dom_err("SecurityError", "The image element contains cross-origin data, and may not be loaded."));
        }
        if !self.bound(this, cx) {
            return Ok(());
        }
        let (w, h, px) = match size {
            // AVIF не декодируется (долг SPEC): без загрузки.
            None => return Ok(()),
            Some(ImageSize::Raster { width, height }) => (width, height, src.pixels(width, height)),
            Some(ImageSize::Svg(n)) => {
                let (w, h) = (Node::width(img, cx), Node::height(img, cx));
                let sized = img.attribute(cx, "width").is_some() || img.attribute(cx, "height").is_some();
                let natural = image_size::concrete_object_size(n, if sized { (w as f32, h as f32) } else { (0.0, 0.0) });
                if natural.0.round() < 1.0 || natural.1.round() < 1.0 {
                    // Пустой SVG: уровень переопределён как 0×0, затем ошибка.
                    let TexCall { target, level, format, ty, .. } = self;
                    this.gl(|g| g.tex_image_2d_packed(None, target, level, format as i32, 0, 0, format, ty, &[]));
                    this.synthesize(INVALID_VALUE);
                    return Ok(());
                }
                if w == 0 || h == 0 {
                    this.synthesize(wg::consts::OUT_OF_MEMORY);
                    return Ok(());
                }
                (w, h, src.scaled_pixels(natural, (w, h)))
            }
        };
        if !self.valid(&this, true, (w as i32, h as i32)) {
            return Ok(());
        }
        match px {
            Some(px) => self.upload(&this, &px, this.gl(|g| g.unpack_flags())),
            None => this.synthesize(INVALID_VALUE),
        }
        Ok(())
    }

    /// `HTMLCanvasElement` и `OffscreenCanvas` (`TexImageHelperCanvasRenderingContextHost`,
    /// `ValidateCanvasRenderingContextHost`): нерисуемый — `INVALID_VALUE`, с чужими пикселями —
    /// `SecurityError`; потерянный WebGL — `INVALID_OPERATION` (`TexImageViaGPU`); `OffscreenCanvas` без
    /// контекста (`kInvalidSourceImageStatus`) — без загрузки и ошибки.
    pub fn canvas<'s>(self, this: Gc<'s, GlObject>, cx: &mut Scope<'s, '_>, src: CanvasSource<'s>) -> Fallible<()> {
        if !enter(&this) {
            return Ok(());
        }
        let (px, size, clean, webgl) = match src {
            CanvasSource::Element(el) => {
                let webgl = el.rare(cx).and_then(|r| r.webgl_context.get(cx));
                (crate::bitmap::canvas_image(cx, el), crate::canvas::canvas_size(cx, &el), crate::canvas::origin_clean(cx, el), webgl)
            }
            CanvasSource::Offscreen(c) => {
                let px = if offscreen_canvas::has_context(cx, &c) { offscreen_canvas::source_image(cx, &c) } else { None };
                (px, offscreen_canvas::size(cx, &c), offscreen_canvas::origin_clean(cx, &c), None)
            }
        };
        // `IsPaintable`: у контекста есть кадр или размер холста допустим (`IsValidImageSize`).
        if px.is_none() && !offscreen_canvas::valid_image_size(size) {
            this.synthesize(INVALID_VALUE);
            return Ok(());
        }
        if !clean {
            return Err(dom_err("SecurityError", "Tainted canvases may not be loaded."));
        }
        let host = (size.0.min(i32::MAX as u32) as i32, size.1.min(i32::MAX as u32) as i32);
        let call = TexCall { size: Some(self.size.unwrap_or(host)), ..self };
        if !call.bound(this, cx) || !call.valid(&this, true, call.size.unwrap_or(host)) || call.sub_rect(&this, host).is_none() {
            return Ok(());
        }
        // `CanUseTexImageViaGPU`: прочие форматы у Blink идут снимком (у потерянного — прозрачным).
        if self.volume.is_none() && webgl.is_some_and(|c| c.lost()) && call.format != 0x8D94 && call.ty != HALF_FLOAT_OES {
            this.synthesize(INVALID_OPERATION);
            return Ok(());
        }
        if let Some(px) = px {
            call.upload(&this, &px, this.gl(|g| g.unpack_flags()));
        }
        Ok(())
    }

    /// `ImageBitmap` (`TexImageHelperImageBitmap`, `ValidateImageBitmap`): закрытый — `INVALID_VALUE`, с
    /// чужими пикселями — `SecurityError`; подпрямоугольник — до формата; без переворота,
    /// премультиплицирован по типу альфы картинки (`GetAlphaType`), флаги `UNPACK_*_WEBGL` не смотрятся.
    pub fn bitmap<'s>(self, this: Gc<'s, GlObject>, cx: &mut Scope<'s, '_>, b: Gc<'s, ImageBitmap>) -> Fallible<()> {
        if !enter(&this) {
            return Ok(());
        }
        let Some(px) = b.image(cx) else {
            this.synthesize(INVALID_VALUE);
            return Ok(());
        };
        if !b.origin_clean() {
            return Err(dom_err("SecurityError", "The ImageBitmap contains cross-origin data, and may not be loaded."));
        }
        let size = (px.width() as i32, px.height() as i32);
        let call = TexCall { size: Some(self.size.unwrap_or(size)), ..self };
        if call.bound(this, cx) && call.sub_rect(&this, size).is_some() && call.valid(&this, true, call.size.unwrap_or(size)) {
            call.upload(&this, &px, (false, b.premultiplied()));
        }
        Ok(())
    }

    /// `HTMLVideoElement` (`ValidateHTMLVideoElement`): видео не воспроизводится, готового кадра нет, поэтому
    /// `videoWidth`/`videoHeight` — 0: `INVALID_VALUE` («no video») до проверки привязки.
    pub fn video(self, this: Gc<'_, GlObject>) {
        if enter(&this) {
            this.synthesize(INVALID_VALUE);
        }
    }

    /// `VideoFrame` (`TexImageHelperVideoFrame`): кадра у объекта-заглушки нет, как у закрытого, —
    /// `INVALID_OPERATION`, но привязка проверяется раньше.
    pub fn video_frame<'s>(self, this: Gc<'s, GlObject>, cx: &mut Scope<'s, '_>) {
        if enter(&this) && self.bound(this, cx) {
            this.synthesize(INVALID_OPERATION);
        }
    }

    /// `ValidateTexImageSubRectangle`: прямоугольник `UNPACK_SKIP_*` и явных размеров внутри источника
    /// `source`, иначе `INVALID_OPERATION`.
    fn sub_rect(&self, this: &GlObject, source: (i32, i32)) -> Option<(u32, u32, u32, u32)> {
        let (w, h) = self.size.unwrap_or(source);
        let (x, y) = this.gl(|g| g.unpack_skip());
        let inside = |at: i32, len: i32, all: i32| at >= 0 && i64::from(at) + i64::from(len) <= i64::from(all);
        if w < 0 || h < 0 {
            this.synthesize(INVALID_VALUE);
            return None;
        }
        if !inside(x, w, source.0) || !inside(y, h, source.1) {
            this.synthesize(INVALID_OPERATION);
            return None;
        }
        // Слои `texImage3D` лежат в источнике друг под другом.
        if let Some((_, d)) = self.volume
            && (d < 1 || i64::from(self.image_height(this, h)) * i64::from(d - 1) + i64::from(h) + i64::from(y) > i64::from(source.1))
        {
            this.synthesize(INVALID_OPERATION);
            return None;
        }
        Some((x as u32, y as u32, w as u32, h as u32))
    }

    /// Шаг слоёв источника в строках (`UNPACK_IMAGE_HEIGHT`, 0 — высота слоя).
    fn image_height(&self, this: &GlObject, h: i32) -> i32 {
        match int(this, 0x806E) {
            0 => h,
            n => n,
        }
    }

    /// `TexImageSkImage`: подпрямоугольник, упаковка ([`convert::pack_source`]; нет такого сочетания —
    /// `INVALID_VALUE`), загрузка плотных строк.
    fn upload(&self, this: &GlObject, px: &Pixels, (flip, premultiply): (bool, bool)) {
        let Some(rect) = self.sub_rect(this, (px.width() as i32, px.height() as i32)) else { return };
        let TexCall { sub, target, level, internal, format, .. } = *self;
        let ty = if self.ty == UNSIGNED_INT_10F_11F_11F_REV { FLOAT } else { self.ty };
        if let Some(volume) = self.to_volume(rect.2 as i32, rect.3 as i32, ty) {
            let (x, y, w, h) = rect;
            let step = self.image_height(this, volume.size[1]) as u32;
            let pack = |bytes: usize| {
                let mut data = Vec::new();
                if this.gl(|g| g.volume_beyond(&volume)) {
                    return Ok(data);
                }
                data.try_reserve_exact(bytes).map_err(|_| wg::consts::OUT_OF_MEMORY)?;
                for k in 0..volume.size[2] as u32 {
                    convert::pack_into(&mut data, px, (x, y + k * step, w, h), flip, premultiply, format, ty).ok_or(INVALID_VALUE)?;
                }
                Ok(data)
            };
            return match convert::volume_bytes(format, ty, volume.size).and_then(pack) {
                Ok(data) => this.gl(|g| g.tex_image_3d(&volume, wg::VolumeData::Packed(&data))),
                Err(err) => this.synthesize(err),
            };
        }
        // За пределом хранилища будет только ошибка: источник не копируется.
        let beyond = sub.is_none() && this.gl(|g| g.tex_image_beyond(target, level, rect.2 as i32, rect.3 as i32));
        let data = if beyond && convert::packable(format, ty) { Some(Vec::new()) } else { convert::pack_source(px, rect, flip, premultiply, format, ty) };
        match data {
            Some(data) => this.gl(|g| g.tex_image_2d_packed(sub, target, level, internal, rect.2 as i32, rect.3 as i32, format, ty, &data)),
            None => this.synthesize(INVALID_VALUE),
        }
    }
}
