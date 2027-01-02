//! Список отображения и растеризация на CPU-поверхности Skia (этап 7, снимки). См. `SPEC.md`.

use std::collections::HashMap;
use std::sync::Arc;

use skia_safe as sk;
use sk::{
    AlphaType, ColorType, GlyphId, ImageInfo, Paint, Point, RoundOut, TextBlobBuilder,
    shaper::run_handler::{Buffer, RunHandler, RunInfo},
};

use crate::Font;
use crate::filter::{self, Blend, FilterOp};
use crate::border::{BorderPainter, Edge, IRect};
use crate::image::Image;
use crate::show::Recorded;
use crate::spacing::{self, Shifts, Spacing};

mod contour;
mod decoration;
mod frame;
mod image;
mod scrollbar;
mod shadow;
mod shaped;
mod surface;
mod transform;

pub use contour::{Contour, InnerContour, Radii};
pub(crate) use contour::Snapped;
pub use decoration::{Decoration, Ink, LineKind, LineOffset, LinePosition, LineSpec, LineStyle, LineThickness};
pub use frame::{FrameContent, FrameSlot, Frames, record_frame};
pub(crate) use frame::none as no_frames;
pub use scrollbar::{ScrollArrows, ScrollAxis, ScrollCorner, Scrollbars};
pub use shadow::{BoxShadow, Shadow, ShadowLayer};
pub use surface::Surface;
use shaped::Shaped;

/// Цвет sRGB без премультипликации.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Rgba {
        Rgba { r, g, b, a }
    }
}

/// Прямоугольник в CSS-пикселях страницы.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Rect {
        Rect { x, y, width, height }
    }
}

/// Стиль стороны рамки (`hidden` передаётся как `None`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BorderStyle {
    #[default]
    None,
    Solid,
    Dashed,
    Dotted,
    Double,
}

/// Рамка бокса; массивы — по сторонам в порядке CSS: верх, право, низ, лево.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Border {
    /// Внешний край рамки (border box).
    pub rect: Rect,
    pub widths: [f32; 4],
    pub colors: [Rgba; 4],
    pub styles: [BorderStyle; 4],
}

/// Рамка скруглённого бокса.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct BorderContour {
    pub border: Border,
    pub radii: Radii,
    /// Команда внутри отсечения внешним контуром, то есть в слое против ореола фона (Blink
    /// `kBackgroundBleedClipLayer`): внешний край режет отсечение, сама рамка его не сглаживает.
    pub clipped: bool,
}

/// Команда списка отображения. Координаты — CSS-пиксели страницы.
#[derive(Clone)]
pub enum Item<'f> {
    Fill { rect: Rect, color: Rgba },
    /// Заливка контура (`GraphicsContext::FillRoundedRect`): со сглаживанием; без радиусов — как
    /// `Fill`.
    FillContour { contour: Box<Contour>, color: Rgba },
    /// Заливка контура между краями рамки или по полю содержимого.
    FillInner { contour: Box<InnerContour>, color: Rgba },
    Border(Border),
    /// Рамка бокса со скруглёнными углами.
    BorderContour(Box<BorderContour>),
    /// Отрезок текста в одну строку: `x` — начало, `baseline` — базовая линия, `spacing` —
    /// `letter-spacing` и `word-spacing`.
    Text { font: Font<'f>, text: String, x: f32, baseline: f32, color: Rgba, spacing: Spacing },
    PushClip(Rect),
    /// Отсечение прямоугольником и контуром до парного `PopClip`.
    PushClipContour(Box<(Rect, Contour)>),
    /// Отсечение выпуклым многоугольником без сглаживания до парного `PopClip` (область разрезанной
    /// плоскости, viz `SoftwareRenderer::DoDrawQuad`): соседние части делят пиксели без шва.
    PushClipPolygon(Box<[(f32, f32)]>),
    /// Отсечение контуром между краями рамки или полем содержимого до парного `PopClip`.
    PushClipInner(Box<InnerContour>),
    PopClip,
    /// Непрозрачность группы `0..=1` до парного `PopOpacity`.
    PushOpacity(f32),
    PopOpacity,
    /// Смешивание группы с тем, что под ней (`mix-blend-mode`), и её непрозрачность — одним слоем,
    /// до парного `PopBlend`.
    PushBlend(Blend, f32),
    PopBlend,
    /// Фильтр группы до парного `PopFilter`; действующее отсечение режет результат, а не вход.
    PushFilter(Arc<[FilterOp]>),
    PopFilter,
    /// Преобразование команд до парного `PopTransform`: матрица 3×3 по строкам (столбец — точка
    /// `(x, y, 1)`) в CSS-пикселях страницы, поверх уже действующих, и начало координат, в которых
    /// рисуются команды, — начало бокса, как у Blink: растр фигуры зависит от её места до матрицы.
    PushTransform(Box<[f64; 9]>, (f32, f32)),
    PopTransform,
    /// Плоскость 3D-сцены до парного `PopSurface`: команды — в свою поверхность, она — под матрицей.
    PushSurface(Box<Surface>),
    PopSurface,
    Shadow(Shadow<'f>),
    Decoration(Box<Decoration<'f>>),
    /// Картинка целиком в `dest` (`GraphicsContext::DrawImage`): `dest` — бокс объекта
    /// (`object-fit`), `clip` — обрезка (бокс содержимого), если объект шире его.
    Image { image: Image, dest: Rect, clip: Option<Rect>, sampling: Sampling },
    /// Картинка плитками (`Image::DrawPattern`): закрашивается `area`, `tile` — положение
    /// и размер одной плитки, `spacing` — промежуток между плитками (`round`/`space`).
    ImageTiled { image: Image, area: Rect, tile: Rect, spacing: (f32, f32), sampling: Sampling },
    /// Содержимое вложенного кадра `id` в блоке содержимого владельца `dest`; `clip` — внутренний
    /// контур владельца с `border-radius`. Рисует его [`Frames`]; в PDF команды нет.
    Frame { id: u32, dest: Rect, clip: Option<Box<Contour>> },
    /// Маска (`mask-image`): команды до `MaskLayer` рисуются в отдельный слой, команды от
    /// `MaskLayer` до `PopMask` — слой маски, он накладывается по альфе (`DstIn`).
    PushMask,
    MaskLayer,
    PopMask,
    Scrollbars(Box<Scrollbars<'f>>),
    /// Узел дерева структуры PDF (`PdfNode::id`), которому принадлежат следующие команды (Blink
    /// `GraphicsContext::SetDOMNodeId`); 0 — никакому. Растр команду пропускает.
    Node(i32),
}

/// Выборка пикселей картинки (`image-rendering`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Sampling {
    /// `auto`, `smooth`, `high-quality`: `InterpolationQuality::kInterpolationDefault` (Medium).
    #[default]
    Smooth,
    /// `pixelated`, `crisp-edges`: `kInterpolationNone`.
    Pixelated,
}

impl Sampling {
    /// `cc::PaintFlags::FilterQualityToSkSamplingOptions`.
    fn sk(self) -> sk::SamplingOptions {
        match self {
            Sampling::Smooth => sk::SamplingOptions::new(sk::FilterMode::Linear, sk::MipmapMode::Nearest),
            Sampling::Pixelated => sk::SamplingOptions::new(sk::FilterMode::Nearest, sk::MipmapMode::None),
        }
    }
}

/// Плоский список отображения в порядке отрисовки.
#[derive(Clone, Default)]
pub struct DisplayList<'f> {
    pub items: Vec<Item<'f>>,
}

impl DisplayList<'_> {
    /// Первый кусок содержимого — заливки до смены свойств отрисовки — непрозрачен под всей `area`.
    pub fn opaque_under(&self, area: Rect) -> bool {
        self.items.iter().map_while(|i| if let Item::Fill { rect, color } = i { Some((rect, color.a)) } else { None }).any(|(f, a)| {
            a == 255
                && f.x <= area.x
                && f.y <= area.y
                && f.x + f.width >= area.x + area.width
                && f.y + f.height >= area.y + area.height
        })
    }
}

/// Пиксели RGBA8888 без премультипликации, строки сверху вниз без выравнивания.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pixels {
    width: u32,
    height: u32,
    data: Vec<u8>,
}

