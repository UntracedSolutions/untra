//! Числа — из Chrome 157 (linux-x64), страница `tests/chrome/buffer_source.html`;
//! команда получения — в `SPEC.md`.

use sha2::{Digest, Sha256};
use std::sync::Arc;
use untra_audio::{AudioBuffer, OfflineAudioContext, Param};

struct Run {
    sum: f64,
    sha256: String,
    /// Как видит JS: f32, расширенный до double.
    reduction: Option<f64>,
}

fn run(gain: Option<f32>, compress: bool, len: usize) -> Run {
    let mut c = OfflineAudioContext::new(1, len, 44100.0).unwrap();
    let mut b = AudioBuffer::new(1, len, 44100.0).unwrap();
    for (i, x) in b.channel_mut(0).unwrap().iter_mut().enumerate() {
        *x = ((((i * 7919) % 2001) as f64 - 1000.0) / 1000.0) as f32;
    }
    let s = c.create_buffer_source();
    c.set_buffer(s, Arc::new(b)).unwrap();
    let mut n = s;
    if let Some(v) = gain {
        let g = c.create_gain();
        c.set_param(g, Param::Gain, v).unwrap();
        c.connect(n, g).unwrap();
        n = g;
    }
    let mut k = None;
    if compress {
        let id = c.create_dynamics_compressor();
        for (p, v) in [
            (Param::Threshold, -50.0),
            (Param::Knee, 40.0),
            (Param::Ratio, 12.0),
            (Param::Attack, 0.0),
            (Param::Release, 0.25),
        ] {
            c.set_param(id, p, v).unwrap();
        }
        c.connect(n, id).unwrap();
        n = id;
        k = Some(id);
    }
    c.connect(n, c.destination()).unwrap();
    c.start(s, 0.0).unwrap();
    let out = c.start_rendering().unwrap();
    let d = out.channel(0).unwrap();
    // Как в JS: сумма в double.
    let sum = d.iter().take(5000).skip(4500).map(|x| f64::from(x.abs())).sum();
    let bytes: Vec<u8> = d.iter().flat_map(|x| x.to_le_bytes()).collect();
    let sha256 = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    Run { sum, sha256, reduction: k.map(|k| f64::from(c.reduction(k).unwrap())) }
}

#[test]
fn gain_matches_chrome() {
    let r = run(Some(0.3), false, 5000);
    assert_eq!(r.sha256, "547f928a7f2bb3d6cd136a731078b0efb0c666fbd49a82539a9bfd660160e25d");
    assert_eq!(r.sum, 75.03000296570826);
}

#[test]
fn compressor_matches_chrome() {
    let r = run(None, true, 5000);
    assert_eq!(r.sha256, "8c7d393f812dd8f787a8eaf244c89f15debcdbd1bbf83b11f5617b95445988f5");
    assert_eq!(r.sum, 101.70824127364904);
    assert_eq!(r.reduction, Some(-20.965686798095703));
}

#[test]
fn gain_then_compressor_matches_chrome() {
    let r = run(Some(0.3), true, 5000);
    assert_eq!(r.sha256, "87d329354409d9876727d544aa8695ca44d0f2670aaa61ce568684dee16eb50a");
    assert_eq!(r.sum, 72.47012873974745);
    assert_eq!(r.reduction, Some(-18.00719451904297));
}

#[test]
fn partial_last_quantum_matches_chrome() {
    let r = run(None, true, 4321);
    assert_eq!(r.sha256, "2e962f94e3417676a6e9404fc50b1ed1e8114469161d536be5054231c382c70e");
    assert_eq!(r.reduction, Some(-21.000455856323242));
}

/// Сценарий FPJS (`tests/chrome/fpjs.html`): triangle 10 кГц → компрессор →
/// destination. План БПФ таблиц волн и ядро осциллятора — по профилю x86-64
/// (`Kernel::Sse2`), поэтому числа linux-x64 сверяются на любом хосте.
#[test]
fn fpjs_oscillator_matches_chrome() {
    use untra_audio::OscillatorType;
    let mut c = OfflineAudioContext::new(1, 5000, 44100.0).unwrap();
    c.set_oscillator_kernel(untra_audio::Kernel::Sse2);
    let o = c.create_oscillator();
    c.set_oscillator_type(o, OscillatorType::Triangle).unwrap();
    c.set_param(o, Param::Frequency, 10000.0).unwrap();
    let k = c.create_dynamics_compressor();
    for (p, v) in
        [(Param::Threshold, -50.0), (Param::Knee, 40.0), (Param::Ratio, 12.0), (Param::Attack, 0.0), (Param::Release, 0.25)]
    {
        c.set_param(k, p, v).unwrap();
    }
    c.connect(o, k).unwrap();
    c.connect(k, c.destination()).unwrap();
    c.start(o, 0.0).unwrap();
    let out = c.start_rendering().unwrap();
    let d = out.channel(0).unwrap();
    let sum: f64 = d[4500..5000].iter().map(|x| f64::from(x.abs())).sum();
    let bytes: Vec<u8> = d.iter().flat_map(|x| x.to_le_bytes()).collect();
    let sha256: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(sum, 124.04347776696522);
    assert_eq!(sha256, "0d6f33df90bb7c70e12339d9c128f988eee40e58e1c53912b0df4445f927e95e");
    assert_eq!(f64::from(c.reduction(k).unwrap()), -20.538288116455078);
}
