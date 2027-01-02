//! Ядро canvas 2D поверх Skia CPU (ADR 069): порядок операций и параметры Skia — как у
//! `BaseRenderingContext2D`/`CanvasPath` Blink. Без привязок: цвета, шрифты и режимы приходят
//! уже разобранными.

use skia_safe as sk;
use sk::{
    AlphaType, BlendMode, ClipOp, Color4f, ColorType, ImageInfo, Matrix, Paint, PaintCap, PaintJoin, PaintStyle,
    PathBuilder, PathFillType, Point, RRect, Surface, TileMode, Vector, gradient,
};
use std::collections::HashMap;
use std::f32::consts::{FRAC_PI_2, TAU};
use std::ops::Range;

use crate::analytic;
use crate::bitmap::{BitmapImage, Filter};
use crate::gpu::{self, C4, GraphiteRules, Mode};
use crate::raster::{Pixels, RasterError};
use crate::tess_stroke;
use crate::text::{TextAlign, TextLayout, resolve_align};
use crate::{Font, MAX_PIXELS, MAX_SIDE};

/// Цвет canvas: sRGB, компоненты 0..=1, без премультипликации (как `SkColor4f` из `blink::Color`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const TRANSPARENT: Color = Color { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };
    pub const BLACK: Color = Color { r: 0.0, g: 0.0, b: 0.0, a: 1.0 };
    /// 8-битные компоненты и альфа 0..=1 (как `rgba()` CSS).
    pub fn rgba(r: u8, g: u8, b: u8, a: f32) -> Color {
        Color { r: f32::from(r) / 255.0, g: f32::from(g) / 255.0, b: f32::from(b) / 255.0, a }
    }
    fn sk(self) -> Color4f {
        Color4f::new(self.r, self.g, self.b, self.a)
    }
}

/// Вид градиента; углы — в радианах, как в API canvas.
#[derive(Debug, Clone, PartialEq)]
pub enum GradientKind {
    Linear { x0: f32, y0: f32, x1: f32, y1: f32 },
    Radial { x0: f32, y0: f32, r0: f32, x1: f32, y1: f32, r1: f32 },
    Conic { angle: f32, x: f32, y: f32 },
}

/// `CanvasGradient`: стопы в порядке добавления (сортировка устойчивая, как в Blink).
#[derive(Debug, Clone, PartialEq)]
pub struct Gradient {
    pub kind: GradientKind,
    pub stops: Vec<(f32, Color)>,
}

/// Повтор узора (`createPattern`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Repeat {
    Both,
    X,
    Y,
    None,
}

/// `CanvasPattern`: картинка (`None` — прозрачный узор), повтор, матрица узора
/// (`setTransform`, `a b c d e f`) и сглаживание состояния на момент рисования.
#[derive(Debug, Clone, PartialEq)]
pub struct Pattern {
    pub image: Option<BitmapImage>,
    pub repeat: Repeat,
    pub matrix: [f32; 6],
    pub filter: Filter,
}

