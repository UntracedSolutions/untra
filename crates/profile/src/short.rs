//! Короткий файл профиля (ADR 138): зерно, модель GPU, машина, экран, язык, пояс и явные правки;
//! остальное — из каталога развёртки `catalog/expand-v<N>.json` той версии, что записана в файле.
//! Версии каталога не изменяются: другая развёртка — новая версия рядом со старой. Неизвестная версия —
//! ошибка загрузки, значения другой версии не подставляются. Полный файл (схема) читается как раньше.

use crate::catalog::GpuModel;
use crate::edit::inside;
use crate::types::{Battery, CanvasBackend, Generator, GpuClass, MachineClass, Source};
use crate::{Profile, SCHEMA_VERSION, derive, pack, ui_locale};
use serde::de::{MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

/// Версия каталога, с которой создаются новые профили.
pub const CATALOG_VERSION: u32 = 6;

/// Все версии каталога развёртки в программе: файл читается своей версией. Версия 2 — ответы Chrome о
/// HEVC Main 10 и RExt, Dolby Vision, xHE-AAC (`media.codecs`, `media.media_source_types`); прочее — как в 1. Версия 3 — `input.keyboard_layout`
/// и `features.battery` настольных машин, `navigator.js_heap_size_limit` при `device_memory` от 16; прочее — как в 2.
/// Версия 4 — предел кучи при `device_memory` 16 назван неподтверждённым, а правка памяти выводит его всегда
/// (`HEAP_FOLLOWS_MEMORY`); прочее — как в 3. Версия 5 — `theme_colors`; прочее — как в 4.
/// Версия 6 — `gpu.webgl2.internalformat_samples` у моделей NVIDIA; прочее — как в 5.
const CATALOGS: &[(u32, &str)] = &[
    (1, include_str!("../catalog/expand-v1.json")),
    (2, include_str!("../catalog/expand-v2.json")),
    (3, include_str!("../catalog/expand-v3.json")),
    (4, include_str!("../catalog/expand-v4.json")),
    (5, include_str!("../catalog/expand-v5.json")),
    (6, include_str!("../catalog/expand-v6.json")),
];

/// С этой версии каталога предел кучи выводится сразу после правки памяти: появляется, если его не было, и уступает
/// правке самого предела. Раньше — после всех правок и только там, где он уже есть.
const HEAP_FOLLOWS_MEMORY: u32 = 4;

/// Поля ввода схемы 4, не снятые с живой машины: значения черновика (`.gaps.txt`).
pub(crate) const INPUT_UNVERIFIED: [&str; 4] = [
    "input.pointer_device",
    "input.poll_hz",
    "input.double_click_interval_ms",
    "input.double_click_radius_px",
];

/// Короткий файл. Размеры экрана — как в полном профиле (CSS px).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShortFile {
    pub schema: u32,
    /// Версия Chrome каталога; расходится с каталогом — ошибка.
    pub chrome: String,
    pub catalog: u32,
    pub seed: u64,
    pub gpu: String,
    pub machine: Machine,
    pub screen: Screen,
    pub languages: Vec<String>,
    pub timezone: String,
    /// Явные правки: путь поля полного профиля → значение; `gpu` — id модели; `fonts.families` —
    /// список или `+имя`/`-имя` к списку каталога.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub edits: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Machine {
    pub class: MachineClass,
    pub hardware_concurrency: u32,
    pub device_memory: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Screen {
    pub width: u32,
    pub height: u32,
    pub device_pixel_ratio: f64,
    pub refresh_rate: f64,
}

/// Каталог развёртки одной версии (собирает `pack::build_catalog`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Expansion {
    catalog: u32,
    base: Value,
    snapshots: BTreeMap<String, Value>,
    vendors: BTreeMap<String, Vendor>,
    models: BTreeMap<String, Model>,
    classes: Vec<Class>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Vendor {
    /// Ключ `snapshots`; `None` — снимок основы.
    snapshot: Option<String>,
    gl_vendor: String,
    webgpu_vendor: String,
    gpu_class: String,
    /// Снимок выведен из чужого (Intel Gen12 LP из AMD).
    derived: bool,
    unverified: Vec<String>,
}

/// Модель GPU в каталоге развёртки.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Model {
    vendor: String,
    class: MachineClass,
    renderer: String,
    webgpu: Option<String>,
    /// Ядра — по семейству CPU модели, а не по классу машины.
    own_threads: bool,
    unverified: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Class {
    class: MachineClass,
    threads: Vec<(u32, Vec<String>)>,
    memory: Vec<(f64, Vec<String>)>,
    screens: Vec<ClassScreen>,
    unverified: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct ClassScreen {
    width: u32,
    height: u32,
    dpr: f64,
    refresh: Vec<u32>,
    unverified: Vec<String>,
}

impl Model {
    pub(crate) fn from_catalog(m: &GpuModel) -> Result<Self, String> {
        let vendor = serde_json::to_value(m.vendor).map_err(|e| e.to_string())?;
        Ok(Model {
            vendor: vendor.as_str().unwrap_or_default().to_string(),
            class: m.machine_class,
            renderer: m.unmasked_renderer().ok_or("catalog: invalid pci_device")?,
            webgpu: m.webgpu_architecture.clone(),
            own_threads: m.threads.is_some(),
            unverified: m.unverified_fields.clone(),
        })
    }
}

fn parse(version: u32, text: &str) -> Result<Expansion, String> {
    let e: Expansion = serde_json::from_str(text).map_err(|e| format!("catalog {version}: {e}"))?;
    if e.catalog != version {
        return Err(format!("catalog {version}: the file says {}", e.catalog));
    }
    Ok(e)
}

/// Каталог развёртки версии `version`; её нет в программе — ошибка.
fn expansion(version: u32) -> Result<&'static Expansion, String> {
    static PARSED: [OnceLock<Result<Expansion, String>>; CATALOGS.len()] =
        [const { OnceLock::new() }; CATALOGS.len()];
    match CATALOGS.iter().position(|(v, _)| *v == version) {
        Some(i) => PARSED[i]
            .get_or_init(|| parse(version, CATALOGS[i].1))
            .as_ref()
            .map_err(Clone::clone),
        None => Err(unknown_version(version, CATALOGS.iter().map(|(v, _)| *v))),
    }
}

fn unknown_version(version: u32, have: impl Iterator<Item = u32>) -> String {
    let have: Vec<String> = have.map(|v| v.to_string()).collect();
    format!(
        "catalog {version} is not in this program (it has {}): the profile is not opened with other data; use \
         the untra version that created it, or save its full form there with `untra profile expand`",
        have.join(", ")
    )
}

/// Модель каталога с её снимком: профиль основы, в котором верны разделы `gpu` и `media`.
pub(crate) struct ModelSnapshot {
    pub(crate) catalog: u32,
    pub(crate) model: &'static str,
    /// Неподтверждённые поля вендора и модели.
    pub(crate) unverified: Vec<&'static str>,
    pub(crate) profile: Profile,
}

/// Снимки модели с этой строкой `UNMASKED_RENDERER_WEBGL` по версиям каталога, от новой к старой; модели нет
/// ни в одной — пусто.
pub(crate) fn model_snapshots(renderer: &str) -> impl Iterator<Item = Result<ModelSnapshot, String>> {
    CATALOGS.iter().rev().filter_map(move |(v, _)| expansion(*v).and_then(|e| e.snapshot_of(renderer)).transpose())
}

/// Снимок и строки модели — в профиль: `UNMASKED_*` (типизированные и в снимках WebGL обоих контекстов),
/// архитектура WebGPU, класс растра вендора.
fn apply_model(p: &mut Profile, model: &Model, vendor: &Vendor) {
    p.gpu.unmasked_renderer = Some(model.renderer.clone());
    p.gpu.unmasked_vendor = Some(vendor.gl_vendor.clone());
    for ctx in [&mut p.gpu.webgl, &mut p.gpu.webgl2].into_iter().flatten() {
        ctx.params.insert(
            "UNMASKED_RENDERER_WEBGL".into(),
            Value::String(model.renderer.clone()),
        );
        ctx.params.insert(
            "UNMASKED_VENDOR_WEBGL".into(),
            Value::String(vendor.gl_vendor.clone()),
        );
    }
    // WebGPU: снимок вендора с архитектурой модели; у модели без архитектуры — не задан.
    p.gpu.webgpu = match &model.webgpu {
        Some(arch) => p.gpu.webgpu.take().map(|mut w| {
            let a = &mut w.adapters;
            for ad in [
                &mut a.default,
                &mut a.low_power,
                &mut a.high_performance,
                &mut a.compatibility,
            ]
            .into_iter()
            .flatten()
            {
                ad.info.architecture = arch.clone();
                if vendor.derived {
                    // Dawn PhysicalDeviceD3D12.cpp:706-710 (IsIntelGen12LP → D3D12RelaxMinSubgroupSizeTo8) и Adapter.cpp:151 (min = min(min, 8)); max 32 — не из кода (unverified).
                    // description/device Chrome обнуляет (снимки AMD и NVIDIA).
                    ad.info.vendor = vendor.webgpu_vendor.clone();
                    ad.info.subgroup_min_size = 8;
                    ad.info.subgroup_max_size = 32;
                    ad.info.device = String::new();
                    ad.info.description = String::new();
                }
            }
            w
        }),
        None => None,
    };
    p.gpu_class = Some(GpuClass::measured(&vendor.gpu_class, CanvasBackend::Graphite));
}

/// Модель `id` каталога версии `catalog` — вместо текущей карты; помечает неснятые поля модели и класса. `true` —
/// карта заменена целиком: снимок в профиле был не этого вендора (`Expansion::has_snapshot_of`).
pub(crate) fn replace_model(p: &mut Profile, id: &str, catalog: u32) -> Result<bool, String> {
    expansion(catalog)?.replace_model(p, id)
}

impl Expansion {
    fn model(&self, id: &str) -> Result<(&Model, &Vendor), String> {
        let m = self
            .models
            .get(id)
            .ok_or_else(|| format!("gpu: model `{id}` is not in catalog {}", self.catalog))?;
        let v = self
            .vendors
            .get(&m.vendor)
            .ok_or("catalog: model has no vendor")?;
        Ok((m, v))
    }

    /// Полный профиль снимка вендора, ещё со строками снятой модели.
    fn snapshot(&self, vendor: &Vendor) -> Result<Profile, String> {
        let node = match &vendor.snapshot {
            None => &self.base,
            Some(k) => self
                .snapshots
                .get(k)
                .ok_or_else(|| format!("catalog: no snapshot `{k}`"))?,
        };
        serde_json::from_value(pack::unpack(&self.base, node)?).map_err(|e| format!("catalog: {e}"))
    }

    /// Снимок вендора со строками модели.
    fn dressed(&self, model: &Model, vendor: &Vendor) -> Result<Profile, String> {
        let mut p = self.snapshot(vendor)?;
        apply_model(&mut p, model, vendor);
        Ok(p)
    }

    fn snapshot_of(&'static self, renderer: &str) -> Result<Option<ModelSnapshot>, String> {
        let Some(id) = self.models.iter().find(|(_, m)| m.renderer == renderer).map(|(id, _)| id) else {
            return Ok(None);
        };
        let (model, vendor) = self.model(id)?;
        let profile = self.dressed(model, vendor)?;
        let unverified = vendor.unverified.iter().chain(&model.unverified).map(String::as_str).collect();
        Ok(Some(ModelSnapshot { catalog: self.catalog, model: id, unverified, profile }))
    }

    fn class(&self, c: MachineClass) -> Option<&Class> {
        self.classes.iter().find(|x| x.class == c)
    }

    /// Батарея класса: настольная машина отвечает как основа, у ноутбука заряд свой — поля нет.
    fn battery(&self, c: MachineClass) -> Result<Option<Battery>, String> {
        match self.base.pointer("/features/battery") {
            Some(b) if c == MachineClass::Desktop => {
                Battery::deserialize(b).map(Some).map_err(|e| format!("catalog: features.battery: {e}"))
            }
            _ => Ok(None),
        }
    }

    fn model_of(&self, p: &Profile) -> Option<&Model> {
        let renderer = p.gpu.unmasked_renderer.as_ref();
        self.models.values().find(|m| Some(&m.renderer) == renderer)
    }

    /// Снимок в профиле — того же вендора, что у модели `m`: по строке рендерера, а чтобы вписанная рукой строка чужим
    /// снимком не распорядилась — ещё и по модели генератора, без него — по `unmasked_vendor` и вендору адаптера WebGPU.
    fn has_snapshot_of(&self, p: &Profile, m: &Model, v: &Vendor) -> bool {
        self.model_of(p).is_some_and(|x| x.vendor == m.vendor)
            && match &p.meta.generator {
                Some(g) => self.models.get(&g.gpu_model).is_some_and(|x| x.vendor == m.vendor),
                None => {
                    let adapter = p.gpu.webgpu.as_ref().and_then(|w| w.adapters.default.as_ref());
                    p.gpu.unmasked_vendor.as_ref() == Some(&v.gl_vendor) && adapter.is_none_or(|a| a.info.vendor == v.webgpu_vendor)
                }
            }
    }

    /// Снимки вендоров различаются только разделом `gpu` и двумя полями `media`: при смене вендора они берутся из
    /// каталога целиком, прочее в профиле — пользователя.
    fn replace_model(&self, p: &mut Profile, id: &str) -> Result<bool, String> {
        let (m, v) = self.model(id)?;
        // Строки своей карты о снимке в профиле не говорят ничего.
        let custom = p.meta.gpu_custom.take().is_some();
        let whole = custom || !self.has_snapshot_of(p, m, v);
        let named = self.model_of(p).filter(|_| !custom).map(|x| x.class);
        let old = named.or(p.meta.generator.as_ref().map(|g| g.machine_class));
        if whole {
            let new = self.snapshot(v)?;
            p.gpu = new.gpu;
            p.media.codecs = new.media.codecs;
            let old = std::mem::replace(&mut p.media.media_source_types, new.media.media_source_types);
            // Как в `edit::apply`: тип, вернувшийся в список, больше не отвергнут.
            let types = &p.media.media_source_types;
            p.media.media_source_refused.retain(|t| old.contains(t) || !types.contains(t));
        }
        apply_model(p, m, v);
        // Ответ, который отличается от ответа прежнего класса, записал пользователь (или его сняли) — он остаётся.
        if let Some(old) = old.filter(|c| *c != m.class)
            && p.features.battery == self.battery(old)?
        {
            p.features.battery = self.battery(m.class)?;
        }
        if let Some(g) = &mut p.meta.generator {
            g.gpu_model = id.to_string();
            g.machine_class = m.class;
            if whole {
                // Пометки языка от карты не зависят, остальные — по новой карте.
                g.unverified.retain(|f| f.starts_with("locale."));
                let (s, n) = (&p.screen, &p.navigator);
                let machine = Machine { class: m.class, hardware_concurrency: n.hardware_concurrency, device_memory: n.device_memory };
                let screen = Screen {
                    width: s.width,
                    height: s.height,
                    device_pixel_ratio: s.device_pixel_ratio,
                    refresh_rate: s.refresh_rate.unwrap_or_default(),
                };
                g.unverified.extend(self.unverified(&machine, &screen, m, v));
            } else {
                g.unverified.extend(m.unverified.iter().cloned());
                if let Some(c) = self.class(m.class) {
                    g.unverified.extend(c.unverified.iter().cloned());
                }
                g.unverified.extend(INPUT_UNVERIFIED.map(String::from));
            }
            g.unverified.sort();
            g.unverified.dedup();
        }
        Ok(whole)
    }

    /// Поля, значения которых не подтверждены снятием, — по записям каталога для этой машины (без языка).
    fn unverified(&self, machine: &Machine, s: &Screen, m: &Model, v: &Vendor) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut add = |x: &[String]| out.extend(x.iter().cloned());
        add(&v.unverified);
        add(&m.unverified);
        if let Some(c) = self.class(m.class) {
            add(&c.unverified);
            let threads = c.threads.iter().find(|t| t.0 == machine.hardware_concurrency);
            if let (false, Some(t)) = (m.own_threads, threads) {
                add(&t.1);
            }
            if let Some(x) = c.memory.iter().find(|x| x.0 == machine.device_memory) {
                add(&x.1);
            }
            if let Some(x) = c.screens.iter().find(|x| {
                (x.width, x.height, x.dpr) == (s.width, s.height, s.device_pixel_ratio)
                    && x.refresh.iter().any(|hz| f64::from(*hz) == s.refresh_rate)
            }) {
                add(&x.unverified);
            }
        }
        add(&INPUT_UNVERIFIED.map(String::from));
        out
    }

    /// Профиль без правок `edits`, кроме модели GPU (`edits.gpu`).
    fn facts(&self, f: &ShortFile) -> Result<Profile, String> {
        let (model, vendor) = self.model(&f.gpu)?;
        if model.class != f.machine.class {
            return Err(format!("machine.class: model `{}` is of the other class", f.gpu));
        }
        let mut p = self.snapshot(vendor)?;
        if p.meta.chrome_version != f.chrome {
            return Err(format!(
                "chrome {}: catalog {} describes Chrome {}",
                f.chrome, f.catalog, p.meta.chrome_version
            ));
        }
        apply_model(&mut p, model, vendor);
        p.navigator.hardware_concurrency = f.machine.hardware_concurrency;
        p.navigator.device_memory = f.machine.device_memory;
        // Каталоги 1 и 2 предела кучи не знают: их файлы разворачиваются как прежде.
        p.navigator.js_heap_size_limit =
            p.navigator.js_heap_size_limit.and_then(|_| derive::js_heap_size_limit(f.machine.device_memory));
        put_screen(&mut p, &f.screen)?;
        p.features.battery = self.battery(model.class)?;

        let mut unverified = self.unverified(&f.machine, &f.screen, model, vendor);
        if f.languages != p.locale.languages {
            // Календарь и система счисления Intl — из основы; CLDR для других языков в проекте нет.
            unverified.extend(["locale.calendar".into(), "locale.numbering_system".into()]);
            put_languages(&mut p, &f.languages)?;
        }
        unverified.sort();
        unverified.dedup();
        p.locale.timezone = f.timezone.clone();
        p.meta.id = format!("windows-x64-chrome-{}-gen-{:016x}", f.chrome, f.seed);
        p.meta.source = Source::Generator;
        p.meta.generator = Some(Generator {
            seed: f.seed,
            gpu_model: f.gpu.clone(),
            machine_class: model.class,
            unverified,
        });
        if let Some(id) = f.edits.get("gpu") {
            let id = id.as_str().ok_or("edits.gpu: a catalog model id expected")?;
            self.replace_model(&mut p, id)?;
        }
        Ok(p)
    }

    fn expand(&self, f: &ShortFile) -> Result<Value, String> {
        if f.schema != SCHEMA_VERSION {
            return Err(format!("schema = {}, supported: {SCHEMA_VERSION}", f.schema));
        }
        let mut v = serde_json::to_value(self.facts(f)?).map_err(|e| e.to_string())?;
        // Язык раньше остальных: выведенное из него могло быть правлено отдельно.
        if let Some(l) = f.edits.get("locale.languages") {
            put_edit(&mut v, "locale.languages", l)?;
            crate::edit::derive_from_languages(&mut v);
        }
        let memory = f.edits.get("navigator.device_memory");
        if let Some(m) = memory.filter(|_| f.heap_follows_memory()) {
            put_edit(&mut v, "navigator.device_memory", m)?;
            crate::edit::derive_from_memory(&mut v, true);
        }
        for (key, value) in f.edits.iter().filter(|(k, _)| !matches!(k.as_str(), "gpu" | "locale.languages")) {
            put_edit(&mut v, key, value)?;
        }
        if memory.is_some() && !f.heap_follows_memory() {
            crate::edit::derive_from_memory(&mut v, false);
        }
        Ok(v)
    }
}

