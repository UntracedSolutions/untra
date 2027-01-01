// Сверка `src/rcp14.h` с командой `vrcp14ps` этого процессора (собирает и запускает `tests/rcp14.rs`).
#include <immintrin.h>
#include <stdio.h>
#include <string.h>

#include "rcp14.h"

static uint64_t bad = 0;

// 16 входов подряд с шагом `step`; печатает первые расхождения.
static void check(uint32_t first, uint32_t step) {
    uint32_t in[16], hw[16];
    for (uint32_t i = 0; i < 16; i++) in[i] = first + i * step;
    _mm512_storeu_si512(hw, _mm512_castps_si512(_mm512_rcp14_ps(_mm512_castsi512_ps(_mm512_loadu_si512(in)))));
    for (int i = 0; i < 16; i++) {
        const uint32_t got = untra_rcp14::rcp14_bits(in[i]);
        if (got != hw[i] && bad++ < 8) printf("%08x: функция %08x, команда %08x\n", in[i], got, hw[i]);
    }
}

// Все биты [from, to) с шагом step, оба знака.
static void range(const char* name, uint64_t from, uint64_t to, uint32_t step) {
    const uint64_t before = bad;
    uint64_t n = 0;
    for (uint64_t b = from; b < to; b += 16ull * step, n += 32) {
        check((uint32_t)b, step);
        check((uint32_t)b | 0x80000000u, step);
    }
    printf("%s: входов %llu, расхождений %llu\n", name, (unsigned long long)n, (unsigned long long)(bad - before));
}

int main() {
    range("все мантиссы, порядок 127", 0x3f800000, 0x40000000, 1);
    range("все денормальные и ±0", 0, 0x00800000, 1);
    // Шаг нечётный: младшие биты мантиссы тоже меняются.
    range("все порядки, inf и NaN", 0x00800000, 0x7fffffff - 16 * 37, 37);
    range("ответы у границы денормальных", 0x7e000000, 0x7f800000, 1);
    range("окрестность inf", 0x7f7fff00, 0x7f800100, 1);
    return bad != 0;
}
