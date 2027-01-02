//! Типы профиля. Умолчаний нет: отсутствующее поле — ошибка загрузки (ADR 005, правило 1).
//! Форма описана в `schema/profile.schema.json`; тест `tests/profile.rs` сверяет их.

use serde::{Deserialize, Deserializer, Serialize};

fn required_option<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    // Option без `serde(default)` по умолчанию допускает пропуск поля; здесь поле обязательно.
    Option::<T>::deserialize(d)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub schema: u32,
    pub meta: Meta,
    pub net: Net,
    pub navigator: Navigator,
    pub screen: Screen,
    pub locale: Locale,
    pub fonts: Fonts,
    pub gpu: Gpu,
    /// Класс GPU растра canvas (ADR 112): необязательное, нет — `cpu`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_class: Option<GpuClass>,
    /// Цвета выделения ОС: необязательное, нет — не сняты.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_colors: Option<SystemColors>,
    /// Цвета темы ОС: необязательное, нет — не известны.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme_colors: Option<ThemeColors>,
    /// Координаты источника геолокации: необязательное, нет — координат нет.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub geolocation: Option<Geolocation>,
    pub audio: Audio,
    pub media: Media,
    pub input: Input,
    pub features: Features,
    pub timing: Timing,
    pub storage: Storage,
    pub connection: Connection,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Meta {
    pub id: String,
    pub chrome_version: String,
    /// `V8-Version` из `/json/version` и `jsVersion` из `Browser.getVersion` (`15.7.112.43`).
    pub v8_version: String,
    /// `revision` из `Browser.getVersion` (`@<sha1 коммита Chromium>`).
    pub revision: String,
    pub os: Os,
    pub source: Source,
    pub browser: Browser,
    /// Параметры генератора (`gen::generate`); нет — профиль не из генератора каталога.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generator: Option<Generator>,
    /// Заметки о машине; движок их не читает, сайт не видит.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<MachineNotes>,
    /// Своя карта (`profile set gpu.custom=…`): откуда взяты значения, кроме строк; движок этого не читает.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_custom: Option<GpuCustom>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GpuCustom {
    /// `id` модели из `catalog/gpu.json`.
    pub based_on: String,
    pub chosen: Chosen,
}

/// Кто выбрал модель: пользователь или выбор ближайшей.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Chosen {
    Given,
    Nearest,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineNotes {
    /// Модель процессора; у Chrome её не видно ни в одном интерфейсе.
    #[serde(deserialize_with = "required_option")]
    pub cpu_name: Option<String>,
}

/// Как получен профиль генератором: зерно, модель GPU каталога, класс машины и поля, значения
/// которых не подтверждены источником (`unverified`, пути вида `gpu.webgl`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Generator {
    pub seed: u64,
    /// `id` модели из `catalog/gpu.json`.
    pub gpu_model: String,
    pub machine_class: MachineClass,
    pub unverified: Vec<String>,
}

/// Класс машины каталога.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MachineClass {
    Desktop,
    Laptop,
}

