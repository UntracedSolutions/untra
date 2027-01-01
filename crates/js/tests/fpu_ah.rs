//! Биты NaN, знаки нулей и min/max в JS (Ignition, Maglev, TurboFan) и wasm
//! (Liftoff, TurboFan).
//!
//! `semantics` — везде: правила JS и wasm и побитовые `-x`/`abs` (как xorpd/andpd
//! x64) при FPCR.AH=0; проходит с любым архивом V8.
//!
//! `arm_bits` (aarch64) — точные биты стокового V8 arm64 при FPCR.AH=0, в том
//! числе NaN со знаком и нагрузкой (тихие и сигнальные) на входе min/max/neg/abs
//! (скаляр, f32x4/f64x2, relaxed): ожидания — из правил Arm ARM (FPProcessNaNs:
//! сигнальный NaN раньше тихого, затем первый операнд; результат — тихий NaN с
//! тем же знаком и нагрузкой; FMAX/FMIN: +0 больше -0; FNEG/FABS — бит знака) и
//! JS (`Math.max` встроенной функции — Float64Max от -Infinity); проходит с
//! архивом с патчем и без — патч при AH=0 ничего не меняет.
//!
//! `x86_bits` — биты, которые даёт V8 x64: на aarch64 при FPCR.AH=1, если есть
//! FEAT_AFP и V8 с `packaging/v8/arm64-ah-safe-fp.patch` (`fpu::v8_ah_safe`),
//! иначе ПРОПУСК в stderr. Ожидания выведены из спецификаций JS/wasm и исходников
//! V8 15.2 x64 (файлы — у каждой группы); помеченные «ПК» ещё не сверены на
//! настоящем x86.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use untra_js_core::glue;
use untra_js_core::v8;

const SIGN: u64 = 1 << 63;
const SIGN32: u64 = 1 << 31;

/// NaN с нужными битами внутри функции случая (`N(биты)`): аргументы-числа в
/// литерале массива V8 хранит в `FixedDoubleArray` и канонизирует NaN.
const PRELUDE: &str = "globalThis.N = (() => { const f = new Float64Array(1), u = new BigUint64Array(f.buffer); return (b) => { u[0] = b; return f[0]; }; })();";

/// Флаги процесса: `%`-вызовы — чтобы выбирать уровень исполнения явно.
fn init() {
    glue::init_with_flags("--allow-natives-syntax");
}

// --- wasm: модуль собирается здесь, чтобы биты NaN шли через i64/i32 без
// преобразования в число JS.

