//! Каталог генератора (`catalog/*.json`): модели GPU, классы машин, допустимые ядра, память,
//! экраны и веса. У каждой записи — источник и дата; что источником не подтверждено, перечислено в
//! `unverified_fields` записи (пути полей профиля). Вес записи (`weight`) — доля из открытой статистики
//! (`source` её называет) или оценка (`estimate: true`).

use crate::types::MachineClass;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

const GPU_JSON: &str = include_str!("../catalog/gpu.json");
const MACHINES_JSON: &str = include_str!("../catalog/machines.json");

/// Вендор GPU каталога.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GpuVendor {
    Nvidia,
    Amd,
    Intel,
}

/// Вендор: токен ANGLE, PCI vendor id, класс растра canvas и вес среди вендоров.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Vendor {
    pub vendor: GpuVendor,
    /// Первая часть строки ANGLE и скобки `UNMASKED_VENDOR_WEBGL` (`NVIDIA`, `AMD`, `Intel`).
    pub angle: String,
    pub pci_vendor: String,
    /// `GPUAdapterInfo.vendor`.
    pub webgpu_vendor: String,
    /// `gpu_class.name` профиля.
    pub gpu_class: String,
    /// Снятый эталон снимка WebGL/WebGPU/медиа этого вендора (путь в репозитории); `None` — снимка нет,
    /// генерировать профиль с этим вендором нельзя.
    pub snapshot: Option<String>,
    /// Правило вывода снимка вендора из `snapshot` другого вендора (`intel-from-amd`, SPEC.md); `None` —
    /// `snapshot` снят на машине этого вендора.
    #[serde(default)]
    pub derive: Option<String>,
    pub weight: u32,
    /// Вес — оценка, а не доля из открытой статистики.
    pub estimate: bool,
    pub source: String,
    pub date: String,
    pub unverified: bool,
    pub unverified_fields: Vec<String>,
}

/// Значение с весом внутри записи модели (источник — у модели, `threads_source`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Share {
    pub value: u32,
    pub weight: u32,
}

/// Модель GPU.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GpuModel {
    pub id: String,
    pub vendor: GpuVendor,
    /// PCI device id, 4 шестнадцатеричные цифры (как в pci.ids).
    pub pci_device: String,
    /// Имя в pci.ids.
    pub pci_name: String,
    /// Описание адаптера DXGI — средняя часть строки ANGLE.
    pub adapter: String,
    pub machine_class: MachineClass,
    pub integrated: bool,
    /// `GPUAdapterInfo.architecture`; `null` — снимка WebGPU для вендора нет, `gpu.webgpu` не задаётся.
    pub webgpu_architecture: Option<String>,
    pub weight: u32,
    /// Вес модели и долей `threads` — оценка.
    pub estimate: bool,
    /// Потоки CPU, с которыми поставляется встроенный GPU; нет — из класса машины.
    #[serde(default)]
    pub threads: Option<Vec<Share>>,
    #[serde(default)]
    pub threads_source: Option<String>,
    /// Нижняя граница `navigator.device_memory` для модели (связь «видеокарта × ОЗУ»): оценка по классу
    /// модели, источник — `min_device_memory_source`.
    pub min_device_memory: f64,
    pub min_device_memory_source: String,
    pub source: String,
    pub date: String,
    pub unverified: bool,
    pub unverified_fields: Vec<String>,
}

/// Вариант значения класса машины.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choice<T> {
    pub value: T,
    pub weight: u32,
    pub estimate: bool,
    pub source: String,
    pub date: String,
    pub unverified: bool,
    pub unverified_fields: Vec<String>,
}

/// Экран: физическое разрешение, масштаб и частоты обновления.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScreenChoice {
    pub width: u32,
    pub height: u32,
    pub dpr: f64,
    pub refresh: Vec<u32>,
    pub weight: u32,
    pub estimate: bool,
    pub source: String,
    pub date: String,
    pub unverified: bool,
    pub unverified_fields: Vec<String>,
}

impl ScreenChoice {
    /// Размер в CSS-пикселях (`screen.width`, `screen.height`); каталог держит только делящиеся нацело.
    pub fn css_size(&self) -> (u32, u32) {
        (
            (self.width as f64 / self.dpr).round() as u32,
            (self.height as f64 / self.dpr).round() as u32,
        )
    }
}

