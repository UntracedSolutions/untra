//! Шрифты и замер текста как в Chrome на Linux (ADR 003, 040), растеризация для снимков.
//! См. `SPEC.md`.
#![forbid(unsafe_code)]

#[cfg(test)]
extern crate self as untra_gfx;
#[cfg(test)]
mod testfonts;
mod analytic;
mod bitmap;
mod border;
mod canvas;
mod canvas_cpu;
mod cluster_data;
mod colr;
mod dwmask;
mod font_selection;
mod font_units;
mod filter;
mod gpu;
mod gradient;
mod image;
mod spacing;
mod tess_stroke;
mod fontdir;
mod winfamily;
mod win_script_data;
mod pdf;
mod png;
mod raster;
mod skia_init;
pub mod show;
pub mod stages;
pub mod svg;
mod text;
mod webfont;
mod webp;

pub use bitmap::{BitmapImage, Filter, IntRect, Orientation};
pub use canvas::{
    COMPOSITE_OPS, Canvas2D, CanvasRaster, Color, FillRule, Gradient, GradientKind, LineCap, LineJoin, Pattern, Repeat, Style,
};
pub use filter::{Blend, FilterOp};
pub use gpu::GraphiteRules;
pub use fontdir::{fonts_dir, missing_families, set_fonts_dir};
pub use pdf::{PdfInfo, PdfLink, PdfNode, PdfPage, PdfPart, PdfTarget, PdfTime, encode_pdf};
pub use png::encode_canvas_png;
pub use webp::{MAX_WEBP_QUALITY, encode_webp};
pub use font_selection::{
    BOLD_THRESHOLD, FontSelectionCapabilities, FontSelectionRange, FontSelectionRequest, FontSelectionValue,
    ITALIC_SLOPE, NORMAL_WEIGHT, NORMAL_WIDTH, select_face,
};
pub use text::{CanvasFontMetrics, TextAlign, TextBaseline, TextLayout, TextMetrics};

/// Архитектура растра Skia процесса по профилю (`profile.meta.os.arch`, ADR 143, 145, 147): на
/// хосте aarch64 профиль x86-64 даёт растр с результатами x86, aarch64 — родные ветки NEON. Один раз на
/// процесс, до первого рисования; повтор с другой архитектурой — ошибка. Хост aarch64 без вызова: первое
/// рисование или `Fonts` задаёт x86-64. На других хостах без вызова архитектура не задана.
pub fn set_raster_arch(arch: untra_profile::types::Arch) -> Result<(), String> {
    use untra_profile::types::Arch;
    use untra_rasterarch::Arch as Raster;
    let a = match arch {
        Arch::X86_64 => Raster::X86_64,
        Arch::Aarch64 => Raster::Aarch64,
    };
    untra_rasterarch::set_raster_arch(a).map_err(|got| {
        format!("the Skia raster of this process is already set by a {got:?} profile, this profile is {arch:?}: one profile architecture per process")
    })
}
pub use webfont::WebFontError;

pub use gradient::{GradientHue, GradientImage, GradientShape, GradientSpace};
pub use image::Image;
pub use spacing::Spacing;
pub use raster::{
    Border, BorderContour, BorderStyle, BoxShadow, Contour, Decoration, DisplayList, FrameContent, FrameSlot, Frames,
    Ink, InnerContour, Item, LineKind, LineOffset, LinePosition, LineSpec, LineStyle, LineThickness, MAX_JPEG_QUALITY,
    MAX_PIXELS, MAX_SIDE, Pixels, Radii, RasterError, Rect, Rgba, Sampling, ScrollArrows, ScrollAxis, ScrollCorner,
    Scrollbars, Shadow, ShadowLayer, Surface,
    encode_jpeg, encode_png, rasterize, rasterize_with, record, record_frame, record_with,
};

use skia_safe::{
    Data, FontArguments, FontHinting, FontMgr, FontStyle, FourByteTag, GlyphId, Point, Shaper, Typeface,
    font::Edging,
    font_arguments::{VariationPosition, variation_position::Coordinate},
    font_style::{Slant, Weight, Width},
    shaper::run_handler::{Buffer, RunHandler, RunInfo},
};
use std::cell::RefCell;
use std::collections::HashMap;
use untra_profile::types::{Antialiasing, Fonts as ProfileFonts, Hinting};

/// Метрики первичного шрифта, как `FontMetrics` Blink (все значения в px).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Metrics {
    pub ascent: f32,
    pub descent: f32,
    pub line_gap: f32,
    /// `lround(ascent) + lround(descent) + lround(line_gap)`.
    pub line_spacing: i32,
}

/// Запрос шрифта: список `font-family` в порядке приоритета (родовые имена допустимы).
#[derive(Debug, Clone, Copy)]
pub struct FontQuery<'a> {
    pub families: &'a [&'a str],
    pub size_px: f32,
    pub weight: u16,
    pub italic: bool,
}

/// Ключ подбора гарнитуры: насыщенность, курсив; внутри — по семейству (поиск по `&str`).
type FaceKey = (u16, bool);
/// Подобранные гарнитуры одного [`FaceKey`] по имени семейства.
type FacesByFamily = HashMap<Box<str>, Option<Typeface>>;
/// Ключ последнего запасного шрифта: номер родового семейства, насыщенность, курсив.
type LastResortKey = (Option<u8>, u16, bool);
/// Подобранный последний запасной шрифт: семейство и гарнитура.
type LastResortFace = Option<(Box<str>, Typeface)>;
/// Родовые семейства описания (`FontDescription::GenericFamily`), по которым кешируется
/// [`Fonts::last_resort`].
const LAST_RESORT_GENERIC: [&str; 5] = ["serif", "sans-serif", "monospace", "cursive", "fantasy"];
/// Ключ ширины формирования: `uniqueID` гарнитуры, размер (биты `f32`), синтез
/// (бит 0 — полужирный, бит 1 — курсив); внутри — по тексту.
type WidthKey = (u32, u32, u8);

/// Кеш запасного шрифта: ключ `font-family`, язык, ответ (имя семейства или его отсутствие).
type FallbackEntry = (Box<str>, Option<Box<str>>, Option<String>);

/// Предел поколения кеша ширин по числу записей и байтам текста ([`Widths`]): раскладка большой
/// страницы (статья wiki — 113 тыс. символов, десятки тысяч слов и элементов строки) повторяет
/// одни и те же замеры при каждом запросе геометрии, и они должны помещаться целиком.
const MAX_WIDTHS: usize = 1 << 16;
const MAX_WIDTH_BYTES: usize = 4 << 20;
/// Длиннее (в байтах) отрезки не кешируются: это уже не элемент строки, а целый абзац.
const MAX_CACHED_TEXT: usize = 4096;

/// Ширины формирования в два поколения: новое пополняется, при переполнении становится старым, а
/// прежнее старое отбрасывается; попадание в старом переносит запись в новое. Память ограничена,
/// а то, что раскладка меряет каждый раз, не вытесняется целиком (как при очистке всего кеша).
/// Поиск — по `&str`, без копии текста.
struct Widths<K = WidthKey> {
    new: HashMap<K, HashMap<Box<str>, f32>>,
    old: HashMap<K, HashMap<Box<str>, f32>>,
    entries: usize,
    bytes: usize,
}

impl<K> Default for Widths<K> {
    fn default() -> Widths<K> {
        Widths { new: HashMap::new(), old: HashMap::new(), entries: 0, bytes: 0 }
    }
}

impl<K: Copy + Eq + std::hash::Hash> Widths<K> {
    fn get(&mut self, key: K, text: &str) -> Option<f32> {
        if let Some(&w) = self.new.get(&key).and_then(|m| m.get(text)) {
            return Some(w);
        }
        let w = *self.old.get(&key)?.get(text)?;
        self.insert(key, text, w);
        Some(w)
    }

    fn insert(&mut self, key: K, text: &str, w: f32) {
        if self.entries >= MAX_WIDTHS || self.bytes + text.len() > MAX_WIDTH_BYTES {
            self.old = std::mem::take(&mut self.new);
            self.entries = 0;
            self.bytes = 0;
        }
        self.new.entry(key).or_default().insert(Box::from(text), w);
        self.entries += 1;
        self.bytes += text.len();
    }
}