impl Pixels {
    /// RGBA без премультипликации (вход `putImageData`, узоров и кодеров). `Empty` — нулевая
    /// сторона или длина данных не `width*height*4`.
    pub fn new(width: u32, height: u32, data: Vec<u8>) -> Result<Pixels, RasterError> {
        if width == 0 || height == 0 || data.len() as u64 != u64::from(width) * u64::from(height) * 4 {
            return Err(RasterError::Empty);
        }
        Ok(Pixels { width, height, data })
    }
    /// RGBA без премультипликации; `data.len()` должно быть `width*height*4`.
    pub(crate) fn from_parts(width: u32, height: u32, data: Vec<u8>) -> Pixels {
        debug_assert_eq!(data.len(), width as usize * height as usize * 4);
        Pixels { width, height, data }
    }
    /// Часть изображения; `None` — пустая или выходит за края.
    pub fn part(&self, r: crate::IntRect) -> Option<Pixels> {
        let int = |v: i32| usize::try_from(v).ok();
        let (x, y, w, h) = (int(r.x)?, int(r.y)?, int(r.w)?, int(r.h)?);
        let row = self.width as usize * 4;
        if w == 0 || h == 0 || x + w > self.width as usize || y + h > self.height as usize {
            return None;
        }
        let data = self.data.chunks_exact(row).skip(y).take(h).flat_map(|line| &line[x * 4..(x + w) * 4]).copied().collect();
        Some(Pixels::from_parts(w as u32, h as u32, data))
    }
    pub fn width(&self) -> u32 {
        self.width
    }
    pub fn height(&self) -> u32 {
        self.height
    }
    pub fn data(&self) -> &[u8] {
        &self.data
    }
    /// Пиксель `(x, y)`; `None` вне изображения.
    pub fn pixel(&self, x: u32, y: u32) -> Option<Rgba> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let i = (y as usize * self.width as usize + x as usize) * 4;
        let p = &self.data[i..i + 4];
        Some(Rgba::new(p[0], p[1], p[2], p[3]))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RasterError {
    /// Область пуста после перевода в пиксели устройства, либо не конечна.
    Empty,
    /// Масштаб не конечен или не больше нуля.
    BadScale,
    /// Больше `MAX_SIDE` по стороне или `MAX_PIXELS` по площади.
    TooLarge { width: u64, height: u64 },
    /// `PopClip`/`PopOpacity`/`PopTransform`/`MaskLayer`/`PopMask` без парной команды или не того вида.
    Unbalanced,
    /// Skia не создала поверхность или не отдала пиксели.
    Surface,
    /// Качество JPEG больше `MAX_JPEG_QUALITY` или WebP больше `MAX_WEBP_QUALITY`.
    BadQuality,
    /// Кодировщик PNG, JPEG или WebP вернул ошибку.
    Encode,
}

impl std::fmt::Display for RasterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for RasterError {}

/// Наибольшая сторона снимка в пикселях устройства.
pub const MAX_SIDE: u32 = 16384;
/// Наибольшая площадь снимка в пикселях устройства (256 МиБ RGBA).
pub const MAX_PIXELS: u64 = 1 << 26;

/// Перевод из CSS-пикселей страницы в пиксели устройства относительно области снимка.
#[derive(Clone, Copy)]
pub(crate) struct Map {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) s: f32,
}

impl Map {
    fn pt(self, x: f32, y: f32) -> (f32, f32) {
        ((x - self.x) * self.s, (y - self.y) * self.s)
    }
    /// Отсчёт от точки страницы, округлённой до целого пикселя устройства
    /// (`UpdateForPaintOffsetTranslation`, paint_property_tree_builder.cc:746): сетка та же.
    fn from(self, (x, y): (f32, f32)) -> Map {
        let (dx, dy) = self.pt(x, y);
        Map { x: self.x + dx.round() / self.s, y: self.y + dy.round() / self.s, s: self.s }
    }
    /// Прямоугольник в пикселях устройства без привязки к сетке.
    fn rect(self, r: Rect) -> sk::Rect {
        let (x, y) = self.pt(r.x, r.y);
        sk::Rect::from_xywh(x, y, r.width * self.s, r.height * self.s)
    }
    /// [`Map::irect`] без сторон `insets` (`LayoutUnit` устройства): `ToRoundedPoint` и
    /// `SnapSizeToPixelAllowingZero`, размер не меньше нуля.
    fn irect_inset(self, r: Rect, insets: [i64; 4]) -> IRect {
        let (l, t) = self.pt(r.x, r.y);
        let (rr, b) = self.pt(r.x + r.width, r.y + r.height);
        let [top, right, bottom, left] = insets;
        let (l, t) = (layout_raw(l) + left, layout_raw(t) + top);
        let (w, h) = ((layout_raw(rr) - right - l).max(0), (layout_raw(b) - bottom - t).max(0));
        let (x, y) = (round_raw(l), round_raw(t));
        IRect { l: x, t: y, r: x + snap_size_allowing_zero(w, l), b: y + snap_size_allowing_zero(h, t) }
    }
    /// `ToPixelSnappedRect`: начало округляется, размер — `SnapSizeToPixel` (непустой бокс
    /// не схлопывается в ноль). Координаты — в `LayoutUnit` (1/64, насыщение).
    fn irect(self, r: Rect) -> IRect {
        let (l, t) = self.pt(r.x, r.y);
        let (rr, b) = self.pt(r.x + r.width, r.y + r.height);
        let (l, t, rr, b) = (layout_raw(l), layout_raw(t), layout_raw(rr), layout_raw(b));
        let (x, y) = (round_raw(l), round_raw(t));
        IRect { l: x, t: y, r: x + snap_size(rr - l, l), b: y + snap_size(b - t, t) }
    }
    /// Место кадра: начало и размер округляются порознь, размер от положения не зависит
    /// (`LayoutReplaced::PreSnappedRectForPersistentSizing`) — и в `LayoutUnit` переводится сам, а не
    /// разностью краёв.
    fn irect_persistent(self, r: Rect) -> IRect {
        let (l, t) = self.pt(r.x, r.y);
        let size = |v: f32| round_raw(layout_raw(v * self.s));
        let (x, y) = (round_raw(layout_raw(l)), round_raw(layout_raw(t)));
        IRect { l: x, t: y, r: x + size(r.width), b: y + size(r.height) }
    }
}

/// Предел `LayoutUnit::Max().ToInt()` в целых пикселях.
const LAYOUT_INT_MAX: i32 = i32::MAX >> 6;

/// Сырое значение `LayoutUnit` (1/64 px): усечение, насыщение в `i32`, NaN — 0.
fn layout_raw(v: f32) -> i64 {
    i64::from((v * 64.0) as i32)
}

/// `LayoutUnit::Round`: половина — вверх; результат в пределах `LayoutUnit`.
fn round_raw(raw: i64) -> i32 {
    (((raw + 32) >> 6) as i32).clamp(-LAYOUT_INT_MAX - 1, LAYOUT_INT_MAX)
}

/// `SnapSizeToPixel` (`layout_unit.h`): `round(frac(loc) + size) - round(frac(loc))`, дробная
/// часть со знаком (`%`); ноль для размера больше 4/64 px заменяется на ±1.
fn snap_size(size: i64, loc: i64) -> i32 {
    let v = snap_size_allowing_zero(size, loc);
    if v == 0 && size.abs() > 4 { if size > 0 { 1 } else { -1 } } else { v }
}

/// `SnapSizeToPixelAllowingZero` (`layout_unit.h`).
fn snap_size_allowing_zero(size: i64, loc: i64) -> i32 {
    let frac = loc % 64;
    (((frac + size + 32) >> 6) - ((frac + 32) >> 6)) as i32
}

/// `StyleBuilderConverter::ClampLineWidth`: ширина рамки в пикселях устройства — вниз до целого,
/// не меньше 1 px для ненулевой, не больше `LayoutUnit::Max().ToInt()`.
fn line_width(w: f32) -> i32 {
    if w > 0.0 && w < 1.0 { 1 } else if w > 0.0 { (w.floor() as i32).min(LAYOUT_INT_MAX) } else { 0 }
}

fn sk_color(c: Rgba) -> sk::Color {
    sk::Color::from_argb(c.a, c.r, c.g, c.b)
}

#[derive(PartialEq)]
enum Group {
    Clip,
    Opacity,
    Blend,
    Filter,
    Transform,
    /// Плоскость сцены (`true`) или группа вокруг неё, нарисованная прямо на холсте.
    Surface(bool),
    MaskContent,
    MaskLayer,
}

/// Поверхность растра страницы — как плитки cc у программного растра: N32 (на платформах профилей
/// — BGRA). Формат виден на пикселях: сглаженные края и полупрозрачное Skia смешивает в N32
/// целочисленными путями, в RGBA — конвейером, и округления расходятся на 1-2 уровня.
pub(crate) fn surface_info(w: i32, h: i32) -> ImageInfo {
    ImageInfo::new((w, h), page_color(), AlphaType::Premul, None)
}

/// N32 растра страницы у Chrome — BGRA (`SK_R32_SHIFT` 16), и так же собрана наша Skia на Windows и
/// Linux. На Mac N32 этой сборки — RGBA (`SkTypes.h:35-43`), BGRA туда рисует конвейер, а не целочисленные
/// блиттеры; каналы они считают одинаково, поэтому под профилем x86-64 берётся N32 сборки (ADR 147).
pub(crate) fn page_color() -> ColorType {
    if cfg!(target_arch = "aarch64") && untra_rasterarch::raster_arch() == Some(untra_rasterarch::Arch::X86_64) {
        ColorType::N32
    } else {
        ColorType::BGRA8888
    }
}

/// Растеризует `list` в области `clip` (CSS px) с масштабом `scale`.
/// Размер результата — `round(clip.width*scale) x round(clip.height*scale)`.
/// `background`: `None` — прозрачный холст.
pub fn rasterize(list: &DisplayList<'_>, clip: Rect, scale: f32, background: Option<Rgba>) -> Result<Pixels, RasterError> {
    rasterize_with(list, clip, scale, background, &mut no_frames)
}

/// [`rasterize`] со вложенными кадрами от `frames`.
pub fn rasterize_with(
    list: &DisplayList<'_>,
    clip: Rect,
    scale: f32,
    background: Option<Rgba>,
    frames: &mut Frames<'_>,
) -> Result<Pixels, RasterError> {
    let _t = crate::stages::span(crate::stages::Stage::Raster);
    let (w, h) = device_size(clip, scale)?;
    crate::skia_init::ensure();
    let info = surface_info(w, h);
    let mut surface = sk::surfaces::raster(&info, None, None).ok_or(RasterError::Surface)?;
    draw_page(surface.canvas(), list, clip, scale, background, frames)?;

    // На непрозрачном фоне альфа всюду 255 и деления на неё нет: Skia только переставляет каналы.
    let opaque = background.is_some_and(|b| b.a == 255);
    let alpha = if opaque { AlphaType::Premul } else { AlphaType::Unpremul };
    let out = ImageInfo::new((w, h), ColorType::RGBA8888, alpha, None);
    let row = w as usize * 4;
    let mut data = vec![0u8; row * h as usize];
    if !surface.canvas().read_pixels(&out, &mut data, row, (0, 0)) {
        return Err(RasterError::Surface);
    }
    debug_assert!(!opaque || data.as_chunks::<4>().0.iter().all(|p| p[3] == 255), "прозрачный пиксель на непрозрачном фоне");
    Ok(Pixels { width: w as u32, height: h as u32, data })
}

