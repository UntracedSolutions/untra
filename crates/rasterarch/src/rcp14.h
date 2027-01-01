// `vrcp14ps` процессора эталона (AMD Zen 5) на целых числах: ветка `ml4` Skia берёт `rcp_approx` этой командой
// (ADR 147). Без SIMD: `tests/rcp14.rs` сверяет эту же функцию с самой командой на x86.
#pragma once
#include <stdint.h>

namespace untra_rcp14 {

// Старшие 16 бит мантиссы ответа по старшим 16 битам мантиссы входа; build.rs — из `rcp14/rcp14-zen5.u16le`.
static const uint16_t kMantissa[65536] = {
#include "rcp14_zen5.inc"
};

// Биты float входа → биты float ответа (MXCSR без DAZ и FTZ, как у Chrome).
static inline uint32_t rcp14_bits(uint32_t x) {
    const uint32_t sign = x & 0x80000000u;
    int32_t e = (int32_t)(x >> 23 & 0xff);
    uint32_t m = x & 0x7fffffu;
    if (e == 255) {
        return m ? x | 0x400000u : sign;  // NaN — тихий с тем же содержимым, ±inf — ±0
    }
    if (e == 0) {
        if (m < 0x200000u) {
            return sign | 0x7f800000u;  // ±0 и |x| < 2^-128
        }
        // Денормальный вход: нормализуется, порядок 0 или −1.
        const int shift = m & 0x400000u ? 1 : 2;
        e = 1 - shift;
        m = m << shift & 0x7fffffu;
    }
    // При m = 0 ответ — ровно степень двойки: порядок на единицу больше, мантисса 0.
    const int32_t re = m ? 253 - e : 254 - e;
    const uint32_t rm = m ? (uint32_t)kMantissa[m >> 7] << 7 : 0;
    if (re <= 0) {
        // Денормальный ответ; сдвигаются только нулевые младшие биты.
        return sign | (0x800000u | rm) >> (1 - re);
    }
    return sign | (uint32_t)re << 23 | rm;  // x = ±2^-128: re = 255, rm = 0 — ±inf
}

}  // namespace untra_rcp14
