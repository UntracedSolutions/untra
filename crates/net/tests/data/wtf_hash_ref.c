/* Независимый расчёт ожиданий для crates/net (wtf_hash.rs и шум rtt/downlink подресурса).
 * rapidhash_internal — из /Volumes/Untra/refs/rapidhash/ref.c (Chromium 157.0.8103.78
 * third_party/rapidhash/rapidhash.h, BSD-2, Nicolas De Carli). Хост — 8-битная строка:
 * StringImpl::GetHash = HashString24 (младшие 24 бита, ноль -> 0x800000).
 * Шум — network_state_notifier.cc:381-443 (GetRandomMultiplier, RoundRtt, RoundMbps).
 *   clang -O1 wtf_hash_ref.c -lm -o wtf_hash_ref && ./wtf_hash_ref check
 *   ./wtf_hash_ref noise <host> <salt 1..20> <rtt_ms> <downlink_kbps>
 *   ./wtf_hash_ref hash <host>
 * Rust-код тестов эти значения не вычисляет. */
#include <math.h>
#include <stdlib.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
static const uint64_t RAPID_SEED = 0xbdd89aa982704029ull;
static const uint64_t rapid_secret[3] = {0x2d358dccaa6c78a5ull, 0x8bb84b93962eacc9ull,
                                         0x4b33a62ed433d4a3ull};
static void rapid_mul128(uint64_t *A, uint64_t *B) {
  __uint128_t r = (__uint128_t)*A * *B;
  *A = (uint64_t)r;
  *B = (uint64_t)(r >> 64);
}
static uint64_t rapid_mix(uint64_t A, uint64_t B) { rapid_mul128(&A, &B); return A ^ B; }
static uint64_t Read64(const uint8_t *p) { uint64_t v; memcpy(&v, p, 8); return v; }
static uint64_t Read32(const uint8_t *p) { uint32_t v; memcpy(&v, p, 4); return v; }
static uint64_t ReadSmall(const uint8_t *p, size_t k) {
  return ((uint64_t)p[0] << 56) | ((uint64_t)p[k >> 1] << 32) | p[k - 1];
}
static uint64_t rapidhash_internal(const uint8_t *p, const size_t len, uint64_t seed,
                                   const uint64_t secret[3]) {
  seed ^= rapid_mix(seed ^ secret[0], secret[1]) ^ len;
  uint64_t a, b;
  if (len <= 16) {
    if (len >= 4) {
      const uint8_t *plast = p + len - 4;
      a = (Read32(p) << 32) | Read32(plast);
      const uint64_t delta = ((len & 24) >> (len >> 3));
      b = (Read32(p + delta) << 32) | Read32(plast - delta);
    } else if (len > 0) {
      a = ReadSmall(p, len);
      b = 0;
    } else {
      a = b = 0;
    }
  } else {
    size_t i = len;
    if (i > 48) {
      uint64_t see1 = seed, see2 = seed;
      do {
        seed = rapid_mix(Read64(p) ^ secret[0], Read64(p + 8) ^ seed);
        see1 = rapid_mix(Read64(p + 16) ^ secret[1], Read64(p + 24) ^ see1);
        see2 = rapid_mix(Read64(p + 32) ^ secret[2], Read64(p + 40) ^ see2);
        p += 48;
        i -= 48;
      } while (i >= 48);
      seed ^= see1 ^ see2;
    }
    if (i > 16) {
      seed = rapid_mix(Read64(p) ^ secret[2], Read64(p + 8) ^ seed ^ secret[1]);
      if (i > 32) seed = rapid_mix(Read64(p + 16) ^ secret[2], Read64(p + 24) ^ seed);
    }
    a = Read64(p + i - 16);
    b = Read64(p + i - 8);
  }
  a ^= secret[1];
  b ^= seed;
  rapid_mul128(&a, &b);
  return rapid_mix(a ^ secret[0] ^ len, b ^ secret[1]);
}
static uint32_t hash24(const char *s) {
  uint32_t h = (uint32_t)rapidhash_internal((const uint8_t *)s, strlen(s), RAPID_SEED, rapid_secret) & 0xFFFFFF;
  return h ? h : 0x800000;
}
static double multiplier(const char *host, unsigned salt) {
  uint32_t hash = hash24(host) + salt;
  return 0.9 + (double)(hash % 21) * 0.01;
}
int main(int argc, char **argv) {
  if (argc >= 2 && !strcmp(argv[1], "check")) {
    const uint8_t ta[] = {0x41, 0x95, 0xFF, 0x50, 0x01};
    printf("check %d\n", rapidhash_internal(ta, 5, RAPID_SEED, rapid_secret) == 0xE9422771E0A5DDE6ull);
    uint8_t buf[256];
    for (int i = 0; i < 256; i++) buf[i] = (uint8_t)(i * 7 + 1);
    const size_t lens[] = {17, 24, 32, 33, 40, 48, 49, 64, 95, 96, 97, 144, 200};
    for (size_t k = 0; k < sizeof lens / sizeof lens[0]; k++)
      printf("%zu 0x%016llX\n", lens[k], (unsigned long long)rapidhash_internal(buf, lens[k], RAPID_SEED, rapid_secret));
  } else if (argc == 3 && !strcmp(argv[1], "hash")) {
    printf("hash24 %u\n", hash24(argv[2]));
  } else if (argc == 6 && !strcmp(argv[1], "noise")) {
    double m = multiplier(argv[2], (unsigned)atoi(argv[3]));
    double rtt_us = floor((double)atoi(argv[4]) * 1000.0 * m);
    if (rtt_us > 3000000.0) rtt_us = 3000000.0;
    long long ms = ((long long)rtt_us + 25000) / 50000 * 50;
    double kbps = (double)atoi(argv[5]) * m;
    if (kbps > 10000.0) kbps = 10000.0;
    printf("hash24 %u mult %.2f rtt %lld downlink %g\n", hash24(argv[2]), m, ms, round(kbps / 50) * 50 / 1000);
  }
  return 0;
}