/// Шрифты профиля: только семейства из `fonts.families`.
pub struct Fonts {
    mgr: FontMgr,
    /// Шрифты каталога пользователя; задан — шрифты хоста не используются.
    dir: Option<std::sync::Arc<fontdir::DirFaces>>,
    /// Подбор семейства как Blink на Windows (`winfamily`): профиль Windows.
    windows: bool,
    /// Языки профиля для выбора Han запасного шрифта (`LocaleForHan`): [`Fonts::han_locales`].
    locales: winfamily::Locales,
    shaper: Shaper,
    settings: ProfileFonts,
    /// Подобранные гарнитуры (и их отсутствие) по ключу запроса, как `FontCache` Blink:
    /// подбор fontconfig дорог (~1 мс), а раскладка спрашивает шрифт на каждый замер.
    faces: RefCell<HashMap<FaceKey, FacesByFamily>>,
    /// Последний запасной шрифт по (номер родового семейства в [`LAST_RESORT_GENERIC`] или нет,
    /// вес, наклон): семейство и гарнитура, как `FontCache::GetLastResortFallbackFont` хранит
    /// `FontPlatformData` по описанию. Без кеша — до сотни подборов на каждый замер текста, если
    /// в системе нет ни одного семейства из списка.
    last_resorts: RefCell<HashMap<LastResortKey, LastResortFace>>,
    /// Семейства запасного шрифта по (символ, вес, наклон) и далее по (ключ `font-family`,
    /// язык): `fallback_for_char`.
    fallbacks: RefCell<HashMap<(char, u16, bool), Vec<FallbackEntry>>>,
    /// Ширины формирования HarfBuzz (как кеш формирования слов Blink): раскладка замеряет одни и
    /// те же отрезки при каждом запросе геометрии; настройки шрифта (сглаживание, хинтинг) у
    /// всех шрифтов набора одни, поэтому ширину определяют гарнитура, размер и текст.
    widths: RefCell<Widths>,
    /// То же для отрезков с `letter-spacing` или `word-spacing` ([`Font::width_spaced`]).
    spaced_widths: RefCell<Widths<(WidthKey, Spacing)>>,
    /// Вертикальные метрики DirectWrite по `unique_id` гарнитуры (профиль Windows).
    dwrite: RefCell<HashMap<u32, Option<DwriteMetrics>>>,
    /// Маски глифов DirectWrite (профиль Windows), с пределом памяти.
    dw_masks: RefCell<dwmask::Cache>,
    /// Встроенный растр по (`unique_id` гарнитуры, биты размера) — [`has_embedded_strike`]
    /// (профиль Windows): Skia решает это один раз на контекст растеризатора (`SkScalerContext_DW`
    /// в кеше страйков), а не копирует `EBLC`/`EBSC`/`gasp` при каждом шрифте замера и снимка.
    strikes: RefCell<HashMap<(u32, u32), bool>>,
}

/// `DWRITE_FONT_METRICS`: ascent, descent, lineGap в единицах шрифта.
#[derive(Clone, Copy)]
struct DwriteMetrics {
    upem: f32,
    ascent: f32,
    descent: f32,
    line_gap: f32,
}

/// Подобранный шрифт заданного размера.
#[derive(Clone)]
pub struct Font<'a> {
    font: skia_safe::Font,
    fonts: &'a Fonts,
    face: u32,
    family: String,
    /// Переопределения метрик `@font-face` (доли размера шрифта).
    overrides: MetricsOverride,
    /// Веб-шрифт, который Chrome Windows строит Fontations ([`fontations_web_face`]).
    fontations: bool,
}

/// `FontMetricsOverride` Blink: `ascent-override`, `descent-override`, `line-gap-override`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct MetricsOverride {
    pub ascent: Option<f32>,
    pub descent: Option<f32>,
    pub line_gap: Option<f32>,
}

impl MetricsOverride {
    fn is_set(&self) -> bool {
        self.ascent.is_some() || self.descent.is_some() || self.line_gap.is_some()
    }
}

/// Тег оси вариаций OpenType.
pub type AxisTag = [u8; 4];

/// Дескрипторы `@font-face`, от которых зависит шрифт грани (разбор — в крейте css).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FaceDescriptors {
    /// `font-weight`, `font-stretch`, `font-style` грани.
    pub capabilities: FontSelectionCapabilities,
    /// `size-adjust` (доля, 1 — 100%); `None` — не задан.
    pub size_adjust: Option<f32>,
    pub metrics_override: MetricsOverride,
    /// `font-variation-settings` грани.
    pub variation_settings: Vec<(AxisTag, f32)>,
}

/// Стиль текста для шрифта грани (поля `FontDescription` Blink).
#[derive(Debug, Clone, Copy)]
pub struct WebFontQuery<'a> {
    /// Вычисленный `font-size`, px.
    pub computed_size: f32,
    /// Указанный `font-size` (до минимального размера и зума), px: `opsz` при
    /// `font-optical-sizing: auto`.
    pub specified_size: f32,
    pub request: FontSelectionRequest,
    /// `font-style: italic` (ключевое слово, а не `oblique`).
    pub italic_keyword: bool,
    /// `font-synthesis-weight: auto`.
    pub synthesis_weight: bool,
    /// `font-synthesis-style: auto`.
    pub synthesis_style: bool,
    /// `font-optical-sizing: auto`.
    pub optical_sizing: bool,
    /// `font-variation-settings` элемента.
    pub variation_settings: &'a [(AxisTag, f32)],
}

/// Предел кеша экземпляров вариативной гарнитуры.
const MAX_INSTANCES: usize = 64;

/// Предел памяти встроенного растра (гарнитура × размер); переполнение — сброс.
const MAX_STRIKES: usize = 4096;

/// Веб-шрифт из байтов (`FontCustomPlatformData`): проверенный sfnt и его гарнитура.
pub struct WebFace {
    typeface: Typeface,
    /// Есть `fvar` (`FontFormatCheck::ProbeVariableFont`).
    variable: bool,
    /// [`fontations_web_face`] гарнитуры.
    fontations: bool,
    axes: Vec<skia_safe::font_parameters::VariationAxis>,
    /// Экземпляры по координатам осей (`makeClone` дорог, а раскладка спрашивает шрифт часто).
    instances: RefCell<HashMap<Vec<(u32, u32)>, Typeface>>,
}

impl WebFace {
    /// Имя семейства из таблицы `name` (для отладки; CSS-имя грани задаёт `@font-face`).
    pub fn family_name(&self) -> String {
        self.typeface.family_name()
    }

    /// Есть ли в гарнитуре глиф для символа (`cmap`); нет — Blink берёт запасной шрифт
    /// (`HarfBuzzShaper`, `FontFallbackIterator`).
    pub fn has_glyph(&self, c: char) -> bool {
        self.typeface.unichar_to_glyph(c as i32) != 0
    }

    fn axis(&self, tag: &AxisTag) -> Option<&skia_safe::font_parameters::VariationAxis> {
        let tag = u32::from_be_bytes(*tag);
        self.axes.iter().find(|a| *a.tag == tag)
    }
}

impl Fonts {
    /// Строит набор из настроек профиля. Задан каталог запуска (`set_fonts_dir`) — шрифты только
    /// из него, иначе системные. `None`, если Skia не смогла создать shaper.
    pub fn new(settings: &ProfileFonts) -> Option<Fonts> {
        Fonts::build(settings, fontdir::configured())
    }

    /// То же, но шрифты только из каталога `dir` (ошибка — нет каталога или в нём нет шрифтов).
    pub fn with_dir(settings: &ProfileFonts, dir: &std::path::Path) -> Result<Fonts, String> {
        let faces = fontdir::scan(dir)?;
        Fonts::build(settings, Some(faces)).ok_or_else(|| "Skia не создала shaper".to_string())
    }

    fn build(settings: &ProfileFonts, dir: Option<std::sync::Arc<fontdir::DirFaces>>) -> Option<Fonts> {
        skia_init::ensure();
        if let Some(d) = &dir {
            d.warn_if_no_profile_family(&settings.families);
        }
        // Каталог без единого семейства профиля уже назван строкой выше.
        if dir.as_ref().is_none_or(|d| d.has_any(&settings.families)) {
            fontdir::warn_missing_families(&settings.families, dir.as_deref());
        }
        Some(Fonts {
            mgr: if dir.is_some() { fontdir::data_mgr() } else { FontMgr::new() },
            dir,
            windows: false,
            locales: winfamily::Locales::default(),
            shaper: Shaper::new_shape_then_wrap(None)?,
            settings: settings.clone(),
            faces: RefCell::new(HashMap::new()),
            last_resorts: RefCell::new(HashMap::new()),
            fallbacks: RefCell::new(HashMap::new()),
            widths: RefCell::new(Widths::default()),
            spaced_widths: RefCell::new(Widths::default()),
            dwrite: RefCell::new(HashMap::new()),
            dw_masks: RefCell::new(dwmask::Cache::new(dwmask::Preblend::new(settings.text_contrast, settings.text_gamma))),
            strikes: RefCell::new(HashMap::new()),
        })
    }