/// Записывает кадр окна `--show` вместо растра: те же команды, что у [`rasterize`] на непрозрачном
/// фоне (альфа `background` не учитывается). Пиксели считает [`Recorded::raster`].
pub fn record(list: &DisplayList<'_>, clip: Rect, scale: f32, background: Rgba) -> Result<Recorded, RasterError> {
    record_with(list, clip, scale, background, &mut no_frames)
}

/// [`record`] со вложенными кадрами от `frames`.
pub fn record_with(list: &DisplayList<'_>, clip: Rect, scale: f32, background: Rgba, frames: &mut Frames<'_>) -> Result<Recorded, RasterError> {
    let _t = crate::stages::span(crate::stages::Stage::Raster);
    let (w, h) = device_size(clip, scale)?;
    crate::skia_init::ensure();
    let mut recorder = sk::PictureRecorder::new();
    let bounds = sk::Rect::from_iwh(w, h);
    draw_page(recorder.begin_recording(bounds, false), list, clip, scale, Some(Rgba { a: 255, ..background }), frames)?;
    let picture = recorder.finish_recording_as_picture(Some(&bounds)).ok_or(RasterError::Surface)?;
    Ok(Recorded::new(picture, w as u32, h as u32))
}

/// Размер растра области `clip` в пикселях устройства: стороны округляются, пределы — [`MAX_SIDE`]
/// и [`MAX_PIXELS`].
fn device_size(clip: Rect, scale: f32) -> Result<(i32, i32), RasterError> {
    if !scale.is_finite() || scale <= 0.0 {
        return Err(RasterError::BadScale);
    }
    let (w, h) = ((clip.width * scale).round(), (clip.height * scale).round());
    if !(w.is_finite() && h.is_finite() && clip.x.is_finite() && clip.y.is_finite()) || w < 1.0 || h < 1.0 {
        return Err(RasterError::Empty);
    }
    let (w64, h64) = (w as u64, h as u64);
    if w64 > u64::from(MAX_SIDE) || h64 > u64::from(MAX_SIDE) || w64 * h64 > MAX_PIXELS {
        return Err(RasterError::TooLarge { width: w64, height: h64 });
    }
    Ok((w64 as i32, h64 as i32))
}

/// После `save_layer`: слой с единственной командой остаётся слоем и в записи кадра окна. Без
/// команды между ними `SkRecordOptimize` (`SaveLayerDrawRestoreNooper`, SkRecordOpts.cpp) вносит
/// альфу слоя в саму краску, и пиксели расходятся с прямым растром на 1-2 уровня. Матрица та же.
pub(crate) fn hold_layer(canvas: &sk::Canvas) {
    canvas.set_matrix(&canvas.local_to_device());
}

/// Фон и команды `list` на холст растра; незакрытые группы закрываются.
fn draw_page(
    canvas: &sk::Canvas,
    list: &DisplayList<'_>,
    clip: Rect,
    scale: f32,
    background: Option<Rgba>,
    frames: &mut Frames<'_>,
) -> Result<(), RasterError> {
    canvas.clear(background.map_or(sk::Color::TRANSPARENT, sk_color));
    draw_items(canvas, list, Map { x: clip.x, y: clip.y, s: scale }, false, Outer::default(), frames)?;
    canvas.restore_to_count(1);
    Ok(())
}

/// Рисует команды `list` на `canvas`; `vector` — холст PDF: текст только контурами гарнитуры с
/// исходными символами (без масок DirectWrite). Незакрытые группы остаются на холсте.
pub(crate) fn draw_items(
    canvas: &sk::Canvas,
    list: &DisplayList<'_>,
    map: Map,
    vector: bool,
    outer: Outer,
    frames: &mut Frames<'_>,
) -> Result<(), RasterError> {
    let outer = Outer { smooth: outer.smooth || surface::smooth(&list.items, map), ..outer };
    let at = Place { map, vector, outer, surface: false, layer: filter::Layer::new(canvas.base_layer_size()) };
    draw(canvas, &mut list.items.iter(), at, frames, &mut Areas::default(), None)
}

/// Наибольшая глубина замеров друг в друге: глубже группы без фильтра входят в замер своим
/// содержимым, а не прямоугольником.
const MAX_NESTED_AREAS: usize = 64;

/// Области содержимого групп по адресу открывающей команды.
#[derive(Default)]
struct Areas {
    known: HashMap<*const (), (sk::Rect, Map)>,
    /// Замеры, идущие сейчас друг в друге.
    depth: usize,
}

impl Areas {
    /// Область группы `item` в пикселях `map`: у поверхности внутри группы начало отсчёта своё, на
    /// целое число пикселей дальше.
    fn get(&self, item: &Item<'_>, map: Map) -> Option<sk::Rect> {
        let (area, of) = self.known.get(&std::ptr::from_ref(item).cast())?;
        let by = |from: f32, to: f32| ((from - to) * map.s).round();
        Some(area.with_offset((by(of.x, map.x), by(of.y, map.y))))
    }

    fn insert(&mut self, item: &Item<'_>, map: Map, area: sk::Rect) {
        self.known.insert(std::ptr::from_ref(item).cast(), (area, map));
    }
}

/// Что вокруг холста с командами.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Outer {
    /// Холст уже под преобразованием.
    transformed: bool,
    /// Поверхности кладутся с билинейной выборкой ([`surface::smooth`]).
    smooth: bool,
    /// Холст — поверхность плоскости: матрица её пикселей на экран.
    screen: Option<sk::Matrix>,
}

/// Где рисуются команды [`draw`].
#[derive(Clone, Copy)]
struct Place {
    map: Map,
    vector: bool,
    outer: Outer,
    /// Команды — содержимое поверхности плоскости: они кончаются на `PopSurface`.
    surface: bool,
    /// Слой фильтра вокруг команд.
    layer: filter::Layer,
}

