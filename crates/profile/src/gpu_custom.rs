//! Своя карта (`gpu.custom`): строки пользователя поверх значений модели каталога `based_on`. Всё раскрывается в
//! обычные поля профиля; `meta.gpu_custom` — память для пользователя, движок её не читает.

use crate::catalog::{self, GpuModel, GpuVendor};
use crate::types::{CanvasBackend, Chosen, GpuClass, GpuCustom, Profile};
use crate::{r#gen, rules, short, unique};
use serde::{Deserialize, Deserializer};
use serde_json::Value;
use std::cmp::Reverse;
use std::collections::BTreeSet;

/// Устройство SwiftShader в строке рендерера ANGLE.
const SWIFTSHADER_DEVICE: &str = "SwiftShader Device (";
pub(crate) const SWIFTSHADER: &str = "swiftshader";

/// Значение `gpu.custom`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Custom {
    unmasked_vendor: String,
    unmasked_renderer: String,
    #[serde(default, deserialize_with = "present")]
    webgpu: Option<Adapter>,
    #[serde(default, deserialize_with = "present")]
    based_on: Option<String>,
}

/// Строки `GPUAdapterInfo`; которой нет, та от `based_on`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Adapter {
    #[serde(default, deserialize_with = "present")]
    vendor: Option<String>,
    #[serde(default, deserialize_with = "present")]
    architecture: Option<String>,
    #[serde(default, deserialize_with = "present")]
    device: Option<String>,
    #[serde(default, deserialize_with = "present")]
    description: Option<String>,
}

/// Необязательное поле: его может не быть, но `null` — ошибка.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

pub(crate) fn parse(text: &str) -> Result<Custom, String> {
    let (v, repeated) = unique::parse(text).map_err(|e| format!("gpu.custom is not JSON: {e}"))?;
    if repeated {
        return Err("gpu.custom: a key is repeated".into());
    }
    // Массив serde принял бы за объект без имён.
    for (name, x) in [("gpu.custom", Some(&v)), ("gpu.custom: webgpu", v.get("webgpu"))] {
        if x.is_some_and(|x| !x.is_object()) {
            return Err(format!("{name} must be a JSON object"));
        }
    }
    let c = Custom::deserialize(v).map_err(|e| format!("gpu.custom: {e}"))?;
    for (name, s) in [("unmasked_vendor", &c.unmasked_vendor), ("unmasked_renderer", &c.unmasked_renderer)] {
        if s.is_empty() {
            return Err(format!("gpu.custom: {name} must not be empty"));
        }
    }
    Ok(c)
}

impl Custom {
    /// Модель, от которой берутся значения: названная или ближайшая того же вендора.
    pub(crate) fn base(&self) -> Result<GpuCustom, String> {
        match &self.based_on {
            Some(id) => Ok(GpuCustom { based_on: id.clone(), chosen: Chosen::Given }),
            None => {
                let m = nearest(&self.unmasked_vendor, &self.unmasked_renderer)?;
                Ok(GpuCustom { based_on: m.id.clone(), chosen: Chosen::Nearest })
            }
        }
    }