/// `fillStyle`/`strokeStyle`.
#[derive(Debug, Clone, PartialEq)]
pub enum Style {
    Color(Color),
    Gradient(Gradient),
    Pattern(Pattern),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FillRule {
    NonZero,
    EvenOdd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineCap {
    Butt,
    Round,
    Square,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineJoin {
    Miter,
    Round,
    Bevel,
}

/// Значения `globalCompositeOperation` в порядке спецификации.
pub const COMPOSITE_OPS: [&str; 26] = [
    "source-over", "source-in", "source-out", "source-atop", "destination-over", "destination-in",
    "destination-out", "destination-atop", "lighter", "copy", "xor", "multiply", "screen", "overlay", "darken",
    "lighten", "color-dodge", "color-burn", "hard-light", "soft-light", "difference", "exclusion", "hue",
    "saturation", "color", "luminosity",
];
const BLEND_MODES: [BlendMode; 26] = [
    BlendMode::SrcOver, BlendMode::SrcIn, BlendMode::SrcOut, BlendMode::SrcATop, BlendMode::DstOver,
    BlendMode::DstIn, BlendMode::DstOut, BlendMode::DstATop, BlendMode::Plus, BlendMode::Src, BlendMode::Xor,
    BlendMode::Multiply, BlendMode::Screen, BlendMode::Overlay, BlendMode::Darken, BlendMode::Lighten,
    BlendMode::ColorDodge, BlendMode::ColorBurn, BlendMode::HardLight, BlendMode::SoftLight, BlendMode::Difference,
    BlendMode::Exclusion, BlendMode::Hue, BlendMode::Saturation, BlendMode::Color, BlendMode::Luminosity,
];

/// Режим смешения (не оператор Портера — Даффа) по имени CSS.
pub(crate) fn blend_mode(name: &str) -> Option<BlendMode> {
    let multiply = COMPOSITE_OPS.iter().position(|n| *n == "multiply")?;
    let i = COMPOSITE_OPS.iter().position(|n| *n == name).filter(|i| *i >= multiply)?;
    Some(BLEND_MODES[i])
}

/// Растр canvas — из профиля (`gpu_class.backend`, ADR 112): CPU-конвейер Skia, как Chrome без
/// ускорения, или математика Skia Graphite на Dawn/D3D11, как Chrome с GPU (`gpu.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CanvasRaster {
    #[default]
    Cpu,
    Graphite,
}

/// Состояние для `save()`/`restore()` (`CanvasRenderingContext2DState`).
#[derive(Clone)]
struct State {
    matrix: Matrix,
    fill: Style,
    stroke: Style,
    alpha: f32,
    op: usize,
    line_width: f32,
    cap: LineCap,
    join: LineJoin,
    miter: f32,
    dash: Vec<f32>,
    dash_offset: f32,
    shadow: (f32, f32, f32, Color),
    /// Дизеринг постоянных флагов кисти (`fill_flags_`/`stroke_flags_` Blink): `Gradient::ApplyToFlags`
    /// (platform/graphics/gradient.cc:363) ставит его, `ApplyColorToFlags` (canvas_style.h:125) не
    /// сбрасывает — остаётся до сброса состояния; `save`/`restore` копируют вместе с состоянием.
    fill_dither: bool,
    stroke_dither: bool,
    /// Клипы в координатах устройства (для слоёв растра Graphite).
    clips: Vec<sk::Path>,
}

impl Default for State {
    fn default() -> State {
        State {
            matrix: Matrix::new_identity(),
            fill: Style::Color(Color::BLACK),
            stroke: Style::Color(Color::BLACK),
            alpha: 1.0,
            op: 0,
            line_width: 1.0,
            cap: LineCap::Butt,
            join: LineJoin::Miter,
            miter: 10.0,
            dash: Vec::new(),
            dash_offset: 0.0,
            shadow: (0.0, 0.0, 0.0, Color::TRANSPARENT),
            fill_dither: false,
            stroke_dither: false,
            clips: Vec::new(),
        }
    }
}

/// Контекст canvas 2D на CPU-поверхности Skia N32 premul (как `Canvas2DResourceProvider` без GPU).
pub struct Canvas2D {
    surface: Surface,
    pub(crate) raster: CanvasRaster,
    /// Правила арифметики класса GPU (`set_graphite_rules`); только при `CanvasRaster::Graphite`.
    pub(crate) rules: GraphiteRules,
    /// Текст как у Chrome Windows (`with_raster`).
    windows_text: bool,
    /// Graphite на Dawn с `AttachmentSizePolicy::kMSAARenderArea` (`Pass`): бэкенд Dawn выбирается
    /// по платформе, а не по классу GPU (`DawnContextProvider::GetDefaultBackendType`,
    /// gpu/command_buffer/service/dawn_context_provider.cc:473-501: Windows — D3D11, Apple — Metal,
    /// Linux/Android — Vulkan); `DawnPartialLoadResolveTexture` есть только у D3D11/D3D12
    /// (dawn/native/d3d11/PhysicalDeviceD3D11.cpp:164, d3d12/PhysicalDeviceD3D12.cpp:179).
    msaa_render_area: bool,
    state: State,
    stack: Vec<State>,
    path: PathBuilder,
    /// Путь из одной дуги (`CanvasPath::ArcBuilder` Blink): рисуется `drawArc`, а не путём.
    arc: Option<Arc>,
    /// Graphite: четыре выборки MSAA 4x (RGBA8 premul) пикселей, где они различаются, — до конца
    /// прохода (`DrawPass` с MSAA-рисованиями: resolve в текстуру холста). В `surface` — resolve.
    msaa: HashMap<usize, [[u8; 4]; 4]>,
    /// Graphite: путь обводки, рисуемой сейчас (`Shape` до эффекта пути), — для
    /// `TessellateStrokesRenderStep` в `gpu_cover`.
    tess: Option<sk::Path>,
    /// Graphite: текущий проход (`DrawList` контекста холста) до конца.
    pass: Pass,
}

/// Проход Graphite (`DrawList` до `DrawContext::flush`). На Windows Dawn D3D11 включает
/// `DawnPartialLoadResolveTexture` (dawn/native/d3d11/PhysicalDeviceD3D11.cpp:163-164, запрос —
/// gpu/command_buffer/service/dawn_context_provider.cc:384-393), отсюда
/// `AttachmentSizePolicy::kMSAARenderArea` (src/gpu/graphite/dawn/DawnCaps.cpp:401-404): MSAA-проход
/// с загрузкой (не `kClear`) рисуется в текстуру размера границ прохода, сдвинутую на их левый
/// верхний угол (`get_msaa_size_and_resolve_offset`, src/gpu/graphite/task/RenderPassTask.cpp:41-63),
/// и `sk_FragCoord` — а с ним фаза дизеринга — смещается на этот угол.
#[derive(Default)]
struct Pass {
    /// `LoadOp::kClear`: первый проход холста и проход после полной очистки (`DrawContext::clear`).
    clear: bool,
    /// В проходе есть рендерер с MSAA (тесселяция пути и обводки).
    msaa: bool,
    /// `DrawList::fPassBounds`: объединение `Clip::drawBounds()` рисований (DrawList.cpp:81).
    bounds: Option<sk::Rect>,
    /// Рисования от первого с дизерингом: их цвет зависит от смещения, известного в конце прохода.
    held: Vec<(Mode, Cover)>,
}

/// Фигура рисования для его границ в проходе (`ClipStack::DrawShape::applyStyle`,
/// src/gpu/graphite/ClipStack.cpp:1338-1420): локальные границы `Shape::bounds()` и вид фигуры.
#[derive(Clone, Copy)]
enum Extent {
    /// `Shape::kPath` (границы по контрольным точкам): обводка — с пределом миттера.
    Path(sk::Rect),
    /// `kRect`/`kRRect`: обводка без миттера и без концов.
    Rect(sk::Rect),
    /// `kArc` (границы — овал) и `kLine`: обводка без миттера, с концами.
    Open(sk::Rect),
}

/// Дуга `CanvasPath::Arc` (canvas_path.h): центр, радиус, углы в радианах, `closePath` после неё.
#[derive(Clone, Copy)]
struct Arc {
    x: f32,
    y: f32,
    r: f32,
    start: f32,
    sweep: f32,
    closed: bool,
}

impl Arc {
    fn oval(&self) -> sk::Rect {
        sk::Rect::from_ltrb(self.x - self.r, self.y - self.r, self.x + self.r, self.y + self.r)
    }
}

impl Canvas2D {
    /// Прозрачный холст `width x height`. Ошибки — как у `rasterize`.
    pub fn new(width: u32, height: u32) -> Result<Canvas2D, RasterError> {
        Canvas2D::with_raster(width, height, CanvasRaster::Cpu, false)
    }
    /// Правила арифметики класса GPU профиля (`gpu_class`); без вызова — общий путь Graphite.
    pub fn set_graphite_rules(&mut self, rules: GraphiteRules) {
        self.rules = rules;
    }
    /// То же с выбранным растром; `windows_text` — текст как у Chrome Windows (платформа профиля).
    /// Свойства поверхности (`BaseRenderingContext2D::ComputeSurfaceProps`): на Windows контраст
    /// масок глифов 1.0 и гамма sRGB (`SK_GAMMA_CONTRAST`, `SK_GAMMA_SRGB` в skia/BUILD.gn), без
    /// ClearType геометрия `kUnknown`; обводка текста — по контуру без хинтинга, как его отдаёт
    /// DirectWrite (`SkScalerContext_DW::generatePath`). Иначе — свойства Skia по умолчанию.
    pub fn with_raster(width: u32, height: u32, raster: CanvasRaster, windows_text: bool) -> Result<Canvas2D, RasterError> {
        if width == 0 || height == 0 {
            return Err(RasterError::Empty);
        }
        if width > MAX_SIDE || height > MAX_SIDE || u64::from(width) * u64::from(height) > MAX_PIXELS {
            return Err(RasterError::TooLarge { width: u64::from(width), height: u64::from(height) });
        }
        crate::skia_init::ensure();
        let info = ImageInfo::new_n32_premul((width as i32, height as i32), sk::ColorSpace::new_srgb());
        let props = windows_text.then(|| {
            sk::SurfaceProps::new_with_text_properties(sk::SurfacePropsFlags::empty(), sk::PixelGeometry::Unknown, 1.0, 0.0)
        });
        let surface = sk::surfaces::raster(&info, None, props.as_ref()).ok_or(RasterError::Surface)?;
        Ok(Canvas2D {
            surface,
            raster,
            rules: GraphiteRules::default(),
            windows_text,
            msaa_render_area: raster == CanvasRaster::Graphite && windows_text,
            state: State::default(),
            stack: Vec::new(),
            path: PathBuilder::new(),
            arc: None,
            msaa: HashMap::new(),
            tess: None,
            pass: Pass { clear: true, ..Pass::default() },
        })
    }

    pub fn width(&self) -> u32 {
        self.surface.width() as u32
    }
    pub fn height(&self) -> u32 {
        self.surface.height() as u32
    }

    // ---- состояние ----
    pub fn save(&mut self) {
        self.stack.push(self.state.clone());
        self.surface.canvas().save();
    }
    pub fn restore(&mut self) {
        if let Some(s) = self.stack.pop() {
            self.set_matrix_keep_path(s.matrix);
            self.state = s;
            self.surface.canvas().restore();
        }
    }
    pub fn set_fill_style(&mut self, s: Style) {
        self.state.fill = s;
    }
    pub fn set_stroke_style(&mut self, s: Style) {
        self.state.stroke = s;
    }
    /// Вне `0..=1` и не конечные — без изменений (как сеттер IDL).
    pub fn set_global_alpha(&mut self, a: f32) {
        if (0.0..=1.0).contains(&a) {
            self.state.alpha = a;
        }
    }
    /// Имя из `COMPOSITE_OPS`; иное игнорируется. `false` — имя неизвестно.
    pub fn set_composite(&mut self, name: &str) -> bool {
        COMPOSITE_OPS.iter().position(|n| *n == name).map(|i| self.state.op = i).is_some()
    }
    pub fn set_line_width(&mut self, w: f32) {
        if w.is_finite() && w > 0.0 {
            self.state.line_width = w;
        }
    }
    pub fn set_line_cap(&mut self, c: LineCap) {
        self.state.cap = c;
    }
    pub fn set_line_join(&mut self, j: LineJoin) {
        self.state.join = j;
    }
    pub fn set_miter_limit(&mut self, m: f32) {
        if m.is_finite() && m > 0.0 {
            self.state.miter = m;
        }
    }
    /// Нечётная длина удваивается (как в спецификации); отрицательные/не конечные — без изменений.
    pub fn set_line_dash(&mut self, d: &[f32]) {
        if d.iter().any(|v| !v.is_finite() || *v < 0.0) {
            return;
        }
        let mut v = d.to_vec();
        if v.len() % 2 == 1 {
            v.extend_from_slice(d);
        }
        self.state.dash = v;
    }
    pub fn set_line_dash_offset(&mut self, o: f32) {
        if o.is_finite() {
            self.state.dash_offset = o;
        }
    }
    /// `shadowOffsetX/Y`, `shadowBlur`, `shadowColor`.
    pub fn set_shadow(&mut self, dx: f32, dy: f32, blur: f32, color: Color) {
        self.state.shadow = (dx, dy, blur.max(0.0), color);
    }

    // ---- преобразования: путь хранится в текущих координатах пользователя (как в Blink) ----
    fn set_matrix_keep_path(&mut self, m: Matrix) {
        if let Some(inv) = m.invert() {
            let delta = Matrix::concat(&inv, &self.state.matrix);
            self.flatten_arc();
            self.path.transform(&delta);
        }
        self.state.matrix = m;
        self.surface.canvas().set_matrix(&m.into());
    }
    pub fn transform(&mut self, a: f32, b: f32, c: f32, d: f32, e: f32, f: f32) {
        let m = Matrix::concat(&self.state.matrix, &Matrix::new_all(a, c, e, b, d, f, 0.0, 0.0, 1.0));
        self.set_matrix_keep_path(m);
    }
    pub fn set_transform(&mut self, a: f32, b: f32, c: f32, d: f32, e: f32, f: f32) {
        self.set_matrix_keep_path(Matrix::new_all(a, c, e, b, d, f, 0.0, 0.0, 1.0));
    }
    pub fn translate(&mut self, x: f32, y: f32) {
        self.transform(1.0, 0.0, 0.0, 1.0, x, y);
    }
    pub fn scale(&mut self, x: f32, y: f32) {
        self.transform(x, 0.0, 0.0, y, 0.0, 0.0);
    }
    pub fn rotate(&mut self, a: f32) {
        let (s, c) = a.sin_cos();
        self.transform(c, s, -s, c, 0.0, 0.0);
    }

    // ---- путь ----
    pub fn begin_path(&mut self) {
        self.path = PathBuilder::new();
        self.arc = None;
    }
    /// `UpdatePathFromLineOrArcIfNecessaryForMutation` (canvas_path.cc:766): дуга становится путём
    /// перед любым изменением.
    fn flatten_arc(&mut self) {
        if let Some(a) = self.arc.take() {
            add_ellipse(&mut self.path, a.x, a.y, a.r, a.r, a.start, a.start + a.sweep);
            if a.closed {
                self.path.close();
            }
        }
    }
    pub fn move_to(&mut self, x: f32, y: f32) {
        self.flatten_arc();
        self.path.move_to((x, y));
    }
    pub fn line_to(&mut self, x: f32, y: f32) {
        self.flatten_arc();
        if self.path.is_empty() {
            self.path.move_to((x, y));
        }
        self.path.line_to((x, y));
    }
    pub fn close_path(&mut self) {
        // `CanvasPath::closePath`: у дуги действует только первое закрытие.
        if let Some(a) = &mut self.arc {
            a.closed = true;
        } else if !self.path.is_empty() {
            self.path.close();
        }
    }
    pub fn quadratic_curve_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.flatten_arc();
        self.ensure_start(cx, cy);
        self.path.quad_to((cx, cy), (x, y));
    }
    pub fn bezier_curve_to(&mut self, c1x: f32, c1y: f32, c2x: f32, c2y: f32, x: f32, y: f32) {
        self.flatten_arc();
        self.ensure_start(c1x, c1y);
        self.path.cubic_to((c1x, c1y), (c2x, c2y), (x, y));
    }
    pub fn arc_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, r: f32) {
        self.flatten_arc();
        self.ensure_start(x1, y1);
        self.path.arc_to_tangent((x1, y1), (x2, y2), r);
    }
    fn ensure_start(&mut self, x: f32, y: f32) {
        if self.path.is_empty() {
            self.path.move_to((x, y));
        }
    }
    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        self.flatten_arc();
        self.path.add_rect(sk::Rect::from_xywh(x, y, w, h), sk::PathDirection::CW, 0);
    }
    /// Радиусы углов уже разобраны (верх-лево, верх-право, низ-право, низ-лево).
    pub fn round_rect(&mut self, x: f32, y: f32, w: f32, h: f32, radii: [(f32, f32); 4]) {
        let r = sk::Rect::from_xywh(x, y, w, h);
        let rr = RRect::new_rect_radii(r, &radii.map(|(a, b)| Vector::new(a, b)));
        self.flatten_arc();
        self.path.add_rrect(rr, sk::PathDirection::CW, 0);
    }
    /// `arc()` по `CanvasPath::arc` (canvas_path.cc:~430-478); `false` — отрицательный радиус
    /// (`IndexSizeError`). Первая дуга пустого пути радиусом от 1 запоминается дугой
    /// (`CanvasUsesArcPaintOp`, stable) и рисуется `drawArc`.
    pub fn arc(&mut self, x: f32, y: f32, r: f32, start: f32, end: f32, ccw: bool) -> bool {
        if ![x, y, r, start, end].iter().all(|v| v.is_finite()) {
            return true;
        }
        if r < 0.0 {
            return false;
        }
        if self.state.matrix.invert().is_none() {
            return true;
        }
        if r == 0.0 || start == end {
            return self.ellipse(x, y, r, r, 0.0, start, end, ccw);
        }
        self.flatten_arc();
        let (start, end) = canonical_angles(start, end, ccw);
        if self.path.is_empty() && r >= 1.0 {
            self.arc = Some(Arc { x, y, r, start, sweep: end - start, closed: false });
            return true;
        }
        add_ellipse(&mut self.path, x, y, r, r, start, end);
        true
    }
    /// `ellipse()` по `CanvasPath::ellipse` Blink; `false` — отрицательный радиус.
    #[allow(clippy::too_many_arguments)]
    pub fn ellipse(&mut self, x: f32, y: f32, rx: f32, ry: f32, rot: f32, start: f32, end: f32, ccw: bool) -> bool {
        if [x, y, rx, ry, rot, start, end].iter().any(|v| !v.is_finite()) {
            return true;
        }
        if rx < 0.0 || ry < 0.0 {
            return false;
        }
        self.flatten_arc();
        if start == end && rx == ry {
            self.line_to(x + rx * start.cos(), y + rx * start.sin());
            return true;
        }
        let (start, end) = canonical_angles(start, end, ccw);
        if rx == 0.0 || ry == 0.0 {
            self.degenerate_ellipse(x, y, rx, ry, rot, start, end, ccw);
            return true;
        }
        let back = (rot != 0.0).then(|| {
            let mut m = Matrix::translate((x, y));
            m.pre_rotate(rot.to_degrees(), None);
            m
        });
        let (cx, cy) = if let Some(m) = back {
            if let Some(inv) = m.invert() {
                self.path.transform(&inv);
            }
            (0.0, 0.0)
        } else {
            (x, y)
        };
        add_ellipse(&mut self.path, cx, cy, rx, ry, start, end);
        if let Some(m) = back {
            self.path.transform(&m);
        }
        true
    }
    #[allow(clippy::too_many_arguments)]
    fn degenerate_ellipse(&mut self, x: f32, y: f32, rx: f32, ry: f32, rot: f32, start: f32, end: f32, ccw: bool) {
        let (s, c) = rot.sin_cos();
        let at = |a: f32| {
            let (px, py) = (rx * a.cos(), ry * a.sin());
            (x + c * px - s * py, y + s * px + c * py)
        };
        let p = at(start);
        self.line_to(p.0, p.1);
        if (rx == 0.0 && ry == 0.0) || start == end {
            return;
        }
        let mut a = start - start % FRAC_PI_2;
        if !ccw {
            a += FRAC_PI_2;
            while a < end {
                let p = at(a);
                self.line_to(p.0, p.1);
                a += FRAC_PI_2;
            }
        } else {
            while a > end {
                let p = at(a);
                self.line_to(p.0, p.1);
                a -= FRAC_PI_2;
            }
        }
        let p = at(end);
        self.line_to(p.0, p.1);
    }

    // ---- рисование ----
    pub fn fill(&mut self, rule: FillRule) {
        if let Some(a) = self.arc {
            let paint = self.paint(false);
            if let Some(b) = self.path_bounds(false) {
                self.stick_dither(&paint, Some(b));
            }
            let geom = arc_geom(&a, &self.state.matrix, &paint);
            let ext = self.arc_extent(&a, geom, &paint);
            self.draw(&paint, geom, Some(ext), |c, p| draw_arc(c, &a, p));
            return;
        }
        let path = self.current_path(rule);
        let paint = self.paint(false);
        if let Some(b) = self.path_bounds(false) {
            self.stick_dither(&paint, Some(b));
        }
        self.draw(&paint, path_geom(&path), Some(Extent::Path(*path.bounds())), |c, p| {
            c.draw_path(&path, p);
        });
    }
    pub fn stroke(&mut self) {
        if let Some(a) = self.arc {
            let paint = self.paint(true);
            if let Some(b) = self.path_bounds(true) {
                self.stick_dither(&paint, Some(b));
            }
            self.tess = arc_stroke_path(&a);
            let geom = arc_geom(&a, &self.state.matrix, &paint);
            let ext = self.arc_extent(&a, geom, &paint);
            self.draw(&paint, geom, Some(ext), |c, p| draw_arc(c, &a, p));
            self.tess = None;
            return;
        }
        let path = self.current_path(FillRule::NonZero);
        let paint = self.paint(true);
        if let Some(b) = self.path_bounds(true) {
            self.stick_dither(&paint, Some(b));
        }
        self.tess = Some(path.clone());
        let geom = stroke_geom(&path, &paint, &self.state.matrix);
        let ext = match geom {
            Geom::Shape if path.is_line().is_some() => Extent::Open(*path.bounds()),
            Geom::Shape => Extent::Rect(*path.bounds()),
            _ => path_extent(&path, &paint, &self.state.matrix),
        };
        self.draw(&paint, geom, Some(ext), |c, p| {
            c.draw_path(&path, p);
        });
        self.tess = None;
    }
    pub fn clip(&mut self, rule: FillRule) {
        let path = self.current_path(rule);
        self.surface.canvas().clip_path(&path, ClipOp::Intersect, true);
        self.state.clips.push(path.with_transform(&self.state.matrix));
    }
    /// `isPointInPath` в координатах холста.
    pub fn is_point_in_path(&self, x: f32, y: f32, rule: FillRule) -> bool {
        let path = self.current_path(rule);
        match self.state.matrix.invert() {
            Some(inv) => path.contains(inv.map_point((x, y))),
            None => false,
        }
    }
    fn current_path(&self, rule: FillRule) -> sk::Path {
        let mut p = match self.arc {
            Some(a) => {
                // `UpdatePathFromLineOrArcIfNecessary`: путь дуги без сброса её состояния
                let mut b = PathBuilder::new();
                add_ellipse(&mut b, a.x, a.y, a.r, a.r, a.start, a.start + a.sweep);
                if a.closed {
                    b.close();
                }
                b.detach()
            }
            None => self.path.snapshot(),
        };
        p.set_fill_type(match rule {
            FillRule::NonZero => PathFillType::Winding,
            FillRule::EvenOdd => PathFillType::EvenOdd,
        });
        p
    }
    pub fn fill_rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        let r = sk::Rect::from_xywh(x, y, w, h).sorted();
        let paint = self.paint(false);
        // `ValidateRectForCanvas`: конечные числа и не нулевой размер
        if r.is_finite() && (w != 0.0 || h != 0.0) {
            self.stick_dither(&paint, Some(r));
        }
        self.draw(&paint, rect_geom(r), Some(Extent::Rect(r)), |c, p| {
            c.draw_rect(r, p);
        });
    }
    pub fn stroke_rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        let r = sk::Rect::from_xywh(x, y, w, h).sorted();
        let paint = self.paint(true);
        let b = self.inflate_stroke(r);
        if r.is_finite() && b.is_finite() && (w != 0.0 || h != 0.0) {
            self.stick_dither(&paint, Some(b));
        }
        let ext = if paint.path_effect().is_some() {
            path_extent(&sk::Path::rect(r, None), &paint, &self.state.matrix)
        } else {
            Extent::Rect(r)
        };
        self.draw(&paint, Geom::Shape, Some(ext), |c, p| {
            c.draw_rect(r, p);
        });
    }
    /// `clearRect`: прозрачный прямоугольник без тени, альфы и композиции.
    pub fn clear_rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        let r = sk::Rect::from_xywh(x, y, w, h).sorted();
        if self.raster == CanvasRaster::Graphite {
            // kClear с покрытием: dst * (1 - k), как `copy` прозрачным цветом. Кисть очистки без
            // сглаживания (`GetClearFlags`, canvas_2d_recorder_context.cc:1930-1937): Graphite
            // округляет прямоугольник устройства до пикселей (`snap_rect_to_pixels`,
            // src/gpu/graphite/Device.cpp:186-197 через `Device::drawRect` :915-922).
            let mut p = Paint::default();
            p.set_anti_alias(true);
            let mut m = self.state.matrix;
            let mut r = r;
            if m.rect_stays_rect() {
                r = sk::Rect::from_irect(m.map_rect(r).0.round());
                m = Matrix::new_identity();
            }
            let b = self.draw_bounds(Extent::Rect(r), &p, &m);
            let c = self.gpu_cover(&p, &m, rect_geom(r), Some([0.0; 4]), &|c, p| {
                c.draw_rect(r, p);
            });
            self.record(Mode::Src, c, b, false);
            return;
        }
        let mut p = Paint::default();
        p.set_blend_mode(BlendMode::Clear);
        p.set_anti_alias(true);
        self.surface.canvas().draw_rect(r, &p);
    }
    /// `fillText`/`strokeText` с `textAlign: left`, `textBaseline: alphabetic`, без `maxWidth`:
    /// `x`, `y` — начало алфавитной базовой линии слева.
    pub fn fill_text(&mut self, font: &Font<'_>, text: &str, x: f32, y: f32, stroke: bool) {
        self.draw_text(font, text, f64::from(x), f64::from(y), TextLayout::default(), None, stroke);
    }

    /// `fillText`/`strokeText` (`BaseRenderingContext2D::DrawTextInternal`): текст по словам, как
    /// замер (`measure_text`); `start`/`end` по направлению, сдвиг `center`/`right` на ширину (или
    /// `maxWidth`, если текст шире — тогда сжатие по x с центром в начале координат пользователя),
    /// базовая линия — `TextMetrics::GetFontBaseline`. Неконечные `x`/`y` и `maxWidth` не больше
    /// нуля или неконечный — ничего не рисуется.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_text(
        &mut self,
        font: &Font<'_>,
        text: &str,
        x: f64,
        y: f64,
        layout: TextLayout,
        max_width: Option<f64>,
        stroke: bool,
    ) {
        self.draw_text_pieces(font, &[], text, x, y, layout, max_width, stroke);
    }

    /// `draw_text` с запасными шрифтами: `pieces` — отрезки `text` (байты) со своими шрифтами
    /// (`GfxText::runs`); вне отрезков — `font`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_text_pieces(
        &mut self,
        font: &Font<'_>,
        pieces: &[(Range<usize>, Font<'_>)],
        text: &str,
        x: f64,
        y: f64,
        layout: TextLayout,
        max_width: Option<f64>,
        stroke: bool,
    ) {
        if !x.is_finite() || !y.is_finite() || max_width.is_some_and(|m| !m.is_finite() || m <= 0.0) {
            return;
        }
        let shaped = font.shape_canvas(text, layout.rtl, pieces);
        let font_width = f64::from(shaped.width);
        let use_max = max_width.filter(|&m| m < font_width);
        let width = use_max.unwrap_or(font_width);
        // gfx::PointF(ClampTo<float>(x), ClampTo<float>(y)); сдвиги — в float.
        let (mut lx, mut ly) = (clamp_f32(x), clamp_f32(y));
        match resolve_align(layout) {
            TextAlign::Center => lx = (f64::from(lx) - width / 2.0) as f32,
            TextAlign::Right => lx = (f64::from(lx) - width) as f32,
            _ => {}
        }
        ly += font.font_baseline(layout.baseline);
        let scale = use_max.map(|w| clamp_f32(w / font_width));
        if let Some(k) = scale {
            lx /= k;
        }
        let blob = shaped.blob(Point::new(lx, ly), stroke && self.windows_text);
        // Windows: заливка маской глифа DirectWrite (ClearType 3x1 -> A8), как `SkScalerContext_DW`.
        let dw_runs = (self.windows_text && !stroke).then(|| shaped.runs(Point::new(lx, ly)));
        let paint = self.paint(stroke);
        self.stick_dither(&paint, None);
        self.draw(&paint, Geom::Text, None, |c, p| {
            let Some(blob) = &blob else { return };
            if let Some(k) = scale {
                c.save();
                c.scale((k, 1.0));
            }
            match &dw_runs {
                // Прогоны, к которым модель неприменима, и веб-шрифты Fontations — прежним путём Skia.
                Some(runs) => {
                    let mut rest = sk::TextBlobBuilder::new();
                    let mut cache = font.fonts.dw_masks.borrow_mut();
                    for (run_font, glyphs, pos, fontations) in runs {
                        if *fontations || !crate::dwmask::draw_glyphs(c, &mut cache, run_font, glyphs, pos, p) {
                            let (g, at) = rest.alloc_run_pos(run_font, glyphs.len(), None);
                            g.copy_from_slice(glyphs);
                            at.copy_from_slice(pos);
                        }
                    }
                    if let Some(rest) = rest.make() {
                        c.draw_text_blob(&rest, (0.0, 0.0), p);
                    }
                }
                None => {
                    c.draw_text_blob(blob, (0.0, 0.0), p);
                }
            }
            if scale.is_some() {
                c.restore();
            }
        });
    }

    /// Липкий dither (`State::fill_dither`): `GetFlags` в `DrawInternal` (canvas_2d_recorder_context.h:
    /// 805-823) вызывается, только если рисование не оборвано раньше: режим `copy` и слойное
    /// рисование идут к флагам всегда, остальное — когда `ComputeDirtyRect` (:971-990: границы фигуры
    /// через матрицу, плюс тень, округление наружу) пересекает границы клипа устройства. `local` —
    /// границы фигуры (для обводки уже расширены `InflateStrokeRect`, :2657-2671); `None` — текст.
    fn stick_dither(&mut self, paint: &Paint, local: Option<sk::Rect>) {
        if !paint.is_dither() || self.state.matrix.invert().is_none() {
            return;
        }
        let s = &self.state;
        let mode = BLEND_MODES[s.op];
        let always = mode == BlendMode::Src
            || matches!(mode, BlendMode::SrcIn | BlendMode::SrcOut | BlendMode::DstIn | BlendMode::DstATop);
        if !always {
            let Some(clip) = self.surface.canvas().device_clip_bounds() else { return };
            if let Some(b) = local {
                if !(b.left.is_finite() && b.top.is_finite() && b.right.is_finite() && b.bottom.is_finite()) {
                    return;
                }
                let mut dev = s.matrix.map_rect(b).0;
                let (dx, dy, blur, sc) = s.shadow;
                if sc.a > 0.0 {
                    let mut sh = dev;
                    sh.offset((dx, dy));
                    sh.outset((blur, blur));
                    dev.join(sh);
                }
                if !sk::IRect::intersect(&sk::RoundOut::round_out(&dev), &clip).is_some_and(|r| !r.is_empty()) {
                    return;
                }
            } else if clip.is_empty() {
                return;
            }
        }
        if paint.style() == PaintStyle::Stroke {
            self.state.stroke_dither = true;
        } else {
            self.state.fill_dither = true;
        }
    }

    /// `InflateStrokeRect` (canvas_2d_recorder_context.cc:2657-2671).
    fn inflate_stroke(&self, r: sk::Rect) -> sk::Rect {
        let s = &self.state;
        let mut d = s.line_width / 2.0;
        if s.join == LineJoin::Miter {
            d *= s.miter;
        } else if s.cap == LineCap::Square {
            d *= std::f32::consts::SQRT_2;
        }
        r.with_outset((d, d))
    }

    /// Границы текущего пути для `stick_dither`; `None` — путь пуст (`path.IsEmpty()`), заливка
    /// одной линии — без действия (`DrawPathInternal`, :1581-1611).
    fn path_bounds(&self, stroke: bool) -> Option<sk::Rect> {
        let p = self.current_path(FillRule::NonZero);
        if p.count_verbs() == 0 {
            return None;
        }
        let b = p.bounds();
        let b = *b;
        if stroke {
            if b.width() == 0.0 && b.height() == 0.0 {
                return None;
            }
            return Some(self.inflate_stroke(b));
        }
        if self.arc.is_none() && p.is_line().is_some() {
            return None;
        }
        Some(b)
    }

    /// Paint из состояния (`CanvasRenderingContext2DState::GetFlags`): AA, стиль, альфа.
    fn paint(&self, stroke: bool) -> Paint {
        let s = &self.state;
        let mut p = Paint::default();
        p.set_anti_alias(true);
        let style = if stroke { &s.stroke } else { &s.fill };
        match style {
            Style::Color(c) => {
                p.set_color4f(c.sk(), None);
            }
            Style::Gradient(g) => {
                p.set_color4f(Color4f::new(0.0, 0.0, 0.0, 1.0), None);
                // Шейдер есть всегда (как `PaintShader` Blink): иначе Skia закрасит фигуру цветом кисти.
                p.set_shader(gradient_shader(g, self.raster).unwrap_or_else(sk::shaders::empty));
            }
            Style::Pattern(pt) => {
                p.set_color4f(Color4f::new(0.0, 0.0, 0.0, 1.0), None);
                // `ImagePattern::CreateShader` без картинки — прозрачный цвет.
                p.set_shader(pattern_shader(pt).unwrap_or_else(|| sk::shaders::color(sk::Color::TRANSPARENT)));
            }
        }
        // Градиенты canvas рисуются с дизерингом (сверено сценами `linear`/`radial`, ADR 069), флаг липкий.
        p.set_dither(matches!(style, Style::Gradient(_)) || if stroke { s.stroke_dither } else { s.fill_dither });
        if s.alpha < 1.0 {
            p.set_alpha_f(p.alpha_f() * s.alpha);
        }
        if stroke {
            p.set_style(PaintStyle::Stroke);
            p.set_stroke_width(s.line_width);
            p.set_stroke_cap(match s.cap {
                LineCap::Butt => PaintCap::Butt,
                LineCap::Round => PaintCap::Round,
                LineCap::Square => PaintCap::Square,
            });
            p.set_stroke_join(match s.join {
                LineJoin::Miter => PaintJoin::Miter,
                LineJoin::Round => PaintJoin::Round,
                LineJoin::Bevel => PaintJoin::Bevel,
            });
            p.set_stroke_miter(s.miter);
            if !s.dash.is_empty() && s.dash.iter().any(|v| *v > 0.0) {
                p.set_path_effect(sk::dash_path_effect::new(&s.dash, s.dash_offset));
            }
        }
        p
    }

    /// `Canvas2DRecorderContext::DrawInternal`: `copy` очищает холст (в пределах клипа) и рисует
    /// только передний план; режимы на весь холст и тень с режимом, несовместимым с фильтром тени,
    /// — `CompositedDraw` (тень и передний план — по отдельному слою, каждый сводится режимом);
    /// иначе тень и передний план рисуются прямо режимом композиции (`cc::DrawLooper`).
    fn draw(&mut self, paint: &Paint, geom: Geom, ext: Option<Extent>, f: impl Fn(&sk::Canvas, &Paint)) {
        let s = &self.state;
        if s.matrix.invert().is_none() {
            return;
        }
        if self.raster == CanvasRaster::Graphite {
            self.draw_gpu(paint, geom, ext, &f);
            return;
        }
        let mode = BLEND_MODES[s.op];
        let (dx, dy, blur, sc) = s.shadow;
        let shadow = sc.a > 0.0 && (dx != 0.0 || dy != 0.0 || blur != 0.0);
        let c = self.surface.canvas();
        let with = |m: BlendMode| {
            let mut p = paint.clone();
            p.set_blend_mode(m);
            p
        };
        // `cc::DrawLooper` слоя тени (kPostTransform, kShadowRespectsAlpha): смещение в
        // пространстве устройства, размытие маской без учёта CTM, цвет — SrcIn цвета тени; альфа
        // кисти остаётся в источнике и входит в тень один раз (сцена `multiply_shadow`).
        let draw_shadow = |m: BlendMode| {
            let mut sp = with(m);
            if blur > 0.0 {
                sp.set_mask_filter(sk::MaskFilter::blur(sk::BlurStyle::Normal, blur * 0.5, false));
            }
            sp.set_color_filter(sk::color_filters::blend_with_color_space(sc.sk(), None, BlendMode::SrcIn));
            c.save();
            let mut m = s.matrix;
            m.post_translate((dx, dy));
            c.set_matrix(&m.into());
            f(c, &sp);
            c.restore();
        };
        if mode == BlendMode::Src {
            c.clear(Color4f::new(0.0, 0.0, 0.0, 0.0));
            f(c, &with(mode));
            return;
        }
        let full = matches!(mode, BlendMode::SrcIn | BlendMode::SrcOut | BlendMode::DstIn | BlendMode::DstATop);
        let shadow_filter_ok = matches!(mode, BlendMode::SrcOver | BlendMode::SrcATop | BlendMode::DstOut);
        if full || (shadow && !shadow_filter_ok) {
            let mut lp = Paint::default();
            lp.set_blend_mode(mode);
            let layer = sk::canvas::SaveLayerRec::default().paint(&lp);
            if shadow {
                c.save_layer(&layer);
                draw_shadow(BlendMode::SrcOver);
                c.restore();
            }
            c.save_layer(&layer);
            f(c, &with(BlendMode::SrcOver));
            c.restore();
            return;
        }
        if shadow {
            draw_shadow(mode);
        }
        f(c, &with(mode));
    }

    /// `draw` растра Graphite: тот же порядок, что у `DrawInternal` выше, но каждое рисование —
    /// покрытие `k` и цвет источника `s` (premul), сведённые с dst во float32 формулами
    /// `gpu::blend` с одним округлением в 8 бит на запись (как фрагментный шейдер и аппаратное
    /// смешивание в текстуру RGBA8 UNORM). Слой `CompositedDraw` — своя текстура RGBA8: округление
    /// при записи в слой и при сведении.
    fn draw_gpu(&mut self, paint: &Paint, geom: Geom, ext: Option<Extent>, f: &dyn Fn(&sk::Canvas, &Paint)) {
        let s = &self.state;
        // Вырожденный градиент — пустой шейдер: Skia не рисует ничего.
        let style = if paint.style() == PaintStyle::Stroke { &s.stroke } else { &s.fill };
        if matches!(style, Style::Gradient(g) if gradient_shader(g, self.raster).is_none()) {
            return;
        }
        let mode = gpu::MODES[s.op];
        let matrix = s.matrix;
        let (dx, dy, blur, sc) = s.shadow;
        let shadow = sc.a > 0.0 && (dx != 0.0 || dy != 0.0 || blur != 0.0);
        let mut sm = matrix;
        sm.post_translate((dx, dy));
        let mut sp = paint.clone();
        // [r]rect с σ ≤ `BlurIsEffectivelyIdentity`: `Device::drawBlurredRRect` рисует `drawRRect`
        // без размытия (src/gpu/graphite/Device.cpp:2575-2577).
        let identity_rrect = matches!(geom, Geom::RRect(_)) && blur * 0.5 <= 0.03;
        if blur > 0.0 && !identity_rrect {
            sp.set_mask_filter(sk::MaskFilter::blur(sk::BlurStyle::Normal, blur * 0.5, false));
        }
        sp.set_color_filter(sk::color_filters::blend_with_color_space(sc.sk(), None, BlendMode::SrcIn));
        // SrcIn цвета тени: цвет тени, умноженный на альфу источника (у сплошной кисти — её альфа).
        let shadow_solid = paint.shader().is_none().then(|| premul(sc.sk()).map(|v| v * paint.alpha_f()));
        let solid = paint.shader().is_none().then(|| premul(paint.color4f()));
        let shadow_cover = |me: &Self| me.gpu_cover(&sp, &sm, geom.shadow(blur * 0.5), shadow_solid, f);
        let bounds = ext.and_then(|e| self.draw_bounds(e, paint, &matrix));
        // Рендерер с MSAA (`Device::chooseMSAARenderer`, src/gpu/graphite/Device.cpp:2290): тесселяция
        // пути и обводки. Атласа путей без MSAA у Chrome нет: `RendererProvider` (RendererProvider.cpp:96-107)
        // берёт `kTessellationAndSmallAtlas` только при `minPathSizeForMSAA > 0`, а Chrome задаёт его лишь
        // с `kSkiaGraphiteSmallPathAtlas` (gpu/command_buffer/service/skia_utils.cc:166-169), который
        // выключен (gpu/config/gpu_finch_features.cc:420, параметр по умолчанию 0 — :475-476); Vello
        // (`kComputeMSAA8`) в сборку Chrome не входит, `kRasterAtlas` — только при `avoidMSAA()`
        // (Intel с `msaa_is_slow`, skia_utils.cc:149-154; у классов с `msaa_resolve_half_down` его нет).
        // Значит, в `Device::chooseRenderer` (Device.cpp:2242-2283) путь идёт в `kTessellation`.
        let msaa = geom == Geom::Path && paint.mask_filter().is_none();
        if mode == Mode::Src {
            let clip = self.gpu_clip();
            let zero = Cover { s: vec![[0.0; 4]; clip.k.len()], ..clip };
            if self.state.clips.is_empty() {
                // Очистка без клипа — `DrawContext::clear` (Device::drawPaint,
                // src/gpu/graphite/Device.cpp:1847-1864): прежние рисования перекрыты, проход — kClear.
                self.flush();
                self.pass.clear = true;
                self.gpu_apply(Mode::Src, &zero);
            } else {
                // Заливка под клипом: границы — scissor (`Shape` заливки всего — обратная).
                let b = self.scissor();
                self.record(Mode::Src, Some(zero), Some(b), false);
            }
            let c = self.gpu_cover(paint, &matrix, geom, solid, f);
            self.record(Mode::Src, c, bounds, msaa);
            return;
        }
        let full = matches!(mode, Mode::SrcIn | Mode::SrcOut | Mode::DstIn | Mode::DstATop);
        let shadow_filter_ok = matches!(mode, Mode::SrcOver | Mode::SrcATop | Mode::DstOut);
        if full || (shadow && !shadow_filter_ok) {
            if shadow {
                let c = shadow_cover(self);
                self.gpu_layer(mode, c);
            }
            let c = self.gpu_cover(paint, &matrix, geom, solid, f);
            self.gpu_layer(mode, c);
            return;
        }
        if shadow {
            // Границы тени прямоугольника — маски размытия (`Cover::bounds`); у тени прочих фигур с
            // размытием (слой маски, `drawCoverageMask`) — по покрытию: границы слоя по
            // `computeFastBounds` содержимого (SkCanvas.cpp `get_layer_mapping_and_bounds`) не перенесены.
            let c = shadow_cover(self);
            self.record(mode, c, None, false);
        }
        let c = self.gpu_cover(paint, &matrix, geom, solid, f);
        self.record(mode, c, bounds, msaa);
    }

    /// Рисование в проходе. Чтение dst копией текстуры (D3D11 без framebuffer fetch,
    /// `Caps::getDstReadStrategy`) — сначала конец прохода (`Device::needsFlushBeforeDraw`,
    /// src/gpu/graphite/Device.cpp:2418-2427). Границы `bounds` (без них — область покрытия) входят
    /// в границы прохода; рисование с дизерингом и все после него ждут конца прохода.
    fn record(&mut self, mode: Mode, c: Option<Cover>, bounds: Option<sk::Rect>, msaa: bool) {
        let own = c.as_ref().map(|c| c.bounds.unwrap_or_else(|| sk::Rect::from_irect(c.r)));
        let Some(b) = bounds.or(own) else { return };
        if !mode.hardware() {
            self.flush();
        }
        self.pass.bounds = Some(self.pass.bounds.map_or(b, |p| sk::Rect::join2(p, b)));
        self.pass.msaa |= msaa;
        let Some(c) = c else { return };
        if c.dither || !self.pass.held.is_empty() {
            self.pass.held.push((mode, c));
        } else {
            self.gpu_apply(mode, &c);
        }
    }

    /// Конец прохода (`DrawContext::flush`): отложенные рисования сводятся с дизерингом по
    /// `sk_FragCoord` прохода, выборки MSAA — resolve; следующий проход загружает цель. Смещение —
    /// левый верхний угол `roundOut` границ прохода в пределах холста (`Pass`), только у MSAA-прохода
    /// с загрузкой на Windows (Dawn D3D11).
    pub(crate) fn flush(&mut self) {
        let pass = std::mem::take(&mut self.pass);
        let at = match pass.bounds {
            Some(b) if pass.msaa && !pass.clear && self.msaa_render_area => {
                sk::IRect::intersect(&sk::RoundOut::round_out(&b), &self.full_rect()).map_or((0, 0), |r| (r.left, r.top))
            }
            _ => (0, 0),
        };
        for (mode, mut c) in pass.held {
            c.apply_dither(at);
            self.gpu_apply(mode, &c);
        }
        self.msaa.clear();
    }

    /// Scissor клипа: `snap_scissor` внешних границ стека клипов (ClipStack.cpp:1864), без клипа — холст.
    fn scissor(&self) -> sk::Rect {
        let device = sk::Rect::from_irect(self.full_rect());
        let outer = self.state.clips.iter().fold(device, |a, c| meet(a, *c.bounds()));
        snap_scissor(outer, device)
    }

    /// `Clip::drawBounds()` рисования (`DrawShape::applyStyle`, src/gpu/graphite/ClipStack.cpp:1338-1420):
    /// границы фигуры, у обводки — с выносом `SkStrokeRec::GetInflationRadius` (штрих не тоньше
    /// `localAARadius`; миттер — только у пути, концы — не у [r]rect), у заливки тоньше
    /// `localAARadius` — с половиной его; в устройстве и в пределах scissor. `None` — рисование отброшено.
    fn draw_bounds(&self, ext: Extent, paint: &Paint, m: &Matrix) -> Option<sk::Rect> {
        let (local, path, rect) = match ext {
            Extent::Path(r) => (r, true, false),
            Extent::Rect(r) => (r, false, true),
            Extent::Open(r) => (r, false, false),
        };
        let (w, h) = (local.width(), local.height());
        if !w.is_finite() || !h.is_finite() {
            return None;
        }
        let fill = paint.style() == PaintStyle::Fill;
        let butt = rect || paint.stroke_cap() == PaintCap::Butt;
        if (w == 0.0 || h == 0.0) && (fill || (butt && w == 0.0 && h == 0.0)) {
            return None;
        }
        let aa = 1.0 / m.min_max_scales().0;
        let scissor = self.scissor();
        if !aa.is_finite() {
            return Some(scissor).filter(|b| b.left < b.right && b.top < b.bottom);
        }
        let outset = if fill {
            if w < aa || h < aa { 0.5 * aa } else { 0.0 }
        } else {
            let mut k = 1.0f32;
            if path && paint.stroke_join() == PaintJoin::Miter {
                k = k.max(paint.stroke_miter());
            }
            if !rect && paint.stroke_cap() == PaintCap::Square {
                k = k.max(std::f32::consts::SQRT_2);
            }
            paint.stroke_width().max(aa) / 2.0 * k
        };
        let b = meet(m.map_rect(local.with_outset((outset, outset))).0, scissor);
        (b.left < b.right && b.top < b.bottom).then_some(b)
    }

    /// Границы дуги по её рендереру (`arc_geom`): `kArc` и овал — овал, иначе путь дуги.
    fn arc_extent(&self, a: &Arc, geom: Geom, paint: &Paint) -> Extent {
        match geom {
            Geom::Arc(_) => Extent::Open(a.oval().sorted()),
            Geom::RRect(_) => Extent::Rect(a.oval().sorted()),
            _ => path_extent(&self.current_path(FillRule::NonZero), paint, &self.state.matrix),
        }
    }

    /// Холст поверх клипов состояния: `r` — область устройства, матрица — `m` после сдвига на `r`.
    fn gpu_surface(&self, ct: ColorType, r: sk::IRect, m: Option<&Matrix>) -> Option<Surface> {
        let info = ImageInfo::new((r.width(), r.height()), ct, AlphaType::Premul, sk::ColorSpace::new_srgb());
        let mut surf = sk::surfaces::raster(&info, None, None)?;
        let c = surf.canvas();
        c.translate((-r.left as f32, -r.top as f32));
        for clip in &self.state.clips {
            c.clip_path(clip, ClipOp::Intersect, true);
        }
        if let Some(m) = m {
            c.concat(m);
        }
        Some(surf)
    }

    fn full_rect(&self) -> sk::IRect {
        sk::IRect::from_wh(self.surface.width(), self.surface.height())
    }

    /// Покрытие клипа на весь холст (сведение слоя, очистка `copy`).
    fn gpu_clip(&self) -> Cover {
        let r = self.full_rect();
        let n = (r.width() * r.height()) as usize;
        let k = match self.gpu_surface(ColorType::Alpha8, r, None) {
            Some(mut surf) if !self.state.clips.is_empty() => {
                let mut p = Paint::default();
                p.set_color(sk::Color::WHITE);
                surf.canvas().draw_paint(&p);
                a8_values(&mut surf)
            }
            _ => vec![1.0; n],
        };
        Cover { r, k, s: Vec::new(), again: Vec::new(), samples: Vec::new(), dither: false, bounds: None }
    }

    /// Покрытие и цвет одного рисования. Покрытие — растр Skia белой кистью в A8 (маска глифа,
    /// AA пути и клипа, размытие тени). Цвет: сплошной `solid` (premul во float, как униформа
    /// цвета Graphite); иначе у текста и тени — растр кисти в RGBA F32, делённый на покрытие
    /// (цветные глифы, тень градиента); у фигур с шейдером — шейдер на всю область, без покрытия.
    fn gpu_cover(
        &self,
        paint: &Paint,
        m: &Matrix,
        geom: Geom,
        solid: Option<C4>,
        f: &dyn Fn(&sk::Canvas, &Paint),
    ) -> Option<Cover> {
        let textlike = geom == Geom::Text;
        let full = self.full_rect();
        let fw = full.width() as usize;
        let aff = [m.scale_x(), m.skew_x(), m.translate_x(), m.skew_y(), m.scale_y(), m.translate_y()];
        // Дуга: треугольник полосы каждого фрагмента и его отображение в локальные координаты.
        let mut arc_tris = None;
        let analytic = match geom {
            // Заливка [r]rect/овала — `AnalyticRRectRenderStep` (Device::chooseRenderer). Клип пути
            // Graphite (глубина/MSAA) не перенесён: с клипом — растр покрытия Skia.
            Geom::RRect(rr)
                if paint.style() == PaintStyle::Fill
                    && paint.mask_filter().is_none()
                    && !m.has_perspective()
                    && self.state.clips.is_empty() =>
            {
                Some((match pixel_aligned(&rr, m) {
                    // `nonAABounds`: без покрытия, пиксели с центром внутри.
                    Some(d) => {
                        let d = sk::IRect::intersect(&d, &full).unwrap_or_else(sk::IRect::new_empty);
                        let row = |y: i32| (d.left..d.right).map(move |x| (y as usize * fw + x as usize, 1.0));
                        (d.top..d.bottom).flat_map(row).collect()
                    }
                    None => analytic::rrect_fill(&rr, aff, full.width(), full.height()),
                }, None))
            }
            Geom::BlurRect(rr, sigma) if paint.style() == PaintStyle::Fill && self.state.clips.is_empty() => {
                match blur_rect(&rr, m, sigma) {
                    // Границы — `drawBounds` маски (`outset_bounds`, AnalyticBlurMask.cpp:52-68, :196)
                    // в устройстве: AABB `quad`.
                    Some(b) => Some((analytic::blur_rect_fill(&b, full.width(), full.height(), self.rules), Some(analytic::quad_bounds(&b.quad)))),
                    // Не подобие: слой маски (`SkCanvas::attemptBlurredRRectDraw`, src/core/SkCanvas.cpp).
                    None if !m.has_perspective() => {
                        analytic::mask_blur_fill(rr.ltrb, aff, sigma, full.width(), full.height(), self.rules)
                    }
                    None => None,
                }
            }
            // Незамкнутая круговая дуга — `CircularArcRenderStep`; с клипом или тенью — растр.
            Geom::Arc(a) if paint.mask_filter().is_none() && !m.has_perspective() && self.state.clips.is_empty() => {
                let stroke = (paint.style() != PaintStyle::Fill).then(|| analytic::ArcStroke {
                    half_width: paint.stroke_width() * 0.5,
                    round: paint.stroke_cap() == PaintCap::Round,
                });
                let c = analytic::circular_arc(&a, stroke, aff, full.width(), full.height());
                arc_tris = Some((c.tri, c.to_local));
                Some((c.frags, None))
            }
            _ => None,
        };
        // Пиксели дуги (индекс холста) с треугольником первого фрагмента; повторные фрагменты
        // (индекс в `r`, покрытие) и треугольник каждого из них.
        let mut arc_px = Vec::new();
        let mut again_tri = Vec::new();
        let mut samples = Vec::new();
        // Границы маски размытия (у прочих — по области покрытия) в пределах scissor
        // (`DrawShape::applyScissor`, ClipStack.cpp:1423-1430): пустые — рисование отброшено.
        let mut draw_bounds = None;
        let (r, k, again) = match analytic {
            Some((frags, bounds)) => {
                if let Some([l, t, rr, b]) = bounds {
                    let d = meet(sk::Rect::from_ltrb(l, t, rr, b), self.scissor());
                    if !(d.left < d.right && d.top < d.bottom) {
                        return None;
                    }
                    draw_bounds = Some(d);
                }
                let mut first = vec![0.0f32; fw * full.height() as usize];
                let mut seen = vec![false; first.len()];
                let mut again = Vec::new();
                for (n, &(i, c)) in frags.iter().enumerate() {
                    let tri = arc_tris.as_ref().map(|(tri, _)| tri[n]);
                    if seen[i] {
                        if c > 0.0 {
                            again.push((i, c, tri));
                        }
                    } else {
                        seen[i] = true;
                        first[i] = c;
                        if let Some(t) = tri {
                            arc_px.push((i, t));
                        }
                    }
                }
                // Область — по всем фрагментам с покрытием: первый фрагмент пикселя может иметь 0.
                let mut any = first.clone();
                for &(i, c, _) in &again {
                    any[i] = any[i].max(c);
                }
                let r = nonzero_bounds(&any, fw)?;
                let k = crop(&first, fw, r);
                let w = r.width() as usize;
                let at = |i: usize| ((i / fw) - r.top as usize) * w + i % fw - r.left as usize;
                arc_px.retain(|&(i, _)| {
                    let (x, y) = ((i % fw) as i32, (i / fw) as i32);
                    x >= r.left && x < r.right && y >= r.top && y < r.bottom
                });
                let again = again
                    .into_iter()
                    .map(|(i, c, tri)| {
                        if let Some(t) = tri {
                            again_tri.push((i, t));
                        }
                        (at(i), c)
                    })
                    .collect::<Vec<_>>();
                (r, k, again)
            }
            None => {
                let mut kp = paint.clone();
                kp.set_shader(None);
                kp.set_color_filter(None);
                kp.set_color(sk::Color::WHITE);
                kp.set_dither(false);
                kp.set_blend_mode(BlendMode::SrcOver);
                // Путь — MSAA 4x: выборка покрыта, если её точка внутри фигуры (растр без AA того же
                // пути, сдвинутого на −смещение выборки). Клип пути Graphite (глубина) не перенесён.
                if geom == Geom::Path
                    && self.rules.msaa_resolve_half_down
                    && paint.mask_filter().is_none()
                    && self.state.clips.is_empty()
                {
                    kp.set_anti_alias(false);
                    let mut bits = vec![0u8; fw * full.height() as usize];
                    let tessellated = paint.style() == PaintStyle::Stroke
                        && self.tess.as_ref().is_some_and(|src| stroke_cover(src, paint, m, &aff, fw, &mut bits));
                    for (j, (ox, oy)) in MSAA4.iter().enumerate().filter(|_| !tessellated) {
                        let mut surf = self.gpu_surface(ColorType::Alpha8, full, None)?;
                        let c = surf.canvas();
                        c.translate((-ox / 16.0, -oy / 16.0));
                        c.concat(m);
                        f(c, &kp);
                        for (b, v) in bits.iter_mut().zip(a8_values(&mut surf)) {
                            if v > 0.5 {
                                *b |= 1 << j;
                            }
                        }
                    }
                    let all: Vec<f32> = bits.iter().map(|b| b.count_ones() as f32 / 4.0).collect();
                    let r = nonzero_bounds(&all, fw)?;
                    samples = crop(&bits, fw, r);
                    (r, crop(&all, fw, r), Vec::new())
                } else {
                    let mut surf = self.gpu_surface(ColorType::Alpha8, full, Some(m))?;
                    f(surf.canvas(), &kp);
                    let all = a8_values(&mut surf);
                    let r = nonzero_bounds(&all, fw)?;
                    (r, crop(&all, fw, r), Vec::new())
                }
            }
        };
        let mut cp = paint.clone();
        cp.set_dither(false);
        cp.set_blend_mode(BlendMode::SrcOver);
        let (s, again_s) = match solid {
            Some(sol) if !textlike => (vec![sol; k.len()], vec![sol; again.len()]),
            _ if textlike => {
                let mut ps = self.gpu_surface(ColorType::RGBAF32, r, Some(m))?;
                f(ps.canvas(), &cp);
                let p = f32_values(&mut ps);
                let s: Vec<C4> = k
                    .iter()
                    .zip(p)
                    .map(|(&kv, pv)| match solid {
                        // одноцветный глиф: цвет кисти; цветной (эмодзи) — свой цвет пикселя
                        Some(sol) if (0..4).all(|i| (pv[i] - sol[i] * kv).abs() <= 0.5 / 255.0) => sol,
                        _ if kv > 0.0 => pv.map(|v| v / kv),
                        _ => [0.0; 4],
                    })
                    .collect();
                let again_s = again.iter().map(|&(i, _)| s[i]).collect();
                (s, again_s)
            }
            _ => {
                let mut ps = self.gpu_surface(ColorType::RGBAF32, r, None)?;
                let c = ps.canvas();
                c.reset_matrix();
                c.translate((-r.left as f32, -r.top as f32));
                c.concat(m);
                cp.set_style(PaintStyle::Fill);
                cp.set_path_effect(None);
                cp.set_mask_filter(None);
                c.draw_paint(&cp);
                let mut s = f32_values(&mut ps);
                let mut again_s: Vec<C4> = again.iter().map(|&(i, _)| s[i]).collect();
                // Дуга: цвет каждого фрагмента — по его треугольнику, и у повторных тоже.
                if let Some((_, to_local)) = &arc_tris {
                    let w = r.width() as usize;
                    for (&(i, _), v) in arc_px.iter().zip(self.arc_colors(&cp, &arc_px, to_local)) {
                        if let Some(v) = v {
                            s[(i / fw - r.top as usize) * w + i % fw - r.left as usize] = v;
                        }
                    }
                    for (o, v) in again_s.iter_mut().zip(self.arc_colors(&cp, &again_tri, to_local)) {
                        if let Some(v) = v {
                            *o = v;
                        }
                    }
                }
                (s, again_s)
            }
        };
        let again = again.into_iter().zip(again_s).map(|((i, c), v)| (i, c, v)).collect();
        // Дизеринг кисти с непостоянным шейдером (`should_dither`, src/gpu/graphite/PaintParams.cpp:33-51).
        let dither = paint.is_dither() && paint.shader().is_some();
        Some(Cover { r, k, s, again, samples, dither, bounds: draw_bounds })
    }

    /// Цвет шейдера дуги в её локальных координатах: `circular_arc_vertex_fn` пишет в
    /// `stepLocalCoords` локальную точку вершины без сдвига AA, поэтому внутри треугольника
    /// локальные координаты — его линейная интерполяция, а не обратная матрица от пикселя.
    /// Шейдер каждого треугольника — `draw_paint` с матрицей, обратной его отображению.
    /// `px` — (индекс холста, треугольник); цвет на каждый элемент, `None` — треугольник вырожден.
    fn arc_colors(&self, cp: &Paint, px: &[(usize, usize)], to_local: &[Option<analytic::Affine>]) -> Vec<Option<C4>> {
        let fw = self.full_rect().width() as usize;
        let mut out = vec![None; px.len()];
        for (t, a) in to_local.iter().enumerate() {
            let Some(inv) = a.and_then(|a| Matrix::new_all(a[0], a[1], a[2], a[3], a[4], a[5], 0.0, 0.0, 1.0).invert()) else {
                continue;
            };
            let mine: Vec<(usize, i32, i32)> = px
                .iter()
                .enumerate()
                .filter(|(_, p)| p.1 == t)
                .map(|(n, &(i, _))| (n, (i % fw) as i32, (i / fw) as i32))
                .collect();
            let Some(b) = mine.iter().map(|&(_, x, y)| sk::IRect::from_xywh(x, y, 1, 1)).reduce(|a, b| sk::IRect::join(&a, &b)) else {
                continue;
            };
            let Some(mut ps) = self.gpu_surface(ColorType::RGBAF32, b, None) else { continue };
            let c = ps.canvas();
            c.reset_matrix();
            c.translate((-b.left as f32, -b.top as f32));
            c.concat(&inv);
            c.draw_paint(cp);
            let v = f32_values(&mut ps);
            let bw = b.width() as usize;
            for (n, x, y) in mine {
                out[n] = Some(v[(y - b.top) as usize * bw + (x - b.left) as usize]);
            }
        }
        out
    }

    /// Слой `CompositedDraw`: рисование source-over в прозрачную текстуру RGBA8 на весь холст,
    /// затем сведение режимом `mode` в пределах клипа.
    fn gpu_layer(&mut self, mode: Mode, c: Option<Cover>) {
        let mut clip = self.gpu_clip();
        // Слой — свой `DrawContext`, первый проход которого с kClear: смещения нет.
        let c = c.map(|mut c| {
            c.apply_dither((0, 0));
            c
        });
        let fw = clip.r.width() as usize;
        clip.s = vec![[0.0; 4]; clip.k.len()];
        if let Some(c) = c {
            let w = c.r.width() as usize;
            for (i, (&k, &s)) in c.k.iter().zip(&c.s).enumerate() {
                let at = (c.r.top as usize + i / w) * fw + c.r.left as usize + i % w;
                let o = match c.samples.get(i) {
                    // MSAA слоя (прозрачный): покрытые выборки — источник, resolve в текстуру слоя.
                    Some(&b) => {
                        let q = gpu::blend(Mode::SrcOver, s, 1.0, [0.0; 4], self.rules).map(|v| gpu::f_to_unorm(v, self.rules));
                        std::array::from_fn(|ch| gpu::msaa_resolve(std::array::from_fn(|j| if b & 1 << j != 0 { q[ch] } else { 0 })))
                    }
                    None => gpu::blend(Mode::SrcOver, s, k, [0.0; 4], self.rules).map(|v| gpu::f_to_unorm(v, self.rules)),
                };
                clip.s[at] = o.map(gpu::unorm_to_f);
            }
            for &(i, k, s) in &c.again {
                let at = (c.r.top as usize + i / w) * fw + c.r.left as usize + i % w;
                clip.s[at] = gpu::blend(Mode::SrcOver, s, k, clip.s[at], self.rules).map(|v| gpu::unorm_to_f(gpu::f_to_unorm(v, self.rules)));
            }
        }
        // Сведение слоя — рисование его образа в границах клипа устройства.
        let layer = self.surface.canvas().device_clip_bounds().map(sk::Rect::from_irect);
        let b = layer.map(|l| meet(l, self.scissor())).filter(|b| b.left < b.right && b.top < b.bottom);
        self.record(mode, Some(clip), b, false);
    }

    /// Сведение покрытия с пикселями холста: только где `k > 0`, одно округление на запись.
    fn gpu_apply(&mut self, mode: Mode, c: &Cover) {
        let (w, h) = (c.r.width() as usize, c.r.height() as usize);
        let info = ImageInfo::new((w as i32, h as i32), ColorType::RGBA8888, AlphaType::Premul, sk::ColorSpace::new_srgb());
        let mut buf = vec![0u8; w * h * 4];
        let fw = self.surface.width() as usize;
        let canvas = self.surface.canvas();
        if !canvas.read_pixels(&info, &mut buf, w * 4, (c.r.left, c.r.top)) {
            return;
        }
        let px = buf.as_chunks_mut::<4>().0;
        let rules = self.rules;
        let write = |o: C4| o.map(|v| gpu::f_to_unorm(v, rules));
        let frags = c.k.iter().zip(&c.s).enumerate().map(|(i, (&k, &s))| (i, k, s)).chain(c.again.iter().copied());
        for (i, k, s) in frags {
            if k <= 0.0 {
                continue;
            }
            let at = (c.r.top as usize + i / w) * fw + c.r.left as usize + i % w;
            let held = self.msaa.get(&at).copied();
            if c.samples.is_empty() && held.is_none() {
                px[i] = write(gpu::blend(mode, s, k, std::array::from_fn(|j| gpu::unorm_to_f(px[i][j])), rules));
                continue;
            }
            // MSAA: смешивание по выборке; рисование без MSAA-покрытия (аналитика, текст) пишет
            // своё покрытие во все выборки пикселя. Resolve — `gpu::msaa_resolve`.
            let mut st = held.unwrap_or([px[i]; 4]);
            let (bits, k) = match c.samples.get(i) {
                Some(&b) => (b, 1.0),
                None => (0b1111, k),
            };
            for (j, v) in st.iter_mut().enumerate() {
                if bits & 1 << j != 0 {
                    *v = write(gpu::blend(mode, s, k, v.map(gpu::unorm_to_f), rules));
                }
            }
            px[i] = std::array::from_fn(|ch| gpu::msaa_resolve(st.map(|v| v[ch])));
            if st.iter().all(|v| *v == st[0]) {
                self.msaa.remove(&at);
            } else {
                self.msaa.insert(at, st);
            }
        }
        // Пиксели только что прочитаны из той же области: запись не может не состояться.
        let _ = canvas.write_pixels(&info, &buf, w * 4, (c.r.left, c.r.top));
    }

    // ---- пиксели ----
    /// `getImageData`: RGBA без премультипликации, вне холста — прозрачные.
    pub fn get_image_data(&mut self, x: i32, y: i32, w: u32, h: u32) -> Result<Pixels, RasterError> {
        if w == 0 || h == 0 {
            return Err(RasterError::Empty);
        }
        if u64::from(w) * u64::from(h) > MAX_PIXELS {
            return Err(RasterError::TooLarge { width: u64::from(w), height: u64::from(h) });
        }
        // Чтение — конец прохода.
        self.flush();
        let mut data = vec![0u8; w as usize * h as usize * 4];
        // Graphite: чтение от 64×64 (площадь части внутри холста) — unpremul шейдером
        // (`gpu::readback_unpremul`), меньше — на CPU (`smallRead`, src/gpu/graphite/Context.cpp:452-456).
        // Шейдерное деление известно только по правилу класса; без него — CPU-unpremul Skia.
        let src = sk::IRect::from_xywh(x, y, w as i32, h as i32);
        let inside = sk::IRect::intersect(&src, &self.full_rect());
        let gpu_read = self.raster == CanvasRaster::Graphite
            && self.rules.readback_rcp_down_1ulp
            && inside.is_some_and(|r| r.width() * r.height() >= 64 * 64);
        let info = if gpu_read { premul_info(w, h) } else { unpremul_info(w, h) };
        // Вне холста read_pixels не пишет: остаются нули.
        let _ = self.surface.canvas().read_pixels(&info, &mut data, w as usize * 4, (x, y));
        if gpu_read {
            for px in data.as_chunks_mut::<4>().0 {
                *px = gpu::readback_unpremul(*px, self.rules);
            }
        }
        Ok(Pixels::from_parts(w, h, data))
    }
    /// `putImageData` (без «грязного» прямоугольника): запись пикселей мимо состояния.
    pub fn put_image_data(&mut self, img: &Pixels, x: i32, y: i32) {
        // Запись пикселей — после конца прохода (`FlushCanvas`).
        self.flush();
        let info = unpremul_info(img.width(), img.height());
        // Целиком вне холста Skia ничего не пишет и возвращает false — это и есть поведение canvas.
        let _ = self.surface.canvas().write_pixels(&info, img.data(), img.width() as usize * 4, (x, y));
    }
    /// Снимок холста (RGBA без премультипликации) — вход `encode_canvas_png`.
    pub fn snapshot(&mut self) -> Result<Pixels, RasterError> {
        let (w, h) = (self.width(), self.height());
        self.get_image_data(0, 0, w, h)
    }
    /// Конец кадра холста (`CanvasRenderingContext2D::FinalizeFrame`, canvas_rendering_context_2d.cc:791):
    /// Blink зовёт его в конце задачи, рисовавшей в холст (`CanvasRenderingContext::DidProcessTask`,
    /// core/html/canvas/canvas_rendering_context.cc:313-330; отложенный сброс `Canvas2dDeferredFlush` —
    /// experimental). `FlushCanvas` доходит до `EndRasterCHROMIUM`, где запись Graphite снимается
    /// (`SharedContextState::FlushWriteAccess`, gpu/command_buffer/service/shared_context_state.cc:897):
    /// проход заканчивается, следующий загружает цель.
    pub fn finalize_frame(&mut self) {
        self.flush();
    }
}

