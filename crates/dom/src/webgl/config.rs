//! Профиль → описание GPU для `untra-webgl` (ADR 072) и загрузка ANGLE (ADR 071).
//!
//! Контекст выбирает `untra_webgl::context_class` по классу карты и строке рендерера: `nogpu` и профиль
//! без снимка WebGL — `null`; SwiftShader — ANGLE + SwiftShader с описанием из профиля; настоящая карта —
//! тот же рендерер со значениями карты (ADR 159); версии контекста — [`available`].

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use untra_profile::Profile;
use untra_profile::types::{CanvasBackend, Gpu, GpuClass, Precision as ProfilePrecision, StagePrecisions, WebglContext};
pub use untra_webgl::Reduced as WebglReduced;
use untra_webgl::{ApiConfig, Backend, ContextClass, GpuConfig, Precision, Version, context_class, declare, device_limit, sampled_format};

/// Контекст WebGL профиля и описание его GPU по полным снимкам WebGL1 и WebGL2; `None` — контекста нет.
fn describe(gpu: &Gpu, class: Option<&GpuClass>) -> Option<(ContextClass, GpuConfig)> {
    let kind = context_class(class.map(|c| (c.name.as_str(), c.backend == CanvasBackend::Graphite)), gpu.unmasked_renderer.as_deref())?;
    let config = GpuConfig {
        unmasked_vendor: gpu.unmasked_vendor.clone()?,
        unmasked_renderer: gpu.unmasked_renderer.clone()?,
        webgl1: api_config(gpu.webgl.as_ref()?, Version::WebGl1)?,
        webgl2: api_config(gpu.webgl2.as_ref()?, Version::WebGl2)?,
    };
    Some((kind, config))
}

/// Отдаёт ли движок странице контекст `version`. WebGL2 — `null`, пока готовы не все его методы
/// (ADR 159 п. 8): сайт откатывается на WebGL1, а не падает на незаконченном методе.
fn available(kind: ContextClass, version: Version) -> bool {
    #[cfg(feature = "testing")]
    let webgl2 = WEBGL2.get();
    #[cfg(not(feature = "testing"))]
    let webgl2 = false;
    version == Version::WebGl1 || (kind == ContextClass::SwiftShader && webgl2)
}

#[cfg(feature = "testing")]
thread_local! {
    static WEBGL2: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Только для тестов (признак `testing`): страницы этого потока получают контекст `webgl2`.
#[cfg(feature = "testing")]
pub fn allow_webgl2_for_testing(on: bool) {
    WEBGL2.set(on);
}

/// Описание GPU для контекста `version`; `None` — странице `null`.
pub(crate) fn gpu_config(profile: &Profile, version: Version) -> Option<(ContextClass, GpuConfig)> {
    describe(&profile.gpu, profile.gpu_class.as_ref()).filter(|(kind, _)| available(*kind, version))
}

/// Что из описания WebGL профиля работает не так, как объявлено (для `profile show`); `None` — контекста
/// WebGL у профиля нет.
pub fn webgl_reduced(gpu: &Gpu, class: Option<&GpuClass>) -> Option<Vec<WebglReduced>> {
    let (kind, config) = describe(gpu, class)?;
    let mut list = declare(&config).reduced;
    let mut any = false;
    for (version, api, snap) in [(Version::WebGl1, "webgl", &gpu.webgl), (Version::WebGl2, "webgl2", &gpu.webgl2)] {
        if !available(kind, version) {
            list.retain(|r| r.api != api);
            list.push(WebglReduced { api, name: "getContext".into(), profile: "available".into(), works: None });
            continue;
        }
        any = true;
        // Пределы, которых движок не знает. `MAX_CLIENT_WAIT_TIMEOUT_WEBGL` — постоянная Blink.
        let Some(snap) = snap else { continue };
        for (name, v) in &snap.params {
            let limit = (name.starts_with("MAX_") || name.starts_with("MIN_")) && name != "MAX_CLIENT_WAIT_TIMEOUT_WEBGL";
            if limit && limit_of(snap, version, name).is_none() && !list.iter().any(|r| r.api == api && r.name == *name) {
                list.push(WebglReduced { api, name: name.clone(), profile: v.to_string(), works: None });
            }
        }
    }
    any.then_some(list)
}

/// Пределы устройства — все, что записаны в снимке; остальное в нём — состояние, его ведёт рендерер.
fn api_config(snap: &WebglContext, version: Version) -> Option<ApiConfig> {
    let s = |name: &str| snap.params.get(name).and_then(|v| v.as_str()).map(String::from);
    let params = snap.params.keys().filter_map(|name| limit_of(snap, version, name)).collect();
    Some(ApiConfig {
        vendor: s("VENDOR")?,
        renderer: s("RENDERER")?,
        version: s("VERSION")?,
        shading_language_version: s("SHADING_LANGUAGE_VERSION")?,
        params,
        extensions: snap.extensions.clone(),
        precisions: [stage(&snap.shader_precisions.vertex), stage(&snap.shader_precisions.fragment)],
        samples: snap.internalformat_samples.as_ref().map(|all| {
            let list = |(name, list): (&String, &Vec<u32>)| Some((sampled_format(name)?, list.iter().map(|&n| n as i32).collect()));
            all.iter().filter_map(list).collect()
        }),
    })
}

fn limit_of(snap: &WebglContext, version: Version, name: &str) -> Option<(u32, untra_webgl::Value)> {
    let v = snap.params.get(name)?;
    let numbers: Vec<f64> = match v.as_array() {
        Some(list) => list.iter().map(|x| x.as_f64()).collect::<Option<_>>()?,
        None => vec![v.as_f64()?],
    };
    device_limit(version, name, &numbers)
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
