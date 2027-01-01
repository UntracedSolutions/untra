//! AudioBufferSourceNode против Chrome 157 linux-x64:
//! `tests/chrome/playback.html#<имя>` (команда — в `SPEC.md`), sha256 обоих
//! каналов выхода (контекст 2 канала, 1200 кадров, 44,1 кГц).

use sha2::{Digest, Sha256};
use std::sync::Arc;
use untra_audio::{AudioBuffer, NodeId, OfflineAudioContext, Param};

/// Как `buf()` страницы: `((i*p)%2001-1000)/1000`, `p = 7919 + 13*канал`.
fn buf(channels: u32, len: usize, sr: f32) -> Arc<AudioBuffer> {
    let mut b = AudioBuffer::new(channels, len, sr).unwrap();
    for k in 0..channels as usize {
        for (i, d) in b.channel_mut(k).unwrap().iter_mut().enumerate() {
            *d = ((((i * (7919 + 13 * k)) % 2001) as f64 - 1000.0) / 1000.0) as f32;
        }
    }
    Arc::new(b)
}

fn render(setup: impl Fn(&mut OfflineAudioContext, NodeId)) -> [String; 2] {
    let mut c = OfflineAudioContext::new(2, 1200, 44100.0).unwrap();
    let s = c.create_buffer_source();
    setup(&mut c, s);
    c.connect(s, c.destination()).unwrap();
    let out = c.start_rendering().unwrap();
    [0, 1].map(|ch| {
        let bytes: Vec<u8> = out.channel(ch).unwrap().iter().flat_map(|x| x.to_le_bytes()).collect();
        Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect()
    })
}

fn mono(h: &str) -> [String; 2] {
    [h.to_owned(), h.to_owned()]
}

#[test]
fn playback_rate_and_detune() {
    let h = render(|c, s| {
        c.set_buffer(s, buf(1, 700, 44100.0)).unwrap();
        c.set_param(s, Param::PlaybackRate, 0.75).unwrap();
        c.start(s, 0.0).unwrap();
    });
    assert_eq!(h, mono("cdc79860f1b9615cd87df003e44801eafe7e965d031bec2036766e4ff9b3e83e"));
    let h = render(|c, s| {
        c.set_buffer(s, buf(1, 700, 44100.0)).unwrap();
        c.set_param(s, Param::Detune, 300.0).unwrap();
        c.start(s, 0.0).unwrap();
    });
    assert_eq!(h, mono("ae3c0f83846f060386321b3c5a0317fc083aba6dcf05947b421feb7936b69c7d"));
    // Смена скорости по шкале AudioParam и остановка.
    let h = render(|c, s| {
        c.set_buffer(s, buf(1, 2000, 44100.0)).unwrap();
        c.set_param_at_time(s, Param::PlaybackRate, 2.0, 0.005).unwrap();
        c.start(s, 0.0).unwrap();
        c.stop(s, 0.02).unwrap();
    });
    assert_eq!(h, mono("53a0132ab2e6773cf6be5fa17b96d42ddc98907c72c16a0ba0e20481cb6d43e3"));
}

#[test]
fn looping() {
    let h = render(|c, s| {
        c.set_buffer(s, buf(2, 500, 44100.0)).unwrap();
        c.set_loop(s, true).unwrap();
        c.set_loop_start(s, 0.001).unwrap();
        c.set_loop_end(s, 0.004).unwrap();
        c.start(s, 0.0).unwrap();
    });
    assert_eq!(
        h,
        [
            "63b7b984723fc1a0b117ff3f0a820c88b537c941ece66700daa62d996173df34".to_owned(),
            "d21adc6717750bf5daea292cd8c5497690a488b25ed7e99d91fa69059656d11b".to_owned()
        ]
    );
    let h = render(|c, s| {
        c.set_buffer(s, buf(1, 300, 44100.0)).unwrap();
        c.set_loop(s, true).unwrap();
        c.start(s, 0.0001).unwrap();
    });
    assert_eq!(h, mono("f1760f2b5f26d4b3801fca5c4691e5ad2faf205002c7c5e4eab852bf43118ce5"));
    let h = render(|c, s| {
        c.set_buffer(s, buf(1, 400, 44100.0)).unwrap();
        c.set_loop(s, true).unwrap();
        c.set_loop_start(s, 0.002).unwrap();
        c.set_param(s, Param::PlaybackRate, 1.37).unwrap();
        c.start(s, 0.0).unwrap();
    });
    assert_eq!(h, mono("7e921b963a437b992df210cc72c080427caec30d1375782fc2926da69c69c18b"));
}

#[test]
fn reverse() {
    let h = render(|c, s| {
        c.set_buffer(s, buf(1, 400, 44100.0)).unwrap();
        c.set_loop(s, true).unwrap();
        c.set_param(s, Param::PlaybackRate, -0.6).unwrap();
        c.start(s, 0.0).unwrap();
    });
    assert_eq!(h, mono("fc2ee41444ea8de7e69520535b6fc725ca414cc7f900f34cffe1b26d24c8e919"));
    let h = render(|c, s| {
        c.set_buffer(s, buf(1, 400, 44100.0)).unwrap();
        c.set_param(s, Param::PlaybackRate, -1.0).unwrap();
        c.start_grain(s, 0.0, 0.005, None).unwrap();
    });
    assert_eq!(h, mono("da18e83a4907432c58b192caae763470565be0d8e4944a931e1004642c6c29ad"));
}

#[test]
fn resample_and_grains() {
    let h = render(|c, s| {
        c.set_buffer(s, buf(1, 600, 22050.0)).unwrap();
        c.start(s, 0.0).unwrap();
    });
    assert_eq!(h, mono("ea659186cfa99ccac0bf0edfac59daeb27eb25e24018c27ce6b55a97578d37e2"));
    let h = render(|c, s| {
        c.set_buffer(s, buf(1, 1000, 44100.0)).unwrap();
        c.start_grain(s, 0.0003, 0.002, Some(0.01)).unwrap();
    });
    assert_eq!(h, mono("e66fd9ceb77f7b29086a59be05f6785ed677a68a61acdd3d597190d6e660578e"));
    let h = render(|c, s| {
        c.set_buffer(s, buf(1, 1000, 48000.0)).unwrap();
        c.set_param(s, Param::PlaybackRate, 1.5).unwrap();
        c.start_grain(s, 0.0, 0.001, Some(0.005)).unwrap();
    });
    assert_eq!(h, mono("39f029c2a6d92d49d7f66da7e4a9adac2e4962bb40c62fc1427a417ab5101f8a"));
}