/// Позиции выборок MSAA 4x D3D11 (`D3D11_STANDARD_MULTISAMPLE_PATTERN`) от центра пикселя в 1/16
/// пикселя: Dawn на D3D11 создаёт MSAA-текстуры со стандартным узором. Эталон fpjs_geometry
/// nvidia-graphite: альфы края кольца evenodd — по этому узору (зеркальный и решётка расходятся).
const MSAA4: [(f32, f32); 4] = [(-2.0, -6.0), (6.0, -2.0), (-6.0, 2.0), (2.0, 6.0)];

/// Покрытие и цвет источника одного рисования в области `r` устройства (построчно).
struct Cover {
    r: sk::IRect,
    k: Vec<f32>,
    s: Vec<C4>,
    /// Повторные фрагменты (индекс в `r`, покрытие, свой цвет источника) после основного
    /// прохода, в порядке GPU.
    again: Vec<(usize, f32, C4)>,
    /// MSAA-рисование: биты покрытых выборок пикселя (`MSAA4`); пусто — покрытие `k` во все
    /// выборки. `k` — доля покрытых выборок.
    samples: Vec<u8>,
    /// Цвет `s` ещё без дизеринга кисти: он зависит от `sk_FragCoord` прохода.
    dither: bool,
    /// Границы рисования Graphite в устройстве (маска размытия), если они не область покрытия.
    bounds: Option<sk::Rect>,
}