/// Рисует команды `items` на месте `at`. С `outer` — замер области группы, чьё содержимое
/// начинается с `items`, под матрицей `outer` её холста: до конца группы; вместо содержимого
/// вложенной группы и кадра — их области, вместо фигур бокса — его прямоугольник, отсечения не
/// режут (`UpdateEffectBounds` берёт `drawable_bounds` кусков). Область группы остаётся в `areas`.
fn draw(
    canvas: &sk::Canvas,
    items: &mut std::slice::Iter<'_, Item<'_>>,
    at: Place,
    frames: &mut Frames<'_>,
    areas: &mut Areas,
    outer: Option<&sk::Matrix>,
) -> Result<(), RasterError> {
    let Place { mut map, vector, outer: around, surface, layer } = at;
    let scale = map.s;
    let mut stack: Vec<Group> = Vec::new();
    let mut filters = vec![layer];
    let mut shaped = Shaped::default();
    // Матрица холста до округления в `f32`: ей кладутся поверхности viz.
    let mut exact = vec![transform::exact(&canvas.local_to_device_as_3x3())];
    // Переводы снаружи открытых преобразований.
    let mut maps = Vec::new();
    let under = |stack: &[Group]| around.transformed || stack.iter().any(|g| matches!(g, Group::Transform | Group::Surface(true)));
    let fill = |map: Map, rect: Rect, color: Rgba, alpha: f32, transformed: bool| {
        // Фон Blink — `ToPixelSnappedRect`, без сглаживания; сглажен только под матрицей, где края
        // не на целых пикселях.
        let mut p = Paint::default();
        p.set_color(sk_color(color));
        if alpha < 1.0 {
            p.set_alpha_f(p.alpha_f() * alpha);
        }
        p.set_anti_alias(transformed);
        canvas.draw_rect(sk::Rect::from(map.irect(rect).sk_irect()), &p);
    };
    while let Some(item) = items.next() {
        #[cfg(test)]
        tests::COMMANDS.set(tests::COMMANDS.get() + 1);
        if outer.is_some() && let Some(rect) = shape(item) {
            canvas.draw_rect(sk::Rect::from(map.irect(rect).sk_irect()), &Paint::default());
            continue;
        }
        match item {
            // Замер отсечений не видит.
            Item::PushClip(_) | Item::PushClipContour(_) | Item::PushClipPolygon(_) | Item::PushClipInner(_) if outer.is_some() => {
                canvas.save();
                stack.push(Group::Clip);
            }
            Item::Fill { rect, color } => fill(map, *rect, *color, 1.0, under(&stack)),
            Item::FillContour { contour, color } => contour::fill(canvas, map, contour, *color, under(&stack)),
            Item::FillInner { contour, color } => contour::fill_inner(canvas, map, contour, *color, under(&stack)),
            Item::Border(b) => {
                let edges = [0, 1, 2, 3].map(|i| Edge::new(line_width(b.widths[i] * scale), b.colors[i], b.styles[i]));
                BorderPainter::new(canvas, map.irect(b.rect), edges).paint();
            }
            Item::BorderContour(c) => {
                let b = &c.border;
                let edges = [0, 1, 2, 3].map(|i| Edge::new(line_width(b.widths[i] * scale), b.colors[i], b.styles[i]));
                BorderPainter::rounded(canvas, map, c, edges).paint();
            }
            Item::Scrollbars(b) => scrollbar::paint(canvas, map, b),
            Item::Text { font, text, x, baseline, color, spacing } => {
                let origin = map.pt(*x, *baseline);
                let mut p = Paint::default();
                p.set_color(sk_color(*color));
                p.set_anti_alias(true);
                let runs = shaped.take(font, text, (*x, *baseline), *spacing);
                if vector {
                    draw_text_vector(canvas, font, text, *spacing, origin, &p, runs);
                } else {
                    draw_text(canvas, font, text, *spacing, origin, scale, &p, 0.0, runs);
                }
            }
            Item::PushClip(r) => {
                canvas.save();
                transform::clip(canvas, map.irect(*r).sk_irect(), under(&stack));
                stack.push(Group::Clip);
            }
            Item::PushClipContour(c) => {
                canvas.save();
                contour::clip_both(canvas, map, c.0, &c.1, under(&stack));
                stack.push(Group::Clip);
            }
            Item::PushClipPolygon(points) => {
                canvas.save();
                let points: Vec<sk::Point> = points.iter().map(|&(x, y)| map.pt(x, y).into()).collect();
                canvas.clip_path(&sk::Path::polygon(&points, true, None, None), sk::ClipOp::Intersect, false);
                stack.push(Group::Clip);
            }
            Item::PushClipInner(c) => {
                canvas.save();
                contour::clip_inner(canvas, map, c, under(&stack));
                stack.push(Group::Clip);
            }
            Item::PushTransform(m, (x, y)) => {
                let inside = map.from((*x, *y));
                canvas.save();
                transform::concat(canvas, map, inside, m);
                exact.push(transform::mul(&exact[exact.len() - 1], &transform::device(map, inside, m)));
                maps.push(std::mem::replace(&mut map, inside));
                stack.push(Group::Transform);
            }
            // Замеру области довольно прямоугольника плоскости.
            Item::PushSurface(s) if outer.is_some() && !s.is_group() => {
                canvas.save();
                transform::concat(canvas, map, map, &s.matrix);
                canvas.draw_rect(map.rect(s.rect), &Paint::default());
                canvas.restore();
                *items = items.as_slice().get(surface::end(items.as_slice()) + 1..).unwrap_or_default().iter();
            }
            Item::PushSurface(s) => {
                let to_screen = around.screen.or((!around.transformed).then(sk::Matrix::default));
                let base = &exact[exact.len() - 1];
                let open = if vector || outer.is_some() { None } else { surface::Open::new(canvas, base, to_screen.as_ref(), map, s) };
                let Some(mut open) = open else {
                    canvas.save();
                    transform::concat(canvas, map, map, &s.matrix);
                    exact.push(transform::mul(&exact[exact.len() - 1], &transform::device(map, map, &s.matrix)));
                    maps.push(map);
                    stack.push(Group::Surface(!s.is_group()));
                    continue;
                };
                let group = surface::group(items);
                open.flood(items);
                let screen = to_screen.unwrap_or_default() * open.to();
                let (inside, map_in, transformed) = open.canvas();
                let layer = filter::Layer::new(inside.base_layer_size());
                draw(inside, items, Place { map: map_in, vector, outer: Outer { transformed, screen: Some(screen), ..around }, surface: true, layer }, frames, areas, None)?;
                open.draw(canvas, &group, around.smooth)?;
            }
            Item::PopOpacity | Item::PopBlend | Item::PopFilter | Item::PopMask if outer.is_some() && stack.is_empty() => return Ok(()),
            // Слой маски входит в область группы.
            Item::MaskLayer if outer.is_some() && stack.is_empty() => {}
            // Замеру группы довольно её области.
            Item::PushOpacity(_) | Item::PushBlend(..) | Item::PushMask if outer.is_some() => {
                if areas.depth < MAX_NESTED_AREAS {
                    let here = Place { map, outer: Outer { transformed: under(&stack), ..around }, ..at };
                    let ctm = canvas.local_to_device_as_3x3();
                    let ctm = outer.map_or(ctm, |outer| sk::Matrix::concat(outer, &ctm));
                    let mut inside = items.clone();
                    let area = group_area(item, &mut inside, here, frames, areas, &ctm)?;
                    canvas.draw_rect(area, &Paint::default());
                    *items = items.as_slice().get(surface::end(items.as_slice()) + 1..).unwrap_or_default().iter();
                    continue;
                }
                canvas.save();
                stack.push(match item {
                    Item::PushOpacity(_) => Group::Opacity,
                    Item::PushBlend(..) => Group::Blend,
                    _ => Group::MaskContent,
                });
            }
            Item::PopSurface if surface && stack.is_empty() => return Ok(()),
            // Конец группы плоскости, снятой с её начала (`surface::group`).
            Item::PopOpacity | Item::PopBlend if surface && stack.is_empty() => {}
            Item::Shadow(s) => shadow::draw(canvas, map, s, vector, &mut shaped),
            Item::Decoration(d) => decoration::draw(canvas, map, d, &mut shaped),
            Item::PushOpacity(a) => {
                let alpha = if a.is_nan() { 0.0 } else { a.clamp(0.0, 1.0) };
                // Группа из одной заливки — без слоя, альфа в краске (cc
                // `PlaybackFoldingIterator::FindNextOp`, paint_op_buffer_iterator.cc).
                if let [Item::Fill { rect, color }, Item::PopOpacity, rest @ ..] = items.as_slice() {
                    fill(map, *rect, *color, alpha, under(&stack));
                    *items = rest.iter();
                    continue;
                }
                let here = Place { map, outer: Outer { transformed: under(&stack), ..around }, ..at };
                if alpha >= 1.0 && single(items.as_slice(), here, frames, areas)? {
                    canvas.save();
                } else {
                    let area = layer_area(canvas, item, items, here, frames, areas)?;
                    canvas.save_layer_alpha_f(area, alpha);
                    hold_layer(canvas);
                }
                stack.push(Group::Opacity);
            }
            Item::PushBlend(blend, a) => {
                let mut p = Paint::default();
                p.set_blend_mode(blend.0);
                p.set_alpha_f(if a.is_nan() { 0.0 } else { a.clamp(0.0, 1.0) });
                let here = Place { map, outer: Outer { transformed: under(&stack), ..around }, ..at };
                let area = layer_area(canvas, item, items, here, frames, areas)?;
                let mut rec = sk::canvas::SaveLayerRec::default().paint(&p);
                if let Some(area) = &area {
                    rec = rec.bounds(area);
                }
                canvas.save_layer(&rec);
                hold_layer(canvas);
                stack.push(Group::Blend);
            }
            Item::PushFilter(ops) => {
                let here = Place { map, outer: Outer { transformed: under(&stack), ..around }, ..at };
                if outer.is_none() && !vector && flat_filter(canvas, &exact[exact.len() - 1], (item, ops), items, here, frames, areas)? {
                    continue;
                }
                let mut p = Paint::default();
                let mut layer = *filters.last().expect("слой листа");
                let ctm = canvas.local_to_device_as_3x3();
                let ctm = outer.map_or(ctm, |outer| sk::Matrix::concat(outer, &ctm));
                p.set_image_filter(filter::image_filter(ops, scale, &ctm, &mut layer));
                let deep = outer.is_some() && areas.depth >= MAX_NESTED_AREAS;
                let area = if (vector && outer.is_none() || deep) && !ctm.has_perspective() {
                    None
                } else {
                    Some(group_area(item, &mut items.clone(), Place { layer, ..here }, frames, areas, &ctm)?)
                };
                let mut rec = sk::canvas::SaveLayerRec::default().paint(&p);
                if let Some(area) = &area {
                    rec = rec.bounds(area);
                }
                canvas.save_layer(&rec);
                hold_layer(canvas);
                if let (Some(_), Some(area)) = (outer, area) {
                    canvas.draw_rect(area, &Paint::default());
                    canvas.restore();
                    *items = items.as_slice().get(surface::end(items.as_slice()) + 1..).unwrap_or_default().iter();
                    continue;
                }
                filters.push(layer);
                stack.push(Group::Filter);
            }
            Item::PopClip | Item::PopOpacity | Item::PopBlend | Item::PopFilter | Item::PopTransform | Item::PopSurface => {
                let want = match item {
                    Item::PopClip => Group::Clip,
                    Item::PopOpacity => Group::Opacity,
                    Item::PopBlend => Group::Blend,
                    Item::PopFilter => Group::Filter,
                    Item::PopSurface => Group::Surface(!matches!(stack.last(), Some(Group::Surface(false)))),
                    _ => Group::Transform,
                };
                if stack.pop().as_ref() != Some(&want) {
                    return Err(RasterError::Unbalanced);
                }
                match want {
                    Group::Filter => drop(filters.pop()),
                    Group::Transform | Group::Surface(_) => {
                        exact.pop();
                        map = maps.pop().unwrap_or(map);
                    }
                    _ => {}
                }
                canvas.restore();
            }
            Item::Image { image, dest, clip, sampling } => image::draw_image(canvas, map, image, *dest, *clip, *sampling),
            Item::ImageTiled { image, area, tile, spacing, sampling } => {
                image::draw_tiled(canvas, map, image, *area, *tile, *spacing, *sampling);
            }
            // Замеру области довольно места кадра: запись под чужой матрицей была бы лишней.
            Item::Frame { dest, .. } if outer.is_some() => {
                canvas.draw_rect(sk::Rect::from(map.irect_persistent(*dest).sk_irect()), &Paint::default());
            }
            Item::Frame { id, dest, clip } => frame::draw(canvas, map, (*id, *dest, clip.as_deref()), Outer { transformed: under(&stack), ..around }, frames)?,
            Item::PushMask => {
                let here = Place { map, outer: Outer { transformed: under(&stack), ..around }, ..at };
                let area = layer_area(canvas, item, items, here, frames, areas)?;
                canvas.save_layer_alpha_f(area, 1.0);
                hold_layer(canvas);
                stack.push(Group::MaskContent);
            }
            Item::MaskLayer => {
                if stack.pop() != Some(Group::MaskContent) {
                    return Err(RasterError::Unbalanced);
                }
                // Слой маски (`ScopedMaskPaintState`/`PaintMask`): `SkBlendMode::kDstIn`.
                let mut p = Paint::default();
                p.set_blend_mode(sk::BlendMode::DstIn);
                if outer.is_some() {
                    canvas.save();
                } else {
                    canvas.save_layer(&sk::canvas::SaveLayerRec::default().paint(&p));
                }
                stack.push(Group::MaskLayer);
            }
            Item::PopMask => {
                if stack.pop() != Some(Group::MaskLayer) {
                    return Err(RasterError::Unbalanced);
                }
                canvas.restore();
                canvas.restore();
            }
            Item::Node(id) => {
                if vector {
                    sk::pdf::set_node_id(canvas, *id);
                }
            }
        }
    }
    Ok(())
}

