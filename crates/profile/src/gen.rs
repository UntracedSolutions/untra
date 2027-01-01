//! Генератор профиля Windows (решение №58 п. 1): правдоподобная машина из `catalog/` по зерну.
//! Случайность только здесь и только от зерна (splitmix64): то же зерно и те же `Opts` — побайтно тот
//! же файл (`to_text`). Основа — `examples/windows-x64-chrome157.json` (брендированный Chrome 157, эталон
//! NVIDIA RTX 5070); меняются модель GPU, ядра, память, экран, окно, язык и пояс. Вендор GPU берётся
//! только с подключённым снятым снимком WebGL/WebGPU/медиа (`snapshot` в `catalog/gpu.json`); у
//! остальных генерация отказывает, а не подставляет чужой снимок. От модели внутри вендора зависят
//! строки `UNMASKED_*` и архитектура WebGPU (`logs/profile-gen-model-vs-alg.md`).

use crate::catalog::{self, ClassEntry, GpuModel, GpuVendor, ScreenChoice, Vendor};
use crate::short::{self, ShortFile};
use crate::types::{MachineClass, Profile};
use crate::{Host, Report, check_format, validate};

/// Эталон, из которого взяты снимки WebGL/WebGPU/медиа основы: вендор с другим `snapshot` основой не
/// покрыт.
const BASE_SNAPSHOT: &str = "reference/windows-x64/chrome-157.0.8103.78/values.json";

/// Вендор GPU: конкретный или по весам каталога.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuChoice {
    Nvidia,
    Amd,
    Intel,
    Any,
}

/// Параметры генерации. `None` — по весам каталога (`class`, `screen`) или как в основе (`lang`, `tz`).
#[derive(Debug, Clone)]
pub struct Opts {
    pub seed: u64,
    pub gpu: GpuChoice,
    /// `locale.languages` по порядку; `Accept-Language` выводится (`derive::accept_language`).
    pub lang: Option<Vec<String>>,
    /// Зона IANA; не задана — как в основе (по IP не угадывается).
    pub tz: Option<String>,
    /// Физическое разрешение экрана; масштаб и частота — из экранов класса с этим разрешением.
    pub screen: Option<(u32, u32)>,
    pub class: Option<MachineClass>,
}

/// splitmix64 (Steele, Lea, Flood 2014): маленький детерминированный генератор без зависимостей.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Элемент по весам; пусто или все веса 0 — `None`.
    fn pick<'a, T>(&mut self, items: &[&'a T], weight: impl Fn(&T) -> u32) -> Option<&'a T> {
        let total: u64 = items.iter().map(|x| u64::from(weight(x))).sum();
        if total == 0 {
            return None;
        }
        let mut r = ((u128::from(self.next()) * u128::from(total)) >> 64) as u64;
        for x in items {
            let w = u64::from(weight(x));
            if r < w {
                return Some(x);
            }
            r -= w;
        }
        None
    }
}

fn vendor_of(c: GpuChoice) -> Option<GpuVendor> {
    match c {
        GpuChoice::Nvidia => Some(GpuVendor::Nvidia),
        GpuChoice::Amd => Some(GpuVendor::Amd),
        GpuChoice::Intel => Some(GpuVendor::Intel),
        GpuChoice::Any => None,
    }
}

/// Экраны класса, подходящие под `--screen`.
fn screens(class: &ClassEntry, want: Option<(u32, u32)>) -> Vec<&ScreenChoice> {
    class
        .screens
        .iter()
        .filter(|s| want.is_none_or(|(w, h)| s.width == w && s.height == h))
        .collect()
}

/// Модель подходит под `--class` и `--screen`.
fn fits(m: &GpuModel, o: &Opts) -> bool {
    o.class.is_none_or(|c| c == m.machine_class)
        && catalog::machine_class(m.machine_class).is_some_and(|c| !screens(c, o.screen).is_empty())
}

fn add(out: &mut Vec<String>, fields: &[String]) {
    out.extend(fields.iter().cloned());
}

/// Снимок WebGL/WebGPU/медиа AMD: вторая запись каталога развёртки (`pack::build_catalog`).
const AMD_SNAPSHOT: &str = "reference/windows-x64/chrome-157.0.8103.78/gpu/amd-graphite/values.json";

/// Вендор генерируется: его снимок — снимок основы или подключённый в каталоге развёртки. Иначе — ясный
/// отказ: чужой снимок не подставляется.
fn check_snapshot(v: &Vendor) -> Result<(), String> {
    match v.snapshot.as_deref() {
        Some(BASE_SNAPSHOT) => Ok(()),
        Some(AMD_SNAPSHOT) => Ok(()),
        Some(other) => Err(format!(
            "GPU {}: snapshot {other} is not wired to the generator (base: {BASE_SNAPSHOT})",
            v.angle
        )),
        None => Err(format!(
            "GPU {}: no captured WebGL/WebGPU/media snapshot for this vendor (catalog/gpu.json: snapshot = \
             null) — the profile is not created, values are not invented",
            v.angle
        )),
    }
}

