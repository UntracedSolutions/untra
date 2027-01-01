//! Профиль → описание GPU для `untra-webgl` (ADR 072) и загрузка ANGLE (ADR 071).
//!
//! Классы `profile.gpu` (ADR 072): нет снимка WebGL (`webgl`/`webgl2` = `null`, nogpu) — `null`;
//! SwiftShader — честный рендер ANGLE + SwiftShader; «железный» GPU — `null` без загрузки ANGLE
//! (ADR 119: его растр движок не воспроизводит). Окончательная сверка профиля с рендерером —
//! в `Backend::create_context` (`ProfileMismatch` — тоже `null`).

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use untra_profile::types::{Gpu, Precision as ProfilePrecision, StagePrecisions, WebglContext};
use untra_webgl::consts as c;
use untra_webgl::{ApiConfig, Backend, GpuConfig, Precision, Value};

/// Имя устройства SwiftShader в `UNMASKED_RENDERER_WEBGL` (`ANGLE (Google, Vulkan 1.3.0
/// (SwiftShader Device (…) (0x0000C0DE)), SwiftShader driver)`): класс GPU, который бэкенд рисует.
const SWIFTSHADER_DEVICE: &str = "SwiftShader Device (";

/// Вид значения параметра-описания устройства.
#[derive(Clone, Copy)]
enum Kind {
    Int,
    Float,
    Ints,
    Floats,
}

/// Параметры-описания устройства (ADR 072: пределы и диапазоны), которые крейт сверяет с ANGLE при
/// создании контекста; остальное в снимке профиля — состояние, его вычисляет рендерер.
const DEVICE_PARAMS: [(&str, u32, Kind); 16] = [
    ("MAX_TEXTURE_SIZE", c::MAX_TEXTURE_SIZE, Kind::Int),
    ("MAX_CUBE_MAP_TEXTURE_SIZE", c::MAX_CUBE_MAP_TEXTURE_SIZE, Kind::Int),
    ("MAX_RENDERBUFFER_SIZE", c::MAX_RENDERBUFFER_SIZE, Kind::Int),
    ("MAX_VERTEX_ATTRIBS", c::MAX_VERTEX_ATTRIBS, Kind::Int),
    ("MAX_VERTEX_UNIFORM_VECTORS", c::MAX_VERTEX_UNIFORM_VECTORS, Kind::Int),
    ("MAX_FRAGMENT_UNIFORM_VECTORS", c::MAX_FRAGMENT_UNIFORM_VECTORS, Kind::Int),
    ("MAX_VARYING_VECTORS", c::MAX_VARYING_VECTORS, Kind::Int),
    ("MAX_COMBINED_TEXTURE_IMAGE_UNITS", c::MAX_COMBINED_TEXTURE_IMAGE_UNITS, Kind::Int),
    ("MAX_VERTEX_TEXTURE_IMAGE_UNITS", c::MAX_VERTEX_TEXTURE_IMAGE_UNITS, Kind::Int),
    ("MAX_TEXTURE_IMAGE_UNITS", c::MAX_TEXTURE_IMAGE_UNITS, Kind::Int),
    ("ALIASED_LINE_WIDTH_RANGE", c::ALIASED_LINE_WIDTH_RANGE, Kind::Floats),
    ("ALIASED_POINT_SIZE_RANGE", c::ALIASED_POINT_SIZE_RANGE, Kind::Floats),
    ("MAX_VIEWPORT_DIMS", c::MAX_VIEWPORT_DIMS, Kind::Ints),
    ("MAX_TEXTURE_MAX_ANISOTROPY_EXT", c::MAX_TEXTURE_MAX_ANISOTROPY_EXT, Kind::Float),
    ("MAX_SAMPLES", c::MAX_SAMPLES, Kind::Int),
    ("MAX_3D_TEXTURE_SIZE", c::MAX_3D_TEXTURE_SIZE, Kind::Int),
];