    /// Метрики DirectWrite из таблиц `head`/`hhea`/`OS/2` (закрытый dwrite.dll исходником не
    /// подтверждён; правило проверяется эталоном Chrome): ascent/descent — `usWinAscent`/
    /// `usWinDescent`, при `fsSelection` бит 7 (`USE_TYPO_METRICS`) — `sTypoAscender`/
    /// `-sTypoDescender` (OS/2 версии >= 4), lineGap — `sTypoLineGap`; иначе lineGap — сумма
    /// `hhea` сверх суммы `usWin*`, не меньше 0. Формула не из исходника (dwrite.dll закрыт) и
    /// эталоном пока не проверена. Нет `OS/2` или нулевые значения — `None` (метрики Skia).
    fn dwrite_metrics(&self, tf: &Typeface) -> Option<DwriteMetrics> {
        let id = tf.unique_id();
        if let Some(m) = self.dwrite.borrow().get(&id) {
            return *m;
        }
        let m = read_dwrite_metrics(tf);
        self.dwrite.borrow_mut().insert(id, m);
        m
    }

    /// Родовое имя -> семейство из `fonts.defaults`; иное имя возвращается как есть.
    pub fn resolve_generic<'a>(&'a self, name: &'a str) -> &'a str {
        let d = &self.settings.defaults;
        match name.to_ascii_lowercase().as_str() {
            "serif" => &d.serif,
            "sans-serif" => &d.sans_serif,
            "monospace" => &d.monospace,
            "cursive" => &d.cursive,
            "fantasy" => &d.fantasy,
            // `FontCache::SystemFontFamily` (font_cache.cc:141; на Windows — `MenuFontFamily`): шрифт
            // системного интерфейса, снятый с эталона — первое семейство `fonts.fallback["system-ui"]`
            // для латиницы; записи нет — `standard`.
            "system-ui" => self.system_ui_family().unwrap_or(&d.standard),
            "-webkit-standard" | "ui-sans-serif" => &d.standard,
            "ui-serif" => &d.serif,
            "ui-monospace" => &d.monospace,
            _ => name,
        }
    }

    fn system_ui_family(&self) -> Option<&str> {
        let table = self.settings.fallback.as_ref()?;
        let (_, keys) = table.iter().find(|(k, _)| k.eq_ignore_ascii_case("system-ui"))?;
        keys.get("Latn")?.first().map(String::as_str)
    }

    fn allowed(&self, family: &str) -> bool {
        self.settings.families.iter().any(|f| f.eq_ignore_ascii_case(family))
    }

    fn typeface(&self, family: &str, weight: u16, italic: bool) -> Option<Typeface> {
        if let Some(tf) = self.faces.borrow().get(&(weight, italic)).and_then(|m| m.get(family)) {
            return tf.clone();
        }
        let tf = {
            let _t = crate::stages::span(crate::stages::Stage::FontMatch);
            self.match_typeface(family, weight, italic)
        };
        self.faces.borrow_mut().entry((weight, italic)).or_default().insert(Box::from(family), tf.clone());
        tf
    }

    /// Языки профиля для запасного шрифта Windows: `accept_languages` — `locale.languages` (язык приёма,
    /// по порядку), `ui` — `locale.ui` (язык браузера и системы, локаль ICU по умолчанию). Из них
    /// `LayoutLocale::LocaleForHan` (layout_locale.cc:233) выбирает письменность Han, если язык узла её
    /// не задаёт; без вызова языков нет — Han упрощённый.
    pub fn han_locales(mut self, accept_languages: &[String], ui: &str) -> Fonts {
        self.locales = winfamily::Locales { accept: accept_languages.to_vec(), ui: ui.to_string() };
        self
    }

    /// Правила Blink для Windows (`FontCache::CreateFontPlatformData`, `winfamily`) включаются для
    /// профиля Windows (`profile.meta.os.family`); сайту видны только через найденные семейства.
    pub fn windows_rules(mut self, on: bool) -> Fonts {
        self.windows = on;
        self
    }

    fn match_typeface(&self, family: &str, weight: u16, italic: bool) -> Option<Typeface> {
        if !self.windows {
            return self.match_exact(family, i32::from(weight), Width::NORMAL, italic);
        }
        let family = winfamily::adjust(family);
        self.match_windows(family, weight, italic)
            .or_else(|| self.match_windows(winfamily::alternate(family)?, weight, italic))
    }

    /// `CreateFontPlatformData` Windows: семейство; иначе без суффикса веса (с этим весом) или
    /// ширины (с этой шириной); найденная гарнитура должна быть этого семейства.
    fn match_windows(&self, family: &str, weight: u16, italic: bool) -> Option<Typeface> {
        let w = i32::from(weight);
        if let Some(tf) = self.match_exact(family, w, Width::NORMAL, italic) {
            return Some(tf);
        }
        if let Some((name, variant)) = winfamily::weight_suffix(family) {
            return self.match_exact(name, variant, Width::NORMAL, italic);
        }
        let (name, width) = winfamily::stretch_suffix(family)?;
        self.match_exact(name, w, Width::from(width), italic)
    }

    fn match_exact(&self, family: &str, weight: i32, width: Width, italic: bool) -> Option<Typeface> {
        if let Some(d) = &self.dir {
            return d.matched(&self.mgr, family, weight, italic, *width, &|n| self.allowed(n));
        }
        let style = FontStyle::new(
            Weight::from(weight),
            width,
            if italic { Slant::Italic } else { Slant::Upright },
        );
        let tf = self.mgr.match_family_style(family, style)?;
        // fontconfig подставляет замену, если семейства нет: принимаем только точное.
        let real = tf.family_name();
        (real.eq_ignore_ascii_case(family) && self.allowed(&real)).then_some(tf)
    }