fn put_languages(p: &mut Profile, langs: &[String]) -> Result<(), String> {
    let first = langs.first().ok_or("languages: empty language list")?;
    p.locale.ui = ui_locale::ui_locale(first);
    p.locale.languages = langs.to_vec();
    p.net.accept_language = derive::accept_language(langs);
    Ok(())
}

/// Экран и окно: панель задач, рамка и положение окна — как у основы (эталон, DPR 1).
fn put_screen(p: &mut Profile, f: &Screen) -> Result<(), String> {
    let small = || format!("screen {}x{}: too small for the window", f.width, f.height);
    let base = p.screen.clone();
    let taskbar = base.height - base.avail_height;
    let (frame_w, frame_h) = (
        base.window.outer_width - base.window.inner_width,
        base.window.outer_height - base.window.inner_height,
    );
    let s = &mut p.screen;
    s.width = f.width;
    s.height = f.height;
    s.avail_width = f.width;
    s.avail_height = f.height.checked_sub(taskbar).ok_or_else(small)?;
    s.device_pixel_ratio = f.device_pixel_ratio;
    s.refresh_rate = Some(f.refresh_rate);
    let room_w = s
        .avail_width
        .saturating_sub(base.window.screen_x.max(0) as u32);
    let room_h = s
        .avail_height
        .saturating_sub(base.window.screen_y.max(0) as u32);
    s.window.outer_width = base.window.outer_width.min(room_w);
    s.window.outer_height = base.window.outer_height.min(room_h);
    s.window.inner_width = s.window.outer_width.checked_sub(frame_w).ok_or_else(small)?;
    s.window.inner_height = s.window.outer_height.checked_sub(frame_h).ok_or_else(small)?;
    Ok(())
}