/// Описание GPU профиля, если его класс — SwiftShader и снимки WebGL1/WebGL2 полные; иначе `None`
/// (странице — `null`).
pub(crate) fn gpu_config(gpu: &Gpu) -> Option<GpuConfig> {
    let renderer = gpu.unmasked_renderer.as_deref()?;
    if !renderer.contains(SWIFTSHADER_DEVICE) {
        return None;
    }
    Some(GpuConfig {
        unmasked_vendor: gpu.unmasked_vendor.clone()?,
        unmasked_renderer: renderer.to_string(),
        webgl1: api_config(gpu.webgl.as_ref()?)?,
        webgl2: api_config(gpu.webgl2.as_ref()?)?,
    })
}

fn api_config(snap: &WebglContext) -> Option<ApiConfig> {
    let s = |name: &str| snap.params.get(name).and_then(|v| v.as_str()).map(String::from);
    let mut params = Vec::new();
    for (name, pname, kind) in DEVICE_PARAMS {
        let Some(v) = snap.params.get(name).filter(|v| !v.is_null()) else { continue };
        let list = v.as_array().map(|a| a.iter().map(|x| x.as_f64()).collect::<Option<Vec<f64>>>());
        let value = match kind {
            Kind::Int => Value::Int(v.as_i64()?),
            Kind::Float => Value::Float(v.as_f64()?),
            Kind::Ints => Value::Ints(list??.into_iter().map(|x| x as i32).collect()),
            Kind::Floats => Value::Floats(list??.into_iter().map(|x| x as f32).collect()),
        };
        params.push((pname, value));
    }
    Some(ApiConfig {
        vendor: s("VENDOR")?,
        renderer: s("RENDERER")?,
        version: s("VERSION")?,
        shading_language_version: s("SHADING_LANGUAGE_VERSION")?,
        params,
        extensions: snap.extensions.clone(),
        precisions: [stage(&snap.shader_precisions.vertex), stage(&snap.shader_precisions.fragment)],
    })
}

fn stage(s: &StagePrecisions) -> [Precision; 6] {
    let p = |p: &ProfilePrecision| Precision { range_min: p.range_min, range_max: p.range_max, precision: p.precision as i32 };
    [p(&s.low_float), p(&s.medium_float), p(&s.high_float), p(&s.low_int), p(&s.medium_int), p(&s.high_int)]
}

/// Каталог ANGLE, заданный запуском ([`set_angle_dir`]).
static CONFIGURED: OnceLock<PathBuf> = OnceLock::new();

/// Каталог сборки ANGLE на процесс (ключ запуска, главнее `UNTRA_ANGLE_DIR`); задаётся один раз,
/// повторный вызов — `Err` с прежним каталогом. Сама загрузка — при первом `getContext('webgl*')`.
pub fn set_angle_dir(dir: &Path) -> Result<(), PathBuf> {
    CONFIGURED.set(dir.to_path_buf())
}

/// Каталог сборки ANGLE (ADR 071: `libEGL`, `libGLESv2`, Vulkan-загрузчик, SwiftShader):
/// [`set_angle_dir`], иначе `$UNTRA_ANGLE_DIR`, иначе `<каталог исполняемого файла>/angle` — как
/// шрифты (ключ главнее переменной) и каталог данных Chromium (рядом с исполняемым файлом).
fn angle_dir() -> Option<PathBuf> {
    if let Some(d) = CONFIGURED.get() {
        return Some(d.clone());
    }
    if let Some(d) = std::env::var_os("UNTRA_ANGLE_DIR").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(d));
    }
    std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("angle")))
}

thread_local! {
    /// ANGLE потока страницы: загружается по первому `getContext('webgl*')` (ADR 068); `Err` —
    /// не загрузилась (запомнено: повторно не пробуем, предупреждение — один раз).
    static BACKEND: RefCell<Option<Result<Backend, ()>>> = const { RefCell::new(None) };
}

/// Бэкенд потока; `None` — ANGLE нет: страница видит `null`, как Chrome без процесса GPU.
pub(crate) fn backend() -> Option<Backend> {
    BACKEND.with(|b| {
        let mut b = b.borrow_mut();
        let r = b.get_or_insert_with(|| {
            let Some(dir) = angle_dir() else {
                eprintln!("untra: WebGL is unavailable: ANGLE directory not found (UNTRA_ANGLE_DIR)");
                return Err(());
            };
            Backend::load(&dir).map_err(|e| {
                eprintln!("untra: WebGL is unavailable: ANGLE from {}: {e}", dir.display());
            })
        });
        r.as_ref().ok().cloned()
    })
}