    /// Первое найденное семейство списка; `None`, если ни одного нет в профиле/системе.
    pub fn font(&self, q: &FontQuery) -> Option<Font<'_>> {
        self.font_resolving(q, true)
    }

    /// `font`; `resolve == false` — родовые имена как есть, мимо `fonts.defaults` (платформа,
    /// которой их не разрешает: Windows у последнего запасного шрифта).
    fn font_resolving(&self, q: &FontQuery, resolve: bool) -> Option<Font<'_>> {
        for name in q.families {
            let family = if resolve { self.resolve_generic(name) } else { name };
            if self.dir.is_none() && !self.windows && !self.allowed(family) {
                continue;
            }
            let Some(tf) = self.typeface(family, q.weight, q.italic) else { continue };
            return Some(self.font_of(family, tf, q.size_px));
        }
        None
    }

    fn font_of(&self, family: &str, tf: Typeface, size_px: f32) -> Font<'_> {
        Font {
            face: tf.unique_id(),
            font: self.sk_font(tf, size_px),
            fonts: self,
            family: family.to_string(),
            overrides: MetricsOverride::default(),
            fontations: false,
        }
    }

    /// Последний запасной шрифт (`FontCache::GetLastResortFallbackFont`, font_cache_skia.cc:148):
    /// `q.families` — не более одного имени, родовое семейство описания (`GetFallbackFontFamily`:
    /// serif, sans-serif, monospace, cursive, fantasy; иное — пусто). Дальше как у Blink: `Sans`,
    /// `Arial`, на Windows ещё `MS UI Gothic`, `Microsoft Sans Serif`, `Segoe UI`, `Calibri`,
    /// `Times New Roman`, `Courier New`; последним «подойдёт любой» — первое найденное семейство
    /// `fonts.families` (у Blink — шрифт хоста, которого сайту видеть нельзя). Windows: родовое
    /// имя платформа не разрешает (`alternate_font_family.h:107` отдаёт его как есть, находится
    /// Arial), `fonts.defaults` и стандартный шрифт на этом шаге не участвуют. Иначе (Linux:
    /// fontconfig разрешает родовое имя, пустое даёт шрифт по умолчанию) — родовое имя через
    /// `fonts.defaults`, пустое — стандартный шрифт профиля. Всё — через профиль и его каталог.
    pub fn last_resort(&self, q: &FontQuery) -> Option<Font<'_>> {
        const WINDOWS: [&str; 6] =
            ["MS UI Gothic", "Microsoft Sans Serif", "Segoe UI", "Calibri", "Times New Roman", "Courier New"];
        let generic = q.families.first().copied();
        let platform_default = (!self.windows).then(|| generic.is_none().then_some(self.settings.defaults.standard.as_str())).flatten();
        let named = generic
            .into_iter()
            .chain(platform_default)
            .chain(["Sans", "Arial"])
            .chain(WINDOWS.into_iter().filter(|_| self.windows))
            .chain(self.settings.families.iter().map(String::as_str));
        let found = || named.into_iter().find_map(|name| self.font_resolving(&FontQuery { families: &[name], ..*q }, !self.windows));
        // Кеш — только для запроса раскладки (родовое семейство описания или ничего).
        let generic = match generic {
            None => None,
            Some(g) => match LAST_RESORT_GENERIC.iter().position(|n| n.eq_ignore_ascii_case(g)) {
                Some(i) => Some(i as u8),
                None => return found(),
            },
        };
        let key = (generic, q.weight, q.italic);
        if let Some(hit) = self.last_resorts.borrow().get(&key) {
            return hit.as_ref().map(|(family, tf)| self.font_of(family, tf.clone(), q.size_px));
        }
        let font = found();
        let typeface = font.as_ref().map(|f| (Box::from(f.family.as_str()), f.font.typeface()));
        self.last_resorts.borrow_mut().insert(key, typeface);
        font
    }

    /// Системный запасной шрифт для символа (`FontCache::FallbackFontForCharacter`, font_cache.cc:230).
    /// Частный символ и несимвол — `None` (как у Blink). Дальше платформа: fontconfig хоста и
    /// системные таблицы сайту видеть нельзя, поэтому берётся снятое с эталона:
    /// `fonts.fallback[<q.families[0]>]` (пусто — `standard`), по ключам символа в порядке
    /// `winfamily::fallback_keys` (`char:` -> `block:` -> письменность -> `plane:`), в записи — первое
    /// семейство с глифом (`unicharToGlyph != 0`). Записи нет: Windows (`PlatformFallbackFontForCharacter`) —
    /// `GetFallbackFamily` (блок, письменность из `InitializeScriptFontMap` — первое установленное
    /// по профилю, имена плоскостей; глиф проверяется после), затем зашитые `kCjkFonts`
    /// (script_out == Han) или `kCommonFonts`; Linux — запасного нет (у Blink роль «любого шрифта» играет
    /// `last_resort` раскладки). Ключ запись не наследует: `serif` без записи не берёт `standard`.
    /// Вес и наклон — из запроса. Ответ кешируется по (символ, вес, наклон, ключ, язык).
    pub fn fallback_for_char(&self, c: char, q: &FontQuery) -> Option<Font<'_>> {
        self.fallback_for_char_in(c, q, None)
    }

    /// `fallback_for_char` для текста на языке `lang` (BCP 47, `lang` узла): Han, кана и хангыль
    /// ищутся и по ключу `<ISO>:<Jpan|Kore|Hans|Hant>`.
    pub fn fallback_for_char_in(&self, c: char, q: &FontQuery, lang: Option<&str>) -> Option<Font<'_>> {
        let u = c as u32;
        let private_use = matches!(u, 0xE000..=0xF8FF | 0xF_0000..=0xF_FFFD | 0x10_0000..=0x10_FFFD);
        let non_character = matches!(u, 0xFDD0..=0xFDEF) || (u & 0xFFFE) == 0xFFFE;
        if private_use || non_character {
            return None;
        }
        let font = q.families.first().copied().filter(|f| !f.is_empty()).unwrap_or("standard");
        let key = (c, q.weight, q.italic);
        let cached = self.fallbacks.borrow().get(&key).and_then(|v| {
            v.iter().find(|e| e.0.eq_ignore_ascii_case(font) && e.1.as_deref() == lang).map(|e| e.2.clone())
        });
        let name = match cached {
            Some(name) => name,
            None => {
                let name = {
                    let _t = crate::stages::span(crate::stages::Stage::FontFallback);
                    self.fallback_family(c, q, font, lang)
                };
                self.fallbacks.borrow_mut().entry(key).or_default().push((font.to_ascii_lowercase().into(), lang.map(Into::into), name.clone()));
                name
            }
        };
        self.font(&FontQuery { families: &[name.as_deref()?], ..*q })
    }

    /// Приоритетный шрифт эмодзи (`kFallbackPriorityFonts` для `kEmojiEmoji`): `AvailableColorEmojiFont` —
    /// первое установленное (по профилю) из `kEmojiFonts` (таблица `win_script_data`, из
    /// `third_party/blink/renderer/platform/fonts/win/font_fallback_win.cc:335-346`). Его пробуют
    /// после шрифтов списка `font-family` и до общего запасного пути (`font_fallback_iterator.cc:121-129, 165-174`),
    /// семейство блока (`block:`) он не учитывает.
    /// Вес и наклон — из запроса. Не Windows — `None` (там цветной эмодзи берёт общий запасной шрифт).
    pub fn color_emoji_font(&self, q: &FontQuery) -> Option<Font<'_>> {
        if !self.windows {
            return None;
        }
        let name = winfamily::first_available(win_script_data::COLOR_EMOJI_FONTS, |n| {
            self.font(&FontQuery { families: &[n], ..*q }).is_some()
        })?;
        self.font(&FontQuery { families: &[name], ..*q })
    }

    /// Имя семейства запасного шрифта для символа (см. `fallback_for_char`).
    fn fallback_family(&self, c: char, q: &FontQuery, font: &str, lang: Option<&str>) -> Option<String> {
        let has = |name: &str| {
            self.font(&FontQuery { families: &[name], ..*q }).is_some_and(|f| f.has_glyph(c))
        };
        if let Some(table) = self.settings.fallback.as_ref().and_then(|t| t.iter().find(|(k, _)| k.eq_ignore_ascii_case(font)).map(|(_, v)| v)) {
            for key in winfamily::fallback_keys(c, lang) {
                if let Some(n) = table.get(&key).and_then(|l| l.iter().find(|n| has(n))) {
                    return Some(n.clone());
                }
            }
        }
        if !self.windows {
            return None;
        }
        // `GetFallbackFamilyNameFromHardcodedChoices` по таблицам Blink, установленность — по профилю;
        // родовое семейство описания — ключ запроса (`monospace`).
        let installed = |name: &str| self.font(&FontQuery { families: &[name], ..*q }).is_some();
        winfamily::fallback_choice(c, font.eq_ignore_ascii_case("monospace"), lang, &self.locales, installed, has).map(str::to_string)
    }

    /// `SkFont` с настройками отрисовки профиля.
    fn sk_font(&self, tf: Typeface, size: f32) -> skia_safe::Font {
        let mut font = skia_safe::Font::from_typeface(tf, size);
        let s = &self.settings;
        font.set_hinting(match s.hinting {
            Hinting::None => FontHinting::None,
            Hinting::Slight => FontHinting::Slight,
            Hinting::Medium => FontHinting::Normal,
            Hinting::Full => FontHinting::Full,
        });
        font.set_edging(match s.antialiasing {
            Antialiasing::None => Edging::Alias,
            Antialiasing::Grayscale => Edging::AntiAlias,
            Antialiasing::Subpixel => Edging::SubpixelAntiAlias,
        });
        // WebFontRenderStyle::ApplyToSkFont (web_font_render_style.cc).
        font.set_subpixel(s.hinting != Hinting::Full || s.subpixel_positioning);
        // Windows: встроенный растр на этом ppem -> замер GDI_CLASSIC (целые продвижения).
        font.set_linear_metrics(s.subpixel_positioning && !(self.windows && !avoids_embedded_bitmaps(&font.typeface()) && self.embedded_strike(&font.typeface(), size)));
        font
    }

    /// [`has_embedded_strike`] с памятью по гарнитуре и размеру.
    fn embedded_strike(&self, tf: &Typeface, size: f32) -> bool {
        let key = (tf.unique_id(), size.to_bits());
        if let Some(&v) = self.strikes.borrow().get(&key) {
            return v;
        }
        let v = has_embedded_strike(tf, size);
        let mut strikes = self.strikes.borrow_mut();
        if strikes.len() >= MAX_STRIKES {
            strikes.clear();
        }
        strikes.insert(key, v);
        v
    }

    /// Веб-шрифт из байтов ответа (`FontCustomPlatformData::Create`): WOFF/WOFF2/sfnt ->
    /// проверка как OTS -> гарнитура. Гарнитуру строит FreeType, а не Fontations Chrome
    /// (ADR 085).
    pub fn web_typeface(&self, data: &[u8]) -> Result<WebFace, WebFontError> {
        let sfnt = webfont::decode(data)?;
        let typeface = self.mgr.new_from_data(Data::new_copy(&sfnt), None).ok_or(WebFontError::Typeface)?;
        let variable = typeface.get_table_size(u32::from_be_bytes(*b"fvar")).is_some_and(|n| n > 0);
        let axes = typeface.variation_design_parameters().unwrap_or_default();
        let fontations = fontations_web_face(&typeface);
        Ok(WebFace { typeface, variable, fontations, axes, instances: RefCell::new(HashMap::new()) })
    }

    /// Шрифт грани для стиля текста: `CSSSegmentedFontFace::GetFontData` (синтез),
    /// `CSSFontFace::GetFontData` (`size-adjust`, переопределения метрик) и
    /// `FontCustomPlatformData::GetFontPlatformData` (оси вариаций).
    pub fn web_font<'a>(&'a self, face: &WebFace, desc: &FaceDescriptors, q: &WebFontQuery) -> Font<'a> {
        let caps = &desc.capabilities;
        let req = &q.request;
        // `FontDescription::SizeAdjustedFontDescription`, `EffectiveFontSize`,
        // `AdjustedSpecifiedSize`.
        let (adjusted, adjusted_specified) = match desc.size_adjust {
            Some(a) => {
                let adjusted = q.computed_size * a;
                let ratio = if q.computed_size != 0.0 { adjusted / q.computed_size } else { a };
                (adjusted, q.specified_size * ratio)
            }
            None => (q.computed_size, q.specified_size),
        };
        let size = (adjusted * FONT_SIZE_PRECISION).floor() / FONT_SIZE_PRECISION;
        let bold_threshold = FontSelectionValue::new(BOLD_THRESHOLD);
        let italic_slope = FontSelectionValue::new(ITALIC_SLOPE);
        let mut synthetic_bold = caps.weight.max < bold_threshold && req.weight >= bold_threshold && q.synthesis_weight;
        let mut synthetic_italic = caps.slope.max < italic_slope && req.slope >= italic_slope && q.synthesis_style;
        let mut typeface = face.typeface.clone();
        if face.variable {
            let mut coords: Vec<(AxisTag, f32)> = Vec::new();
            let mut weight = caps.weight.clamp(req.weight).get();
            if let Some(axis) = face.axis(b"wght").filter(|_| caps.weight.from_auto) {
                let range = FontSelectionRange::new(axis.min, axis.max);
                if range.min <= range.max {
                    weight = range.clamp(req.weight).get();
                    let has_bold_variations = range.max > FontSelectionValue::new(NORMAL_WEIGHT);
                    synthetic_bold = synthetic_bold && !has_bold_variations && req.weight >= bold_threshold;
                }
            }
            let mut width = caps.width.clamp(req.width).get();
            if let Some(axis) = face.axis(b"wdth").filter(|_| caps.width.from_auto) {
                let range = FontSelectionRange::new(axis.min, axis.max);
                if range.min <= range.max {
                    width = range.clamp(req.width).get();
                }
            }
            // `FontVariableItalicAxis` — stable.
            let ital = face.axis(b"ital");
            let use_ital = q.italic_keyword && ital.is_some_and(|a| a.min <= 1.0 && a.max >= 1.0);
            if ital.is_some() {
                coords.push((*b"ital", if use_ital { 1.0 } else { 0.0 }));
            }
            let mut slant = -caps.slope.clamp(req.slope).get();
            let slnt = face.axis(b"slnt");
            if let Some(axis) = slnt.filter(|_| use_ital) {
                slant = axis.def;
            } else if let Some(axis) = slnt.filter(|_| caps.slope.from_auto) {
                let range = FontSelectionRange::new(axis.min, axis.max);
                if range.min <= range.max {
                    let neg = FontSelectionValue::new(-req.slope.get());
                    slant = range.clamp(neg).get();
                    let has_right_slanted = range.min < FontSelectionValue::new(0.0);
                    synthetic_italic = synthetic_italic && !has_right_slanted && req.slope >= italic_slope;
                }
            }
            if use_ital {
                synthetic_italic = false;
            }
            coords.extend([(*b"wght", weight), (*b"wdth", width), (*b"slnt", slant)]);
            // `MergeFontVariationSettingsWithDescriptor`: значения элемента, затем оси
            // дескриптора, которых нет у элемента.
            let element = q.variation_settings;
            let from_desc = desc.variation_settings.iter().filter(|(t, _)| !element.iter().any(|(e, _)| e == t));
            let settings: Vec<(AxisTag, f32)> = element.iter().chain(from_desc).copied().collect();
            let explicit_opsz = settings.len() < usize::from(u16::MAX) && settings.iter().any(|(t, _)| t == b"opsz");
            if settings.len() < usize::from(u16::MAX) {
                coords.extend(settings);
            }
            if !explicit_opsz {
                if q.optical_sizing {
                    coords.push((*b"opsz", adjusted_specified));
                } else if let Some(axis) = face.axis(b"opsz") {
                    coords.push((*b"opsz", axis.def));
                }
            }
            typeface = face.instance(&coords);
        }
        let mut font = self.sk_font(typeface.clone(), size);
        // `FontPlatformData::SetupSkFont`.
        let synthetic_bold = synthetic_bold && !face.typeface.is_bold();
        let synthetic_italic = synthetic_italic && !face.typeface.is_italic();
        font.set_embolden(synthetic_bold);
        font.set_skew_x(if synthetic_italic { -0.25 } else { 0.0 });
        Font {
            font,
            fonts: self,
            face: typeface.unique_id(),
            family: face.family_name(),
            overrides: desc.metrics_override,
            fontations: face.fontations,
        }
    }
}