fn put_edit(v: &mut Value, key: &str, value: &Value) -> Result<(), String> {
    let ptr = pointer(key);
    let value = match (key, value.as_array().and_then(|a| delta(a))) {
        ("fonts.families", Some(d)) => {
            let mut cur = strings(v.pointer(&ptr));
            for (add, name) in d {
                cur.retain(|f| f != name);
                if add {
                    cur.push(name.to_string());
                }
            }
            cur.sort();
            cur.into()
        }
        _ => value.clone(),
    };
    pack::put(v, &ptr, Some(value)).map_err(|e| format!("edits.{key}: {e}"))
}

/// Путь поля через точку по указателю JSON. Имя с точкой так не записать: тогда это путь раздела с ним.
pub(crate) fn path_of(ptr: &str) -> String {
    let parts: Vec<&str> = ptr.split('/').skip(1).take_while(|p| !p.contains('.')).collect();
    parts.join(".")
}

pub(crate) fn pointer(key: &str) -> String {
    key.split('.').fold(String::new(), |p, k| p + "/" + k)
}

pub(crate) fn strings(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|x| x.as_str().map(str::to_string))
        .collect()
}

/// Список целиком из `+имя`/`-имя`.
fn delta(a: &[Value]) -> Option<Vec<(bool, &str)>> {
    if a.is_empty() {
        return None;
    }
    a.iter()
        .map(|x| {
            let s = x.as_str()?;
            s.strip_prefix('+')
                .map(|n| (true, n))
                .or_else(|| s.strip_prefix('-').map(|n| (false, n)))
        })
        .collect()
}

