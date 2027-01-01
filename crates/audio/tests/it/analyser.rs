//! AnalyserNode против Chrome 157 linux-x64: `tests/chrome/fpjs.html` и
//! `tests/chrome/analyser.html#<имя>` (команда — в `SPEC.md`), sha256
//! выгрузок. План БПФ — по профилю x86-64 (`Kernel::Sse2`: план AVX, как у
//! Chrome на x86-64), поэтому числа сверяются на любом хосте.

use sha2::{Digest, Sha256};
use std::sync::Arc;
use untra_audio::{AudioBuffer, AudioError, OfflineAudioContext, OscillatorType, Param};

fn hex<T: Copy>(v: &[T], bytes: impl Fn(T) -> Vec<u8>) -> String {
    let raw: Vec<u8> = v.iter().flat_map(|&x| bytes(x)).collect();
    Sha256::digest(&raw).iter().map(|b| format!("{b:02x}")).collect()
}
fn hex_f32(v: &[f32]) -> String {
    hex(v, |x| x.to_le_bytes().to_vec())
}

/// FPJS: triangle 10 кГц -> analyser -> destination, 1 с при 44,1 кГц.
#[test]
fn fpjs_analyser() {
    let mut c = OfflineAudioContext::new(1, 44100, 44100.0).unwrap();
    c.set_oscillator_kernel(untra_audio::Kernel::Sse2);
    let o = c.create_oscillator();
    c.set_oscillator_type(o, OscillatorType::Triangle).unwrap();
    c.set_param(o, Param::Frequency, 10000.0).unwrap();
    let an = c.create_analyser();
    c.connect(o, an).unwrap();
    c.connect(an, c.destination()).unwrap();
    c.start(o, 0.0).unwrap();
    c.start_rendering().unwrap();
    let mut f = vec![0.0; c.fft_size(an).unwrap() as usize / 2];
    c.get_float_frequency_data(an, &mut f).unwrap();
    // Как их печатает JS (числа double из float32).
    let first: Vec<f64> = f[..4].iter().map(|&x| f64::from(x)).collect();
    assert_eq!(first, [-158.900_115_966_796_88, -163.057_388_305_664_06, -177.365_631_103_515_62, -196.270_874_023_437_5]);
    assert_eq!(hex_f32(&f), "336dfb58a791d8df21fbc4653984fa1549639fd3e9ab7c03bcc97ccc6751bff4");
}

#[test]
fn stereo_pull() {
    let mut c = OfflineAudioContext::new(1, 3000, 48000.0).unwrap();
    c.set_oscillator_kernel(untra_audio::Kernel::Sse2);
    let mut buf = AudioBuffer::new(2, 2500, 48000.0).unwrap();
    for ch in 0..2 {
        for (i, d) in buf.channel_mut(ch).unwrap().iter_mut().enumerate() {
            *d = (((i * (37 + ch * 16)) % 101) as f64 / 101.0 - 0.5) as f32;
        }
    }
    let src = c.create_buffer_source();
    c.set_buffer(src, Arc::new(buf)).unwrap();
    let an = c.create_analyser();
    c.set_fft_size(an, 512).unwrap();
    c.set_smoothing_time_constant(an, 0.0).unwrap();
    c.set_min_decibels(an, -90.0).unwrap();
    c.set_max_decibels(an, -10.0).unwrap();
    // Выход анализатора не подключён: узел обрабатывается автоматически.
    c.connect(src, an).unwrap();
    c.start(src, 0.0).unwrap();
    c.start_rendering().unwrap();
    assert_eq!(c.current_time(), 0.064);
    let mut f = vec![0.0; 256];
    c.get_float_frequency_data(an, &mut f).unwrap();
    let mut bf = vec![0u8; 256];
    c.get_byte_frequency_data(an, &mut bf).unwrap();
    let mut t = vec![0.0; 512];
    c.get_float_time_domain_data(an, &mut t).unwrap();
    let mut bt = vec![0u8; 512];
    c.get_byte_time_domain_data(an, &mut bt).unwrap();
    assert_eq!(hex_f32(&f), "e55d7bbbf430d89668b4f5035901398181b49af12d82a859a0e47c79cd3c4fb2");
    assert_eq!(hex(&bf, |x| vec![x]), "5341e6b2646979a70e57653007a1f310169421ec9bdd9f1a5648f75ade005af1");
    assert_eq!(hex_f32(&t), "e5a00aa9991ac8a5ee3109844d84a55583bd20572ad3ffcd42792f3c36b183ad");
    assert_eq!(hex(&bt, |x| vec![x]), "0dc50ed6e41c0a4d3eaa8c5a1e850607fd4bf2042596439f6112369e90f58364");
}