/// Подчёркивание шрифта: верх линии ниже базовой и толщина.
pub(crate) struct Underline {
    pub position: f32,
    pub thickness: f32,
}

impl Font<'_> {
    /// Прогон формирования этим шрифтом рисует Fontations, а не DirectWrite (профиль Windows).
    /// Запасной шрифт, подставленный shaper, — системный: у него своя гарнитура.
    pub(crate) fn fontations_run(&self, run: &skia_safe::Font) -> bool {
        self.fontations && run.typeface().unique_id() == self.face
    }
}

/// Веб-шрифт, который Chrome Windows строит `SkTypeface_Make_Fontations`, а не системным
/// менеджером (DirectWrite): правила `WebFontTypefaceFactory::CreateTypeface`
/// (web_font_typeface_factory.cc) по признакам `font_format_check.cc` и `format_check.rs` —
/// CBDT+CBLC, COLR версии 1, sbix, CFF2, avar версии 2 и выше (у шрифта с `fvar` или цветом).
/// Остальные, в том числе вариативные и COLR версии 0, — DirectWrite. Выбор — на всю гарнитуру.
fn fontations_web_face(tf: &Typeface) -> bool {
    let has = |tag: &[u8; 4]| tf.get_table_size(u32::from_be_bytes(*tag)).is_some_and(|n| n > 0);
    // `min` — длина заголовка: короче таблицу `read-fonts` не читает, версии нет.
    let version = |tag: &[u8; 4], min: usize| {
        let t = sfnt_table(tf, tag);
        (t.len() >= min).then(|| u16::from_be_bytes([t[0], t[1]]))
    };
    let colr = version(b"COLR", 14);
    (has(b"CBDT") && has(b"CBLC"))
        || colr == Some(1)
        || has(b"sbix")
        || has(b"CFF2")
        || ((has(b"fvar") || colr == Some(0)) && version(b"avar", 8) >= Some(2))
}

/// `kFontSizePrecisionMultiplier` (`font_cache_key.h`).
const FONT_SIZE_PRECISION: f32 = 100.0;

impl WebFace {
    /// Экземпляр с координатами осей (`SkTypeface::makeClone`); не вышло — исходная гарнитура
    /// (Blink пишет в журнал и берёт базовую).
    fn instance(&self, coords: &[(AxisTag, f32)]) -> Typeface {
        let key: Vec<(u32, u32)> = coords.iter().map(|(t, v)| (u32::from_be_bytes(*t), v.to_bits())).collect();
        if let Some(tf) = self.instances.borrow().get(&key) {
            return tf.clone();
        }
        let coordinates: Vec<Coordinate> =
            coords.iter().filter(|(t, _)| self.axis(t).is_some()).map(|(t, v)| Coordinate { axis: FourByteTag::new(u32::from_be_bytes(*t)), value: *v }).collect();
        let args = FontArguments::new().set_variation_design_position(VariationPosition { coordinates: &coordinates });
        let cloned = self.typeface.clone_with_arguments(&args);
        let tf = cloned.unwrap_or_else(|| self.typeface.clone());
        let mut instances = self.instances.borrow_mut();
        if instances.len() >= MAX_INSTANCES {
            instances.clear();
        }
        instances.insert(key, tf.clone());
        tf
    }
}

/// Файл гарнитуры и номер грани в нём для `FontRef::from_index`. Skia отдаёт индекс FreeType:
/// младшие 16 бит — грань, старшие — именованный экземпляр `fvar` (`fontdir::scan`); точку
/// экземпляра даёт `Typeface::variation_design_position`.
fn font_file(tf: &Typeface) -> Option<(Data, u32)> {
    let (data, index) =
        tf.to_existing_font_data().or_else(|| tf.to_font_bytes().map(|(b, i)| (Data::new_copy(&b), i)))?;
    Some((data, index & 0xFFFF))
}

fn sfnt_table(tf: &Typeface, tag: &[u8; 4]) -> Vec<u8> {
    let _t = crate::stages::span(crate::stages::Stage::FontTables);
    let tag = u32::from_be_bytes(*tag);
    let Some(n) = tf.get_table_size(tag) else { return Vec::new() };
    let mut data = vec![0; n];
    let got = tf.get_table_data(tag, &mut data);
    data.truncate(got);
    data
}

