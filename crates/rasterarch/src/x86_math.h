// Операции SSE/AVX над float с результатом x86 там, где NEON отвечает иначе (ADR 147).
#pragma once
#include <arm_neon.h>
#include <stdint.h>

#include "rcp14.h"

namespace untra_x86_math {

#define UNTRA_SI static inline __attribute__((always_inline))

// minps/maxps: при NaN или равенстве (±0) — второй операнд; vminq/vmaxq вернули бы NaN.
UNTRA_SI float32x4_t min_ps(float32x4_t a, float32x4_t b) {
    return vbslq_f32(vcltq_f32(a, b), a, b);
}
UNTRA_SI float32x4_t max_ps(float32x4_t a, float32x4_t b) {
    return vbslq_f32(vcgtq_f32(a, b), a, b);
}

// cvttps2dq/cvtps2dq: NaN и всё вне int32 — 0x80000000; NEON насыщает, а NaN — 0.
UNTRA_SI int32x4_t indefinite(float32x4_t v, int32x4_t i) {
    // Ниже −2^31 насыщение NEON уже даёт 0x80000000.
    return vbslq_s32(vcltq_f32(v, vdupq_n_f32(2147483648.0f)), i, vdupq_n_s32(INT32_MIN));
}
UNTRA_SI int32x4_t cvttps_epi32(float32x4_t v) { return indefinite(v, vcvtq_s32_f32(v)); }
UNTRA_SI int32x4_t cvtps_epi32(float32x4_t v) { return indefinite(v, vcvtnq_s32_f32(v)); }

// vrcp14ps процессора эталона, по одному числу: таблица на 65536 входов в регистры не помещается.
UNTRA_SI float32x4_t rcp14_ps(float32x4_t v) {
    uint32x4_t b = vreinterpretq_u32_f32(v);
    b = vsetq_lane_u32(untra_rcp14::rcp14_bits(vgetq_lane_u32(b, 0)), b, 0);
    b = vsetq_lane_u32(untra_rcp14::rcp14_bits(vgetq_lane_u32(b, 1)), b, 1);
    b = vsetq_lane_u32(untra_rcp14::rcp14_bits(vgetq_lane_u32(b, 2)), b, 2);
    b = vsetq_lane_u32(untra_rcp14::rcp14_bits(vgetq_lane_u32(b, 3)), b, 3);
    return vreinterpretq_f32_u32(b);
}

#undef UNTRA_SI

}  // namespace untra_x86_math