/// Короткий ли это файл: этих ключей у полного профиля нет. Без `catalog` — тоже короткий, но с ошибкой.
pub(crate) fn is_short(v: &Value) -> bool {
    ["catalog", "seed", "machine", "edits"].iter().any(|k| v.get(k).is_some())
}

/// Разбор короткого файла; `None` — файл полный (или не JSON).
pub fn parse_file(text: &str) -> Option<Result<ShortFile, String>> {
    let v: Value = serde_json::from_str(text).ok()?;
    is_short(&v).then(|| from_value(text, &v))
}

/// Короткий файл из `text`, уже разобранного в `v`. Версия каталога сверяется раньше формы: у более новой
/// версии форма могла измениться.
pub(crate) fn from_value(text: &str, v: &Value) -> Result<ShortFile, String> {
    let catalog = v
        .get("catalog")
        .ok_or("short profile: no `catalog`, the version of the catalog it was created with")?;
    if let Some(n) = catalog.as_u64() {
        expansion(u32::try_from(n).map_err(|e| format!("catalog {n}: {e}"))?)?;
    }
    let bad = |e: serde_json::Error| format!("short profile: {e}");
    serde_json::from_str::<UniqueKeys>(text).map_err(bad)?;
    ShortFile::deserialize(v).map_err(bad)
}