/// Сборка браузера. `brand` — бренд в `Sec-CH-UA` помимо `Chromium` и GREASE: `"Google Chrome"` у брендированного
/// Chrome, `null` у Chromium и Chrome for Testing. Поле обязательно; решение «нет бренда» записывается явно.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Browser {
    #[serde(deserialize_with = "required_option")]
    pub brand: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Os {
    pub family: OsFamily,
    pub version: String,
    pub arch: Arch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OsFamily {
    Linux,
    Windows,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Arch {
    X86_64,
    Aarch64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Reference,
    Generator,
    Draft,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Net {
    pub tls_profile: String,
    pub http2_profile: String,
    pub header_order: Vec<String>,
    pub user_agent: String,
    pub client_hints: ClientHints,
    pub accept_language: String,
    /// Идентификаторы якорей доверия расширения TLS trust_anchors (0xca34,
    /// draft-ietf-tls-trust-anchor-ids): относительные OID через точку. У
    /// Chrome — полевой параметр (`SSLContextConfig::trust_anchor_ids` из
    /// компонента хранилища корней, функция `kTLSTrustAnchorIDs`); пустой —
    /// расширения нет.
    pub trust_anchor_ids: Vec<String>,
    /// Запрос заполнения от сервера, байт (расширение server_padding, 4832).
    /// У Chrome — полевой параметр (`kAddTLSServerHandshakePadding`, по
    /// умолчанию выключен); `None` — расширения нет.
    #[serde(deserialize_with = "required_option")]
    pub server_padding: Option<u16>,
}

/// Метаданные UA. Необязательное поле без значения выводится (`derive::ua_data`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientHints {
    pub platform: String,
    pub platform_version: String,
    pub architecture: String,
    pub bitness: String,
    pub model: String,
    pub mobile: bool,
    pub wow64: bool,
    /// `Sec-CH-UA` и `userAgentData.brands`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brands: Option<Vec<UaBrand>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_version_list: Option<Vec<UaBrand>>,
    /// `Sec-CH-UA-Full-Version` и `uaFullVersion`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_version: Option<String>,
    /// `false` — подсказки `Sec-CH-UA*` не посылаются, `userAgentData` пустой.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UaBrand {
    pub brand: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Navigator {
    pub hardware_concurrency: u32,
    pub device_memory: f64,
    /// `performance.memory.jsHeapSizeLimit`, байты, больше 0. Нет — не известно (`derive::js_heap_size_limit`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub js_heap_size_limit: Option<u64>,
    pub max_touch_points: u32,
    /// Нет — из `meta.os` (`derive::platform`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
    /// Нет — из `net.user_agent` (`derive::app_version`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_version: Option<String>,
    pub vendor: String,
    pub vendor_sub: String,
    pub product_sub: String,
    pub cookie_enabled: bool,
    pub pdf_viewer_enabled: bool,
    pub webdriver: bool,
    #[serde(deserialize_with = "required_option")]
    pub do_not_track: Option<String>,
    /// Global Privacy Control: `true` — на странице и в воркере есть `navigator.globalPrivacyControl`, запросы несут `Sec-GPC: 1`. Поля нет или
    /// `false` — ни члена, ни заголовка, как у Chrome 157 (признак Blink `GlobalPrivacyControl` по умолчанию выключен).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub global_privacy_control: Option<bool>,
    pub plugins: Vec<Plugin>,
    pub mime_types: Vec<MimeType>,
}

impl Navigator {
    /// Значение заголовка `DNT`: `1` или `0` поля `do_not_track`; при `null` и прочих строках заголовка нет.
    pub fn dnt(&self) -> Option<&str> {
        self.do_not_track.as_deref().filter(|v| matches!(*v, "0" | "1"))
    }

    /// Включён ли Global Privacy Control.
    pub fn gpc(&self) -> bool {
        self.global_privacy_control == Some(true)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plugin {
    pub name: String,
    pub filename: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MimeType {
    #[serde(rename = "type")]
    pub kind: String,
    pub suffixes: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Screen {
    pub width: u32,
    pub height: u32,
    pub avail_width: u32,
    pub avail_height: u32,
    pub avail_left: i32,
    pub avail_top: i32,
    pub color_depth: u32,
    pub device_pixel_ratio: f64,
    /// Частота обновления экрана, Гц; `null` — значение неизвестно.
    #[serde(deserialize_with = "required_option")]
    pub refresh_rate: Option<f64>,
    /// Толщина классической полосы прокрутки в DIP (Blink
    /// `WebThemeEngine::GetSize(kPartScrollbarVerticalTrack).width()`, у Mac —
    /// `track_box_width`); 0 — полосы накладные и места не занимают.
    pub scrollbar_thickness: u32,
    pub orientation: Orientation,
    pub window: Window,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Orientation {
    #[serde(rename = "type")]
    pub kind: OrientationType,
    pub angle: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OrientationType {
    LandscapePrimary,
    LandscapeSecondary,
    PortraitPrimary,
    PortraitSecondary,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Window {
    pub outer_width: u32,
    pub outer_height: u32,
    pub inner_width: u32,
    pub inner_height: u32,
    pub screen_x: i32,
    pub screen_y: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Locale {
    pub timezone: String,
    pub languages: Vec<String>,
    pub calendar: String,
    pub numbering_system: String,
    /// UI-локаль Chrome (ADR 117): ICU default рендерера и `Intl.*.resolvedOptions().locale`.
    pub ui: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fonts {
    pub families: Vec<String>,
    pub defaults: FontDefaults,
    pub default_sizes: FontSizes,
    pub antialiasing: Antialiasing,
    pub hinting: Hinting,
    pub subpixel_positioning: bool,
    /// Контраст сглаживания текста, 0..1 (Skia `SkSurfaceProps::textContrast`); нет — 1.0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_contrast: Option<f64>,
    /// Гамма сглаживания текста, 0..<4 (`textGamma`): 0 — кривая sRGB, 1 — линейная, иначе степень; нет — 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_gamma: Option<f64>,
    /// Запасные шрифты из эталона (`CSS.getPlatformFontsForNode`): `font-family` пробы
    /// (`standard` — без `font-family`) → ключ пробы → семейства в порядке выдачи. Ключ: ISO 15924
    /// (`Latn`, `Cyrl`, `Grek`, `Hani`, `Hira`, `Hang`, `Arab`, `Hebr`, `Deva`, `Thai`, `Zsye` и ещё
    /// 17 письменностей), `block:<имя ICU>`, `char:U+263A[+FE0E]`, `plane:U+10330|20000|30000`,
    /// `<ISO>:<Jpan|Kore|Hans|Hant>` (проба с `lang`). Хранится снятое, не таблица Blink. Нет в эталоне — `None`: запасного шрифта «не снято», не «порядок `families`».
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback:
        Option<std::collections::BTreeMap<String, std::collections::BTreeMap<String, Vec<String>>>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FontDefaults {
    /// Гарнитура, которой рисуется текст «стандартного шрифта» (`-webkit-standard`, запасной
    /// шрифт раскладки): первая гарнитура платформы для латиницы.
    pub standard: String,
    /// Настройка «стандартный шрифт» (`GenericFontFamilySettings::Standard`): начальное
    /// `font-family` корня, то, что видит страница. Имя без кавычек; нет в эталоне —
    /// `None`, страница видит `standard`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standard_setting: Option<String>,
    pub serif: String,
    pub sans_serif: String,
    pub monospace: String,
    pub cursive: String,
    pub fantasy: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FontSizes {
    pub standard: u32,
    pub fixed: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Antialiasing {
    None,
    Grayscale,
    Subpixel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Hinting {
    None,
    Slight,
    Medium,
    Full,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Gpu {
    // Верхние поля — снимок WebGL при доступном контексте. У nogpu (`--disable-gpu`: `webgl` и
    // `webgl2` = `null`) в съёмах их нет, и они отсутствуют (правило `webgl-snapshot`: все или ни одного).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renderer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unmasked_vendor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unmasked_renderer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shading_language_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<GpuParams>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extensions: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shader_precisions: Option<ShaderPrecisions>,
    /// `drawingBufferColorSpace` контекстов WebGL (значение по умолчанию Chrome — `srgb`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drawing_buffer_color_space: Option<String>,
    /// Полный снимок WebGL1 (`getParameter` по списку констант, порядок расширений, точности,
    /// атрибуты контекста); `null` — WebGL недоступен (`--disable-gpu`) или не снят.
    #[serde(deserialize_with = "required_option")]
    pub webgl: Option<WebglContext>,
    /// То же для WebGL2; `null` — не снят.
    #[serde(deserialize_with = "required_option")]
    pub webgl2: Option<WebglContext>,
    /// `navigator.gpu`: адаптеры по запросам, формат холста и возможности WGSL. Нет — не снято
    /// (эталон Linux); у nogpu все адаптеры `null`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webgpu: Option<WebGpu>,
}

/// Снимок WebGPU эталона: `navigator.gpu.requestAdapter(...)` по запросам, `getPreferredCanvasFormat()`,
/// `wgslLanguageFeatures` (порядок как в снимке).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebGpu {
    pub adapters: WebGpuAdapters,
    pub preferred_canvas_format: String,
    pub wgsl_language_features: Vec<String>,
}

/// Адаптер по запросу; `null` — `requestAdapter` вернул `null`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebGpuAdapters {
    /// `requestAdapter()`.
    #[serde(deserialize_with = "required_option")]
    pub default: Option<WebGpuAdapter>,
    /// `powerPreference: "low-power"`.
    #[serde(deserialize_with = "required_option")]
    pub low_power: Option<WebGpuAdapter>,
    /// `powerPreference: "high-performance"`.
    #[serde(deserialize_with = "required_option")]
    pub high_performance: Option<WebGpuAdapter>,
    /// `featureLevel: "compatibility"`.
    #[serde(deserialize_with = "required_option")]
    pub compatibility: Option<WebGpuAdapter>,
    /// `forceFallbackAdapter: true`.
    #[serde(deserialize_with = "required_option")]
    pub fallback: Option<WebGpuAdapter>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebGpuAdapter {
    pub info: WebGpuAdapterInfo,
    /// `adapter.features` в порядке снимка.
    pub features: Vec<String>,
    /// `adapter.limits`: имя свойства (как в IDL) → значение.
    pub limits: std::collections::BTreeMap<String, u64>,
}

/// `GPUAdapterInfo`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebGpuAdapterInfo {
    pub vendor: String,
    pub architecture: String,
    pub device: String,
    pub description: String,
    pub is_fallback_adapter: bool,
    pub subgroup_min_size: u32,
    pub subgroup_max_size: u32,
}

/// Системные цвета CSS, которые страница получает от браузера в светлой и тёмной схеме.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SystemColors {
    pub light: SelectionColors,
    pub dark: SelectionColors,
}

/// `Highlight` и `HighlightText` одной схемы: `#rrggbb` или `#rrggbbaa` ([`css_hex`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectionColors {
    pub highlight: String,
    pub highlight_text: String,
}

/// Слова CSS, цвет которых Chrome берёт из темы ОС, в светлой и тёмной схеме.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThemeColors {
    pub light: ThemeWords,
    pub dark: ThemeWords,
}

/// `ButtonFace`, `GrayText`, `LinkText`, `ActiveText`, `VisitedText` одной схемы: `#rrggbb` или `#rrggbbaa` ([`css_hex`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThemeWords {
    pub button_face: String,
    pub gray_text: String,
    pub link_text: String,
    pub active_text: String,
    pub visited_text: String,
}

/// Каналы и альфа цвета `#rrggbb` или `#rrggbbaa` (строчные цифры); `None` — запись другая.
pub fn css_hex(text: &str) -> Option<[u8; 4]> {
    let hex = text.strip_prefix('#')?;
    if !matches!(hex.len(), 6 | 8) || !hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    let channel = |i: usize| hex.get(i..i + 2).map_or(Some(255), |h| u8::from_str_radix(h, 16).ok());
    Some([channel(0)?, channel(2)?, channel(4)?, channel(6)?])
}

/// Класс GPU (ADR 112): чем рисует canvas Chrome этой конфигурации — бэкенд
/// Skia и правила арифметики карты. Каждое правило — из исходников Skia/Dawn, спецификации D3D11
/// или измеренной микросцены, не таблица значений.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GpuClass {
    /// Имя класса — как у эталонов (`nvidia-graphite`, `amd-graphite`, `nogpu`) — либо `swiftshader`: основа
    /// SwiftShader, строку карты которой заменили правкой.
    pub name: String,
    pub backend: CanvasBackend,
    /// Правило карты: запись float в UNORM8 отбрасывает до 12 двоичных разрядов (NVIDIA; микросцена
    /// градиента с дизерингом). Нет поля — выключено.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unorm_write_truncate_12: bool,
    /// Правило карты: выходы шейдера входят в аппаратное смешивание уже UNORM8 (NVIDIA; микросцена
    /// полупрозрачного прямоугольника). Нет поля — выключено.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub blend_input_unorm8: bool,
    /// Правило карты: дробь адреса линейной выборки текстуры — 8 бит (NVIDIA; размытый прямоугольник).
    /// Нет поля — выключено.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub filter_fraction_8bit: bool,
    /// Правило карты: unpremul чтения пикселей (шейдер `CopyAsDraw` Graphite) делит умножением на
    /// аппаратный `rcp` с результатом на 1 ULP ниже (NVIDIA; эталоны nvidia-graphite). Нет поля —
    /// выключено.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub readback_rcp_down_1ulp: bool,
    /// Правило карты: пути и обводки — MSAA 4x (тесселяция Graphite), resolve среднего четырёх
    /// выборок с половиной вниз, `(Σ+1)>>2` (NVIDIA; эталон fpjs_geometry nvidia-graphite: 2 из 4
    /// выборок по 255 — 127). Нет поля — выключено.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub msaa_resolve_half_down: bool,
}

impl GpuClass {
    /// Класс с бэкендом `backend` и измеренными правилами арифметики класса `name`: у
    /// `nvidia-graphite` — все пять правил карты, у остальных — ни одного (SPEC.md, `gpu_class`).
    pub fn measured(name: &str, backend: CanvasBackend) -> GpuClass {
        let nv = name == "nvidia-graphite";
        GpuClass {
            name: name.to_string(),
            backend,
            unorm_write_truncate_12: nv,
            blend_input_unorm8: nv,
            filter_fraction_8bit: nv,
            readback_rcp_down_1ulp: nv,
            msaa_resolve_half_down: nv,
        }
    }
}

/// Бэкенд Skia растра canvas: `cpu` — конвейер Skia CPU (Chrome без ускорения, `--disable-gpu`);
/// `graphite` — Skia Graphite (Chrome 157 Windows с аппаратным GPU: Dawn/D3D11).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CanvasBackend {
    Cpu,
    Graphite,
}

/// Снимок одного типа контекста WebGL.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebglContext {
    /// Имя константы → значение `getParameter` (как отдаёт страница; `null` — объект или не число).
    pub params: std::collections::BTreeMap<String, serde_json::Value>,
    /// `getSupportedExtensions()` в порядке Chrome.
    pub extensions: Vec<String>,
    pub shader_precisions: ShaderPrecisions,
    pub context_attributes: ContextAttributes,
    /// Только WebGL 2: имя формата → `getInternalformatParameter(RENDERBUFFER, формат, SAMPLES)`, по убыванию.
    /// Формат есть, если Chrome отвечает на него хотя бы с каким-то расширением. Нет поля — у карты не снято.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub internalformat_samples: Option<std::collections::BTreeMap<String, Vec<u32>>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextAttributes {
    pub alpha: bool,
    pub antialias: bool,
    pub depth: bool,
    pub desynchronized: bool,
    pub fail_if_major_performance_caveat: bool,
    pub power_preference: String,
    pub premultiplied_alpha: bool,
    pub preserve_drawing_buffer: bool,
    pub stencil: bool,
    pub xr_compatible: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GpuParams {
    pub max_texture_size: u32,
    pub max_cube_map_texture_size: u32,
    pub max_renderbuffer_size: u32,
    pub max_vertex_attribs: u32,
    pub max_vertex_uniform_vectors: u32,
    pub max_fragment_uniform_vectors: u32,
    pub max_varying_vectors: u32,
    pub max_combined_texture_image_units: u32,
    pub max_vertex_texture_image_units: u32,
    pub max_texture_image_units: u32,
    pub aliased_line_width_range: [f64; 2],
    pub aliased_point_size_range: [f64; 2],
    pub max_viewport_dims: [u32; 2],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShaderPrecisions {
    pub vertex: StagePrecisions,
    pub fragment: StagePrecisions,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StagePrecisions {
    pub low_float: Precision,
    pub medium_float: Precision,
    pub high_float: Precision,
    pub low_int: Precision,
    pub medium_int: Precision,
    pub high_int: Precision,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Precision {
    pub range_min: i32,
    pub range_max: i32,
    pub precision: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Audio {
    pub sample_rate: u32,
    pub max_channel_count: u32,
    /// `AudioContext.destination.channelCount`.
    pub channel_count: u32,
    pub base_latency: f64,
    pub output_latency: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Media {
    pub codecs: Vec<Codec>,
    pub media_source_types: Vec<String>,
    /// Типы, которым `MediaSource.isTypeSupported` отвечает `false`, сильнее `media_source_types` и `codecs`.
    /// Необязательное: нет — таких типов нет.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub media_source_refused: Vec<String>,
    pub devices: MediaDevices,
    pub drm: Drm,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Codec {
    #[serde(rename = "type")]
    pub kind: String,
    pub can_play: CanPlay,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CanPlay {
    #[serde(rename = "")]
    No,
    #[serde(rename = "maybe")]
    Maybe,
    #[serde(rename = "probably")]
    Probably,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MediaDevices {
    pub audio_inputs: u32,
    pub video_inputs: u32,
    pub audio_outputs: u32,
    /// Устройства по одному; заданы — страница отвечает по ним, а не по счётчикам.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub list: Option<Vec<MediaDevice>>,
    /// Соль хеша `deviceId` и `groupId` для страницы.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub salt: Option<String>,
}

/// `device_id` и `group_id` — исходные: странице отдаётся хеш от соли, источника и их.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MediaDevice {
    pub kind: MediaDeviceKind,
    pub label: String,
    pub device_id: String,
    pub group_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MediaDeviceKind {
    AudioInput,
    VideoInput,
    AudioOutput,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Drm {
    pub widevine: bool,
    pub key_systems: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PointerDevice {
    Mouse,
    Trackpad,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub wheel_delta_px: u32,
    pub key_repeat_delay_ms: u32,
    pub key_repeat_interval_ms: u32,
    /// Раскладка клавиатуры: имя из `keyboard::LAYOUTS` (правило `keyboard-layout`); отсутствует — не снята или
    /// не совпала ни с одной известной таблицей.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keyboard_layout: Option<String>,
    /// Основное указательное устройство; в эталоне нет — значение из чернового профиля (пробел, `.gaps.txt`).
    pub pointer_device: PointerDevice,
    /// Частота опроса указателя, Гц; в эталоне нет — значение из чернового профиля (пробел).
    pub poll_hz: u32,
    /// Интервал двойного щелчка, мс (Windows: `GetDoubleClickTime`, 500).
    pub double_click_interval_ms: u32,
    /// Ширина допуска двойного щелчка, px (Windows: `SM_CXDOUBLECLK`, 4): допуск по каждой оси от
    /// первого нажатия — половина (Chromium `synthetic_mouse_driver.cc:193`).
    pub double_click_radius_px: u32,
    pub pointer: PointerKind,
    pub any_pointer: PointerKind,
    pub hover: HoverKind,
    pub any_hover: HoverKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PointerKind {
    None,
    Coarse,
    Fine,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HoverKind {
    None,
    Hover,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Features {
    pub media_queries: MediaQueries,
    /// Состояние каждого имени `PermissionName`, которое Chrome 157 принимает в `permissions.query`;
    /// кроме имён Chrome — ключи `midi-sysex` (`{name:'midi', sysex:true}`) и `camera-ptz`
    /// (`{name:'camera', panTiltZoom:true}`), для которых Blink спрашивает отдельное разрешение.
    pub permissions: Vec<Permission>,
    /// Web Bluetooth. Нет — в эталоне нет `navigator.bluetooth` (Linux): `getAvailability` отвечает
    /// как без радиомодуля.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bluetooth: Option<Bluetooth>,
    /// Ответ `navigator.getBattery()`. Нет — не снято: у ноутбука заряд свой у каждой машины.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battery: Option<Battery>,
    /// Ответ `speechSynthesis.getVoices()` в его порядке; пустой список — голосов нет. Нет — не снято.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voices: Option<Vec<Voice>>,
}

/// `SpeechSynthesisVoice`. `voiceURI` в Chrome равен имени, `default` — у первого голоса списка: полей для них нет.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Voice {
    pub name: String,
    pub lang: String,
    pub local_service: bool,
}

/// `BatteryManager` профиля. Время — секунды, `null` — `Infinity`; связи полей — правило `battery`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Battery {
    pub charging: bool,
    /// 0…1, до двух знаков.
    pub level: f64,
    #[serde(deserialize_with = "required_option")]
    pub charging_time: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub discharging_time: Option<f64>,
}

/// Web Bluetooth профиля.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bluetooth {
    /// Ответ `navigator.bluetooth.getAvailability()`.
    pub availability: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MediaQueries {
    pub prefers_color_scheme: ColorScheme,
    pub prefers_reduced_motion: ReducedMotion,
    pub prefers_reduced_transparency: ReducedTransparency,
    pub prefers_contrast: Contrast,
    pub forced_colors: ForcedColors,
    pub color_gamut: ColorGamut,
    pub dynamic_range: DynamicRange,
    /// `null`: Chrome на этой ОС не сопоставляет `(inverted-colors: …)` ни с одним значением (Chrome 157).
    #[serde(deserialize_with = "required_option")]
    pub inverted_colors: Option<InvertedColors>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ColorScheme {
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReducedTransparency {
    NoPreference,
    Reduce,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReducedMotion {
    NoPreference,
    Reduce,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Contrast {
    NoPreference,
    More,
    Less,
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ForcedColors {
    None,
    Active,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ColorGamut {
    Srgb,
    P3,
    Rec2020,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DynamicRange {
    Standard,
    High,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InvertedColors {
    None,
    Inverted,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Permission {
    pub name: String,
    pub state: PermissionState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PermissionState {
    Granted,
    Denied,
    Prompt,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Timing {
    pub performance_now_resolution_us: u32,
    pub performance_now_isolated_resolution_us: u32,
    pub date_now_resolution_ms: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Storage {
    pub quota_bytes: u64,
    pub usage_bytes: u64,
}

/// Положение, которое сообщает источник геолокации, единицы — `GeolocationCoordinates`. Необязательных полей нет —
/// их значение у страницы `null`. Разрешение — отдельно, `features.permissions`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Geolocation {
    pub latitude: f64,
    pub longitude: f64,
    pub accuracy: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub altitude: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub altitude_accuracy: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heading: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Connection {
    pub effective_type: EffectiveType,
    /// Сырая оценка HTTP RTT сети (до шума), мс. Шум по хосту и соли накладывают заголовки
    /// (`content/browser/client_hints/client_hints.cc`) и `navigator.connection`
    /// (`network_state_notifier.cc`) каждый сам (ADR 101); соли — `derive::header_salt`, `derive::blink_salt`.
    pub rtt_raw_ms: u32,
    /// Сырая оценка пропускной способности вниз (до шума), кбит/с.
    pub downlink_raw_kbps: u32,
    pub save_data: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EffectiveType {
    #[serde(rename = "slow-2g")]
    Slow2g,
    #[serde(rename = "2g")]
    G2,
    #[serde(rename = "3g")]
    G3,
    #[serde(rename = "4g")]
    G4,
}