impl Cover {
    /// `gpu::dither` цвета источника по `sk_FragCoord` = пиксель устройства − `at`.
    fn apply_dither(&mut self, at: (i32, i32)) {
        if !std::mem::take(&mut self.dither) {
            return;
        }
        let (w, x0, y0) = (self.r.width(), self.r.left - at.0, self.r.top - at.1);
        let fc = |i: usize| (x0 + i as i32 % w, y0 + i as i32 / w);
        for (i, v) in self.s.iter_mut().enumerate() {
            let (x, y) = fc(i);
            *v = gpu::dither(*v, x, y);
        }
        for (i, _, v) in &mut self.again {
            let (x, y) = fc(*i);
            *v = gpu::dither(*v, x, y);
        }
    }
}

/// Что рисуется — для выбора рендерера Graphite (`Device::chooseRenderer`).
#[derive(Debug, Clone, Copy, PartialEq)]
enum Geom {
    /// Фигура аналитического рендерера, не перенесённого сюда (обводка прямоугольника, линии):
    /// покрытие — растр AA Skia.
    Shape,
    /// Путь Graphite (`Device::chooseMSAARenderer`, src/gpu/graphite/Device.cpp:2296-2318):
    /// тесселяция в MSAA 4x (`PathRendererStrategy::kTessellation`: у Chrome
    /// `fMinimumPathSizeForMSAA` = 0, gpu/command_buffer/service/skia_utils.cc:166-169).
    Path,
    /// Текст: маска глифов.
    Text,
    /// Заливка [r]rect/овала (`drawRRect`/`drawOval`).
    RRect(analytic::RRect),
    /// Тень прямоугольника с размытием σ в устройстве (`Device::drawBlurredRRect`).
    BlurRect(analytic::RRect, f32),
    /// Незамкнутая круговая дуга (`CircularArcRenderStep`): заливка и обводка без square-cap.
    Arc(analytic::CircArc),
}