#[test]
fn big_fft_short_destination() {
    let mut c = OfflineAudioContext::new(1, 1000, 44100.0).unwrap();
    c.set_oscillator_kernel(untra_audio::Kernel::Sse2);
    let o = c.create_oscillator();
    c.set_param(o, Param::Frequency, 3000.0).unwrap();
    let an = c.create_analyser();
    c.set_fft_size(an, 32768).unwrap();
    c.connect(o, an).unwrap();
    c.connect(an, c.destination()).unwrap();
    c.start(o, 0.0).unwrap();
    c.start_rendering().unwrap();
    let mut f = vec![0.0; 100];
    c.get_float_frequency_data(an, &mut f).unwrap();
    let mut bf = vec![0u8; 16384];
    c.get_byte_frequency_data(an, &mut bf).unwrap();
    assert_eq!(hex_f32(&f), "b5f4e329aa30ad69432305dbdf98b10d4a7a5a318653bebe961fa3e5680c10de");
    assert_eq!(hex(&bf, |x| vec![x]), "4fe7b59af6de3b665b67788cc2f99892ab827efae3a467342b3bb4e3bc8e5bfe");
}

#[test]
fn settings_validation() {
    let mut c = OfflineAudioContext::new(1, 128, 44100.0).unwrap();
    c.set_oscillator_kernel(untra_audio::Kernel::Sse2);
    let an = c.create_analyser();
    assert_eq!(c.fft_size(an).unwrap(), 2048);
    assert_eq!(c.analyser_settings(an).unwrap(), (-100.0, -30.0, 0.8));
    for bad in [16, 65536, 1000] {
        assert!(matches!(c.set_fft_size(an, bad), Err(AudioError::IndexSize(_))));
    }
    assert!(c.set_min_decibels(an, -30.0).is_err());
    assert!(c.set_max_decibels(an, -100.0).is_err());
    assert!(c.set_smoothing_time_constant(an, 1.5).is_err());
    assert!(c.fft_size(c.destination()).is_err());
}

/// `getSum` CreepJS: сумма модулей в double по порядку.
fn abs_sum(v: &[f32]) -> f64 {
    v.iter().fold(0.0, |s, &x| s + f64::from(x).abs())
}

/// CreepJS (`tests/chrome/creepjs.html`): компрессор ведёт и в анализатор
/// без выхода, и в destination.
#[test]
fn creepjs_audio() {
    let mut c = OfflineAudioContext::new(1, 5000, 44100.0).unwrap();
    c.set_oscillator_kernel(untra_audio::Kernel::Sse2);
    let an = c.create_analyser();
    let o = c.create_oscillator();
    let k = c.create_dynamics_compressor();
    c.set_oscillator_type(o, OscillatorType::Triangle).unwrap();
    c.set_param(o, Param::Frequency, 10000.0).unwrap();
    c.set_param(k, Param::Threshold, -50.0).unwrap();
    c.set_param(k, Param::Knee, 40.0).unwrap();
    c.set_param(k, Param::Attack, 0.0).unwrap();
    c.connect(o, k).unwrap();
    c.connect(k, an).unwrap();
    c.connect(k, c.destination()).unwrap();
    c.start(o, 0.0).unwrap();
    let b = c.start_rendering().unwrap();
    let mut f = vec![0.0; 1024];
    c.get_float_frequency_data(an, &mut f).unwrap();
    let mut t = vec![0.0; 2048];
    c.get_float_time_domain_data(an, &mut t).unwrap();
    let d = b.channel(0).unwrap();
    assert_eq!(abs_sum(&d[4500..]), 124.043_477_766_965_22);
    assert_eq!(abs_sum(&f), 164_539.107_463_836_67);
    assert_eq!(abs_sum(&t), 502.599_928_772_83);
    assert_eq!(f64::from(c.reduction(k).unwrap()), -20.538_288_116_455_078);
    assert_eq!(hex_f32(d), "0d6f33df90bb7c70e12339d9c128f988eee40e58e1c53912b0df4445f927e95e");
    assert_eq!(hex_f32(&f), "9bfe5b737cc155880fc17af45f5f0af55b4597f99eca0a7b2f0e0024e295f5b8");
    assert_eq!(hex_f32(&t), "ac91d3c7861c617a1b04cde8fbcad186d2b65157ebf5ef6eed23bde298e505a9");
}