/// Непрозрачная группа, чьё содержимое начинается с `items`, — одна команда Skia: слой ей не нужен
/// (`PlaybackFoldingIterator::FindNextOp`, paint_op_buffer_iterator.cc:96).
fn single(items: &[Item<'_>], at: Place, frames: &mut Frames<'_>, areas: &mut Areas) -> Result<bool, RasterError> {
    let [one, Item::PopOpacity, ..] = items else { return Ok(false) };
    match one {
        Item::Fill { .. } | Item::Text { .. } => Ok(true),
        Item::FillContour { .. } | Item::FillInner { .. } | Item::Border(_) | Item::BorderContour(_) => {
            let mut recorder = sk::PictureRecorder::new();
            let limit = sk::Rect::new(-1e6, -1e6, 1e6, 1e6);
            draw(recorder.begin_recording(limit, false), &mut std::slice::from_ref(one).iter(), at, frames, areas, None)?;
            Ok(recorder.finish_recording_as_picture(None).ok_or(RasterError::Surface)?.approximate_op_count() == 1)
        }
        _ => Ok(false),
    }
}

/// Группа фильтра `ops` под перспективой: содержимое и фильтр — в поверхности масштаба страницы без
/// матрицы, готовые пиксели ложатся под ней (`EffectTree::UpdateSurfaceContentsScale`,
/// property_tree.cc:1271; `SoftwareRenderer::ApplyImageFilter`, software_renderer.cc:942). `items` —
/// сразу за её началом, остаётся за концом; `false` — перспективы нет или поверхность невозможна, и
/// ничего не нарисовано.
fn flat_filter(
    canvas: &sk::Canvas,
    base: &transform::Exact,
    (item, ops): (&Item<'_>, &[FilterOp]),
    items: &mut std::slice::Iter<'_, Item<'_>>,
    at: Place,
    frames: &mut Frames<'_>,
    areas: &mut Areas,
) -> Result<bool, RasterError> {
    let all = items.as_slice();
    let end = surface::end(all);
    if !canvas.local_to_device_as_3x3().has_perspective() || !matches!(all.get(end), Some(Item::PopFilter)) {
        return Ok(false);
    }
    let flat = sk::Matrix::default();
    let content = group_area(item, &mut all[..end].iter(), at, frames, areas, &flat)?;
    let content: sk::IRect = content.round_out();
    let mut layer = filter::Layer::new(content.size());
    let filter = filter::image_filter(ops, at.map.s, &flat, &mut layer);
    let area = filter.as_ref().map_or(content, |f| f.filter_bounds(content, &flat, sk::image_filter::MapDirection::Forward, None));
    // Крупнее предела — только видимое (`CalculateClippedAccumulatedContentRect`, render_surface_impl.cc:252).
    let area = if surface::fits(area) { area } else { visible(canvas, area) };
    let Some(mut open) = surface::Open::flat(base, at.map, area) else { return Ok(false) };
    let screen = at.outer.screen.unwrap_or_default() * open.to();
    let (inside, map, transformed) = open.canvas();
    let mut p = Paint::default();
    p.set_image_filter(filter);
    inside.save_layer(&sk::canvas::SaveLayerRec::default().paint(&p));
    hold_layer(inside);
    let outer = Outer { transformed, screen: Some(screen), ..at.outer };
    draw(inside, &mut all[..end].iter(), Place { map, outer, surface: false, layer, ..at }, frames, areas, None)?;
    inside.restore();
    open.draw(canvas, &surface::Group::default(), at.outer.smooth)?;
    *items = all[end + 1..].iter();
    Ok(true)
}

/// Часть `area`, видимая через отсечение холста, с запасом на сглаженный край.
fn visible(canvas: &sk::Canvas, area: sk::IRect) -> sk::IRect {
    let clip: Option<sk::IRect> = canvas.local_clip_bounds().map(|c| c.with_outset((2.0, 2.0)).round_out());
    clip.and_then(|c| sk::IRect::intersect(&c, &area)).unwrap_or_default()
}

/// Прямоугольник бокса, чью фигуру рисует команда: в границы слоя Blink входит он, а не сама фигура.
fn shape(item: &Item<'_>) -> Option<Rect> {
    match item {
        Item::Fill { rect, .. } => Some(*rect),
        Item::FillContour { contour, .. } => Some(contour.rect),
        Item::FillInner { contour, .. } => Some(contour.outer.rect),
        Item::Border(b) => Some(b.rect),
        Item::BorderContour(c) => Some(c.border.rect),
        _ => None,
    }
}

/// Область содержимого `items` группы `item` под матрицей `ctm`, края — целые, как у
/// `PaintChunk::drawable_bounds`. Без области Skia меряет слой по листу: начало слоя другое, и
/// сглаженные края расходятся на 1-2 уровня, а под перспективой с линией схода на листе обратная
/// проекция бессмысленна, и группа не видна; Chrome границы слою даёт всегда (cc
/// `UpdateSaveLayerBounds`, paint_op_buffer.cc:608). Вложенная группа входит во внешнюю
/// прямоугольником (`ConversionContext::UpdateEffectBounds`, paint_chunks_to_cc_layer.cc:852).
fn group_area(
    item: &Item<'_>,
    items: &mut std::slice::Iter<'_, Item<'_>>,
    at: Place,
    frames: &mut Frames<'_>,
    areas: &mut Areas,
    ctm: &sk::Matrix,
) -> Result<sk::Rect, RasterError> {
    if let Some(area) = areas.get(item, at.map) {
        return Ok(area);
    }
    let limit = sk::Rect::new(-1e6, -1e6, 1e6, 1e6);
    let mut recorder = sk::PictureRecorder::new();
    areas.depth += 1;
    let drawn = draw(recorder.begin_recording(limit, true), items, Place { surface: false, ..at }, frames, areas, Some(ctm));
    areas.depth -= 1;
    drawn?;
    let area = recorder.finish_recording_as_picture(None).ok_or(RasterError::Surface)?.cull_rect();
    let area: sk::IRect = area.round_out();
    let area = sk::Rect::from(area);
    areas.insert(item, at.map, area);
    Ok(area)
}

/// Границы слоя группы `item` без фильтра; у PDF и у пустой группы их нет (`EndEffect`,
/// paint_chunks_to_cc_layer.cc:880).
fn layer_area(
    canvas: &sk::Canvas,
    item: &Item<'_>,
    items: &std::slice::Iter<'_, Item<'_>>,
    at: Place,
    frames: &mut Frames<'_>,
    areas: &mut Areas,
) -> Result<Option<sk::Rect>, RasterError> {
    if at.vector {
        return Ok(None);
    }
    let area = group_area(item, &mut items.clone(), at, frames, areas, &canvas.local_to_device_as_3x3())?;
    Ok((!area.is_empty()).then_some(area))
}

/// Наибольшее качество JPEG (`Page.captureScreenshot`: `quality` в `0..=100`).
pub const MAX_JPEG_QUALITY: u8 = 100;

/// JPEG (`SkJpegEncoder`, libjpeg-turbo): качество `0..=MAX_JPEG_QUALITY`, остальное — настройки
/// кодировщика по умолчанию (4:2:0, альфа отбрасывается, без XMP и ориентации).
pub fn encode_jpeg(p: &Pixels, quality: u8) -> Result<Vec<u8>, RasterError> {
    if quality > MAX_JPEG_QUALITY {
        return Err(RasterError::BadQuality);
    }
    let mut data = p.data.clone();
    let pixmap = pixmap(p, &mut data)?;
    let opts = sk::jpeg_encoder::Options { quality: u32::from(quality), ..Default::default() };
    let mut out = Vec::new();
    if !sk::jpeg_encoder::encode(&pixmap, &mut out, &opts) {
        return Err(RasterError::Encode);
    }
    Ok(out)
}

/// `SkPixmap` поверх копии пикселей: в skia-safe он требует изменяемый буфер, хотя кодировщики
/// только читают.
fn pixmap<'a>(p: &Pixels, data: &'a mut [u8]) -> Result<sk::Pixmap<'a>, RasterError> {
    let info = ImageInfo::new((p.width as i32, p.height as i32), ColorType::RGBA8888, AlphaType::Unpremul, None);
    sk::Pixmap::new(&info, data, p.width as usize * 4).ok_or(RasterError::Encode)
}