impl Geom {
    /// Тень: прямоугольник с размытием `sigma` — `BlurRect` (`SkCanvas::attemptBlurredRRectDraw`,
    /// σ > `BlurIsEffectivelyIdentity`); [r]rect — той же геометрией; прочее — растром кисти тени.
    fn shadow(self, sigma: f32) -> Geom {
        match self {
            Geom::RRect(rr) if sigma > 0.03 && rr.xr.iter().chain(&rr.yr).all(|&v| v == 0.0) => Geom::BlurRect(rr, sigma),
            Geom::RRect(_) => self,
            // Тень без размытия — та же геометрия со сдвигом (`cc::DrawLooper`), тоже путём.
            Geom::Path if sigma == 0.0 => self,
            _ => Geom::Text,
        }
    }
}

/// `cc DrawArcImpl` → `draw_arc` → `Device::drawArc`/`drawOval`/`drawPath` Graphite
/// (src/gpu/graphite/Device.cpp:1135-1170, 2192-2216). Без пунктира дуга от 360° (обводка — без
/// square-cap) и полная замкнутая — овал (`SkRRect::MakeOval`); незамкнутая круговая дуга при
/// аффинной матрице с равным масштабом — заливка и обводка без square-cap —
/// `CircularArcRenderStep`; прочее (замкнутая — `drawPath`, пунктир — путь после `SkPathEffect`)
/// — путь.
fn arc_geom(a: &Arc, m: &Matrix, paint: &Paint) -> Geom {
    let sweep = rad_to_deg(a.sweep);
    let dash = paint.path_effect().is_some();
    let stroke = paint.style() == PaintStyle::Stroke;
    let square = paint.stroke_cap() == PaintCap::Square;
    let oval = || {
        let o = a.oval().sorted();
        Geom::RRect(analytic::RRect::oval(o.left, o.top, o.right, o.bottom))
    };
    if a.closed {
        return if (sweep.abs() - 360.0).abs() <= 1.0 / 4096.0 && !dash { oval() } else { Geom::Path };
    }
    if dash {
        return Geom::Path;
    }
    if sweep.abs() >= 360.0 {
        return if stroke && square { Geom::Path } else { oval() };
    }
    let (min, max) = m.min_max_scales();
    // `SkScalarNearlyEqual` с `SK_ScalarNearlyZero` = 1/4096
    let uniform = !m.has_perspective() && (max - min).abs() <= 1.0 / 4096.0;
    if !uniform || (stroke && square) {
        return Geom::Path;
    }
    let (start, sweep) = arc_angles(a);
    let o = a.oval().sorted();
    Geom::Arc(analytic::CircArc { oval: [o.left, o.top, o.right, o.bottom], start, sweep })
}