    /// Вписывает карту в профиль. Батарея и класс машины генератора остаются: строки карты машину не меняют.
    pub(crate) fn put(self, p: &mut Profile, mark: GpuCustom) -> Result<bool, String> {
        let (battery, machine) = (p.features.battery.clone(), p.meta.generator.as_ref().map(|g| g.machine_class));
        let swiftshader = on_swiftshader(p);
        // Значения — всегда целым снимком: строки прежней карты могли быть чужими.
        p.meta.gpu_custom = Some(mark.clone());
        let whole = r#gen::set_gpu_of(p, &mark.based_on, short::CATALOG_VERSION)?;
        p.features.battery = battery;
        if let (Some(g), Some(class)) = (&mut p.meta.generator, machine) {
            g.machine_class = class;
        }
        if swiftshader {
            p.gpu_class = Some(GpuClass::measured(SWIFTSHADER, CanvasBackend::Cpu));
        }
        for c in [&mut p.gpu.webgl, &mut p.gpu.webgl2].into_iter().flatten() {
            for (name, s) in [
                ("UNMASKED_VENDOR_WEBGL", &self.unmasked_vendor),
                ("UNMASKED_RENDERER_WEBGL", &self.unmasked_renderer),
            ] {
                c.params.insert(name.into(), Value::String(s.clone()));
            }
        }
        p.gpu.unmasked_vendor = Some(self.unmasked_vendor);
        p.gpu.unmasked_renderer = Some(self.unmasked_renderer);
        if let (Some(w), Some(mine)) = (&mut p.gpu.webgpu, &self.webgpu) {
            let a = &mut w.adapters;
            let all = [&mut a.default, &mut a.low_power, &mut a.high_performance, &mut a.compatibility, &mut a.fallback];
            for info in all.into_iter().flatten().map(|x| &mut x.info) {
                for (to, from) in [
                    (&mut info.vendor, &mine.vendor),
                    (&mut info.architecture, &mine.architecture),
                    (&mut info.device, &mine.device),
                    (&mut info.description, &mine.description),
                ] {
                    if let Some(s) = from {
                        to.clone_from(s);
                    }
                }
            }
        }
        p.meta.gpu_custom = Some(mark);
        Ok(whole)
    }
}

pub(crate) fn is_swiftshader(renderer: &str) -> bool {
    renderer.contains(SWIFTSHADER_DEVICE)
}

/// Рисует ли профиль SwiftShader: по классу, без класса — по строке, как движок.
fn on_swiftshader(p: &Profile) -> bool {
    match &p.gpu_class {
        Some(c) => c.name == SWIFTSHADER,
        None => p.gpu.unmasked_renderer.as_deref().is_some_and(is_swiftshader),
    }
}

/// Слова строки: нижний регистр, границы — всё, кроме букв и цифр.
fn words(s: &str) -> BTreeSet<String> {
    s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
}

/// Вендоры, которых называют слова строк.
pub(crate) fn vendors_of(strings: &[&str]) -> Vec<GpuVendor> {
    let all: BTreeSet<String> = strings.iter().flat_map(|s| words(s)).collect();
    [
        (GpuVendor::Nvidia, ["nvidia", "geforce", "quadro"].as_slice()),
        (GpuVendor::Amd, ["amd", "radeon", "ati"].as_slice()),
        (GpuVendor::Intel, ["intel"].as_slice()),
    ]
    .into_iter()
    .filter(|(_, names)| names.iter().any(|n| all.contains(*n)))
    .map(|(v, _)| v)
    .collect()
}

/// Номер модели — первая серия из трёх и более цифр; PCI id (`0x…`) номером не бывает.
fn number(s: &str) -> Option<u32> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.starts_with("0x"))
        .flat_map(|w| w.split(|c: char| !c.is_ascii_digit()))
        .find(|d| d.len() >= 3)
        .and_then(|d| d.parse().ok())
}

/// Ближайшая модель вендора: та же строка, тот же PCI id, затем больше общих слов, меньше лишних у модели, ближе
/// номер; при равенстве — порядок каталога.
fn nearest(vendor: &str, renderer: &str) -> Result<&'static GpuModel, String> {
    let named = vendors_of(&[vendor, renderer]);
    let [v] = named[..] else {
        let why = if named.is_empty() { "name no known GPU vendor" } else { "name different GPU vendors" };
        return Err(format!("gpu.custom: the strings {why}; give based_on, an id of a catalog model"));
    };
    let models = || catalog::gpu_models().iter().filter(move |m| m.vendor == v);
    let mine = words(renderer);
    let pci = mine.iter().find_map(|w| u32::from_str_radix(w.strip_prefix("0x")?, 16).ok());
    let wanted = number(renderer);
    let found = models()
        .find(|m| m.unmasked_renderer().as_deref() == Some(renderer))
        .or_else(|| models().find(|m| pci.is_some() && m.device_id() == pci))
        .or_else(|| {
            models().min_by_key(|m| {
                let its = words(&m.adapter);
                let common = its.intersection(&mine).count();
                let gap = wanted.zip(number(&m.adapter)).map_or(u32::MAX, |(a, b)| a.abs_diff(b));
                (Reverse(common), its.len() - common, gap)
            })
        })
        .ok_or("catalog: vendor has no models")?;
    if !r#gen::generable(found) {
        return Err(format!(
            "gpu.custom: the nearest catalog model is {}, there is no captured snapshot of its generation; give based_on, \
             an id of another catalog model",
            found.id
        ));
    }
    Ok(found)
}

