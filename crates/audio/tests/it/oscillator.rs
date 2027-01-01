//! Осциллятор против Chrome 157 linux-x64: `tests/chrome/oscillator.html#<имя>`
//! (команда — в `SPEC.md`), sha256 сырых float32 выхода. План БПФ таблиц волн
//! и векторное ядро осциллятора — по профилю x86-64 (`Kernel::Sse2`), поэтому
//! числа сверяются на любом хосте.

use sha2::{Digest, Sha256};
use untra_audio::{NodeId, OfflineAudioContext, OscillatorType, Param};

fn render(sr: f32, len: usize, start: f64, stop: Option<f64>, setup: impl Fn(&mut OfflineAudioContext, NodeId)) -> String {
    let mut c = OfflineAudioContext::new(1, len, sr).unwrap();
    c.set_oscillator_kernel(untra_audio::Kernel::Sse2);
    let o = c.create_oscillator();
    setup(&mut c, o);
    c.connect(o, c.destination()).unwrap();
    c.start(o, start).unwrap();
    if let Some(t) = stop {
        c.stop(o, t).unwrap();
    }
    let out = c.start_rendering().unwrap();
    let bytes: Vec<u8> = out.channel(0).unwrap().iter().flat_map(|x| x.to_le_bytes()).collect();
    Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn basic(kind: OscillatorType, f: f32) -> impl Fn(&mut OfflineAudioContext, NodeId) {
    move |c, o| {
        c.set_oscillator_type(o, kind).unwrap();
        c.set_param(o, Param::Frequency, f).unwrap();
    }
}

#[test]
fn basic_waveforms() {
    use OscillatorType::*;
    let cases = [
        (44100.0, 1024, basic(Triangle, 10000.0), "12e223e314b7cecc4c0b694fdb5a3431ea6ce5c880eefcfff42b19ddb9bafae7"),
        (48000.0, 512, basic(Sawtooth, 1234.5), "60f77ac500a68fb508acd8418701eb2c7977d796cf976738dcbd9ac33e79b69b"),
        (44100.0, 512, basic(Square, 30.0), "b0d3de22788daeb6ecd093b323aab66d151917c67c35bb3aa415f4e37c36d8e7"),
        (96000.0, 256, basic(Triangle, 10000.0), "6b40594e3dd3cdfdf6a7ee049ad30f984aff97c7f3682ec14867883b561c6a00"),
        // 3- и 5-точечная интерполяция (малый шаг по таблице).
        (44100.0, 1024, basic(Sine, 2.0), "22810eb189eab6f2b5a28dadc16fd571c7ab16aecf8609d3ef26cd5d0a5a824c"),
        (44100.0, 1024, basic(Sine, 1.0), "ae63f913e9a956c946582bdb85771603613a40a8b0ff6a68d4602b91cf61984a"),
    ];
    for (sr, len, setup, want) in cases {
        assert_eq!(render(sr, len, 0.0, None, setup), want);
    }
    // По умолчанию — синус 440 Гц без событий шкалы.
    assert_eq!(render(44100.0, 512, 0.0, None, |_, _| {}), "cd88d2424af9bd7800ee8167ac6531b790aae66988f3034c5f3ea1b86f513488");
}

#[test]
fn detune_start_stop() {
    let h = render(44100.0, 1024, 0.001, Some(0.01), |c, o| c.set_param(o, Param::Detune, 700.0).unwrap());
    assert_eq!(h, "4a0ac5ccbaf62f1fe9bee42c6969fbcc447affa2c8b595430590d8a3a075c9f9");
}

#[test]
fn custom_waves() {
    let h = render(44100.0, 1024, 0.0, None, |c, o| {
        let w = c.create_periodic_wave(&[0.0, 0.5, 0.2], &[0.0, 1.0, 0.3], false).unwrap();
        c.set_periodic_wave(o, w).unwrap();
        c.set_param(o, Param::Frequency, 3000.0).unwrap();
        c.set_param_at_time(o, Param::Frequency, 5000.0, 300.0 / 44100.0).unwrap();
    });
    assert_eq!(h, "66fb7c2b126c6c7e0bc41118cd3476117186455e4b995526ece2553542e9d5b6");
    let h = render(44100.0, 512, 0.0, None, |c, o| {
        let w = c.create_periodic_wave(&[0.0, 0.0, 0.0, 0.25], &[0.0, 1.0, 0.0, 0.0], true).unwrap();
        c.set_periodic_wave(o, w).unwrap();
        c.set_param(o, Param::Frequency, 700.0).unwrap();
    });
    assert_eq!(h, "be3336b7f388ffcdc2a5832770ce6fa7bccd377dcb83922ded4c97c9dc470c34");
}