/// Углы дуги в градусах, как их передаёт `draw_arc` (`SkCanvas::drawArc`).
fn arc_angles(a: &Arc) -> (f32, f32) {
    let finite = |v: f32| if v.is_finite() { v } else { 0.0 };
    (finite(rad_to_deg(a.start)), finite(rad_to_deg(a.sweep)))
}

/// Обводка `drawPath` Graphite (src/gpu/graphite/Device.cpp:1332-1360, `is_simple_shape` :311-330):
/// без пунктира линия — `drawPoints`, овал и rrect с круговыми углами
/// (`SkRRectPriv::AllCornersRelativelyCircular`, допуск `localAARadius · kDefaultPixelTolerance`)
/// и замкнутый прямоугольник — аналитические рендереры (растр AA); прочее — путь.
fn stroke_geom(p: &sk::Path, paint: &Paint, m: &Matrix) -> Geom {
    if paint.path_effect().is_some() || p.is_inverse_fill_type() {
        return Geom::Path;
    }
    // `Transform::localAARadius` = 1 / min scale, `Shape::kDefaultPixelTolerance` = 0.0039
    let tol = 0.0039 / m.min_max_scales().0;
    let circular = |rx: f32, ry: f32| (rx <= tol && ry <= tol) || (rx - ry).abs() <= tol * rx.max(ry);
    let simple = p.is_line().is_some()
        || p.is_oval().is_some_and(|o| circular(o.width() / 2.0, o.height() / 2.0))
        || p.is_rrect().is_some_and(|rr| {
            let c = [sk::rrect::Corner::UpperLeft, sk::rrect::Corner::UpperRight, sk::rrect::Corner::LowerRight, sk::rrect::Corner::LowerLeft];
            c.iter().all(|&k| circular(rr.radii(k).x, rr.radii(k).y))
        })
        || p.is_rect().is_some_and(|(_, closed, _)| closed);
    if simple { Geom::Shape } else { Geom::Path }
}

/// `Device::drawRect`: прямоугольник — `AnalyticRRectRenderStep` (или `nonAABounds`, если он
/// выровнен по пикселям — решает `gpu_cover`).
fn rect_geom(r: sk::Rect) -> Geom {
    Geom::RRect(analytic::RRect { ltrb: [r.left, r.top, r.right, r.bottom], xr: [0.0; 4], yr: [0.0; 4] })
}

/// `is_pixel_aligned` (src/gpu/graphite/Device.cpp:302-309): прямоугольник, у которого после
/// матрицы без поворота и скоса все края в пределах `Shape::kDefaultPixelTolerance` от целых.
fn pixel_aligned(rr: &analytic::RRect, m: &Matrix) -> Option<sk::IRect> {
    if rr.xr.iter().chain(&rr.yr).any(|&v| v > 0.0) || !m.rect_stays_rect() {
        return None;
    }
    let [l, t, r, b] = rr.ltrb;
    let (dev, _) = m.map_rect(sk::Rect::new(l, t, r, b));
    let i = dev.round();
    // `Shape::kDefaultPixelTolerance` = 0.0039f (src/gpu/graphite/geom/Shape.h:44)
    let near = |a: f32, b: i32| (a - b as f32).abs() <= 0.0039;
    (near(dev.left, i.left) && near(dev.top, i.top) && near(dev.right, i.right) && near(dev.bottom, i.bottom)).then_some(i)
}

/// `AnalyticBlurMask::Make` → `MakeRect` (src/gpu/graphite/geom/AnalyticBlurMask.cpp) для
/// прямоугольника: матрица — подобие; иначе Graphite рисует через слой маски (здесь — растр).
fn blur_rect(rr: &analytic::RRect, m: &Matrix, sigma: f32) -> Option<analytic::BlurRect> {
    if !m.is_similarity() || !m.preserves_right_angles() {
        return None;
    }
    let [l, t, r, b] = rr.ltrb;
    let src = sk::Rect::new(l, t, r, b);
    let (dev, to_shape) = if m.rect_stays_rect() {
        (m.map_rect(src).0, Matrix::new_identity())
    } else {
        let mut rest = Matrix::new_identity();
        let scale = m.decompose_scale(Some(&mut rest))?;
        let inv = rest.invert()?;
        (sk::Rect::new(l * scale.width, t * scale.height, r * scale.width, b * scale.height), inv)
    };
    let three = 3.0 * sigma;
    let shape = [dev.left + three, dev.top + three, dev.right - three, dev.bottom - three];
    // `outset_bounds`
    let (ox, oy) = if m.is_scale_translate() {
        (three / m.scale_x().abs(), three / m.scale_y().abs())
    } else {
        let scale = m.decompose_scale(None)?;
        (three / scale.width, three / scale.height)
    };
    let db = src.with_outset((ox, oy));
    let quad = [(db.left, db.top), (db.right, db.top), (db.left, db.bottom), (db.right, db.bottom)].map(|(x, y)| {
        // `localToDevice * float4(position, depth, 1)` во float32
        [m.scale_x() * x + m.skew_x() * y + m.translate_x(), m.skew_y() * x + m.scale_y() * y + m.translate_y()]
    });
    let a = [to_shape.scale_x(), to_shape.skew_x(), to_shape.translate_x(), to_shape.skew_y(), to_shape.scale_y(), to_shape.translate_y()];
    Some(analytic::BlurRect { quad, to_shape: a, shape, sigma })
}