/// Чего каталог о модели `id` не подтвердил съёмом; `None` — подтверждено всё.
fn unverified(id: &str) -> Option<String> {
    let model = catalog::gpu_models().iter().find(|m| m.id == id)?;
    let snapshot = short::model_snapshots(&model.unmasked_renderer()?).next()?.ok()?;
    let fields = rules::not_captured(&snapshot);
    if fields.is_empty() {
        return None;
    }
    let derived = catalog::vendor(model.vendor).is_some_and(|v| v.derive.is_some());
    let why = if derived { ", its values are derived from a card of another vendor" } else { "" };
    Some(format!("there is no capture of {id}{why}; not verified: {}", fields.join(", ")))
}

/// Выбор модели и чего о ней не подтверждено — строками для пользователя.
pub(crate) fn notes(mark: &GpuCustom) -> Vec<String> {
    let chosen = match mark.chosen {
        Chosen::Given => "given",
        Chosen::Nearest => "nearest",
    };
    let first = format!("based on {} ({chosen})", mark.based_on);
    std::iter::once(first).chain(unverified(&mark.based_on)).collect()
}

/// Строки `profile show` о своей карте; пусто — карта не своя.
pub fn describe(p: &Profile) -> Vec<String> {
    let Some(mark) = &p.meta.gpu_custom else { return Vec::new() };
    let class = p.gpu_class.as_ref().map_or("none", |c| c.name.as_str());
    let first = format!("custom: the strings are yours, drawn as class {class}, other values of {}", mark.based_on.escape_debug());
    std::iter::once(first).chain(unverified(&mark.based_on)).collect()
}

/// Правило `gpu-custom`: строки карты называют вендора модели, от которой взяты остальные значения.
pub(crate) fn lint_strings(p: &Profile) -> Result<(), String> {
    let Some(mark) = &p.meta.gpu_custom else { return Ok(()) };
    let id = &mark.based_on;
    let model = catalog::gpu_models()
        .iter()
        .find(|m| m.id == *id)
        .ok_or_else(|| format!("meta.gpu_custom.based_on = `{}`: the model is not in the catalog", id.escape_debug()))?;
    let strings = [&p.gpu.unmasked_vendor, &p.gpu.unmasked_renderer].map(|s| s.as_deref().unwrap_or_default());
    if vendors_of(&strings) == [model.vendor] {
        return Ok(());
    }
    Err(format!(
        "gpu.unmasked_vendor = `{}`, gpu.unmasked_renderer = `{}`: the other GPU values are those of {id}, a card of another vendor",
        strings[0].escape_debug(),
        strings[1].escape_debug()
    ))
}

/// Правило `gpu-class`: снимок WebGL снят со SwiftShader, а ни строка, ни класс этого не говорят — такой контекст
/// движок не создаст.
pub(crate) fn lint_class(p: &Profile) -> Result<(), String> {
    if p.gpu_class.is_some() || p.gpu.unmasked_renderer.as_deref().is_none_or(is_swiftshader) {
        return Ok(());
    }
    let snapshot = [&p.gpu.webgl, &p.gpu.webgl2].into_iter().flatten().any(|c| {
        let has = |k: &str, v: Value| c.params.get(k) == Some(&v);
        c.params.get("UNMASKED_RENDERER_WEBGL").and_then(Value::as_str).is_some_and(is_swiftshader)
            || (has("MAX_TEXTURE_SIZE", 8192.into())
                && has("ALIASED_POINT_SIZE_RANGE", serde_json::json!([1, 1023]))
                && has("MAX_VARYING_VECTORS", 31.into()))
    });
    match snapshot {
        true => Err("gpu.webgl is a snapshot of SwiftShader, gpu.unmasked_renderer names another device: set gpu_class.name=swiftshader".into()),
        false => Ok(()),
    }
}
