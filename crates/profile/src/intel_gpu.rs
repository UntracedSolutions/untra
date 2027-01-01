// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78: gpu/config/gpu_util.cc (GetIntelGpuSeriesType :1004,
// GetIntelGpuGeneration :1114), gpu/config/device_perf_info.h:24 (IntelGpuGeneration),
// gpu/config/gpu_driver_bug_list.json (записи 132, 398), gpu/command_buffer/service/skia_utils.cc:145-155.

//! Поколение Intel GPU по PCI device id и правило MSAA Skia Graphite.

/// `IntelGpuSeriesType` (только серии, которые различает `GetIntelGpuGeneration`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Series {
    Broadwater,
    Eaglelake,
    Ironlake,
    Sandybridge,
    Baytrail,
    Ivybridge,
    Haswell,
    Cherrytrail,
    Broadwell,
    Apollolake,
    Skylake,
    Geminilake,
    Kabylake,
    Amberlake,
    Coffeelake,
    Whiskeylake,
    Cometlake,
    Cannonlake,
    Icelake,
    Elkhartlake,
    Jasperlake,
    Tigerlake,
    Rocketlake,
    Dg1,
    Alderlake,
    Alchemist,
    Raptorlake,
    Meteorlake,
    Arrowlake,
    Lunarlake,
    Battlemage,
    Pantherlake,
}

/// `GetIntelGpuSeriesType` для вендора 0x8086 (таблица по Mesa `i965_pci_ids.h`/`iris_pci_ids.h`).
fn series(device_id: u32) -> Option<Series> {
    use Series::*;
    let d = device_id;
    Some(match d & 0xFF00 {
        0x2900 => Broadwater,
        0x2A00 => match d {
            0x2A02 | 0x2A12 => Broadwater,
            0x2A42 => Eaglelake,
            _ => return None,
        },
        0x2E00 => Eaglelake,
        0x0000 => Ironlake,
        0x0100 => match d {
            0x0152 | 0x0156 | 0x015A | 0x0162 | 0x0166 | 0x016A => Ivybridge,
            0x0155 | 0x0157 => Baytrail,
            _ => Sandybridge,
        },
        0x0F00 => Baytrail,
        0x0A00 if d == 0x0A84 => Apollolake,
        0x0A00 | 0x0400 | 0x0C00 | 0x0D00 => Haswell,
        0x2200 => Cherrytrail,
        0x1600 => Broadwell,
        0x5A00 if d == 0x5A85 || d == 0x5A84 => Apollolake,
        0x5A00 => Cannonlake,
        0x1900 => Skylake,
        0x1A00 => Apollolake,
        0x3100 => Geminilake,
        0x5900 if d == 0x591C => Amberlake,
        0x5900 => Kabylake,
        0x8700 => match d {
            0x87C0 => Kabylake,
            0x87CA => Coffeelake,
            _ => return None,
        },
        0x3E00 => match d {
            0x3EA0..=0x3EA4 => Whiskeylake,
            _ => Coffeelake,
        },
        0x9B00 => Cometlake,
        0x8A00 => Icelake,
        0x4500 => Elkhartlake,
        0x4E00 => Jasperlake,
        0x9A00 => Tigerlake,
        0x4C00 => Rocketlake,
        0x4900 => Dg1,
        0x4600 => Alderlake,
        0x4F00 | 0x5600 => Alchemist,
        0xA700 => Raptorlake,
        0x7D00 | 0xB600 => match d {
            0x7D41 | 0x7D51 | 0x7D67 | 0x7DD1 | 0xB640 => Arrowlake,
            _ => Meteorlake,
        },
        0x6400 => Lunarlake,
        0xE200 => Battlemage,
        0xB000 => Pantherlake,
        _ => return None,
    })
}