/// `Device::drawPath` Graphite (src/gpu/graphite/Device.cpp:1332-1375): путь-овал → `drawOval`,
/// путь-rrect → `drawRRect`, прямоугольник (заливка или замкнутый) → `drawRect`.
fn path_geom(p: &sk::Path) -> Geom {
    if p.is_inverse_fill_type() {
        return Geom::Shape;
    }
    if let Some(o) = p.is_oval() {
        return Geom::RRect(analytic::RRect::oval(o.left, o.top, o.right, o.bottom));
    }
    if let Some(rr) = p.is_rrect() {
        if rr.is_empty() {
            return Geom::Shape;
        }
        if rr.is_rect() {
            return rect_geom(*rr.rect());
        }
        let rect = rr.rect();
        let c = [sk::rrect::Corner::UpperLeft, sk::rrect::Corner::UpperRight, sk::rrect::Corner::LowerRight, sk::rrect::Corner::LowerLeft];
        return Geom::RRect(analytic::RRect {
            ltrb: [rect.left, rect.top, rect.right, rect.bottom],
            xr: c.map(|k| rr.radii(k).x),
            yr: c.map(|k| rr.radii(k).y),
        });
    }
    // Штрих незамкнутого прямоугольника — три стороны: путь; `gpu_cover` берёт аналитику только
    // у заливки, у которой замкнутость не важна.
    if let Some((r, _, _)) = p.is_rect() {
        return rect_geom(r);
    }
    Geom::Path
}

/// Строки области `r` из буфера шириной `fw`.
fn crop<T: Copy>(all: &[T], fw: usize, r: sk::IRect) -> Vec<T> {
    let mut k = Vec::with_capacity((r.width() * r.height()) as usize);
    for y in r.top..r.bottom {
        let row = y as usize * fw;
        k.extend_from_slice(&all[row + r.left as usize..row + r.right as usize]);
    }
    k
}

fn premul(c: Color4f) -> C4 {
    [c.r * c.a, c.g * c.a, c.b * c.a, c.a]
}

fn a8_values(surf: &mut Surface) -> Vec<f32> {
    let (w, h) = (surf.width() as usize, surf.height() as usize);
    let Some(pm) = surf.peek_pixels() else { return vec![0.0; w * h] };
    let rb = pm.row_bytes();
    let bytes = pm.bytes().unwrap_or(&[]);
    let mut out = Vec::with_capacity(w * h);
    for y in 0..h {
        out.extend(bytes[y * rb..y * rb + w].iter().map(|&b| gpu::unorm_to_f(b)));
    }
    out
}

fn f32_values(surf: &mut Surface) -> Vec<C4> {
    let (w, h) = (surf.width() as usize, surf.height() as usize);
    let Some(pm) = surf.peek_pixels() else { return vec![[0.0; 4]; w * h] };
    let rb = pm.row_bytes();
    let bytes = pm.bytes().unwrap_or(&[]);
    let mut out = Vec::with_capacity(w * h);
    for y in 0..h {
        for px in bytes[y * rb..y * rb + w * 16].as_chunks::<16>().0 {
            out.push(std::array::from_fn(|i| f32::from_ne_bytes([px[i * 4], px[i * 4 + 1], px[i * 4 + 2], px[i * 4 + 3]])));
        }
    }
    out
}

/// Наименьший прямоугольник с ненулевым покрытием.
fn nonzero_bounds(k: &[f32], w: usize) -> Option<sk::IRect> {
    let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
    for (i, &v) in k.iter().enumerate() {
        if v > 0.0 {
            let (x, y) = (i % w, i / w);
            x0 = x0.min(x);
            x1 = x1.max(x + 1);
            y0 = y0.min(y);
            y1 = y1.max(y + 1);
        }
    }
    (x0 < x1).then(|| sk::IRect::new(x0 as i32, y0 as i32, x1 as i32, y1 as i32))
}

/// `ClampTo<float>`: насыщение до конечного `f32`.
fn clamp_f32(v: f64) -> f32 {
    v.clamp(f64::from(f32::MIN), f64::from(f32::MAX)) as f32
}

fn unpremul_info(w: u32, h: u32) -> ImageInfo {
    ImageInfo::new((w as i32, h as i32), ColorType::RGBA8888, AlphaType::Unpremul, sk::ColorSpace::new_srgb())
}

fn premul_info(w: u32, h: u32) -> ImageInfo {
    ImageInfo::new((w as i32, h as i32), ColorType::RGBA8888, AlphaType::Premul, sk::ColorSpace::new_srgb())
}

/// `base::RadToDeg` для float (base/numerics/angle_conversions.h:21): множитель `180 / pi_v<float>`
/// во float — 57.29577637, не `f32::to_degrees` (57.29578018).
fn rad_to_deg(r: f32) -> f32 {
    r * (180.0 / std::f32::consts::PI)
}

/// `PathBuilder::AddEllipse(p, rx, ry, start, end)` Blink (platform/geometry/path_builder.cc:445):
/// полный оборот (`WebCoreFloatNearlyEqual(|sweep|, 360)`, допуск 1/4096) — две дуги по 180°.
fn add_ellipse(path: &mut PathBuilder, x: f32, y: f32, rx: f32, ry: f32, start: f32, end: f32) {
    let oval = sk::Rect::from_ltrb(x - rx, y - ry, x + rx, y + ry);
    let s = rad_to_deg(start);
    let sweep = rad_to_deg(end - start);
    if (sweep.abs() - 360.0).abs() <= 1.0 / 4096.0 {
        let half = 180f32.copysign(sweep);
        path.arc_to(oval, s, half, false);
        path.arc_to(oval, s + half, half, false);
    } else {
        path.arc_to(oval, s, sweep, false);
    }
}

/// Рисование дуги: `DrawPathInternal` Blink (canvas_2d_recorder_context.cc:1629) и `DrawArcImpl` cc
/// (cc/paint/paint_op.cc:1592): открытая — `drawArc` без центра; закрытая полная — `drawOval`;
/// закрытая частичная — путь `arcTo` + `close`.
fn draw_arc(c: &sk::Canvas, a: &Arc, p: &Paint) {
    let (start, sweep) = arc_angles(a);
    if !a.closed {
        c.draw_arc(a.oval(), start, sweep, false, p);
    } else if (sweep.abs() - 360.0).abs() <= 1.0 / 4096.0 {
        c.draw_oval(a.oval(), p);
    } else {
        let mut b = PathBuilder::new();
        b.arc_to(a.oval(), start, sweep, false);
        b.close();
        c.draw_path(&b.detach(), p);
    }
}

/// Путь, который Graphite обводит для дуги, рисуемой путём (`arc_geom` → `Geom::Path`):
/// незамкнутая — `Shape(arc).asPath()` = `SkPathPriv::CreateDrawArcPath(arc, false)`
/// (src/core/SkPathPriv.cpp:364-418; пустой овал или нулевой угол `SkCanvas::drawArc` не рисует);
/// замкнутая полная — `SkPath::Oval` (`Device::drawOval` с эффектом пути); замкнутая частичная —
/// путь `draw_arc`.
fn arc_stroke_path(a: &Arc) -> Option<sk::Path> {
    let (start, sweep) = arc_angles(a);
    let oval = a.oval();
    let mut b = PathBuilder::new();
    if a.closed {
        // как `draw_arc`: `SkScalarNearlyEqual(|sweep|, 360)` в `DrawArcImpl` (cc/paint/paint_op.cc:1605),
        // допуск по умолчанию `SK_ScalarNearlyZero` = 1/4096 (include/core/SkScalar.h)
        if (sweep.abs() - 360.0).abs() <= 1.0 / 4096.0 {
            return Some(sk::Path::oval(oval, None));
        }
        b.arc_to(oval, start, sweep, false);
        b.close();
        return Some(b.detach());
    }
    if oval.is_empty() || sweep == 0.0 {
        return None;
    }
    let (mut start, mut sweep) = (start, sweep);
    if sweep.abs() > 3600.0 {
        sweep = 3600f32.copysign(sweep) + sweep % 360.0;
    }
    let mut force_move_to = true;
    while sweep <= -360.0 || sweep >= 360.0 {
        let half = 180f32.copysign(sweep);
        b.arc_to(oval, start, half, force_move_to);
        start += half;
        b.arc_to(oval, start, half, false);
        start += half;
        force_move_to = false;
        sweep -= 2.0 * half;
    }
    b.arc_to(oval, start, sweep, force_move_to);
    Some(b.detach())
}

/// Обводка `TessellateStrokesRenderStep` в выборки MSAA 4x `bits` холста шириной `fw`. Пунктир —
/// `Device::drawGeometryWithPathEffect` (src/gpu/graphite/Device.cpp:1613-1650): `filterPath` на CPU
/// с `resScale` = `maxScaleFactor`; Graphite передаёт `cullRect = nullptr`, skia-safe требует
/// прямоугольник — передаётся заведомо охватывающий (отличие только у пунктира прямоугольника и
/// отрезка нулевой длины, `cull_path` SkDashPath.cpp:172-230). Если эффект дал заливку — `false`
/// (заливка пути — прежним растром).
fn stroke_cover(src: &sk::Path, paint: &Paint, m: &Matrix, aff: &[f32; 6], fw: usize, bits: &mut [u8]) -> bool {
    let max_scale = analytic::scale_factors(aff).1;
    let (path, rec) = effect_path(src, paint, m);
    if rec.is_fill_style() || path.is_inverse_fill_type() {
        return false;
    }
    let style = tess_stroke::Style::new(rec.width(), rec.miter(), rec.join(), rec.cap());
    let xf = tess_stroke::Xform { m: *aff, max_scale };
    tess_stroke::coverage(&path, &style, xf, fw, bits.len() / fw.max(1), bits);
    true
}

/// Путь после эффекта пути кисти и стиль обводки (`Device::drawGeometryWithPathEffect`,
/// src/gpu/graphite/Device.cpp:1613-1653: `filterPath` без отсечения, `resScale` — наибольший
/// масштаб матрицы); без эффекта — исходный путь.
fn effect_path(src: &sk::Path, paint: &Paint, m: &Matrix) -> (sk::Path, sk::StrokeRec) {
    let mut rec = sk::StrokeRec::from_paint(paint, None, 1.0);
    let Some(pe) = paint.path_effect() else { return (src.clone(), rec) };
    rec.set_res_scale(m.min_max_scales().1);
    let mut b = PathBuilder::new();
    let cull = sk::Rect::from_ltrb(-1e30, -1e30, 1e30, 1e30);
    let path = if pe.filter_path_inplace_with_matrix(&mut b, src, &mut rec, cull, m) { b.detach() } else { src.clone() };
    (path, rec)
}

/// Границы пути для прохода: с эффектом пути — пути после него.
fn path_extent(p: &sk::Path, paint: &Paint, m: &Matrix) -> Extent {
    Extent::Path(*effect_path(p, paint, m).0.bounds())
}

/// `snap_scissor` (src/gpu/graphite/ClipStack.cpp:309-318): наружу до следующей кратной 4 границы.
fn snap_scissor(a: sk::Rect, device: sk::Rect) -> sk::Rect {
    let s = |v: f32| v * 0.25;
    let o = a.with_outset((3.0, 3.0));
    let r = sk::Rect::from_ltrb(s(o.left).floor() * 4.0, s(o.top).floor() * 4.0, s(o.right).ceil() * 4.0, s(o.bottom).ceil() * 4.0);
    meet(r, device)
}

/// Пересечение `Rect::makeIntersect` Graphite (max/min краёв; пустое — с обратными краями).
fn meet(a: sk::Rect, b: sk::Rect) -> sk::Rect {
    sk::Rect::from_ltrb(a.left.max(b.left), a.top.max(b.top), a.right.min(b.right), a.bottom.min(b.bottom))
}

/// `CanonicalizeAngle` + `AdjustEndAngle` Blink.
fn canonical_angles(start: f32, end: f32, ccw: bool) -> (f32, f32) {
    let mut s = start % TAU;
    if s < 0.0 {
        s += TAU;
        if s >= TAU {
            s -= TAU;
        }
    }
    let end = end + (s - start);
    let e = if !ccw && end - s >= TAU {
        s + TAU
    } else if ccw && s - end >= TAU {
        s - TAU
    } else if !ccw && s > end {
        s + (TAU - (s - end) % TAU)
    } else if ccw && s < end {
        s - (TAU - (end - s) % TAU)
    } else {
        end
    };
    (s, e)
}

/// `Gradient::CreateShaderInternal`: стопы по порядку, крайние дополняются; интерполяция без премультипликации (`kUnpremultiplied` в `CanvasGradient`).
/// Вырожденный градиент (`DegenerateHandling::kDisallow`) — пустой шейдер: не рисуется ничего.
/// Растр Graphite: `$linear_grad_layout` прибавляет к t 0.00001 (src/sksl/sksl_graphite_frag.sksl:948-954)
/// — здесь сдвигом концов на -0.00001 длины, что даёт то же t.
fn gradient_shader(g: &Gradient, raster: CanvasRaster) -> Option<sk::Shader> {
    let mut stops = g.stops.clone();
    stops.sort_by(|a, b| a.0.total_cmp(&b.0));
    if stops.is_empty() {
        // `FillSkiaStops`: градиент без стопов — один прозрачный чёрный стоп.
        stops.push((0.0, Color::TRANSPARENT));
    } else if stops[0].0 > 0.0 {
        stops.insert(0, (0.0, stops[0].1));
    }
    if let Some(&(o, c)) = stops.last()
        && o < 1.0
    {
        stops.push((1.0, c));
    }
    let colors: Vec<Color4f> = stops.iter().map(|s| s.1.sk()).collect();
    let pos: Vec<f32> = stops.iter().map(|s| s.0).collect();
    let interp = gradient::Interpolation {
        in_premul: gradient::interpolation::InPremul::No,
        color_space: gradient::interpolation::ColorSpace::SRGB,
        ..Default::default()
    };
    let grad = gradient::Gradient::new(gradient::Colors::new(&colors, Some(&pos), TileMode::Clamp, None), interp);
    match g.kind {
        GradientKind::Linear { x0, y0, x1, y1 } => {
            if (x0, y0) == (x1, y1) {
                return Some(sk::shaders::empty());
            }
            let (mut x0, mut y0, mut x1, mut y1) = (x0, y0, x1, y1);
            if raster == CanvasRaster::Graphite {
                const EPS: f32 = 0.00001;
                let (dx, dy) = (x1 - x0, y1 - y0);
                (x0, y0, x1, y1) = (x0 - EPS * dx, y0 - EPS * dy, x1 - EPS * dx, y1 - EPS * dy);
            }
            gradient::shaders::linear_gradient(((x0, y0), (x1, y1)), &grad, None)
        }
        GradientKind::Radial { x0, y0, r0, x1, y1, r1 } => {
            let (r0, r1) = (r0.max(0.0), r1.max(0.0));
            if (x0, y0) == (x1, y1) && r0 == r1 {
                return Some(sk::shaders::empty());
            }
            gradient::shaders::two_point_conical_gradient(((x0, y0), r0), ((x1, y1), r1), &grad, None)
        }
        GradientKind::Conic { angle, x, y } => {
            let mut m = Matrix::new_identity();
            // `createConicGradient`: `base::RadToDeg` во float — умножение на `180 / pi` (константа
            // во float, не `f32::to_degrees`), + 90; `ConicGradient` вычитает 90 (во float).
            // Сверено сценой `conic_angles` (большие углы различают варианты, ADR 069).
            const RAD_TO_DEG: f32 = 180.0 / std::f32::consts::PI;
            let rotation = (angle * RAD_TO_DEG + 90.0) - 90.0;
            if rotation != 0.0 {
                m.set_rotate(rotation, Point::new(x, y));
            }
            gradient::shaders::sweep_gradient((x, y), (0.0, 360.0), &grad, &m)
        }
    }
}