fn read_dwrite_metrics(tf: &Typeface) -> Option<DwriteMetrics> {
    let be16 = |t: &[u8], at: usize| t.get(at..at + 2).map(|b| u16::from_be_bytes([b[0], b[1]]));
    let be16s = |t: &[u8], at: usize| be16(t, at).map(|v| f32::from(v as i16));
    let os2 = sfnt_table(tf, b"OS/2");
    let hhea = sfnt_table(tf, b"hhea");
    let upem = tf.units_per_em().filter(|u| *u > 0)? as f32;
    let (win_a, win_d) = (f32::from(be16(&os2, 74)?), f32::from(be16(&os2, 76)?));
    let typo = (be16s(&os2, 68)?, -be16s(&os2, 70)?, be16s(&os2, 72)?);
    // Бит USE_TYPO_METRICS определён с версии 4 таблицы OS/2.
    if be16(&os2, 0)? >= 4 && be16(&os2, 62)? & (1 << 7) != 0 && typo.0 + typo.1 > 0.0 {
        return Some(DwriteMetrics { upem, ascent: typo.0, descent: typo.1, line_gap: typo.2.max(0.0) });
    }
    if win_a + win_d <= 0.0 {
        return None;
    }
    let hhea_sum = be16s(&hhea, 4)? - be16s(&hhea, 6)? + be16s(&hhea, 8)?;
    Some(DwriteMetrics { upem, ascent: win_a, descent: win_d, line_gap: (hhea_sum - win_a - win_d).max(0.0) })
}

impl Font<'_> {
    /// Имя найденного семейства.
    pub fn family(&self) -> &str {
        &self.family
    }

    /// `FontMetrics::AscentDescentWithHacks` + `SimpleFontData::PlatformInit` (Linux).
    /// Без таблицы VDMX (см. SPEC).
    pub fn metrics(&self) -> Metrics {
        let (ascent, descent) = self.ascent_descent(false);
        let line_gap = match self.overrides.line_gap {
            Some(o) => o * self.font.size(),
            None if self.font.size() == 0.0 => 0.0,
            None => self.sk_metrics().leading,
        };
        Metrics {
            ascent,
            descent,
            line_gap,
            line_spacing: ascent.round() as i32 + descent.round() as i32 + line_gap.round() as i32,
        }
    }

    /// [`Font::metrics`] в пикселях раскладки Blink: кегль шрифта умножен на `LayoutZoomFactor`
    /// до округления.
    pub fn metrics_at(&self, zoom: f32) -> Metrics {
        if zoom == 1.0 {
            return self.metrics();
        }
        let mut f = self.clone();
        f.font.set_size(self.font.size() * zoom);
        f.metrics()
    }

    /// `SkFontMetrics` гарнитуры. На профиле Windows ascent/descent/leading — как у
    /// `SkScalerContext_DW::generateFontMetrics` (`SkScalerContext_win_dw.cpp:1870-1872`):
    /// `DWRITE_FONT_METRICS` в долях `upem`; остальные поля и гарнитуры без `OS/2` — Skia.
    /// Веб-шрифты Fontations — Skia целиком (`SkTypeface_fontations.cpp`, `generateFontMetrics`).
    fn sk_metrics(&self) -> skia_safe::FontMetrics {
        let mut m = self.font.metrics().1;
        if self.fonts.windows
            && !self.fontations_run(&self.font)
            && let Some(d) = self.fonts.dwrite_metrics(&self.font.typeface())
        {
            let k = self.font.size() / d.upem;
            m.ascent = -d.ascent * k;
            m.descent = d.descent * k;
            m.leading = d.line_gap * k;
        }
        m
    }

    /// Подчёркивание шрифта (`FontMetrics::UnderlinePosition`, `UnderlineThickness`): у DirectWrite
    /// есть всегда (`SkScalerContext_win_dw.cpp:1880`), у Fontations — с таблицей `post`
    /// (skrifa `Metrics::new`), нулевое тоже. FreeType без `post` отдаёт нули как настоящие.
    pub(crate) fn underline(&self) -> Option<Underline> {
        let dwrite = self.fonts.windows && !self.fontations_run(&self.font);
        // Короче заголовка таблицу `read-fonts` не читает.
        if !dwrite && sfnt_table(&self.font.typeface(), b"post").len() < 32 {
            return None;
        }
        let m = self.sk_metrics();
        Some(Underline { position: m.underline_position()?, thickness: m.underline_thickness()? })
    }

    /// Подъём em-бокса без округления; его спуск — остаток до кегля
    /// (`SimpleFontData::NormalizedTypoAscentAndDescent`): отношение `sTypoAscender` к
    /// `sTypoDescender` из `OS/2`, без них — подъёма к спуску шрифта.
    pub fn em_ascent(&self) -> Option<f32> {
        let os2 = sfnt_table(&self.font.typeface(), b"OS/2");
        let be16 = |at: usize| os2.get(at..at + 2).map(|b| f32::from(i16::from_be_bytes([b[0], b[1]])));
        let typo = be16(68).zip(be16(70)).map(|(a, d)| (a, -d)).filter(|t| t.0 > 0.0);
        let normalized = |(a, d): (f32, f32)| {
            let h = a + d;
            (h > 0.0 && a >= 0.0 && a <= h).then(|| a * self.font.size() / h)
        };
        let m = self.metrics();
        typo.and_then(normalized).or_else(|| normalized((m.ascent, m.descent)))
    }

    /// `FontMetrics::CapHeight` (`SimpleFontData::PlatformInit`): OS/2 `sCapHeight` (с версии 2
    /// таблицы) / `unitsPerEm` × размер, без хинтинга и округления (эталон Windows: Arial 10,744
    /// при 14,67px). Нет таблицы, версия < 2 или нуль — 0 (вызывающий меряет чернила «H»).
    /// Нулевой размер — 0. Linux Chrome может округлять иначе: не проверялось (SPEC).
    pub fn cap_height(&self) -> f32 {
        let size = self.font.size();
        let tf = self.font.typeface();
        let os2 = sfnt_table(&tf, b"OS/2");
        let be16 = |at: usize| os2.get(at..at + 2).map(|b| u16::from_be_bytes([b[0], b[1]]));
        let (Some(version), Some(cap), Some(upem)) = (be16(0), be16(88), tf.units_per_em().filter(|u| *u > 0))
        else {
            return 0.0;
        };
        if size == 0.0 || version < 2 {
            return 0.0;
        }
        f32::from(cap) / upem as f32 * size
    }

    /// `FontMetrics::XHeight` (`SimpleFontData::PlatformInit`, `simple_font_data.cc:147`):
    /// `SkFontMetrics::fXHeight` (OS/2 `sxHeight` или высота глифа `x`, считает Skia); нет её —
    /// `ascent * 0.56`; нулевой размер шрифта — 0 (`font_metrics_.Reset()`).
    pub fn x_height(&self) -> f32 {
        if self.font.size() == 0.0 {
            return 0.0;
        }
        let x_height = self.font.metrics().1.x_height;
        if x_height != 0.0 {
            return x_height;
        }
        self.ascent_descent(false).0 * 0.56
    }

    /// `FontMetrics::AscentDescentWithHacks` (Linux, без VDMX): с `subpixel_ascent_descent`
    /// (шрифт canvas) у мелких шрифтов (`-fAscent < 3` или `-fAscent + fDescent < 2`) — без
    /// округления. Переопределения `@font-face` заменяют `fAscent`/`fDescent` долей размера, а
    /// такой шрифт строится без `subpixel_ascent_descent` (`MetricsOverriddenFontData`).
    /// Нулевой размер — нули (`SimpleFontData::PlatformInit`, `font_metrics_.Reset()`): Skia
    /// отдала бы метрики размера 1.
    pub(crate) fn ascent_descent(&self, subpixel_ascent_descent: bool) -> (f32, f32) {
        let size = self.font.size();
        if size == 0.0 {
            return (0.0, 0.0);
        }
        let mut m = self.sk_metrics();
        if let Some(o) = self.overrides.ascent {
            m.ascent = -size * o;
        }
        if let Some(o) = self.overrides.descent {
            m.descent = size * o;
        }
        let subpixel_ascent_descent = subpixel_ascent_descent && !self.overrides.is_set();
        if subpixel_ascent_descent && (-m.ascent < 3.0 || -m.ascent + m.descent < 2.0) {
            return (-m.ascent, m.descent);
        }
        // SkScalarRoundToScalar: floor(x + 0.5).
        let mut ascent = (-m.ascent + 0.5).floor();
        let mut descent = (m.descent + 0.5).floor();
        // Хак переноса 1 px — только Linux/ChromeOS/Android/Fuchsia (`font_metrics.cc:120-132`).
        if !self.fonts.windows
            && descent < m.descent
            && self.font.is_subpixel() && self.font.is_linear_metrics() && ascent >= 1.0 {
            descent += 1.0;
            ascent -= 1.0;
        }
        (ascent, descent)
    }

    /// Ширина отрезка в одну строку: HarfBuzz (skia shaper), advance из `SkFont`.
    pub fn width(&self, text: &str) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let key = (text.len() <= MAX_CACHED_TEXT).then(|| self.width_key());
        if let Some(w) = key.and_then(|k| self.fonts.widths.borrow_mut().get(k, text)) {
            return w;
        }
        let mut sum = Sum::default();
        let t = crate::stages::span(crate::stages::Stage::Shape);
        self.fonts.shaper.shape(text, &self.font, true, f32::MAX, &mut sum);
        drop(t);
        if let Some(k) = key {
            self.fonts.widths.borrow_mut().insert(k, text, sum.width);
        }
        sum.width
    }

    /// [`Font::width`] с интервалами `letter-spacing` и `word-spacing`.
    pub fn width_spaced(&self, text: &str, spacing: Spacing) -> f32 {
        if spacing.is_zero() {
            return self.width(text);
        }
        if text.is_empty() {
            return 0.0;
        }
        let key = (text.len() <= MAX_CACHED_TEXT).then(|| (self.width_key(), spacing));
        if let Some(w) = key.and_then(|k| self.fonts.spaced_widths.borrow_mut().get(k, text)) {
            return w;
        }
        let t = crate::stages::span(crate::stages::Stage::Shape);
        let w = spacing::width(&self.fonts.shaper, text, &self.font, spacing);
        drop(t);
        if let Some(k) = key {
            self.fonts.spaced_widths.borrow_mut().insert(k, text, w);
        }
        w
    }

    fn width_key(&self) -> WidthKey {
        let synthesis = u8::from(self.font.is_embolden()) | (u8::from(self.font.skew_x() != 0.0) << 1);
        (self.face, self.font.size().to_bits(), synthesis)
    }
}