fn leb(mut v: u32, out: &mut Vec<u8>) {
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

fn section(id: u8, body: Vec<u8>, out: &mut Vec<u8>) {
    out.push(id);
    leb(body.len() as u32, out);
    out.extend(body);
}

fn simd(op: u32, out: &mut Vec<u8>) {
    out.push(0xfd);
    leb(op, out);
}

const I32: u8 = 0x7f;
const I64: u8 = 0x7e;
const V128: u8 = 0x7b;

/// Вид функции: скалярные f64/f32 (биты в i64/i32), f64x2 с двумя дорожками
/// (последний параметр — номер дорожки результата), f32x4 — splat, дорожка 0.
#[derive(Clone, Copy)]
enum Shape {
    F64Bin,
    F64Un,
    F32Bin,
    F32Un,
    F64x2Bin,
    F64x2Un,
    F32x4Bin,
}

impl Shape {
    fn ty(self) -> (Vec<u8>, u8) {
        match self {
            Shape::F64Bin => (vec![I64, I64], I64),
            Shape::F64Un => (vec![I64], I64),
            Shape::F32Bin | Shape::F32x4Bin => (vec![I32, I32], I32),
            Shape::F32Un => (vec![I32], I32),
            Shape::F64x2Bin => (vec![I64, I64, I64, I64, I32], I64),
            Shape::F64x2Un => (vec![I64, I64, I32], I64),
        }
    }

    fn body(self, op: Op) -> Vec<u8> {
        let mut b = Vec::new();
        let get = |i: u8, b: &mut Vec<u8>| b.extend([0x20, i]);
        let emit = |b: &mut Vec<u8>| match op {
            Op::Plain(o) => b.push(o),
            Op::Simd(o) => simd(o, b),
        };
        // i64x2 из двух i64: splat, replace_lane 1.
        let v64 = |lo: u8, hi: u8, b: &mut Vec<u8>| {
            get(lo, b);
            simd(0x12, b);
            get(hi, b);
            simd(0x1e, b);
            b.push(1);
        };
        // Результат v128 → дорожка `lane` (0 — дорожка 0, иначе 1).
        let pick = |tmp: u8, lane: u8, b: &mut Vec<u8>| {
            b.extend([0x22, tmp]);
            simd(0x1d, b);
            b.push(1);
            get(tmp, b);
            simd(0x1d, b);
            b.push(0);
            get(lane, b);
            b.push(0x1b);
        };
        match self {
            Shape::F64Bin => {
                b.push(0); // локальных нет
                get(0, &mut b);
                b.push(0xbf);
                get(1, &mut b);
                b.push(0xbf);
                emit(&mut b);
                b.push(0xbd);
            }
            Shape::F64Un => {
                b.push(0);
                get(0, &mut b);
                b.push(0xbf);
                emit(&mut b);
                b.push(0xbd);
            }
            Shape::F32Bin => {
                b.push(0);
                get(0, &mut b);
                b.push(0xbe);
                get(1, &mut b);
                b.push(0xbe);
                emit(&mut b);
                b.push(0xbc);
            }
            Shape::F32Un => {
                b.push(0);
                get(0, &mut b);
                b.push(0xbe);
                emit(&mut b);
                b.push(0xbc);
            }
            Shape::F32x4Bin => {
                b.push(0);
                get(0, &mut b);
                simd(0x11, &mut b);
                get(1, &mut b);
                simd(0x11, &mut b);
                emit(&mut b);
                simd(0x1b, &mut b);
                b.push(0);
            }
            Shape::F64x2Bin => {
                b.extend([1, 1, V128]);
                v64(0, 1, &mut b);
                v64(2, 3, &mut b);
                emit(&mut b);
                pick(5, 4, &mut b);
            }
            Shape::F64x2Un => {
                b.extend([1, 1, V128]);
                v64(0, 1, &mut b);
                emit(&mut b);
                pick(3, 2, &mut b);
            }
        }
        b.push(0x0b);
        b
    }
}

#[derive(Clone, Copy)]
enum Op {
    Plain(u8),
    Simd(u32),
}

const WASM_FUNCS: &[(&str, Shape, Op)] = &[
    ("f64_min", Shape::F64Bin, Op::Plain(0xa4)),
    ("f64_max", Shape::F64Bin, Op::Plain(0xa5)),
    ("f64_abs", Shape::F64Un, Op::Plain(0x99)),
    ("f64_neg", Shape::F64Un, Op::Plain(0x9a)),
    ("f32_min", Shape::F32Bin, Op::Plain(0x96)),
    ("f32_max", Shape::F32Bin, Op::Plain(0x97)),
    ("f32_abs", Shape::F32Un, Op::Plain(0x8b)),
    ("f32_neg", Shape::F32Un, Op::Plain(0x8c)),
    ("f64x2_min", Shape::F64x2Bin, Op::Simd(0xf4)),
    ("f64x2_max", Shape::F64x2Bin, Op::Simd(0xf5)),
    ("f64x2_abs", Shape::F64x2Un, Op::Simd(0xec)),
    ("f64x2_neg", Shape::F64x2Un, Op::Simd(0xed)),
    ("f64x2_relaxed_min", Shape::F64x2Bin, Op::Simd(0x10f)),
    ("f64x2_relaxed_max", Shape::F64x2Bin, Op::Simd(0x110)),
    ("f32x4_min", Shape::F32x4Bin, Op::Simd(0xe8)),
    ("f32x4_max", Shape::F32x4Bin, Op::Simd(0xe9)),
    ("f32x4_relaxed_min", Shape::F32x4Bin, Op::Simd(0x10d)),
    ("f32x4_relaxed_max", Shape::F32x4Bin, Op::Simd(0x10e)),
];

/// Модуль со всеми функциями; `tag` — своё имя модуля (пользовательская
/// секция): разные прогоны не делят кэш машинного кода wasm процесса, где
/// уровень функции после повышения общий.
fn wasm_module(tag: &str) -> Vec<u8> {
    let mut out = b"\0asm\x01\0\0\0".to_vec();
    let mut types = Vec::new();
    leb(WASM_FUNCS.len() as u32, &mut types);
    for (_, shape, _) in WASM_FUNCS {
        let (params, result) = shape.ty();
        types.push(0x60);
        leb(params.len() as u32, &mut types);
        types.extend(params);
        types.extend([1, result]);
    }
    section(1, types, &mut out);
    let mut funcs = Vec::new();
    leb(WASM_FUNCS.len() as u32, &mut funcs);
    for i in 0..WASM_FUNCS.len() {
        leb(i as u32, &mut funcs);
    }
    section(3, funcs, &mut out);
    let mut exports = Vec::new();
    leb(WASM_FUNCS.len() as u32, &mut exports);
    for (i, (name, _, _)) in WASM_FUNCS.iter().enumerate() {
        leb(name.len() as u32, &mut exports);
        exports.extend(name.as_bytes());
        exports.push(0);
        leb(i as u32, &mut exports);
    }
    section(7, exports, &mut out);
    let mut code = Vec::new();
    leb(WASM_FUNCS.len() as u32, &mut code);
    for (_, shape, op) in WASM_FUNCS {
        let body = shape.body(*op);
        leb(body.len() as u32, &mut code);
        code.extend(body);
    }
    section(10, code, &mut out);
    let mut custom = Vec::new();
    leb(4, &mut custom);
    custom.extend(b"untr");
    custom.extend(tag.as_bytes());
    section(0, custom, &mut out);
    out
}

/// Случаи JS: имя → (функция, аргументы). NaN получаются внутри функции
/// арифметикой времени исполнения (`a / b` при нулях), кроме `-NaN`.
const JS_CASES: &[(&str, &str, &str)] = &[
    ("div(0,0)", "(a, b) => a / b", "[0, 0]"),
    ("neg(0/0)", "(a, b) => -(a / b)", "[0, 0]"),
    ("abs(0/0)", "(a, b) => Math.abs(a / b)", "[0, 0]"),
    ("max(0/0,1)", "(a, b) => Math.max(a / b, 1)", "[0, 0]"),
    ("max(1,0/0)", "(a, b) => Math.max(1, a / b)", "[0, 0]"),
    ("min(0/0,1)", "(a, b) => Math.min(a / b, 1)", "[0, 0]"),
    ("min(-0,0)", "(a, b) => Math.min(a, b)", "[-0, 0]"),
    ("min(0,-0)", "(a, b) => Math.min(a, b)", "[0, -0]"),
    ("max(-0,0)", "(a, b) => Math.max(a, b)", "[-0, 0]"),
    ("max(0,-0)", "(a, b) => Math.max(a, b)", "[0, -0]"),
    ("max(1.5,2.5)", "(a, b) => Math.max(a, b)", "[1.5, 2.5]"),
    ("mul(0,Inf)", "(a, b) => a * b", "[0, Infinity]"),
    ("neg(0*Inf)", "(a, b) => -(a * b)", "[0, Infinity]"),
    ("mul(-0,Inf)", "(a, b) => (-a) * b", "[0, Infinity]"),
    ("sub(Inf,Inf)", "(a, b) => a - b", "[Infinity, Infinity]"),
    ("abs(Inf-Inf)", "(a, b) => Math.abs(a - b)", "[Infinity, Infinity]"),
    ("negNaN", "() => -NaN", "[]"),
    ("max(-nan.123,1)", "(a, b) => Math.max(N(a), b)", "[0xfff8000000000123n, 1]"),
    ("max(1,snan.1)", "(a, b) => Math.max(a, N(b))", "[1, 0x7ff0000000000001n]"),
    ("max(-nan.2,nan.3)", "(a, b) => Math.max(N(a), N(b))", "[0xfff8000000000002n, 0x7ff8000000000003n]"),
    ("min(-nan.2,snan.1)", "(a, b) => Math.min(N(a), N(b))", "[0xfff8000000000002n, 0x7ff0000000000001n]"),
    ("min(snan.1,1)", "(a, b) => Math.min(N(a), b)", "[0x7ff0000000000001n, 1]"),
    ("neg(-nan.123)", "(a) => -N(a)", "[0xfff8000000000123n]"),
    ("abs(-nan.123)", "(a) => Math.abs(N(a))", "[0xfff8000000000123n]"),
];

/// Случаи wasm: имя → (функция, аргументы JS: BigInt для i64, число для i32).
const WASM_CASES: &[(&str, &str, &str)] = &[
    ("f64.min(nan,1)", "f64_min", "[0x7ff8000000000000n, 0x3ff0000000000000n]"),
    ("f64.min(1,nan)", "f64_min", "[0x3ff0000000000000n, 0x7ff8000000000000n]"),
    ("f64.max(nan,1)", "f64_max", "[0x7ff8000000000000n, 0x3ff0000000000000n]"),
    ("f64.max(1,-nan.123)", "f64_max", "[0x3ff0000000000000n, 0xfff8000000000123n]"),
    ("f64.min(-0,0)", "f64_min", "[0x8000000000000000n, 0n]"),
    ("f64.min(0,-0)", "f64_min", "[0n, 0x8000000000000000n]"),
    ("f64.max(-0,0)", "f64_max", "[0x8000000000000000n, 0n]"),
    ("f64.max(0,-0)", "f64_max", "[0n, 0x8000000000000000n]"),
    ("f64.min(2,1)", "f64_min", "[0x4000000000000000n, 0x3ff0000000000000n]"),
    ("f64.neg(nan)", "f64_neg", "[0x7ff8000000000000n]"),
    ("f64.neg(-nan)", "f64_neg", "[0xfff8000000000000n]"),
    ("f64.abs(-nan.123)", "f64_abs", "[0xfff8000000000123n]"),
    ("f64.neg(0)", "f64_neg", "[0n]"),
    ("f32.min(nan,1)", "f32_min", "[0x7fc00000, 0x3f800000]"),
    ("f32.max(1,nan)", "f32_max", "[0x3f800000, 0x7fc00000]"),
    ("f32.min(-0,0)", "f32_min", "[0x80000000|0, 0]"),
    ("f32.max(-0,0)", "f32_max", "[0x80000000|0, 0]"),
    ("f32.neg(nan)", "f32_neg", "[0x7fc00000]"),
    ("f32.abs(-nan.1)", "f32_abs", "[0xffc00001|0]"),
    ("f64x2.min(nan,1|1,2)[0]", "f64x2_min", "[0x7ff8000000000000n, 0x3ff0000000000000n, 0x3ff0000000000000n, 0x4000000000000000n, 0]"),
    ("f64x2.min(nan,1|1,2)[1]", "f64x2_min", "[0x7ff8000000000000n, 0x3ff0000000000000n, 0x3ff0000000000000n, 0x4000000000000000n, 1]"),
    ("f64x2.min(-0,0|0,-0)[0]", "f64x2_min", "[0x8000000000000000n, 0n, 0n, 0x8000000000000000n, 0]"),
    ("f64x2.min(-0,0|0,-0)[1]", "f64x2_min", "[0x8000000000000000n, 0n, 0n, 0x8000000000000000n, 1]"),
    ("f64x2.max(nan,1)", "f64x2_max", "[0x7ff8000000000000n, 0n, 0x3ff0000000000000n, 0n, 0]"),
    ("f64x2.max(nan,-1)", "f64x2_max", "[0x7ff8000000000000n, 0n, 0xbff0000000000000n, 0n, 0]"),
    ("f64x2.max(-nan,1)", "f64x2_max", "[0xfff8000000000000n, 0n, 0x3ff0000000000000n, 0n, 0]"),
    ("f64x2.max(1,nan)", "f64x2_max", "[0n, 0x3ff0000000000000n, 0n, 0x7ff8000000000000n, 1]"),
    ("f64x2.max(-0,0)", "f64x2_max", "[0x8000000000000000n, 0n, 0n, 0n, 0]"),
    ("f64x2.max(0,-0)", "f64x2_max", "[0n, 0n, 0x8000000000000000n, 0n, 0]"),
    ("f64x2.max(1,2)", "f64x2_max", "[0x3ff0000000000000n, 0n, 0x4000000000000000n, 0n, 0]"),
    ("f64x2.neg(nan)", "f64x2_neg", "[0n, 0x7ff8000000000000n, 1]"),
    ("f64x2.abs(-nan.123)", "f64x2_abs", "[0xfff8000000000123n, 0n, 0]"),
    ("f64x2.relaxed_min(nan,1)", "f64x2_relaxed_min", "[0x7ff8000000000000n, 0n, 0x3ff0000000000000n, 0n, 0]"),
    ("f64x2.relaxed_min(1,nan)", "f64x2_relaxed_min", "[0x3ff0000000000000n, 0n, 0x7ff8000000000000n, 0n, 0]"),
    ("f64x2.relaxed_min(-0,0)", "f64x2_relaxed_min", "[0x8000000000000000n, 0n, 0n, 0n, 0]"),
    ("f64x2.relaxed_max(nan,1)", "f64x2_relaxed_max", "[0x7ff8000000000000n, 0n, 0x3ff0000000000000n, 0n, 0]"),
    ("f64x2.relaxed_max(0,-0)", "f64x2_relaxed_max", "[0n, 0n, 0x8000000000000000n, 0n, 0]"),
    ("f64x2.relaxed_min(1,2)", "f64x2_relaxed_min", "[0x3ff0000000000000n, 0n, 0x4000000000000000n, 0n, 0]"),
    ("f32x4.min(nan,1)", "f32x4_min", "[0x7fc00000, 0x3f800000]"),
    ("f32x4.max(nan,1)", "f32x4_max", "[0x7fc00000, 0x3f800000]"),
    ("f32x4.min(-0,0)", "f32x4_min", "[0x80000000|0, 0]"),
    ("f32x4.relaxed_min(nan,1)", "f32x4_relaxed_min", "[0x7fc00000, 0x3f800000]"),
    ("f32x4.relaxed_max(1,nan)", "f32x4_relaxed_max", "[0x3f800000, 0x7fc00000]"),
    // NaN со знаком и нагрузкой, сигнальные — `arm_bits`.
    ("f64.max(snan.1,-nan.2)", "f64_max", "[0x7ff0000000000001n, 0xfff8000000000002n]"),
    ("f64.min(-nan.2,nan.3)", "f64_min", "[0xfff8000000000002n, 0x7ff8000000000003n]"),
    ("f64.min(1,-nan.123)", "f64_min", "[0x3ff0000000000000n, 0xfff8000000000123n]"),
    ("f32.max(snan.1,1)", "f32_max", "[0x7f800001, 0x3f800000]"),
    ("f32.min(-nan.5,1)", "f32_min", "[0xffc00005|0, 0x3f800000]"),
    ("f64.neg(snan.1)", "f64_neg", "[0x7ff0000000000001n]"),
    ("f32.abs(-snan.1)", "f32_abs", "[0xff800001|0]"),
    ("f64x2.min(snan.1,1)", "f64x2_min", "[0x7ff0000000000001n, 0n, 0x3ff0000000000000n, 0n, 0]"),
    ("f64x2.max(-nan.123,1)", "f64x2_max", "[0xfff8000000000123n, 0n, 0x3ff0000000000000n, 0n, 0]"),
    ("f64x2.max(1,-nan.123)", "f64x2_max", "[0x3ff0000000000000n, 0n, 0xfff8000000000123n, 0n, 0]"),
    ("f64x2.neg(-nan.123)", "f64x2_neg", "[0xfff8000000000123n, 0n, 0]"),
    ("f32x4.max(-nan.5,1)", "f32x4_max", "[0xffc00005|0, 0x3f800000]"),
    ("f32x4.min(1,snan.1)", "f32x4_min", "[0x3f800000, 0x7f800001]"),
    ("f64x2.relaxed_min(-nan.123,1)", "f64x2_relaxed_min", "[0xfff8000000000123n, 0n, 0x3ff0000000000000n, 0n, 0]"),
    ("f64x2.relaxed_max(1,snan.1)", "f64x2_relaxed_max", "[0x3ff0000000000000n, 0n, 0x7ff0000000000001n, 0n, 0]"),
    ("f64x2.relaxed_max(-0,0)", "f64x2_relaxed_max", "[0x8000000000000000n, 0n, 0n, 0n, 0]"),
    ("f32x4.relaxed_min(-nan.5,1)", "f32x4_relaxed_min", "[0xffc00005|0, 0x3f800000]"),
    ("f32x4.relaxed_max(1,snan.1)", "f32x4_relaxed_max", "[0x3f800000, 0x7f800001]"),
];

const DRIVER: &str = r#"
(cases, wasmCases, wasmBytes) => {
  const f64 = new Float64Array(1), u64 = new BigUint64Array(f64.buffer);
  const hex = x => { f64[0] = x; return u64[0].toString(16).padStart(16, '0'); };
  const MAGLEV = 1 << 4, TURBOFAN = 1 << 5, INTERPRETED = 1 << 6;
  const out = [];
  for (const [name, src, args] of cases) {
    for (const tier of ['ignition', 'maglev', 'turbofan']) {
      // Свой исходник на случай и уровень: кэш компиляции не отдаёт функцию,
      // уже оптимизированную в другом случае с тем же телом.
      const f = new Function('// ' + name + ' ' + tier + '\nreturn ' + src)();
      let r;
      if (tier === 'ignition') {
        r = f(...args);
        if (!(%GetOptimizationStatus(f) & INTERPRETED)) throw new Error(name + ': not interpreted');
      } else {
        %PrepareFunctionForOptimization(f);
        f(...args);
        f(...args);
        if (tier === 'maglev') %OptimizeMaglevOnNextCall(f); else %OptimizeFunctionOnNextCall(f);
        r = f(...args);
        const want = tier === 'maglev' ? MAGLEV : TURBOFAN;
        if (!(%GetOptimizationStatus(f) & want)) throw new Error(name + ': not ' + tier);
      }
      out.push(name + '|' + tier + '=' + hex(r));
    }
  }
  const e = new WebAssembly.Instance(new WebAssembly.Module(wasmBytes)).exports;
  const bits = r => (typeof r === 'bigint' ? BigInt.asUintN(64, r) : BigInt(r >>> 0)).toString(16).padStart(typeof r === 'bigint' ? 16 : 8, '0');
  for (const [name, fn, args] of wasmCases) {
    const r = e[fn](...args);
    if (!%IsLiftoffFunction(e[fn])) throw new Error(name + ': not liftoff');
    out.push(name + '|liftoff=' + bits(r));
  }
  for (const fn of Object.keys(e)) {
    %WasmTierUpFunction(e[fn]);
    if (!%IsTurboFanFunction(e[fn])) throw new Error(fn + ': not turbofan');
  }
  for (const [name, fn, args] of wasmCases) out.push(name + '|turbofan=' + bits(e[fn](...args)));
  return out.join('\n');
}
"#;

/// Прогон всех случаев на свежем потоке с FPCR.AH = `ah` (`None` — не
/// трогать: x86_64): «случай|уровень» → биты результата.
fn run(ah: Option<bool>, tag: &'static str) -> BTreeMap<String, u64> {
    init();
    let out = std::thread::spawn(move || {
        if let Some(on) = ah {
            // `on = true` — только `x86_bits`: FEAT_AFP и архив V8 с патчем.
            assert!(untra_js::testing::set_fpcr_ah(on), "FEAT_AFP нет: FPCR.AH не поставить");
            assert_eq!(untra_js_core::fpu::ah(), Some(on));
        } else {
            assert_ne!(untra_js_core::fpu::ah(), Some(true));
        }
        let mut rt = untra_js::Runtime::new();
        rt.scope(|rs| {
            let hs = glue::runtime_pin(rs);
            let ctx = glue::new_context(hs, None);
            let s = &mut v8::ContextScope::new(hs, ctx);
            let list = |cases: &[(&str, &str, &str)]| {
                let items: Vec<String> =
                    cases.iter().map(|(n, f, a)| format!("[{n:?}, {f:?}, {a}]")).collect();
                format!("[{}]", items.join(","))
            };
            let bytes: Vec<String> = wasm_module(tag).iter().map(u8::to_string).collect();
            let src = format!(
                "{PRELUDE}\n({DRIVER})({}, {}, new Uint8Array([{}]))",
                list(JS_CASES),
                list(WASM_CASES),
                bytes.join(",")
            );
            let src = v8::String::new(s, &src).unwrap();
            v8::tc_scope!(let tc, s);
            let v = v8::Script::compile(tc, src, None).and_then(|sc| sc.run(tc));
            match v {
                Some(v) => v.to_rust_string_lossy(tc),
                None => panic!("JS: {}", tc.exception().map(|e| e.to_rust_string_lossy(tc)).unwrap_or_default()),
            }
        })
    })
    .join()
    .unwrap();
    out.lines()
        .map(|l| {
            let (k, v) = l.split_once('=').unwrap();
            (k.to_owned(), u64::from_str_radix(v, 16).unwrap())
        })
        .collect()
}

fn is_nan64(b: u64) -> bool {
    f64::from_bits(b).is_nan()
}

fn is_nan32(b: u64) -> bool {
    f32::from_bits(b as u32).is_nan()
}

const JS_TIERS: [&str; 3] = ["ignition", "maglev", "turbofan"];
const WASM_TIERS: [&str; 2] = ["liftoff", "turbofan"];

/// Правила JS и wasm и побитовые `-x`/`abs` x64 (xorpd/andpd) при FPCR.AH=0:
/// конкретный NaN здесь — свой у архитектуры, поэтому сверяется отношение
/// (знак `-x` — обратный знаку `x`, у `abs` — снят), а не биты.
#[test]
fn semantics() {
    let r = run(None, "semantics");
    let g = |case: &str, tier: &str| r[&format!("{case}|{tier}")];
    for t in JS_TIERS {
        let nan = g("div(0,0)", t);
        assert!(is_nan64(nan), "{t}");
        assert_eq!(g("neg(0/0)", t), nan ^ SIGN, "{t}");
        assert_eq!(g("abs(0/0)", t), nan & !SIGN, "{t}");
        for c in ["max(0/0,1)", "max(1,0/0)", "min(0/0,1)", "mul(-0,Inf)", "negNaN"] {
            assert!(is_nan64(g(c, t)), "{c} {t}");
        }
        assert_eq!(g("min(-0,0)", t), SIGN, "{t}");
        assert_eq!(g("min(0,-0)", t), SIGN, "{t}");
        assert_eq!(g("max(-0,0)", t), 0, "{t}");
        assert_eq!(g("max(0,-0)", t), 0, "{t}");
        assert_eq!(g("max(1.5,2.5)", t), 2.5f64.to_bits(), "{t}");
        assert_eq!(g("neg(0*Inf)", t), g("mul(0,Inf)", t) ^ SIGN, "{t}");
        assert_eq!(g("abs(Inf-Inf)", t), g("sub(Inf,Inf)", t) & !SIGN, "{t}");
    }
    for t in WASM_TIERS {
        for c in ["f64.min(nan,1)", "f64.min(1,nan)", "f64.max(nan,1)", "f64.max(1,-nan.123)", "f64x2.min(nan,1|1,2)[0]"] {
            assert!(is_nan64(g(c, t)), "{c} {t}");
        }
        for c in ["f64x2.max(nan,1)", "f64x2.max(nan,-1)", "f64x2.max(-nan,1)", "f64x2.max(1,nan)"] {
            assert!(is_nan64(g(c, t)), "{c} {t}");
        }
        for c in ["f32.min(nan,1)", "f32.max(1,nan)", "f32x4.min(nan,1)", "f32x4.max(nan,1)"] {
            assert!(is_nan32(g(c, t)), "{c} {t}");
        }
        assert_eq!(g("f64.min(-0,0)", t), SIGN, "{t}");
        assert_eq!(g("f64.min(0,-0)", t), SIGN, "{t}");
        assert_eq!(g("f64.max(-0,0)", t), 0, "{t}");
        assert_eq!(g("f64.max(0,-0)", t), 0, "{t}");
        assert_eq!(g("f64.min(2,1)", t), 1f64.to_bits(), "{t}");
        assert_eq!(g("f64.neg(nan)", t), 0xfff8_0000_0000_0000, "{t}");
        assert_eq!(g("f64.neg(-nan)", t), 0x7ff8_0000_0000_0000, "{t}");
        assert_eq!(g("f64.abs(-nan.123)", t), 0x7ff8_0000_0000_0123, "{t}");
        assert_eq!(g("f64.neg(0)", t), SIGN, "{t}");
        assert_eq!(g("f32.min(-0,0)", t), SIGN32, "{t}");
        assert_eq!(g("f32.max(-0,0)", t), 0, "{t}");
        assert_eq!(g("f32.neg(nan)", t), 0xffc0_0000, "{t}");
        assert_eq!(g("f32.abs(-nan.1)", t), 0x7fc0_0001, "{t}");
        assert_eq!(g("f64x2.min(nan,1|1,2)[1]", t), 1f64.to_bits(), "{t}");
        assert_eq!(g("f64x2.min(-0,0|0,-0)[0]", t), SIGN, "{t}");
        assert_eq!(g("f64x2.min(-0,0|0,-0)[1]", t), SIGN, "{t}");
        assert_eq!(g("f64x2.max(-0,0)", t), 0, "{t}");
        assert_eq!(g("f64x2.max(0,-0)", t), 0, "{t}");
        assert_eq!(g("f64x2.max(1,2)", t), 2f64.to_bits(), "{t}");
        assert_eq!(g("f64x2.neg(nan)", t), 0xfff8_0000_0000_0000, "{t}");
        assert_eq!(g("f64x2.abs(-nan.123)", t), 0x7ff8_0000_0000_0123, "{t}");
        assert_eq!(g("f64x2.relaxed_min(1,2)", t), 1f64.to_bits(), "{t}");
        assert_eq!(g("f32x4.min(-0,0)", t), SIGN32, "{t}");
    }
}

/// Сверка «случай|уровень» → биты; несовпадения — одним сообщением.
fn expect(r: &BTreeMap<String, u64>, want: Vec<(&str, &str, u64)>) {
    let mut bad = Vec::new();
    for (case, tier, bits) in want {
        let got = r[&format!("{case}|{tier}")];
        if got != bits {
            bad.push(format!("{case} {tier}: {got:016x}, ждали {bits:016x}"));
        }
    }
    assert!(bad.is_empty(), "\n{}", bad.join("\n"));
}

/// Все результаты прогона — в stderr (`--nocapture`): дифференциальная сверка
/// архивов V8 сравнивает эти строки целиком, не только ожидания.
fn dump(tag: &str, r: &BTreeMap<String, u64>) {
    for (k, v) in r {
        eprintln!("{tag} {k}={v:016x}");
    }
}

/// Биты стокового V8 arm64 при FPCR.AH=0 (правила — в шапке файла).
#[cfg(target_arch = "aarch64")]
#[test]
fn arm_bits() {
    // Явно AH=0, если бит есть (поток теста — свежий, но не полагаемся).
    let r = run(untra_js_core::fpu::afp_supported().then_some(false), "arm_bits");
    dump("arm_bits", &r);
    const QNAN: u64 = 0x7ff8_0000_0000_0000;
    const NQNAN: u64 = 0xfff8_0000_0000_0000;
    const QNAN32: u64 = 0x7fc0_0000;
    const ONE: u64 = 0x3ff0_0000_0000_0000;
    let mut want: Vec<(&str, &str, u64)> = Vec::new();
    for t in JS_TIERS {
        // `Math.max`/`min` — FMAX/FMIN (встроенная Float64Max, Maglev
        // Float64Max, TurboFan kArm64Float64Max); NaN — тихий с тем же знаком и
        // нагрузкой, сигнальный — раньше тихого.
        want.extend([
            ("div(0,0)", t, QNAN),
            ("neg(0/0)", t, NQNAN),
            ("abs(0/0)", t, QNAN),
            ("max(0/0,1)", t, QNAN),
            ("max(1,0/0)", t, QNAN),
            ("min(0/0,1)", t, QNAN),
            ("min(-0,0)", t, SIGN),
            ("min(0,-0)", t, SIGN),
            ("max(-0,0)", t, 0),
            ("max(0,-0)", t, 0),
            ("max(1.5,2.5)", t, 2.5f64.to_bits()),
            ("mul(0,Inf)", t, QNAN),
            ("neg(0*Inf)", t, NQNAN),
            ("sub(Inf,Inf)", t, QNAN),
            ("abs(Inf-Inf)", t, QNAN),
            ("max(-nan.123,1)", t, 0xfff8_0000_0000_0123),
            ("max(1,snan.1)", t, 0x7ff8_0000_0000_0001),
            ("max(-nan.2,nan.3)", t, 0xfff8_0000_0000_0002),
            ("min(-nan.2,snan.1)", t, 0x7ff8_0000_0000_0001),
            ("min(snan.1,1)", t, 0x7ff8_0000_0000_0001),
            ("neg(-nan.123)", t, 0x7ff8_0000_0000_0123),
            ("abs(-nan.123)", t, 0x7ff8_0000_0000_0123),
        ]);
    }
    // `(-a) * b`: Ignition и Maglev — FNEG, затем FMUL (неверная операция —
    // NaN по умолчанию); TurboFan сливает в FNMUL — FPNeg от NaN по умолчанию.
    want.extend([("mul(-0,Inf)", "ignition", QNAN), ("mul(-0,Inf)", "maglev", QNAN), ("mul(-0,Inf)", "turbofan", NQNAN)]);
    // `-NaN`: встроенная Negate и свёртка Maglev — бит знака. TurboFan
    // сворачивает тип NaN в канонический NaN — не проверяется.
    want.extend([("negNaN", "ignition", NQNAN), ("negNaN", "maglev", NQNAN)]);
    for t in WASM_TIERS {
        want.extend([
            ("f64.min(nan,1)", t, QNAN),
            ("f64.min(1,nan)", t, QNAN),
            ("f64.max(nan,1)", t, QNAN),
            ("f64.max(1,-nan.123)", t, 0xfff8_0000_0000_0123),
            ("f64.min(-0,0)", t, SIGN),
            ("f64.min(0,-0)", t, SIGN),
            ("f64.max(-0,0)", t, 0),
            ("f64.max(0,-0)", t, 0),
            ("f64.min(2,1)", t, ONE),
            ("f64.neg(nan)", t, NQNAN),
            ("f64.neg(-nan)", t, QNAN),
            ("f64.abs(-nan.123)", t, 0x7ff8_0000_0000_0123),
            ("f64.neg(0)", t, SIGN),
            ("f32.min(nan,1)", t, QNAN32),
            ("f32.max(1,nan)", t, QNAN32),
            ("f32.min(-0,0)", t, SIGN32),
            ("f32.max(-0,0)", t, 0),
            ("f32.neg(nan)", t, 0xffc0_0000),
            ("f32.abs(-nan.1)", t, 0x7fc0_0001),
            ("f64x2.min(nan,1|1,2)[0]", t, QNAN),
            ("f64x2.min(nan,1|1,2)[1]", t, ONE),
            ("f64x2.min(-0,0|0,-0)[0]", t, SIGN),
            ("f64x2.min(-0,0|0,-0)[1]", t, SIGN),
            ("f64x2.max(nan,1)", t, QNAN),
            ("f64x2.max(nan,-1)", t, QNAN),
            ("f64x2.max(-nan,1)", t, NQNAN),
            ("f64x2.max(1,nan)", t, QNAN),
            ("f64x2.max(-0,0)", t, 0),
            ("f64x2.max(0,-0)", t, 0),
            ("f64x2.max(1,2)", t, 2f64.to_bits()),
            ("f64x2.neg(nan)", t, NQNAN),
            ("f64x2.abs(-nan.123)", t, 0x7ff8_0000_0000_0123),
            // Relaxed на arm64 — те же FMIN/FMAX.
            ("f64x2.relaxed_min(nan,1)", t, QNAN),
            ("f64x2.relaxed_min(1,nan)", t, QNAN),
            ("f64x2.relaxed_min(-0,0)", t, SIGN),
            ("f64x2.relaxed_max(nan,1)", t, QNAN),
            ("f64x2.relaxed_max(0,-0)", t, 0),
            ("f64x2.relaxed_min(1,2)", t, ONE),
            ("f32x4.min(nan,1)", t, QNAN32),
            ("f32x4.max(nan,1)", t, QNAN32),
            ("f32x4.min(-0,0)", t, SIGN32),
            ("f32x4.relaxed_min(nan,1)", t, QNAN32),
            ("f32x4.relaxed_max(1,nan)", t, QNAN32),
            ("f64.max(snan.1,-nan.2)", t, 0x7ff8_0000_0000_0001),
            ("f64.min(-nan.2,nan.3)", t, 0xfff8_0000_0000_0002),
            ("f64.min(1,-nan.123)", t, 0xfff8_0000_0000_0123),
            ("f32.max(snan.1,1)", t, 0x7fc0_0001),
            ("f32.min(-nan.5,1)", t, 0xffc0_0005),
            ("f64.neg(snan.1)", t, 0xfff0_0000_0000_0001),
            ("f32.abs(-snan.1)", t, 0x7f80_0001),
            ("f64x2.min(snan.1,1)", t, 0x7ff8_0000_0000_0001),
            ("f64x2.max(-nan.123,1)", t, 0xfff8_0000_0000_0123),
            ("f64x2.max(1,-nan.123)", t, 0xfff8_0000_0000_0123),
            ("f64x2.neg(-nan.123)", t, 0x7ff8_0000_0000_0123),
            ("f32x4.max(-nan.5,1)", t, 0xffc0_0005),
            ("f32x4.min(1,snan.1)", t, 0x7fc0_0001),
            ("f64x2.relaxed_min(-nan.123,1)", t, 0xfff8_0000_0000_0123),
            ("f64x2.relaxed_max(1,snan.1)", t, 0x7ff8_0000_0000_0001),
            ("f64x2.relaxed_max(-0,0)", t, 0),
            ("f32x4.relaxed_min(-nan.5,1)", t, 0xffc0_0005),
            ("f32x4.relaxed_max(1,snan.1)", t, 0x7fc0_0001),
        ]);
    }
    expect(&r, want);
}

/// Биты V8 x64: на aarch64 — при FPCR.AH=1, если есть FEAT_AFP и V8 с патчем.
#[test]
fn x86_bits() {
    use untra_js_core::fpu;
    if !(fpu::afp_supported() && fpu::v8_ah_safe()) {
        eprintln!(
            "ПРОПУСК fpu_ah::x86_bits: FEAT_AFP {}, V8 с arm64-ah-safe-fp.patch {}",
            fpu::afp_supported(),
            fpu::v8_ah_safe()
        );
        return;
    }
    let r = run(Some(true), "x86_bits");
    dump("x86_bits", &r);
    const QNAN: u64 = 0x7ff8_0000_0000_0000;
    // Умолчательный NaN x86 (неверная операция, `0/0`) — со знаком.
    const DNAN: u64 = 0xfff8_0000_0000_0000;
    const DNAN32: u64 = 0xffc0_0000;
    const ONE: u64 = 0x3ff0_0000_0000_0000;
    let mut want: Vec<(&str, &str, u64)> = Vec::new();
    for t in JS_TIERS {
        // Ignition/Sparkplug — встроенные функции (`Negate`, `math.tq`
        // MathMax/MathMin, CSA Float64Neg/Abs/Max/Min), TurboFan —
        // `code-generator-x64.cc` (xorpd/andpd с константой; kSSEFloat64Max/Min:
        // NaN → OutOfLineLoadFloat64NaN, т. е. 0/0), Maglev —
        // `maglev/x64/maglev-ir-x64.cc` (Negpd/Abspd). `-x` в TurboFan —
        // `x * -1`, сводится к FloatNegate (`machine-optimization-reducer.h`).
        want.extend([
            ("div(0,0)", t, DNAN),
            ("neg(0/0)", t, QNAN),
            ("abs(0/0)", t, QNAN),
            ("min(-0,0)", t, SIGN),
            ("min(0,-0)", t, SIGN),
            ("max(-0,0)", t, 0),
            ("max(0,-0)", t, 0),
            ("mul(0,Inf)", t, DNAN),
            ("neg(0*Inf)", t, QNAN),
            ("mul(-0,Inf)", t, DNAN),
            ("sub(Inf,Inf)", t, DNAN),
            ("abs(Inf-Inf)", t, QNAN),
        ]);
        // Maglev x64: Float64MinMaxHelper при NaN — Pcmpeqd, все единицы.
        // ПК: не сверено на настоящем x86.
        let minmax_nan = if t == "maglev" { u64::MAX } else { DNAN };
        want.extend([("max(0/0,1)", t, minmax_nan), ("max(1,0/0)", t, minmax_nan), ("min(0/0,1)", t, minmax_nan)]);
        want.extend([
            ("max(-nan.123,1)", t, minmax_nan),
            ("max(1,snan.1)", t, minmax_nan),
            ("max(-nan.2,nan.3)", t, minmax_nan),
            ("min(-nan.2,snan.1)", t, minmax_nan),
            ("min(snan.1,1)", t, minmax_nan),
            ("neg(-nan.123)", t, 0x7ff8_0000_0000_0123),
            ("abs(-nan.123)", t, 0x7ff8_0000_0000_0123),
        ]);
    }
    // `-NaN`: `NaN` — 0x7ff8…; Ignition — встроенная Negate (xor), Maglev —
    // свёртка в C++ (`maglev-reducer-inl.h`, xorps у clang x64). TurboFan
    // сворачивает тип NaN в канонический NaN — не проверяется.
    want.extend([("negNaN", "ignition", DNAN), ("negNaN", "maglev", DNAN)]);
    for t in WASM_TIERS {
        // Liftoff — `liftoff-assembler-x64-inl.h` EmitFloatMinOrMax (NaN → 0/0);
        // TurboFan — kSSEFloat64Min/Max, kSSEFloat32Min/Max (0/0).
        want.extend([
            ("f64.min(nan,1)", t, DNAN),
            ("f64.min(1,nan)", t, DNAN),
            ("f64.max(nan,1)", t, DNAN),
            ("f64.max(1,-nan.123)", t, DNAN),
            ("f32.min(nan,1)", t, DNAN32),
            ("f32.max(1,nan)", t, DNAN32),
            // SIMD — `macro-assembler-shared-ia32-x64.cc` F64x2Min/F32x4Min
            // (NaN → со знаком, без нагрузки) и F64x2Max/F32x4Max (знак — от
            // распространённого NaN; ПК: не сверено на настоящем x86).
            ("f64x2.min(nan,1|1,2)[0]", t, DNAN),
            ("f32x4.min(nan,1)", t, DNAN32),
            ("f64x2.max(nan,1)", t, QNAN),
            ("f64x2.max(nan,-1)", t, DNAN),
            ("f64x2.max(-nan,1)", t, DNAN),
            ("f64x2.max(1,nan)", t, QNAN),
            ("f32x4.max(nan,1)", t, 0x7fc0_0000),
            // Relaxed — сырые minpd/maxpd(lhs, rhs): второй операнд при NaN и
            // при двух нулях (`instruction-selector-x64.cc` VisitF64x2RelaxedMin,
            // `liftoff-assembler-x64-inl.h` emit_f64x2_relaxed_min).
            ("f64x2.relaxed_min(nan,1)", t, ONE),
            ("f64x2.relaxed_min(1,nan)", t, QNAN),
            ("f64x2.relaxed_min(-0,0)", t, 0),
            ("f64x2.relaxed_max(nan,1)", t, ONE),
            ("f64x2.relaxed_max(0,-0)", t, SIGN),
            ("f32x4.relaxed_min(nan,1)", t, 0x3f80_0000),
            ("f32x4.relaxed_max(1,nan)", t, 0x7fc0_0000),
            // NaN со знаком и нагрузкой: скаляр — 0/0; SIMD — без нагрузки, знак
            // от распространённого NaN; relaxed — сырой операнд minpd/maxpd
            // (сигнальный не гасится). ПК: не сверено на настоящем x86.
            ("f64.max(snan.1,-nan.2)", t, DNAN),
            ("f64.min(-nan.2,nan.3)", t, DNAN),
            ("f64.min(1,-nan.123)", t, DNAN),
            ("f32.max(snan.1,1)", t, DNAN32),
            ("f32.min(-nan.5,1)", t, DNAN32),
            ("f64.neg(snan.1)", t, 0xfff0_0000_0000_0001),
            ("f32.abs(-snan.1)", t, 0x7f80_0001),
            ("f64x2.min(snan.1,1)", t, DNAN),
            ("f64x2.max(-nan.123,1)", t, DNAN),
            ("f64x2.max(1,-nan.123)", t, DNAN),
            ("f64x2.neg(-nan.123)", t, 0x7ff8_0000_0000_0123),
            ("f32x4.max(-nan.5,1)", t, DNAN32),
            ("f32x4.min(1,snan.1)", t, DNAN32),
            ("f64x2.relaxed_min(-nan.123,1)", t, ONE),
            ("f64x2.relaxed_max(1,snan.1)", t, 0x7ff0_0000_0000_0001),
            ("f64x2.relaxed_max(-0,0)", t, 0),
            ("f32x4.relaxed_min(-nan.5,1)", t, 0x3f80_0000),
            ("f32x4.relaxed_max(1,snan.1)", t, 0x7f80_0001),
        ]);
    }
    expect(&r, want);
}
