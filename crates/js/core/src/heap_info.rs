//! Размеры кучи V8 для `performance.memory` (перенос Blink 157
//! `core/timing/memory_info.cc`): настоящая статистика изолята, частота обновления и
//! округление до ступеней. Предел кучи — свойство машины, на которой идёт Chrome, а не
//! нашего изолята, поэтому его передаёт вызывающий.

use crate::{Scope, event_loop};
use std::time::Duration;

/// Blink `MemoryInfo::Precision`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HeapPrecision {
    /// Точные значения, обновление не чаще раза в 50 мс.
    Precise,
    /// Значения по ступеням ([`quantize`]), обновление не чаще раза в 20 минут.
    Bucketized,
}

/// Blink `HeapInfo`, байты.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct HeapInfo {
    pub used: u64,
    pub total: u64,
    pub limit: u64,
}

/// Blink `HeapSizeCache` — один на поток, то есть на изолят, для обеих точностей: чтение в
/// пределах срока отдаёт значения прошлого обновления, какой бы точности оно ни было.
struct HeapSizeCache {
    updated: Duration,
    info: HeapInfo,
}

/// Размеры кучи изолята с пределом `limit`, как их видит страница.
pub fn heap_info(cx: &mut Scope<'_, '_>, limit: u64, precision: HeapPrecision) -> HeapInfo {
    let now = event_loop::now(cx);
    let allowed = match precision {
        HeapPrecision::Precise => Duration::from_millis(50),
        HeapPrecision::Bucketized => Duration::from_secs(20 * 60),
    };
    let s = cx.pin();
    if let Some(c) = s.get_slot::<HeapSizeCache>()
        && now.saturating_sub(c.updated) < allowed
    {
        return c.info;
    }
    let h = s.get_heap_statistics();
    let external = h.external_memory();
    let bytes = |n: usize| u64::try_from(n).expect("размер кучи");
    let mut info = HeapInfo {
        used: bytes(h.used_heap_size() + external),
        total: bytes(h.total_physical_size() + external),
        limit,
    };
    if precision == HeapPrecision::Bucketized {
        info = HeapInfo { used: quantize(info.used), total: quantize(info.total), limit: quantize(info.limit) };
    }
    s.set_slot(HeapSizeCache { updated: now, info });
    info
}

/// Blink `QuantizeMemorySize`: наименьшая из 100 ступеней не меньше `size`, больше последней —
/// последняя. Ступени — от 10 млн до 4 млрд в геометрической прогрессии, три значащие цифры.
fn quantize(size: u64) -> u64 {
    const BUCKETS: u32 = 100;
    let mut next = 10_000_000.0f32;
    let scale = ((4_000_000_000.0f32 / next).ln() / BUCKETS as f32).exp();
    let mut power = 100_000_000u64;
    let mut bucket = 0;
    for _ in 0..BUCKETS {
        let current = next as u64;
        bucket = current - current % (power / 1000);
        if size <= bucket {
            break;
        }
        next *= scale;
        if next >= power as f32 {
            power *= 10;
        }
    }
    bucket
}

#[cfg(test)]
mod tests {
    use super::quantize;

    /// Значения — Chromium `memory_info_test.cc`, `quantizeMemorySize`.
    #[test]
    fn quantize_buckets() {
        let cases = [
            (0, 10_000_000),
            (1024 * 1024, 10_000_000),
            (13_947_298, 14_300_000),
            (18_947_298, 19_300_000),
            (28_947_298, 29_400_000),
            (38_947_298, 39_600_000),
            (389_472_983, 410_000_000),
        ];
        for (size, bucket) in cases {
            assert_eq!(quantize(size), bucket, "{size}");
        }
        assert!((3_760_000_000..4_000_000_000).contains(&quantize(u64::MAX)));
    }
}