impl Font<'_> {
    /// Есть ли в гарнитуре глиф для символа (`SkFont::unicharToGlyph` != 0, `.notdef` — нет).
    /// Синтез и `size-adjust` на cmap не влияют. Дыры текста определяет не он, а
    /// [`Font::notdef_ranges`]: HarfBuzz сам собирает составные символы и подставляет пробел.
    pub fn has_glyph(&self, c: char) -> bool {
        self.font.unichar_to_glyph(c as i32) != 0
    }

    /// Диапазоны байт `text`, которые шрифт не покрывает: кластеры с глифом `.notdef` после
    /// формирования (`HarfBuzzShaper::ExtractShapeResults` отдаёт такой кластер следующему шрифту
    /// `FontFallbackIterator`). HarfBuzz сам собирает «e + U+0301», рисует U+2000–U+200A и U+202F
    /// глифом пробела, U+2011 — как U+2010 и скрывает игнорируемые по умолчанию символы, поэтому
    /// дыра — не «нет в cmap», а результат формирования. Быстрый путь: у каждого символа есть
    /// глиф в cmap — дыр нет, формирование не нужно. Диапазоны по возрастанию, соседние слиты.
    pub fn notdef_ranges(&self, text: &str) -> Vec<std::ops::Range<usize>> {
        if text.is_empty() || self.font.str_to_glyphs_vec(text).iter().all(|&g| g != 0) {
            return Vec::new();
        }
        let mut notdef = Notdef::default();
        let t = crate::stages::span(crate::stages::Stage::Shape);
        self.fonts.shaper.shape(text, &self.font, true, f32::MAX, &mut notdef);
        drop(t);
        notdef.all.sort_unstable();
        notdef.all.dedup();
        notdef.bad.sort_unstable();
        notdef.bad.dedup();
        let mut out: Vec<std::ops::Range<usize>> = Vec::new();
        for start in notdef.bad {
            let start = start as usize;
            let i = notdef.all.partition_point(|&c| c as usize <= start);
            let end = notdef.all.get(i).map_or(text.len(), |&c| c as usize);
            match out.last_mut() {
                Some(r) if r.end >= start => r.end = r.end.max(end),
                _ => out.push(start..end),
            }
        }
        out
    }
}

/// Кластеры формирования: все начала кластеров и те, где есть глиф 0.
#[derive(Default)]
struct Notdef {
    glyphs: Vec<GlyphId>,
    positions: Vec<Point>,
    clusters: Vec<u32>,
    all: Vec<u32>,
    bad: Vec<u32>,
}

impl RunHandler for Notdef {
    fn begin_line(&mut self) {}
    fn run_info(&mut self, _: &RunInfo) {}
    fn commit_run_info(&mut self) {}
    fn run_buffer(&mut self, info: &RunInfo) -> Buffer<'_> {
        self.glyphs.clear();
        self.glyphs.resize(info.glyph_count, 0);
        self.positions.clear();
        self.positions.resize(info.glyph_count, Point::new(0.0, 0.0));
        self.clusters.clear();
        self.clusters.resize(info.glyph_count, 0);
        Buffer { glyphs: &mut self.glyphs, positions: &mut self.positions, offsets: None, clusters: Some(&mut self.clusters), point: Point::new(0.0, 0.0) }
    }
    fn commit_run_buffer(&mut self, _: &RunInfo) {
        for (&g, &c) in self.glyphs.iter().zip(&self.clusters) {
            self.all.push(c);
            if g == 0 {
                self.bad.push(c);
            }
        }
    }
    fn commit_line(&mut self) {}
}

/// Сумма advance всех прогонов формирования (одна строка, без переноса).
#[derive(Default)]
struct Sum {
    width: f32,
    glyphs: Vec<GlyphId>,
    positions: Vec<Point>,
}

impl RunHandler for Sum {
    fn begin_line(&mut self) {}
    fn run_info(&mut self, info: &RunInfo) {
        self.width += info.advance.x;
    }
    fn commit_run_info(&mut self) {}
    fn run_buffer(&mut self, info: &RunInfo) -> Buffer<'_> {
        self.glyphs.clear();
        self.glyphs.resize(info.glyph_count, 0);
        self.positions.clear();
        self.positions.resize(info.glyph_count, Point::new(0.0, 0.0));
        Buffer::new(&mut self.glyphs, &mut self.positions, None)
    }
    fn commit_run_buffer(&mut self, _: &RunInfo) {}
    fn commit_line(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::{FontQuery, Fonts, MAX_WIDTHS, Widths};

    /// Повторный подбор того же шрифта не идёт в fontconfig: раскладка зовёт `font` на каждый
    /// замер текста при каждом запросе геометрии.
    #[test]
    fn repeated_font_lookup_is_cached() {
        crate::testfonts::setup();
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/linux-x64-cft157-ref.json");
        let text = std::fs::read_to_string(path).unwrap();
        let fonts = Fonts::new(&untra_profile::load(&text).unwrap().fonts).unwrap();
        let fams = ["Nonexistent Family", "DejaVu Serif"];
        let q = FontQuery { families: &fams, size_px: 16.0, weight: 700, italic: true };
        let first = fonts.font(&q).unwrap();
        for _ in 0..2000 {
            assert_eq!(fonts.font(&q).unwrap().family(), first.family());
        }
        assert_eq!(fonts.faces.borrow().values().flat_map(|m| m.values()).filter(|t| t.is_some()).count(), 1);
    }

    /// Последний запасной шрифт подбирается один раз на (родовое семейство, вес, наклон): повтор —
    /// без перебора семейств и с тем же ответом при другом размере.
    #[test]
    fn last_resort_is_cached() {
        crate::testfonts::setup();
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/linux-x64-cft157-ref.json");
        let text = std::fs::read_to_string(path).unwrap();
        let fonts = Fonts::new(&untra_profile::load(&text).unwrap().fonts).unwrap();
        let q = |size_px| FontQuery { families: &["monospace"], size_px, weight: 400, italic: false };
        let first = fonts.last_resort(&q(16.0)).unwrap();
        let looked = fonts.faces.borrow().values().map(|m| m.len()).sum::<usize>();
        for _ in 0..100 {
            let again = fonts.last_resort(&q(20.0)).unwrap();
            assert_eq!(again.family(), first.family());
            assert_eq!(again.font.size(), 20.0);
        }
        assert_eq!(fonts.faces.borrow().values().map(|m| m.len()).sum::<usize>(), looked);
        assert_eq!(fonts.last_resorts.borrow().len(), 1);
    }

    /// Кеш ширин при переполнении не теряет всё сразу: замер, который повторяют, переживает смену
    /// поколения, а память ограничена двумя поколениями.
    #[test]
    fn width_cache_keeps_repeated_entries() {
        let mut w = Widths::default();
        let key = (1, 16f32.to_bits(), 0);
        w.insert(key, "hot", 1.0);
        for k in 0..3 * MAX_WIDTHS {
            w.insert(key, &k.to_string(), k as f32);
            assert_eq!(w.get(key, "hot"), Some(1.0), "после {k} записей");
        }
        assert_eq!(w.get(key, "0"), None);
        assert_eq!(w.get((2, 16f32.to_bits(), 0), "hot"), None);
        let len = |m: &std::collections::HashMap<_, std::collections::HashMap<Box<str>, f32>>| {
            m.values().map(|t| t.len()).sum::<usize>()
        };
        assert!(len(&w.new) + len(&w.old) <= 2 * MAX_WIDTHS);
    }
}