/// Правило вывода снимка вендора из чужого (`Vendor::derive`).
const DERIVE_INTEL_FROM_AMD: &str = "intel-from-amd";

/// Модель генерируется: у вендора с выведенным снимком — только модели, для которых вывод обоснован
/// исходниками (`intel_gpu::derives_from_amd`); остальным — ясный отказ, а не чужой снимок.
fn check_model(m: &GpuModel, v: &Vendor) -> Result<(), String> {
    match v.derive.as_deref() {
        None => Ok(()),
        Some(DERIVE_INTEL_FROM_AMD) => {
            if m.device_id().is_some_and(crate::intel_gpu::derives_from_amd) {
                Ok(())
            } else {
                Err(format!(
                    "GPU {} ({}): there is no captured snapshot of this Intel generation; the Intel values are \
                     derived from the AMD snapshot only for Gen12 LP (Iris Xe, UHD 730/770)",
                    m.id, m.adapter
                ))
            }
        }
        Some(other) => Err(format!("GPU {}: derivation rule `{other}` is unknown", v.angle)),
    }
}

/// Модель попадает в каталог развёртки: генератор её создаёт.
pub(crate) fn generable(m: &GpuModel) -> bool {
    catalog::vendor(m.vendor).is_some_and(|v| check_snapshot(v).is_ok() && check_model(m, v).is_ok())
}

/// Первое нарушение проверки `rules` (`validate` или `check_format`) — ошибкой.
fn check(p: &Profile, rules: fn(&str, Option<Host>) -> Report) -> Result<(), String> {
    let text = serde_json::to_string(p).map_err(|e| e.to_string())?;
    match rules(&text, None).violations.first() {
        Some(v) => Err(format!("rule {}: {}", v.rule, v.message)),
        None => Ok(()),
    }
}

/// Текст файла профиля: JSON с отступом 2 и переводом строки в конце. Порядок ключей — порядок полей
/// типов и `BTreeMap` (не зависит от `serde_json/preserve_order`), числа — `zmij` (одинаково на всех
/// платформах): одно зерно — одни байты.
pub fn to_text(p: &Profile) -> Result<String, String> {
    serde_json::to_string_pretty(p)
        .map(|s| s + "\n")
        .map_err(|e| e.to_string())
}

/// `untra profile set gpu=<id>`: любая модель каталога, снимок которой есть. Внутри вендора снимок остаётся, иначе
/// карта берётся из каталога целиком (`short::replace_model`); ядра, память и экран не меняются — несовместимые
/// с новой моделью называет `lint` (правило `gpu-machine`).
pub fn set_gpu(p: &mut Profile, model_id: &str) -> Result<(), String> {
    set_gpu_of(p, model_id, short::CATALOG_VERSION).map(drop)
}

/// `set_gpu` данными каталога развёртки версии `catalog`; `true` — карта заменена целиком.
pub(crate) fn set_gpu_of(p: &mut Profile, model_id: &str, catalog: u32) -> Result<bool, String> {
    let model = catalog::gpu_models().iter().find(|m| m.id == model_id).ok_or_else(|| {
        let ids: Vec<&str> = catalog::gpu_models().iter().filter(|m| generable(m)).map(|m| m.id.as_str()).collect();
        format!("gpu: model `{model_id}` is not in the catalog; valid ids: {}", ids.join(", "))
    })?;
    let vendor = catalog::vendor(model.vendor).ok_or("catalog: model has no vendor")?;
    check_snapshot(vendor)?;
    check_model(model, vendor)?;
    let whole = short::replace_model(p, &model.id, catalog)?;
    check(p, check_format)?;
    Ok(whole)
}