/// PNG без вспомогательных блоков (времени, текста, цветового профиля): одинаковые пиксели —
/// побайтно одинаковый файл.
pub fn encode_png(p: &Pixels) -> Result<Vec<u8>, RasterError> {
    let mut data = p.data.clone();
    let pixmap = pixmap(p, &mut data)?;
    let mut out = Vec::new();
    if !sk::png_encoder::encode(&pixmap, &mut out, &sk::png_encoder::Options::default()) {
        return Err(RasterError::Encode);
    }
    Ok(out)
}

/// Текст тем же `SkFont` (хинтинг, сглаживание, субпиксельность из профиля) и тем же shaper,
/// что при замере; размер шрифта умножается на `scale` (как zoom-for-DSF в Blink). `reach` —
/// насколько фильтр маски `p` выводит пиксели за контуры глифов; `shaped` — уже сформованные
/// прогоны отрезка.
#[allow(clippy::too_many_arguments)]
fn draw_text(canvas: &sk::Canvas, font: &Font<'_>, text: &str, spacing: Spacing, origin: (f32, f32), scale: f32, p: &Paint, reach: f32, shaped: Option<Vec<shaped::Run>>) {
    if text.is_empty() {
        return;
    }
    let mut f = font.font.clone();
    f.set_size(font.font.size() * scale);
    // Windows: маска глифа DirectWrite (ClearType 3x1 -> A8), как `SkScalerContext_DW`.
    if font.fonts.windows && f.edging() == sk::font::Edging::SubpixelAntiAlias {
        let Some(clip) = canvas.local_clip_bounds().map(|c| c.with_outset((reach, reach))) else { return };
        let mut builder = TextBlobBuilder::new();
        let runs = match shaped {
            Some(runs) => runs.into_iter().map(|r| (r.font, r.glyphs, r.positions)).collect(),
            None => shape_runs(font, &f, text, spacing, scale, origin).runs.unwrap_or_default(),
        };
        let mut cache = font.fonts.dw_masks.borrow_mut();
        for (rf, glyphs, positions) in runs {
            if run_outside(&clip, &rf, &glyphs, &positions) {
                continue;
            }
            if font.fontations_run(&rf) || !crate::dwmask::draw_glyphs(canvas, &mut cache, &rf, &glyphs, &positions, p) {
                let (g, pos) = builder.alloc_run_pos(&rf, glyphs.len(), None);
                g.copy_from_slice(&glyphs);
                pos.copy_from_slice(&positions);
            }
        }
        if let Some(blob) = builder.make() {
            canvas.draw_text_blob(&blob, (0.0, 0.0), p);
        }
        return;
    }
    let blob = match shaped {
        Some(runs) => shaped::blob(&runs, None),
        None => shape_blob(font, &f, text, spacing, scale, origin),
    };
    let Some(blob) = blob else { return };
    canvas.draw_text_blob(&blob, (0.0, 0.0), p);
}

/// Текст на холсте PDF: прогоны с исходными символами и кластерами (Blink `ShapeResultBloberizer`
/// при печати — `SkTextBlobBuilder::allocRunTextPos`), из них Skia пишет извлекаемый текст.
fn draw_text_vector(canvas: &sk::Canvas, font: &Font<'_>, text: &str, spacing: Spacing, origin: (f32, f32), p: &Paint, shaped: Option<Vec<shaped::Run>>) {
    if text.is_empty() {
        return;
    }
    if let Some(runs) = shaped {
        if let Some(blob) = shaped::blob(&runs, Some(text)) {
            canvas.draw_text_blob(&blob, (0.0, 0.0), p);
        }
        return;
    }
    let mut runs = TextRuns {
        text,
        builder: TextBlobBuilder::new(),
        origin: Point::new(origin.0, origin.1),
        glyphs: Vec::new(),
        positions: Vec::new(),
        clusters: Vec::new(),
        shifts: Shifts::new(text, spacing, 1.0),
    };
    spacing::shape(&font.fonts.shaper, text, &font.font, spacing, &mut runs);
    let Some(blob) = runs.builder.make() else { return };
    canvas.draw_text_blob(&blob, (0.0, 0.0), p);
}

/// Прогоны формирования -> `SkTextBlob` с исходным текстом каждого прогона.
struct TextRuns<'t> {
    text: &'t str,
    builder: TextBlobBuilder,
    origin: Point,
    glyphs: Vec<GlyphId>,
    positions: Vec<Point>,
    clusters: Vec<u32>,
    shifts: Option<Shifts<'t>>,
}

impl RunHandler for TextRuns<'_> {
    fn begin_line(&mut self) {}
    fn run_info(&mut self, _: &RunInfo) {}
    fn commit_run_info(&mut self) {}
    fn run_buffer(&mut self, info: &RunInfo) -> Buffer<'_> {
        let n = info.glyph_count;
        self.glyphs.clear();
        self.glyphs.resize(n, 0);
        self.positions.clear();
        self.positions.resize(n, Point::new(0.0, 0.0));
        self.clusters.clear();
        self.clusters.resize(n, 0);
        let mut b = Buffer::new(&mut self.glyphs, &mut self.positions, self.origin);
        b.clusters = Some(&mut self.clusters);
        b
    }
    fn commit_run_buffer(&mut self, info: &RunInfo) {
        let added = self.shifts.as_ref().map_or(0.0, |s| s.apply(info, &self.clusters, &mut self.positions));
        let range = info.utf8_range.clone();
        let text = self.text.as_bytes().get(range.clone()).unwrap_or_default();
        let (g, p, t, c) = self.builder.alloc_run_text_pos(info.font, info.glyph_count, text.len(), None);
        g.copy_from_slice(&self.glyphs);
        p.copy_from_slice(&self.positions);
        t.copy_from_slice(text);
        let last = text.len().saturating_sub(1);
        for (to, from) in c.iter_mut().zip(&self.clusters) {
            *to = (*from as usize).saturating_sub(range.start).min(last) as u32;
        }
        self.origin.x += info.advance.x + added;
    }
    fn commit_line(&mut self) {}
}

/// Прогон сформированной строки целиком вне отсечения `clip` — маски его глифов не строятся (путь
/// DirectWrite рисует их сам, мимо отсечения Skia). Границы — как у Skia для блоба
/// (`SkTextBlobBuilder::ConservativeRunBounds`, SkTextBlob.cpp): прямоугольник позиций глифов
/// (с вертикальными сдвигами GPOS — стопки меток), расширенный габаритом гарнитуры прогона
/// (`SkFontPriv::GetFontBounds`: `head` × размер × scaleX со скосом); без габарита (вариативные
/// гарнитуры FreeType) — точные границы глифов (`TightRunBounds`). Отсечение `clip` — из
/// `local_clip_bounds` (`SkCanvas::getLocalClipBounds`: отсечение устройства с запасом 1 px под
/// сглаживание), как у `SkCanvas::quickReject` для блоба (`fQuickRejectBounds`, тот же 1 px).
/// Запас в кегль по всем сторонам — наш, не из Skia: маски DirectWrite строятся мимо её границ,
/// и пиксели прогона могут выйти за габарит гарнитуры — хинтинг сдвигает кромки, фильтр ClearType
/// расширяет маску по x, синтетический полужирный утолщает контур; запас только расширяет
/// границы, лишнего не отсекает.
fn run_outside(clip: &sk::Rect, f: &sk::Font, glyphs: &[GlyphId], positions: &[Point]) -> bool {
    let Some(b) = run_bounds(f, glyphs, positions) else { return false };
    let m = f.size();
    b.right + m < clip.left || b.left - m > clip.right || b.bottom + m < clip.top || b.top - m > clip.bottom
}

/// `ConservativeRunBounds` прогона с абсолютными позициями; `None` — границ не вычислить.
fn run_bounds(f: &sk::Font, glyphs: &[GlyphId], positions: &[Point]) -> Option<sk::Rect> {
    let mut m = sk::Matrix::scale((f.size() * f.scale_x(), f.size()));
    m.post_skew((f.skew_x(), 0.0), None);
    let (font, _) = m.map_rect(f.typeface().bounds());
    let b = if !font.is_empty() && font.is_finite() {
        let p = sk::Rect::bounds(positions)?;
        sk::Rect::new(p.left + font.left, p.top + font.top, p.right + font.right, p.bottom + font.bottom)
    } else {
        let mut rects = vec![sk::Rect::default(); glyphs.len()];
        f.get_bounds(glyphs, &mut rects, None);
        let mut it = rects.iter().zip(positions).filter(|(r, _)| !r.is_empty()).map(|(r, p)| r.with_offset(*p));
        let first = it.next()?;
        it.fold(first, |a, r| sk::Rect::new(a.left.min(r.left), a.top.min(r.top), a.right.max(r.right), a.bottom.max(r.bottom)))
    };
    b.is_finite().then_some(b)
}

/// Формирование как в [`shape_blob`], но прогоны остаются списком (шрифт, глифы, позиции).
fn shape_runs(font: &Font<'_>, f: &sk::Font, text: &str, spacing: Spacing, scale: f32, origin: (f32, f32)) -> Runs {
    let mut runs = Runs::new(origin, Some(Vec::new()));
    shape_into(font, f, text, spacing, scale, &mut runs);
    runs
}