/// Блок-лист Chrome (`BitmapGlyphsBlockList::ShouldAvoidEmbeddedBitmapsForTypeface`,
/// bitmap_glyphs_block_list.cc:19-26): растры этих семейств не используются.
fn avoids_embedded_bitmaps(tf: &Typeface) -> bool {
    let name = tf.family_name();
    name == "Calibri" || name == "Courier New"
}

/// Есть ли у гарнитуры встроенное растровое начертание на этом размере: Skia DirectWrite
/// (`SkScalerContext_win_dw.cpp`: 312-327 выбор диапазона ppem по `gasp`, 180-250
/// `has_bitmap_strike` по `EBLC`/`EBSC`). Тогда замер `GDI_CLASSIC`: продвижения целые.
fn has_embedded_strike(tf: &Typeface, size: f32) -> bool {
    let (eblc, ebsc, gasp) = (sfnt_table(tf, b"EBLC"), sfnt_table(tf, b"EBSC"), sfnt_table(tf, b"gasp"));
    embedded_strike(&eblc, &ebsc, &gasp, size)
}

fn embedded_strike(eblc: &[u8], ebsc: &[u8], gasp: &[u8], size: f32) -> bool {
    // gdiTextSize = round(size * 64) / 64; ppem = trunc(gdiTextSize).
    let gdi = (size * 64.0).round() / 64.0;
    let gdi = if gdi == 0.0 { 1.0 } else { gdi };
    let ppem = gdi as i32;
    let (mut min, mut max) = (ppem, ppem);
    if let Some((lo, hi, flags)) = gasp_range(gasp, ppem)
        && flags == 1
    {
        // Только подгонка к сетке: диапазон целиком.
        (min, max) = (lo, hi);
    }
    let be16 = |t: &[u8], at: usize| t.get(at..at + 2).map(|b| i32::from(u16::from_be_bytes([b[0], b[1]])));
    let be32 = |t: &[u8], at: usize| t.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    let in_range = |p: i32| (min..=max).contains(&p);
    // BitmapSizeTable (48 байт): startGlyph @40, endGlyph @42, ppemX @44, ppemY @45.
    if be32(eblc, 0) != Some(0x0002_0000) {
        return false;
    }
    let Some(n) = be32(eblc, 4).filter(|n| *n <= 1024) else { return false };
    let n = n as usize;
    if eblc.len() < 8 + 48 * n {
        return false;
    }
    for i in 0..n {
        let t = 8 + 48 * i;
        let (x, y) = (i32::from(eblc[t + 44]), i32::from(eblc[t + 45]));
        if x == y && in_range(x) && be16(eblc, t + 42) >= be16(eblc, t + 40).map(|s| s + 3) {
            return true;
        }
    }
    // BitmapScaleTable (28 байт): ppemX @24, ppemY @25.
    if be32(ebsc, 0) != Some(0x0002_0000) {
        return false;
    }
    let Some(n) = be32(ebsc, 4).filter(|n| *n <= 1024) else { return false };
    let n = n as usize;
    if ebsc.len() < 8 + 28 * n {
        return false;
    }
    (0..n).any(|i| {
        let t = 8 + 28 * i;
        ebsc[t + 24] == ebsc[t + 25] && in_range(i32::from(ebsc[t + 24]))
    })
}

/// `get_gasp_range`: (min, max, флаги) диапазона `gasp`, куда попадает `size`.
fn gasp_range(gasp: &[u8], size: i32) -> Option<(i32, i32, u16)> {
    let be16 = |at: usize| gasp.get(at..at + 2).map(|b| u16::from_be_bytes([b[0], b[1]]));
    let version = be16(0)?;
    if version > 1 {
        return None;
    }
    let n = usize::from(be16(2)?);
    if n > 1024 || gasp.len() < 4 + 4 * n {
        return None;
    }
    let mut min = -1;
    for i in 0..n {
        let max = i32::from(be16(4 + 4 * i)?);
        if min < size && size <= max {
            return Some((min + 1, max, be16(6 + 4 * i)?));
        }
        min = max;
    }
    None
}

#[cfg(test)]
mod embedded_strike_tests {
    use super::embedded_strike;

    pub(super) fn eblc(ppem: u8, start: u16, end: u16) -> Vec<u8> {
        let mut t = vec![0, 2, 0, 0, 0, 0, 0, 1];
        let mut s = vec![0u8; 48];
        s[40..42].copy_from_slice(&start.to_be_bytes());
        s[42..44].copy_from_slice(&end.to_be_bytes());
        s[44] = ppem;
        s[45] = ppem;
        t.extend(s);
        t
    }

    #[test]
    fn eblc_ppem_range() {
        let t = eblc(13, 4, 4671);
        assert!(embedded_strike(&t, &[], &[], 13.0));
        assert!(embedded_strike(&t, &[], &[], 13.4));
        assert!(!embedded_strike(&t, &[], &[], 14.0));
        assert!(!embedded_strike(&t, &[], &[], 12.99));
        assert!(!embedded_strike(&eblc(13, 4, 6), &[], &[], 13.0));
        assert!(embedded_strike(&eblc(13, 4, 7), &[], &[], 13.0));
    }
}

#[cfg(test)]
mod strike_memo_tests {
    use super::{embedded_strike_tests::eblc, has_embedded_strike};

    /// sfnt `data` с добавленной таблицей `tag` (каталог по тегам, данные по 4 байта).
    pub(super) fn with_table(data: &[u8], tag: &[u8; 4], table: &[u8]) -> Vec<u8> {
        let be16 = |at: usize| usize::from(u16::from_be_bytes([data[at], data[at + 1]]));
        let be32 = |at: usize| u32::from_be_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]) as usize;
        let mut tables: Vec<([u8; 4], Vec<u8>)> = (0..be16(4))
            .map(|i| {
                let r = 12 + 16 * i;
                (data[r..r + 4].try_into().unwrap(), data[be32(r + 8)..be32(r + 8) + be32(r + 12)].to_vec())
            })
            .collect();
        tables.push((*tag, table.to_vec()));
        tables.sort_by_key(|t| t.0);
        let n = tables.len();
        let mut out = data[..4].to_vec();
        out.extend((n as u16).to_be_bytes());
        out.extend([0; 6]);
        let mut at = 12 + 16 * n;
        let mut body = Vec::new();
        for (tag, t) in &tables {
            out.extend(tag);
            out.extend([0; 4]);
            out.extend((at as u32).to_be_bytes());
            out.extend((t.len() as u32).to_be_bytes());
            body.extend(t);
            body.resize(body.len().next_multiple_of(4), 0);
            at = 12 + 16 * n + body.len();
        }
        out.extend(body);
        out
    }

    /// Ответ с памятью тот же, что без неё, на гарнитуре со встроенным растром 16 ppem (на
    /// 16 px — есть: замер GDI_CLASSIC, без линейных метрик) и без него; повтор — из памяти.
    #[test]
    fn memo_answers_like_tables() {
        let profile = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../profile/examples/windows-x64-cft157-ref.json"
        ))
        .unwrap();
        let fonts = super::Fonts::new(&untra_profile::load(&profile).unwrap().fonts).unwrap().windows_rules(true);
        let plain = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/webfont/KaTeX_Main-Regular.ttf")).unwrap();
        let strike = with_table(&plain, b"EBLC", &eblc(16, 4, 4671));
        let face = |d: &[u8]| skia_safe::FontMgr::new().new_from_data(skia_safe::Data::new_copy(d), None).unwrap();
        let (plain, strike) = (face(&plain), face(&strike));
        assert!(has_embedded_strike(&strike, 16.0));
        for size in [12.0, 15.99, 16.0, 16.3, 17.0, 32.0] {
            for tf in [&plain, &strike] {
                let tables = has_embedded_strike(tf, size);
                assert_eq!(tf.unique_id() == strike.unique_id() && size as i32 == 16, tables, "{size}");
                for _ in 0..2 {
                    assert_eq!(fonts.embedded_strike(tf, size), tables, "{size}");
                    assert_eq!(fonts.sk_font(tf.clone(), size).is_linear_metrics(), !tables, "{size}");
                }
            }
        }
        assert_eq!(fonts.strikes.borrow().len(), 12);
    }
}