/// Класс машины: допустимые ядра, память и экраны.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClassEntry {
    pub machine_class: MachineClass,
    pub hardware_concurrency: Vec<Choice<u32>>,
    pub device_memory: Vec<Choice<f64>>,
    pub screens: Vec<ScreenChoice>,
    pub source: String,
    pub date: String,
    pub unverified: bool,
    pub unverified_fields: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GpuFile {
    vendors: Vec<Vendor>,
    models: Vec<GpuModel>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct MachinesFile {
    classes: Vec<ClassEntry>,
}

struct Catalog {
    gpu: GpuFile,
    machines: MachinesFile,
}

fn get() -> &'static Catalog {
    static C: OnceLock<Catalog> = OnceLock::new();
    C.get_or_init(|| Catalog {
        // Каталог вшит в крейт; разбор проверяет тест `catalog_parses_and_every_entry_has_source`.
        gpu: serde_json::from_str(GPU_JSON).expect("catalog/gpu.json"),
        machines: serde_json::from_str(MACHINES_JSON).expect("catalog/machines.json"),
    })
}

/// Тексты файлов каталога (имя, JSON) — для проверки источников.
pub fn raw_files() -> [(&'static str, &'static str); 2] {
    [("gpu.json", GPU_JSON), ("machines.json", MACHINES_JSON)]
}

/// Все модели GPU каталога.
pub fn gpu_models() -> &'static [GpuModel] {
    &get().gpu.models
}

/// Вендоры каталога.
pub fn vendors() -> &'static [Vendor] {
    &get().gpu.vendors
}

/// Классы машин каталога.
pub fn machine_classes() -> &'static [ClassEntry] {
    &get().machines.classes
}

/// Запись вендора.
pub fn vendor(v: GpuVendor) -> Option<&'static Vendor> {
    vendors().iter().find(|x| x.vendor == v)
}

/// Запись класса машины.
pub fn machine_class(c: MachineClass) -> Option<&'static ClassEntry> {
    machine_classes().iter().find(|x| x.machine_class == c)
}

impl GpuModel {
    /// PCI device id числом; `None` — запись не из 4 шестнадцатеричных цифр.
    pub fn device_id(&self) -> Option<u32> {
        if self.pci_device.len() != 4 {
            return None;
        }
        u32::from_str_radix(&self.pci_device, 16).ok()
    }

    /// `UNMASKED_RENDERER_WEBGL` Chrome 157 Windows (ANGLE D3D11): `ANGLE (<вендор>, <адаптер>
    /// (0x<device:08X>) Direct3D11 vs_5_0 ps_5_0, D3D11)`. Форма — из эталонов NVIDIA и AMD
    /// (`reference/windows-x64/chrome-157.0.8103.78`, `values.json` и `gpu/amd-graphite/meta.json`) и
    /// разбора `content/test/gpu/gpu_tests/gpu_helper.py:95` (исходников ANGLE в `refs` нет).
    pub fn unmasked_renderer(&self) -> Option<String> {
        let v = vendor(self.vendor)?;
        Some(format!(
            "ANGLE ({}, {} (0x{:08X}) Direct3D11 vs_5_0 ps_5_0, D3D11)",
            v.angle,
            self.adapter,
            self.device_id()?
        ))
    }

    /// Skia Graphite этой модели рисует без MSAA (`msaa_is_slow`, Chromium `skia_utils.cc:145-155`): только
    /// Intel поколения < 11 (запись 398 `gpu_driver_bug_list.json`); у Intel Xe и новее, NVIDIA и AMD —
    /// нет. Выведено из исходника, на машине Intel не измерено (`unverified`).
    pub fn graphite_single_sample_msaa(&self) -> bool {
        self.vendor == GpuVendor::Intel
            && self
                .device_id()
                .is_some_and(crate::intel_gpu::graphite_single_sample_msaa)
    }

    /// `UNMASKED_VENDOR_WEBGL`: `Google Inc. (<вендор>)`.
    pub fn unmasked_vendor(&self) -> Option<String> {
        vendor(self.vendor).map(|v| format!("Google Inc. ({})", v.angle))
    }
}

/// Модель каталога по строке `UNMASKED_RENDERER_WEBGL`; `None` — модели в каталоге нет.
pub fn model_by_renderer(renderer: &str) -> Option<&'static GpuModel> {
    gpu_models()
        .iter()
        .find(|m| m.unmasked_renderer().as_deref() == Some(renderer))
}