/// Формирование `text` шрифтом `f` (копия `SkFont` из `font`, размер умножен на `scale`) тем же
/// shaper -> `SkTextBlob` от `origin`; интервалы умножаются на `scale`.
fn shape_blob(font: &Font<'_>, f: &sk::Font, text: &str, spacing: Spacing, scale: f32, origin: (f32, f32)) -> Option<sk::TextBlob> {
    if text.is_empty() {
        return None;
    }
    let mut runs = Runs::new(origin, None);
    shape_into(font, f, text, spacing, scale, &mut runs);
    runs.builder.make()
}

fn shape_into(font: &Font<'_>, f: &sk::Font, text: &str, spacing: Spacing, scale: f32, runs: &mut Runs) {
    let _t = crate::stages::span(crate::stages::Stage::Shape);
    #[cfg(test)]
    tests::SHAPED.set(tests::SHAPED.get() + 1);
    match Shifts::new(text, spacing, scale) {
        Some(shifts) => {
            let mut spaced = SpacedRuns { runs, clusters: Vec::new(), shifts };
            spacing::shape(&font.fonts.shaper, text, f, spacing, &mut spaced);
        }
        None => font.fonts.shaper.shape(text, f, true, f32::MAX, runs),
    }
}

/// Прогоны формирования -> `SkTextBlob` с абсолютными позициями глифов.
struct Runs {
    builder: TextBlobBuilder,
    origin: Point,
    glyphs: Vec<GlyphId>,
    positions: Vec<Point>,
    /// `Some` — прогоны копятся списком, а не в `builder`.
    runs: Option<Vec<GlyphRun>>,
}

impl Runs {
    fn new(origin: (f32, f32), runs: Option<Vec<GlyphRun>>) -> Runs {
        Runs { builder: TextBlobBuilder::new(), origin: Point::new(origin.0, origin.1), glyphs: Vec::new(), positions: Vec::new(), runs }
    }
}

/// [`Runs`] со сдвигом глифов на интервалы.
struct SpacedRuns<'r, 't> {
    runs: &'r mut Runs,
    clusters: Vec<u32>,
    shifts: Shifts<'t>,
}

impl RunHandler for SpacedRuns<'_, '_> {
    fn begin_line(&mut self) {}
    fn run_info(&mut self, _: &RunInfo) {}
    fn commit_run_info(&mut self) {}
    fn run_buffer(&mut self, info: &RunInfo) -> Buffer<'_> {
        self.clusters.clear();
        self.clusters.resize(info.glyph_count, 0);
        let mut b = self.runs.run_buffer(info);
        b.clusters = Some(&mut self.clusters);
        b
    }
    fn commit_run_buffer(&mut self, info: &RunInfo) {
        let added = self.shifts.apply(info, &self.clusters, &mut self.runs.positions);
        self.runs.commit_run_buffer(info);
        self.runs.origin.x += added;
    }
    fn commit_line(&mut self) {}
}

/// Прогон: шрифт, глифы и их абсолютные позиции.
type GlyphRun = (sk::Font, Vec<GlyphId>, Vec<Point>);