/// JSON без повторов ключей на любой вложенности: `Value` молча берёт последний.
struct UniqueKeys;

impl<'de> Deserialize<'de> for UniqueKeys {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(UniqueKeys)
    }
}

impl<'de> Visitor<'de> for UniqueKeys {
    type Value = Self;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_bool<E>(self, _: bool) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_i64<E>(self, _: i64) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_u64<E>(self, _: u64) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_f64<E>(self, _: f64) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_str<E>(self, _: &str) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_unit<E>(self) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<Self, A::Error> {
        while a.next_element::<UniqueKeys>()?.is_some() {}
        Ok(self)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> Result<Self, A::Error> {
        let mut seen = BTreeSet::new();
        while let Some(key) = a.next_key::<String>()? {
            if seen.contains(&key) {
                return Err(serde::de::Error::custom(format!("duplicate key `{key}`")));
            }
            seen.insert(key);
            a.next_value::<UniqueKeys>()?;
        }
        Ok(self)
    }
}

impl ShortFile {
    /// Полный профиль (JSON) данными каталога своей версии.
    pub fn expand(&self) -> Result<Value, String> {
        expansion(self.catalog)?.expand(self)
    }

    /// Факты полного профиля генератора; `None` — профиль не из генератора.
    fn facts_of(p: &Profile) -> Option<Self> {
        let g = p.meta.generator.as_ref()?;
        Some(ShortFile {
            schema: p.schema,
            chrome: p.meta.chrome_version.clone(),
            catalog: CATALOG_VERSION,
            seed: g.seed,
            gpu: g.gpu_model.clone(),
            machine: Machine {
                class: g.machine_class,
                hardware_concurrency: p.navigator.hardware_concurrency,
                device_memory: p.navigator.device_memory,
            },
            screen: Screen {
                width: p.screen.width,
                height: p.screen.height,
                device_pixel_ratio: p.screen.device_pixel_ratio,
                refresh_rate: p.screen.refresh_rate?,
            },
            languages: p.locale.languages.clone(),
            timezone: p.locale.timezone.clone(),
            edits: BTreeMap::new(),
        })
    }