/// Профиль по зерну и параметрам. Результат проходит `validate`; ошибка — у вендора нет снимка
/// (`--gpu amd|intel`), параметры несовместимы с каталогом (например, разрешения нет у класса) или
/// нарушено правило (язык, пояс). `GpuChoice::Any` выбирает по весам среди вендоров со снимком.
pub fn generate(o: &Opts) -> Result<Profile, String> {
    let mut rng = Rng(o.seed);
    let mut unverified = Vec::new();

    let mut refused = None;
    let models: Vec<&GpuModel> = catalog::gpu_models()
        .iter()
        .filter(|m| fits(m, o))
        .filter(|m| {
            let Some(v) = catalog::vendor(m.vendor) else {
                return true;
            };
            match check_model(m, v) {
                Ok(()) => true,
                Err(e) => {
                    refused.get_or_insert((m.vendor, e));
                    false
                }
            }
        })
        .collect();
    let vendor = match vendor_of(o.gpu) {
        Some(v) => {
            let v = catalog::vendor(v).ok_or("catalog: no vendor")?;
            check_snapshot(v)?;
            v
        }
        None => {
            let vs: Vec<_> = catalog::vendors()
                .iter()
                .filter(|v| check_snapshot(v).is_ok())
                .filter(|v| models.iter().any(|m| m.vendor == v.vendor))
                .collect();
            rng.pick(&vs, |v| v.weight)
                .ok_or("catalog: no vendor with a snapshot for the parameters")?
        }
    };
    let of_vendor: Vec<&GpuModel> = models
        .into_iter()
        .filter(|m| m.vendor == vendor.vendor)
        .collect();
    let model = rng
        .pick(&of_vendor, |m| m.weight)
        .ok_or_else(|| {
            match refused {
                Some((v, e)) if v == vendor.vendor => e,
                _ => format!("catalog: no model {} for the class and screen", vendor.angle),
            }
        })?;
    let class = catalog::machine_class(model.machine_class).ok_or("catalog: no machine class")?;
    add(&mut unverified, &vendor.unverified_fields);
    add(&mut unverified, &model.unverified_fields);
    add(&mut unverified, &class.unverified_fields);

    // Ядра: у встроенного GPU — потоки его семейства CPU, иначе — класса машины.
    let threads = match &model.threads {
        Some(t) => {
            let t: Vec<_> = t.iter().collect();
            rng.pick(&t, |s| s.weight).map(|s| s.value)
        }
        None => {
            let c: Vec<_> = class.hardware_concurrency.iter().collect();
            rng.pick(&c, |c| c.weight).map(|c| {
                add(&mut unverified, &c.unverified_fields);
                c.value
            })
        }
    }
    .ok_or("catalog: no core count variants")?;
    let dm: Vec<_> = class
        .device_memory
        .iter()
        .filter(|c| c.value >= model.min_device_memory)
        .collect();
    let memory = rng
        .pick(&dm, |c| c.weight)
        .ok_or("catalog: no memory variants")?;
    add(&mut unverified, &memory.unverified_fields);
    let sc = screens(class, o.screen);
    let screen = rng
        .pick(&sc, |s| s.weight)
        .ok_or("catalog: no screen for the parameters")?;
    add(&mut unverified, &screen.unverified_fields);
    let hz: Vec<&u32> = screen.refresh.iter().collect();
    let hz = *rng.pick(&hz, |_| 1).ok_or("catalog: screen has no refresh rates")?;

    let (chrome, base_langs, base_tz) = short::base_facts()?;
    if o.lang.as_ref().is_some_and(Vec::is_empty) {
        return Err("--lang: empty language list".into());
    }
    let (w, h) = screen.css_size();
    let mut p = short::generated(&ShortFile {
        schema: crate::SCHEMA_VERSION,
        chrome,
        catalog: short::CATALOG_VERSION,
        seed: o.seed,
        gpu: model.id.clone(),
        machine: short::Machine {
            class: model.machine_class,
            hardware_concurrency: threads,
            device_memory: memory.value,
        },
        screen: short::Screen {
            width: w,
            height: h,
            device_pixel_ratio: screen.dpr,
            refresh_rate: f64::from(hz),
        },
        languages: o.lang.clone().unwrap_or(base_langs),
        timezone: o.tz.clone().unwrap_or(base_tz),
        edits: Default::default(),
    })?;
    if o.lang.is_some() {
        // Календарь и система счисления Intl — из основы; CLDR для других языков в проекте нет.
        unverified.extend([
            "locale.calendar".to_string(),
            "locale.numbering_system".to_string(),
        ]);
    }
    unverified.extend(short::INPUT_UNVERIFIED.map(String::from));
    unverified.sort();
    unverified.dedup();
    if let Some(g) = &mut p.meta.generator {
        g.unverified = unverified;
    }

    check(&p, validate)?;
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(id: &str) -> &'static GpuModel {
        catalog::gpu_models().iter().find(|m| m.id == id).unwrap()
    }

    #[test]
    fn check_model_derive_only_gen12lp() {
        let v = catalog::vendor(crate::catalog::GpuVendor::Intel).unwrap();
        check_model(model("intel-iris-xe-tgl"), v).unwrap();
        for id in ["intel-uhd-620", "intel-arc-a770", "intel-arc-mtl"] {
            let e = check_model(model(id), v).unwrap_err();
            assert!(e.contains(id) && e.contains("Gen12 LP"), "{e}");
        }
        let mut other = v.clone();
        other.derive = Some("nope".into());
        assert!(check_model(model("intel-iris-xe-tgl"), &other)
            .unwrap_err()
            .contains("unknown"));
        // у вендора без правила вывода модель не ограничивается
        let n = catalog::vendor(crate::catalog::GpuVendor::Nvidia).unwrap();
        check_model(model("nvidia-rtx-3060"), n).unwrap();
    }

    #[test]
    fn check_snapshot_without_snapshot_is_refused() {
        let mut v = catalog::vendor(crate::catalog::GpuVendor::Intel).unwrap().clone();
        v.snapshot = None;
        assert!(check_snapshot(&v).unwrap_err().contains("no captured WebGL/WebGPU/media snapshot"));
        v.snapshot = Some("reference/none.json".into());
        assert!(check_snapshot(&v).unwrap_err().contains("not wired to the generator"));
    }
}