impl RunHandler for Runs {
    fn begin_line(&mut self) {}
    fn run_info(&mut self, _: &RunInfo) {}
    fn commit_run_info(&mut self) {}
    fn run_buffer(&mut self, info: &RunInfo) -> Buffer<'_> {
        self.glyphs.clear();
        self.glyphs.resize(info.glyph_count, 0);
        self.positions.clear();
        self.positions.resize(info.glyph_count, Point::new(0.0, 0.0));
        Buffer::new(&mut self.glyphs, &mut self.positions, self.origin)
    }
    fn commit_run_buffer(&mut self, info: &RunInfo) {
        if let Some(runs) = &mut self.runs {
            runs.push((info.font.clone(), self.glyphs.clone(), self.positions.clone()));
        } else {
            let (g, p) = self.builder.alloc_run_pos(info.font, info.glyph_count, None);
            g.copy_from_slice(&self.glyphs);
            p.copy_from_slice(&self.positions);
        }
        self.origin.x += info.advance.x;
    }
    fn commit_line(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        /// Команд, разобранных `draw` на потоке, вместе с повторами ради областей фильтров.
        pub(super) static COMMANDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        /// Формований отрезков при рисовании на потоке.
        pub(super) static SHAPED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    /// Вложенные фильтры, у каждого — своя перспектива: каждая команда разбирается не больше двух
    /// раз, для области слоя и для растра, на любой глубине.
    #[test]
    fn nested_filters_under_perspective_cost_two_passes() {
        let m = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1e-4, 0.0, 1.0];
        for depth in [1, 6, 12] {
            let mut items = Vec::new();
            for _ in 0..depth {
                items.push(Item::PushTransform(Box::new(m), (0.0, 0.0)));
                items.push(Item::PushFilter([FilterOp::Invert(1.0)].as_slice().into()));
            }
            items.push(Item::Fill { rect: Rect::new(4.0, 4.0, 8.0, 8.0), color: Rgba::new(255, 0, 0, 255) });
            for _ in 0..depth {
                items.push(Item::PopFilter);
                items.push(Item::PopTransform);
            }
            let list = DisplayList { items };
            COMMANDS.set(0);
            let p = rasterize(&list, Rect::new(0.0, 0.0, 16.0, 16.0), 1.0, None).unwrap();
            let red = if depth % 2 == 0 { Rgba::new(255, 0, 0, 255) } else { Rgba::new(0, 255, 255, 255) };
            assert_eq!(p.pixel(7, 7), Some(red), "глубина {depth}");
            let (n, spent) = (list.items.len(), COMMANDS.get());
            assert!(spent <= 2 * n, "глубина {depth}: разобрано {spent} при {n} командах");
        }
    }

    /// Прогон далеко за краем области отсекается, задевающий край — нет; границы прогона
    /// включают стопку меток выше габарита гарнитуры (сдвиги GPOS) и у вариативной гарнитуры
    /// без габарита (точные границы глифов).
    #[test]
    fn runs_outside_clip_are_culled() {
        crate::testfonts::setup();
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/linux-x64-cft157-ref.json");
        let fonts = crate::Fonts::new(&untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap().fonts).unwrap();
        let q = crate::FontQuery { families: &["DejaVu Sans"], size_px: 16.0, weight: 400, italic: false };
        let font = fonts.font(&q).unwrap();
        let clip = sk::Rect::new(0.0, 0.0, 100.0, 100.0);
        let stack = format!("a{}", "\u{301}\u{300}\u{302}".repeat(8));
        let run = |text: &str, baseline: f32| shape_runs(&font, &font.font, text, Spacing::default(), 1.0, (4.0, baseline)).runs.unwrap().remove(0);
        let (f, g, p) = run(&stack, 0.0);
        let b = run_bounds(&f, &g, &p).unwrap();
        let head = f.typeface().bounds().top * 16.0;
        assert!(b.top < head - 3.0 * 16.0, "стопка меток выше габарита: {b:?} / {head}");
        for (baseline, out) in [(-300.0, true), (5000.0, true), (-10.0, false), (50.0, false), (110.0, false)] {
            let (f, g, p) = run("Line jgpqy", baseline);
            assert_eq!(run_outside(&clip, &f, &g, &p), out, "{baseline}");
        }
        // Стопка меток под окном дотягивается до него — не отсекается.
        let (f, g, p) = run(&stack, 100.0 - head + 3.0 * 16.0);
        assert!(!run_outside(&clip, &f, &g, &p));
        // Вариативная гарнитура: у FreeType габарита нет — точные границы глифов.
        let vf = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/webfont/Inter-VF.subset.ttf")).unwrap();
        let vf = sk::Font::from_typeface(sk::FontMgr::new().new_from_data(sk::Data::new_copy(&vf), None).unwrap(), 16.0);
        let ids = vf.text_to_glyphs_vec("Line");
        for (baseline, out) in [(-300.0, true), (5000.0, true), (-10.0, false), (110.0, false)] {
            let pos: Vec<Point> = (0..ids.len()).map(|i| Point::new(4.0 + 9.0 * i as f32, baseline)).collect();
            assert_eq!(run_outside(&clip, &vf, &ids, &pos), out, "VF {baseline}");
        }
    }

    /// Предел вложенности боксов раскладки (1024, `layout/SPEC.md`) в фильтрах под перспективой: замер
    /// области рекурсивен и укладывается в стек потока сессии (64 МБ).
    #[test]
    fn deepest_nested_filters_fit_the_session_stack() {
        let run = || {
            let depth = 1024;
            let mut items = vec![Item::PushTransform(Box::new([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1e-4, 0.0, 1.0]), (0.0, 0.0))];
            items.extend((0..depth).map(|_| Item::PushFilter([FilterOp::Invert(1.0)].as_slice().into())));
            items.push(Item::Fill { rect: Rect::new(4.0, 4.0, 8.0, 8.0), color: Rgba::new(255, 0, 0, 255) });
            items.extend((0..depth).map(|_| Item::PopFilter));
            items.push(Item::PopTransform);
            let p = rasterize(&DisplayList { items }, Rect::new(0.0, 0.0, 16.0, 16.0), 1.0, None).unwrap();
            assert_eq!(p.pixel(7, 7), Some(Rgba::new(255, 0, 0, 255)));
        };
        std::thread::Builder::new().stack_size(64 << 20).spawn(run).unwrap().join().unwrap();
    }

    /// Путь масок DirectWrite (профиль Windows, ClearType): окно у края, к которому снизу
    /// дотягиваются стопки меток строк под ним и арабский текст запасного шрифта с огласовками, —
    /// пиксель в пиксель как вырезка из всего документа.
    #[test]
    fn dwmask_window_edge_mark_stacks_and_fallback_match_full_document() {
        crate::testfonts::setup();
        let load = |name: &str| {
            let path = format!("{}/../profile/examples/{name}.json", env!("CARGO_MANIFEST_DIR"));
            untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap().fonts
        };
        let linux = crate::Fonts::new(&load("linux-x64-cft157-ref")).unwrap();
        // Основной шрифт без арабского: прогон арабского идёт запасной гарнитурой.
        let q = crate::FontQuery { families: &["DejaVu Serif"], size_px: 16.0, weight: 400, italic: false };
        let tf = linux.font(&q).unwrap().font.typeface();
        let fonts = crate::Fonts::new(&load("windows-x64-cft157-ref")).unwrap().windows_rules(true);
        let font = fonts.font_of("DejaVu Serif", tf, 16.0);
        assert_eq!(font.font.edging(), sk::font::Edging::SubpixelAntiAlias, "путь масок DirectWrite");
        assert!(!font.has_glyph('\u{0628}'), "основной шрифт не покрывает арабский");
        // Запасной шрифт арабского: гарнитура из таблицы Linux для `serif` (шрифтов Windows на
        // хосте нет), отрисовка — по правилам Windows.
        let arabic = linux
            .fallback_for_char('\u{0628}', &crate::FontQuery { families: &["serif"], ..q })
            .expect("запасной шрифт для арабского");
        let fallback = fonts.font_of(&arabic.family, arabic.font.typeface(), 16.0);
        assert_ne!(fallback.face, font.face);
        assert!(fallback.has_glyph('\u{0628}'));
        let stack = format!("a{}", "\u{301}\u{300}\u{302}\u{303}".repeat(6));
        let black = Rgba::new(0, 0, 0, 255);
        let items = || crate::DisplayList {
            items: (0..30)
                .flat_map(|i| {
                    let baseline = 30.0 + i as f32 * 45.0;
                    let text = format!("L{i} {stack}");
                    let arabic = "\u{0628}\u{0651}\u{0650}\u{0628}".to_string();
                    [
                        crate::Item::Text { font: font.clone(), text, x: 4.0, baseline, color: black, spacing: Spacing::default() },
                        crate::Item::Text { font: fallback.clone(), text: arabic, x: 120.0, baseline, color: black, spacing: Spacing::default() },
                    ]
                })
                .collect(),
        };
        let white = Some(Rgba::new(255, 255, 255, 255));
        let full = rasterize(&items(), Rect::new(0.0, 0.0, 160.0, 1400.0), 1.0, white).unwrap();
        for top in [0.0f32, 7.0, 300.0, 512.0, 1000.0] {
            let win = rasterize(&items(), Rect::new(0.0, top, 160.0, 40.0), 1.0, white).unwrap();
            for y in 0..win.height() {
                for x in 0..win.width() {
                    assert_eq!(win.pixel(x, y), full.pixel(x, top as u32 + y), "окно {top}: ({x},{y})");
                }
            }
        }
    }

    /// Запись кадра окна `--show`, проигранная на другом потоке, — пиксель в пиксель прямой растр:
    /// текст Skia и масками DirectWrite, группы, маска, плитки, SVG, край области, масштаб.
    #[test]
    fn recorded_frame_is_the_direct_raster() {
        crate::testfonts::setup();
        use crate::svg::{SvgDocument, SvgNode};
        let load = |name: &str| {
            let path = format!("{}/../profile/examples/{name}.json", env!("CARGO_MANIFEST_DIR"));
            untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap().fonts
        };
        let linux = crate::Fonts::new(&load("linux-x64-cft157-ref")).unwrap();
        let windows = crate::Fonts::new(&load("windows-x64-cft157-ref")).unwrap().windows_rules(true);
        let node = |name: &str, attrs: &[(&str, &str)], children| SvgNode {
            name: name.into(),
            attrs: attrs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            children,
        };
        let circle = |fill, x| node("circle", &[("cx", x), ("cy", "9"), ("r", "7.3"), ("fill", fill), ("fill-opacity", "0.55")], Vec::new());
        let root = node("svg", &[("width", "20"), ("height", "20")], vec![
            circle("red", "7"),
            circle("blue", "12"),
            // Слой с единственной заливкой: обводка нулевой ширины не рисуется.
            node("rect", &[("width", "9"), ("height", "20"), ("fill", "blue"), ("fill-opacity", "0.7"), ("stroke", "red"), ("stroke-width", "0"), ("opacity", "0.43")], Vec::new()),
        ]);
        let paint = |s: &str| Some(crate::svg::SvgColor::Rgba(if s == "red" { Rgba::new(255, 0, 0, 255) } else { Rgba::new(0, 0, 255, 255) }));
        let svg = Image::from_svg(SvgDocument::new(&root, &paint).unwrap());
        let ramp = Pixels::new(16, 16, (0..16 * 16u32).flat_map(|i| [(i * 7) as u8, i as u8, 90, (40 + i * 3 % 216) as u8]).collect()).unwrap();
        let ramp = Image::decode(&encode_png(&ramp).unwrap()).unwrap();
        for (what, fonts) in [("skia", &linux), ("dwrite", &windows)] {
            let tf = linux.font(&crate::FontQuery { families: &["DejaVu Serif"], size_px: 16.0, weight: 400, italic: false }).unwrap().font.typeface();
            let font = |size| fonts.font_of("DejaVu Serif", tf.clone(), size);
            assert_eq!(font(16.0).font.edging() == sk::font::Edging::SubpixelAntiAlias && fonts.windows, what == "dwrite", "{what}");
            let text = |size: f32, x: f32, baseline: f32, a: u8| Item::Text {
                font: font(size),
                text: "Ящик Quick jumps".into(),
                x,
                baseline,
                color: Rgba::new(20, 60, 140, a),
                spacing: Spacing::default(),
            };
            let list = DisplayList {
                items: vec![
                    text(16.0, 3.3, 22.6, 255),
                    text(13.0, 180.4, 6.0, 255),
                    text(300.0, 40.0, 260.0, 30),
                    Item::PushOpacity(0.37),
                    text(16.0, 8.0, 48.0, 255),
                    Item::PopOpacity,
                    Item::PushOpacity(0.61),
                    Item::Fill { rect: Rect::new(20.5, 50.2, 90.0, 40.0), color: Rgba::new(200, 30, 90, 130) },
                    Item::PushClip(Rect::new(30.0, 55.0, 60.0, 30.0)),
                    text(21.0, 12.7, 77.3, 170),
                    Item::PopClip,
                    Item::PopOpacity,
                    Item::PushOpacity(0.5),
                    Item::Fill { rect: Rect::new(0.0, 90.0, 33.0, 9.0), color: Rgba::new(11, 99, 201, 77) },
                    Item::PopOpacity,
                    Item::PushBlend(Blend::from_css("multiply").unwrap(), 0.61),
                    Item::PushFilter([crate::FilterOp::Sepia(0.7), crate::FilterOp::Blur(2.0)].as_slice().into()),
                    Item::Fill { rect: Rect::new(60.0, 10.0, 33.0, 60.0), color: Rgba::new(11, 99, 201, 77) },
                    Item::PopFilter,
                    Item::PopBlend,
                    Item::PushMask,
                    text(18.0, 100.0, 120.0, 255),
                    Item::MaskLayer,
                    Item::Image { image: ramp.clone(), dest: Rect::new(90.0, 95.0, 120.0, 40.0), clip: None, sampling: Sampling::Smooth },
                    Item::PopMask,
                    Item::Image { image: svg.clone(), dest: Rect::new(10.0, 100.0, 47.0, 31.0), clip: None, sampling: Sampling::Smooth },
                    Item::ImageTiled { image: svg.clone(), area: Rect::new(0.0, 140.0, 110.0, 40.0), tile: Rect::new(3.0, 143.0, 17.0, 17.0), spacing: (2.0, 0.0), sampling: Sampling::Smooth },
                    Item::ImageTiled { image: ramp.clone(), area: Rect::new(120.0, 140.0, 110.0, 40.0), tile: Rect::new(3.0, 143.0, 23.0, 11.0), spacing: (0.0, 0.0), sampling: Sampling::Smooth },
                    Item::Border(Border {
                        rect: Rect::new(150.0, 20.0, 60.0, 50.0),
                        widths: [3.0, 5.0, 2.0, 7.0],
                        colors: [Rgba::new(9, 120, 40, 140); 4],
                        styles: [BorderStyle::Dotted, BorderStyle::Double, BorderStyle::Dashed, BorderStyle::Solid],
                    }),
                ],
            };
            let ground = Rgba::new(250, 247, 240, 255);
            for (scale, x, y) in [(1.0, 0.0, 0.0), (0.64, 0.0, 7.5), (1.5, 11.3, 3.7)] {
                let area = Rect::new(x, y, 230.0, 190.0);
                let want = rasterize(&list, area, scale, Some(ground)).unwrap();
                let frame = record(&list, area, scale, ground).unwrap();
                assert_eq!(frame.size(), (want.width(), want.height()));
                let got = std::thread::spawn(move || frame.raster()).join().unwrap().unwrap();
                assert_eq!((got.width, got.height), (want.width(), want.height()));
                let off = got.bgra.as_chunks::<4>().0.iter().zip(want.data().as_chunks::<4>().0);
                let off = off.map(|(g, w)| (0..4).map(|i| g[i].abs_diff(w[[2, 1, 0, 3][i]])).max().unwrap());
                assert_eq!((off.clone().max(), off.filter(|&d| d > 0).count()), (Some(0), 0), "{what} x{scale}");
            }
        }
    }
}
