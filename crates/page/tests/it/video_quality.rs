//! `HTMLVideoElement.getVideoPlaybackQuality()` и `VideoPlaybackQuality` (`untra-dom`,
//! `video_quality.rs`). Ожидания сняты с Chrome for Testing 157 Linux.
//! Без воспроизведения плеера нет — счётчики 0.
#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};

fn load(html: &str) -> Page {
    let profile = untra_profile::load(include_str!("../../../profile/examples/windows-x64-cft157-ref-amd-graphite.json")).expect("профиль");
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://example.test/").expect("URL")),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
    p
}

fn eval(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| panic!("{e}"))
}

#[test]
fn quality_of_video_without_source() {
    let mut p = load("<!DOCTYPE html><video id=v></video>");
    let got = eval(
        &mut p,
        "const v = document.getElementById('v'), a = performance.now(), q = v.getVideoPlaybackQuality(), b = performance.now();
         [Object.prototype.toString.call(q), typeof q.creationTime, q.creationTime >= a && q.creationTime <= b,
          q.totalVideoFrames, q.droppedVideoFrames, q.corruptedVideoFrames, q === v.getVideoPlaybackQuality(),
          Object.getOwnPropertyNames(VideoPlaybackQuality.prototype), JSON.stringify(q)].join('|')",
    );
    assert_eq!(
        got,
        "[object VideoPlaybackQuality]|number|true|0|0|0|false|creationTime,totalVideoFrames,droppedVideoFrames,corruptedVideoFrames,constructor|{}"
    );
}

#[test]
fn interface_is_not_constructible() {
    let mut p = load("<!DOCTYPE html>");
    let got = eval(&mut p, "try { new VideoPlaybackQuality(); 'ok' } catch (e) { String(e) }");
    assert_eq!(got, "TypeError: Failed to construct 'VideoPlaybackQuality': Illegal constructor");
}

#[test]
fn creation_time_advances() {
    let mut p = load("<!DOCTYPE html><video id=v></video>");
    let got = eval(&mut p, "const v = document.getElementById('v'); const t0 = v.getVideoPlaybackQuality().creationTime; let x = 0; for (let i = 0; i < 3e5; i++) x += i; v.getVideoPlaybackQuality().creationTime >= t0");
    assert_eq!(got, "true");
}

#[test]
fn audio_has_no_method() {
    let mut p = load("<!DOCTYPE html><audio id=a></audio>");
    assert_eq!(eval(&mut p, "typeof document.getElementById('a').getVideoPlaybackQuality"), "undefined");
    assert_eq!(eval(&mut p, "typeof HTMLVideoElement.prototype.getVideoPlaybackQuality + typeof HTMLMediaElement.prototype.getVideoPlaybackQuality"), "functionundefined");
}

#[test]
fn method_shape_and_illegal_invocation() {
    let mut p = load("<!DOCTYPE html>");
    let got = eval(
        &mut p,
        "const f = HTMLVideoElement.prototype.getVideoPlaybackQuality; let e; try { f.call(document.createElement('div')) } catch (x) { e = String(x) }
         [f.name, f.length, e].join('|')",
    );
    assert_eq!(got, "getVideoPlaybackQuality|0|TypeError: Illegal invocation");
}