    /// Короткая запись профиля генератора. Чего нет в фактах — правкой; развёртка сверяется с `p`.
    pub fn of(p: &Profile) -> Result<Self, String> {
        let mut f = Self::facts_of(p).ok_or("the profile was not created by the generator")?;
        let want = serde_json::to_value(p).map_err(|e| e.to_string())?;
        for (ptr, v) in pack::diff(&f.expand()?, &want) {
            let v = v.ok_or_else(|| format!("`{ptr}` cannot be left out of a short profile"))?;
            f.edits.insert(ptr.trim_start_matches('/').replace('/', "."), v);
        }
        if f.expand()? != want {
            return Err("the short profile does not expand to the same values".into());
        }
        Ok(f)
    }

    pub(crate) fn heap_follows_memory(&self) -> bool {
        self.catalog >= HEAP_FOLLOWS_MEMORY
    }

    /// Записывает правку: значение `key` из правленого полного профиля `full`. Раздел, записанный правкой целиком,
    /// и остаётся целым.
    pub(crate) fn record(&mut self, key: &str, full: &Value) -> Result<(), String> {
        let section = self.edits.keys().find(|k| *k != "gpu" && inside(key, k)).cloned();
        let key = section.as_deref().unwrap_or(key);
        self.edits.retain(|k, _| !inside(k, key));
        self.record_field(key, full)?;
        // Выведенное из правленого поля, но заданное и отдельно, — своей правкой.
        self.settle(&self.expand()?, full)
    }