/// Blink `ImagePattern::CreateShader` (platform/graphics/image_pattern.cc): повтор — плитка, без повтора —
/// прозрачно вне картинки.
fn pattern_shader(p: &Pattern) -> Option<sk::Shader> {
    let (tx, ty) = match p.repeat {
        Repeat::Both => (TileMode::Repeat, TileMode::Repeat),
        Repeat::X => (TileMode::Repeat, TileMode::Decal),
        Repeat::Y => (TileMode::Decal, TileMode::Repeat),
        Repeat::None => (TileMode::Decal, TileMode::Decal),
    };
    p.image.as_ref()?.sk().to_shader((tx, ty), p.filter.sampling(), &Matrix::from_affine(&p.matrix))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;
    #[test]
    fn angles_like_blink() {
        assert_eq!(canonical_angles(0.0, TAU, false), (0.0, TAU));
        let (s, e) = canonical_angles(-PI, 0.0, true);
        assert!((s - PI).abs() < 1e-6 && e.abs() < 1e-5);
    }

    fn black_to_white(x0: f32, x1: f32) -> Style {
        let kind = GradientKind::Linear { x0, y0: 0.0, x1, y1: 0.0 };
        Style::Gradient(Gradient { kind, stops: vec![(0.0, Color::rgba(0, 0, 0, 1.0)), (1.0, Color::rgba(255, 255, 255, 1.0))] })
    }

    /// Цвет шейдера дуги — в `stepLocalCoords` (локальная точка вершины без сдвига AA,
    /// `circular_arc_vertex_fn`), линейно по треугольнику. Заливка −45°..45° (центр 50,50, r 30):
    /// пиксель (78, 50) — в треугольнике (внешняя вершина −22.5°, центр, внешняя 22.5°): локально
    /// вершина — центр + pos·30, в устройстве — ещё ½·pos/|pos|, |pos| = 1/cos(π/8), т.е. подобие
    /// от центра с коэффициентом (30 + ½·cos(π/8))/30. Градиент x 50→80: t = 28.5·30/30.4619/30
    /// ≈ 0.9356 (обратная матрица дала бы 0.95, т.е. 242).
    #[test]
    fn arc_shader_in_step_local_coords() {
        let mut c = Canvas2D::with_raster(100, 100, CanvasRaster::Graphite, false).unwrap();
        c.set_fill_style(black_to_white(50.0, 80.0));
        c.begin_path();
        c.arc(50.0, 50.0, 30.0, -PI / 4.0, PI / 4.0, false);
        c.fill(FillRule::NonZero);
        let red = f32::from(c.get_image_data(78, 50, 1, 1).unwrap().data()[0]);
        let local = 28.5 * 30.0 / (30.0 + 0.5 * (PI / 8.0).cos());
        let want = local / 30.0 * 255.0;
        // дизеринг ±½ уровня и округление записи
        assert!((red - want).abs() <= 1.0, "{red} != {want}");
    }

    /// Повторный фрагмент дуги (толстая обводка: внутренние вершины полосы заходят за центр и
    /// треугольники перекрываются) красится шейдером в локальных координатах своего треугольника.
    #[test]
    fn arc_again_fragment_own_triangle() {
        let mut c = Canvas2D::with_raster(100, 100, CanvasRaster::Graphite, false).unwrap();
        c.set_stroke_style(black_to_white(30.0, 70.0));
        c.set_line_width(19.8);
        let paint = c.paint(true);
        let a = analytic::CircArc { oval: [40.0, 40.0, 60.0, 60.0], start: 0.0, sweep: 300.0 };
        let id = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let mut cover = c.gpu_cover(&paint, &Matrix::new_identity(), Geom::Arc(a), None, &|_, _| {}).unwrap();
        // первый проход холста (kClear): `sk_FragCoord` — пиксель устройства
        cover.apply_dither((0, 0));
        let ac = analytic::circular_arc(&a, Some(analytic::ArcStroke { half_width: 9.9, round: false }), id, 100, 100);
        // цвет градиента в точке пикселя по отображению треугольника `t` (с дизерингом Graphite)
        let color = |i: usize, t: usize| {
            let m = ac.to_local[t].unwrap();
            let (x, y) = (i % 100, i / 100);
            let lx = m[0] * (x as f32 + 0.5) + m[1] * (y as f32 + 0.5) + m[2];
            let g = ((lx - 30.0) / 40.0 + 1e-5).clamp(0.0, 1.0);
            gpu::dither([g, g, g, 1.0], x as i32, y as i32)
        };
        let mut first = vec![None; 100 * 100];
        let mut want = Vec::new();
        for (n, &(i, k)) in ac.frags.iter().enumerate() {
            match first[i] {
                None => first[i] = Some(ac.tri[n]),
                Some(t0) if k > 0.0 => want.push((i, k, color(i, ac.tri[n]), color(i, t0))),
                Some(_) => {}
            }
        }
        assert_eq!(cover.again.len(), want.len());
        let w = cover.r.width() as usize;
        let mut differs = 0;
        for (&(i, k, s), &(wi, wk, ws, first_s)) in cover.again.iter().zip(&want) {
            let at = (cover.r.top as usize + i / w) * 100 + cover.r.left as usize + i % w;
            assert_eq!((at, k), (wi, wk));
            assert!((0..4).all(|j| (s[j] - ws[j]).abs() < 2e-3), "{at}: {s:?} != {ws:?}");
            if (0..3).any(|j| (ws[j] - first_s[j]).abs() > 4e-3) {
                differs += 1;
            }
        }
        assert!(differs > 0, "треугольники повторных фрагментов дают тот же цвет: проверка пуста");
    }

    /// Градиент x 32..64, y 16..24 после обводки кривой (тесселяция — MSAA) с левым краем у `stroke`
    /// в одном проходе; `load` — до них режим с чтением dst (конец прохода, следующий проход с загрузкой).
    fn gradient_after_stroke(windows: bool, load: bool, stroke: Option<f32>) -> Vec<u8> {
        let mut c = Canvas2D::with_raster(64, 32, CanvasRaster::Graphite, windows).unwrap();
        if load {
            assert!(c.set_composite("luminosity"));
            c.set_fill_style(Style::Color(Color::rgba(10, 20, 30, 1.0)));
            // сам он — первое рисование нового прохода: его границы правее и ниже остальных
            c.fill_rect(63.0, 31.0, 1.0, 1.0);
            assert!(c.set_composite("source-over"));
        }
        if let Some(x) = stroke {
            c.set_stroke_style(Style::Color(Color::rgba(0, 0, 0, 1.0)));
            c.set_line_join(LineJoin::Bevel);
            c.set_line_width(2.0);
            c.begin_path();
            c.move_to(x + 1.0, 1.0);
            c.quadratic_curve_to(x + 5.0, 8.0, x + 9.0, 1.0);
            c.stroke();
        }
        c.set_fill_style(black_to_white(32.0, 64.0));
        c.fill_rect(32.0, 16.0, 32.0, 8.0);
        c.get_image_data(32, 16, 32, 8).unwrap().data().to_vec()
    }

    /// Dawn D3D11 (`PartialLoadResolveTexture` → `AttachmentSizePolicy::kMSAARenderArea`,
    /// DawnCaps.cpp:401-404): MSAA-проход с загрузкой рисуется в текстуру границ прохода со сдвигом
    /// на их левый верхний угол (`get_msaa_size_and_resolve_offset`, RenderPassTask.cpp:41-63), и
    /// `sk_FragCoord` дизеринга (`sk_dither`, таблица 8×8) идёт за этим углом: сдвиг края на 8 — та же
    /// картинка, на 1 — другая фаза. Проход с kClear, проход без MSAA и не Windows — без смещения.
    #[test]
    fn dither_phase_follows_msaa_render_area() {
        let plain = gradient_after_stroke(false, true, None);
        assert_eq!(gradient_after_stroke(true, true, None), plain, "без MSAA смещения нет");
        let at = |x: f32| gradient_after_stroke(true, true, Some(x));
        // левый верхний угол границ обводки (вынос на половину ширины) — (x, 0)
        assert_eq!(at(8.0), plain, "угол прохода (8, 0): фаза та же, что у устройства");
        assert_eq!(at(3.0), at(11.0), "период таблицы дизеринга — 8");
        assert_ne!(at(3.0), at(4.0), "фаза дизеринга не пошла за углом прохода");
        assert_eq!(gradient_after_stroke(true, false, Some(3.0)), plain, "первый проход холста — kClear");
        assert_eq!(gradient_after_stroke(false, true, Some(3.0)), plain, "не D3D11");
    }

    /// `snap_scissor` (ClipStack.cpp:309-318): вынос на 3 и наружу до кратной 4 границы, в пределах цели.
    #[test]
    fn scissor_snaps_to_four() {
        let device = sk::Rect::from_wh(100.0, 50.0);
        let s = snap_scissor(sk::Rect::from_ltrb(10.5, 9.0, 20.0, 47.0), device);
        assert_eq!((s.left, s.top, s.right, s.bottom), (4.0, 4.0, 24.0, 50.0));
    }

    /// `FinalizeFrame` заканчивает проход: градиент после него — в новом проходе без MSAA, без
    /// смещения фазы, хотя обводка до него сдвинула бы угол прохода.
    #[test]
    fn finalize_frame_ends_pass() {
        let plain = gradient_after_stroke(false, true, None);
        assert_ne!(gradient_after_stroke(true, true, Some(3.0)), plain, "без конца кадра фаза идёт за углом (3, 0)");
        let mut c = Canvas2D::with_raster(64, 32, CanvasRaster::Graphite, true).unwrap();
        assert!(c.set_composite("luminosity"));
        c.set_fill_style(Style::Color(Color::rgba(10, 20, 30, 1.0)));
        c.fill_rect(63.0, 31.0, 1.0, 1.0);
        assert!(c.set_composite("source-over"));
        c.set_stroke_style(Style::Color(Color::rgba(0, 0, 0, 1.0)));
        c.set_line_join(LineJoin::Bevel);
        c.set_line_width(2.0);
        c.begin_path();
        c.move_to(4.0, 1.0);
        c.quadratic_curve_to(8.0, 8.0, 12.0, 1.0);
        c.stroke();
        c.finalize_frame();
        c.set_fill_style(black_to_white(32.0, 64.0));
        c.fill_rect(32.0, 16.0, 32.0, 8.0);
        assert_eq!(c.get_image_data(32, 16, 32, 8).unwrap().data().to_vec(), plain);
    }

    /// Признак `kMSAARenderArea` — только у Graphite на Windows (Dawn D3D11).
    #[test]
    fn msaa_render_area_only_graphite_windows() {
        let area = |raster, windows| Canvas2D::with_raster(8, 8, raster, windows).unwrap().msaa_render_area;
        assert!(area(CanvasRaster::Graphite, true));
        assert!(!area(CanvasRaster::Graphite, false));
        assert!(!area(CanvasRaster::Cpu, true));
    }

    /// Границы тени прямоугольника — маски размытия, не покрытия. Подобие: `outset_bounds`
    /// (AnalyticBlurMask.cpp:52-68) — прямоугольник, вынесенный на 3σ. Не подобие (масштаб 2×1):
    /// слой маски `Scale(2, 1)`, σ в слое 2 → радиус ⌈3σ⌉ = 6; содержимое [20, 20, 40, 30] с рамкой
    /// 1px и выходом размытия ±6 — маска [13, 13, 47, 37] при остатке-тождестве.
    #[test]
    fn blur_shadow_bounds_from_mask() {
        let c = Canvas2D::with_raster(64, 64, CanvasRaster::Graphite, true).unwrap();
        let rr = |ltrb| analytic::RRect { ltrb, xr: [0.0; 4], yr: [0.0; 4] };
        let bounds = |ltrb, m: &Matrix| {
            let cover = c.gpu_cover(&Paint::default(), m, Geom::BlurRect(rr(ltrb), 2.0), Some([0.0, 0.0, 0.0, 1.0]), &|_, _| {});
            let cover = cover.unwrap();
            let b = cover.bounds.unwrap();
            let r = cover.r;
            assert!(b.left <= r.left as f32 && b.top <= r.top as f32 && b.right >= r.right as f32 && b.bottom >= r.bottom as f32, "{b:?} ⊉ {r:?}");
            (b.left, b.top, b.right, b.bottom)
        };
        assert_eq!(bounds([20.0, 20.0, 30.0, 30.0], &Matrix::new_identity()), (14.0, 14.0, 36.0, 36.0));
        assert_eq!(bounds([10.0, 20.0, 20.0, 30.0], &Matrix::scale((2.0, 1.0))), (13.0, 13.0, 47.0, 37.0));
    }
}