/// `IntelGpuGeneration` числом: 4…11 — Gen4…Gen11, 12 — Xe, 13 — Xe2, 14 — Xe3, 1 — Intel неизвестного
/// поколения (`kUnknownIntel`).
pub fn generation(device_id: u32) -> u32 {
    use Series::*;
    match series(device_id) {
        Some(Broadwater | Eaglelake) => 4,
        Some(Ironlake) => 5,
        Some(Sandybridge) => 6,
        Some(Baytrail | Ivybridge | Haswell) => 7,
        Some(Cherrytrail | Broadwell) => 8,
        Some(
            Apollolake | Skylake | Geminilake | Kabylake | Amberlake | Coffeelake | Whiskeylake
            | Cometlake,
        ) => 9,
        Some(Cannonlake) => 10,
        Some(Icelake | Elkhartlake | Jasperlake) => 11,
        Some(
            Tigerlake | Rocketlake | Dg1 | Alderlake | Alchemist | Raptorlake | Meteorlake
            | Arrowlake,
        ) => 12,
        Some(Lunarlake | Battlemage) => 13,
        Some(Pantherlake) => 14,
        None => 1,
    }
}

/// Модель допускает снимок, выведенный из снимка AMD (`intel-from-amd`): Gen12 серии LP (Tiger/Alder/
/// Raptor Lake, Rocket Lake, DG1 — маска Dawn `gpu_info.json` «Gen 12 LP»: 0x46, 0x49, 0x4C, 0x9A, 0xA7).
/// У остальных поколений Dawn/ANGLE ветвятся иначе (subgroups, атомики), без замера они не выводятся.
pub fn derives_from_amd(device_id: u32) -> bool {
    generation(device_id) == 12 && matches!(device_id >> 8, 0x46 | 0x49 | 0x4C | 0x9A | 0xA7)
}

/// Graphite рисует без MSAA (`fInternalMultisampleCount = 1`): `msaa_is_slow` (запись 132, все Intel)
/// гасит MSAA только при выключенном `enable_msaa_on_newer_intel` (по умолчанию `true`,
/// gpu_finch_features.h:107), `msaa_is_slow_2` (запись 398: поколение < 11) — всегда. Неизвестное
/// поколение записи с `intel_gpu_generation` не срабатывают (gpu_control_list.cc:417).
pub fn graphite_single_sample_msaa(device_id: u32) -> bool {
    let g = generation(device_id);
    g > 1 && g < 11
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generations_follow_series_table() {
        // Особые id внутри маски и соседние с ними — по ветвям GetIntelGpuSeriesType.
        for (id, g) in [
            (0x2A42, 4),
            (0x2A22, 1),
            (0x0162, 7),
            (0x0157, 7),
            (0x0102, 6),
            (0x0A84, 9),
            (0x0A16, 7),
            (0x5A84, 9),
            (0x5A52, 10),
            (0x591C, 9),
            (0x87CA, 9),
            (0x87C1, 1),
            (0x3EA0, 9),
            (0x3E92, 9),
            (0x9BC5, 9),
            (0x8A52, 11),
            (0x9A49, 12),
            (0x4C8A, 12),
            (0x56A0, 12),
            (0xA7A0, 12),
            (0x7D41, 12),
            (0x7D55, 12),
            (0x64A0, 13),
            (0xE20B, 13),
            (0xB080, 14),
            (0x1234, 1),
        ] {
            assert_eq!(generation(id), g, "{id:#06x}");
        }
    }

    #[test]
    fn msaa_off_only_before_gen11() {
        assert!(graphite_single_sample_msaa(0x5917)); // Kaby Lake, Gen9
        assert!(graphite_single_sample_msaa(0x5A52)); // Cannon Lake, Gen10
        assert!(!graphite_single_sample_msaa(0x8A52)); // Ice Lake, Gen11
        assert!(!graphite_single_sample_msaa(0x9A49)); // Tiger Lake, Xe
        assert!(!graphite_single_sample_msaa(0x1234)); // неизвестное поколение
    }
}