    /// Чем развёртка `have` отличается от `full` — правками.
    fn settle(&mut self, have: &Value, full: &Value) -> Result<(), String> {
        for (ptr, value) in pack::diff(have, full) {
            // Убрать ключ правкой нельзя: тогда раздел записывается целиком.
            let up = ptr.rsplit_once('/').map_or("", |(up, _)| up);
            let at = path_of(if value.is_some() { &ptr } else { up });
            let value = full.pointer(&pointer(&at)).filter(|_| !at.is_empty());
            let value = value.ok_or_else(|| format!("`{ptr}` cannot be recorded"))?.clone();
            self.edits.insert(at, value);
        }
        Ok(())
    }

    fn record_field(&mut self, key: &str, full: &Value) -> Result<(), String> {
        let ptr = pointer(key);
        self.edits.remove(key);
        // Опустевшее необязательное поле: правки больше нет.
        let Some(mut value) = full.pointer(&ptr).cloned() else { return Ok(()) };
        for (_, targets) in crate::edit::DERIVED.iter().filter(|(source, _)| *source == key) {
            targets.iter().for_each(|t| drop(self.edits.remove(*t)));
        }
        if key == "fonts.families" {
            let (old, new) = (strings(self.expand()?.pointer(&ptr)), strings(Some(&value)));
            let minus = old.iter().filter(|f| !new.contains(f)).map(|f| format!("-{f}"));
            let plus = new.iter().filter(|f| !old.contains(f)).map(|f| format!("+{f}"));
            let short: Vec<String> = minus.chain(plus).collect();
            if short.is_empty() && old == new {
                return Ok(());
            }
            if new.is_sorted() && !short.is_empty() {
                value = short.into();
            }
        }
        self.edits.insert(key.to_string(), value);
        Ok(())
    }

    /// Версия каталога для карты `id`. Вендор другой, чем у файла, — новейшая: в снимке AMD версии 1 стоят кодеки
    /// NVIDIA; расхождение с версией файла ложится в `edits`.
    pub(crate) fn gpu_catalog(&self, id: &str) -> Result<u32, String> {
        let e = expansion(self.catalog)?;
        let of = |id: &str| e.models.get(id).map(|m| &m.vendor);
        Ok(if of(id) == of(&self.gpu) { self.catalog } else { CATALOG_VERSION })
    }

    /// Развёртка в том виде, в каком её пишет `Profile`: в `edits` значение может быть записано иначе (`16` вместо
    /// `16.0`, лишний `null`).
    fn expand_typed(&self) -> Result<Value, String> {
        let p: Profile = serde_json::from_value(self.expand()?).map_err(|e| format!("short profile: {e}"))?;
        serde_json::to_value(p).map_err(|e| e.to_string())
    }

    /// Записывает смену модели GPU: `full` — профиль с моделью `id`. Правки, которые перекрыли бы её, снимаются;
    /// возвращаются те, чьё значение при этом пропало. Чего каталог файла не даёт, записывается правками.
    pub(crate) fn record_gpu(&mut self, id: &str, full: &Profile) -> Result<Vec<(String, Value)>, String> {
        let want = serde_json::to_value(full).map_err(|e| e.to_string())?;
        // Правки, которыми записан сам новейший каталог, пользователь не делал.
        let old = self.edits.get("gpu").and_then(Value::as_str).unwrap_or(&self.gpu);
        let newest = expansion(CATALOG_VERSION)?;
        let (model, vendor) = newest.model(old)?;
        let known = serde_json::to_value(newest.dressed(model, vendor)?).map_err(|e| e.to_string())?;

        self.edits.insert("gpu".into(), id.into());
        self.edits.remove("meta.generator.unverified");
        let mut dropped = Vec::new();
        for (ptr, _) in pack::diff(&self.expand_typed()?, &want) {
            let field = ptr.trim_start_matches('/').replace('/', ".");
            // `edits.gpu` — id модели, а не раздел.
            let over = |k: &String| k != "gpu" && (*k == field || inside(&field, k) || inside(k, &field));
            let keys: Vec<String> = self.edits.keys().filter(|k| over(k)).cloned().collect();
            for key in keys {
                let at = pointer(&key);
                if let Some(v) = self.edits.remove(&key).filter(|v| ![known.pointer(&at), want.pointer(&at)].contains(&Some(v))) {
                    dropped.push((key, v));
                }
            }
        }
        self.settle(&self.expand_typed()?, &want)?;
        if self.expand_typed()? != want {
            return Err(format!("gpu: model `{id}` cannot be recorded in the short profile"));
        }
        Ok(dropped)
    }

    /// Текст файла: JSON с отступом 2 и переводом строки в конце.
    pub fn to_text(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self)
            .map(|s| s + "\n")
            .map_err(|e| e.to_string())
    }
}

/// Профиль по фактам `f` текущего каталога (генератор).
pub(crate) fn generated(f: &ShortFile) -> Result<Profile, String> {
    expansion(f.catalog)?.facts(f)
}

/// Версия Chrome и язык с поясом основы текущего каталога.
pub(crate) fn base_facts() -> Result<(String, Vec<String>, String), String> {
    let b = &expansion(CATALOG_VERSION)?.base;
    let s = |p: &str| {
        b.pointer(p)
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| format!("catalog: no `{p}`"))
    };
    Ok((
        s("/meta/chrome_version")?,
        strings(b.pointer("/locale/languages")),
        s("/locale/timezone")?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const V1: &str = CATALOGS[0].1;

    fn file() -> ShortFile {
        let p = crate::r#gen::generate(&crate::r#gen::Opts {
            seed: 11,
            gpu: crate::r#gen::GpuChoice::Any,
            lang: None,
            tz: None,
            screen: None,
            class: None,
        });
        ShortFile::of(&p.unwrap()).unwrap()
    }

    #[test]
    fn unpacked_base_is_the_shipped_example() {
        let e = expansion(CATALOG_VERSION).unwrap();
        let example: Value =
            serde_json::from_str(include_str!("../examples/windows-x64-chrome157.json")).unwrap();
        assert_eq!(pack::unpack(&e.base, &e.base).unwrap(), example);
    }

    /// Программа с новым каталогом: файл версии 1 развёрнут данными версии 1, файл версии 2 — своими.
    #[test]
    fn newer_catalog_does_not_change_an_existing_profile() {
        let v1 = parse(1, V1).unwrap();
        let mut next: Value = serde_json::from_str(V1).unwrap();
        next["catalog"] = 2.into();
        next["base"]["navigator"]["vendor"] = "New".into();
        let v2 = parse(2, &next.to_string()).unwrap();

        let mut old = file();
        old.catalog = 1;
        let mut new = old.clone();
        new.catalog = 2;
        assert_eq!(v1.facts(&old).unwrap().navigator.vendor, "Google Inc.");
        assert_eq!(v2.facts(&new).unwrap().navigator.vendor, "New");
        assert_eq!(old.expand().unwrap(), v1.expand(&old).unwrap(), "файл читается своей версией");
        assert!(parse(3, V1).is_err(), "номер внутри каталога обязан совпадать");
    }

    #[test]
    fn unknown_catalog_version_is_an_error_not_a_substitute() {
        let mut f = file();
        f.catalog = CATALOG_VERSION + 1;
        let e = f.expand().unwrap_err();
        assert!(e.contains("is not in this program") && e.contains("profile expand"), "{e}");
    }

    #[test]
    fn catalog_versions_are_unique_and_the_current_one_is_present() {
        for (i, (v, text)) in CATALOGS.iter().enumerate() {
            parse(*v, text).unwrap();
            assert!(CATALOGS[..i].iter().all(|(o, _)| o < v));
        }
        assert_eq!(CATALOGS.last().map(|(v, _)| *v), Some(CATALOG_VERSION));
    }
}
