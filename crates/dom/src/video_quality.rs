// Copyright 2013 Google Inc. (Blink `modules/mediasource`; BSD-3-Clause, см. LICENSE
// Chromium). Перенос на Rust — Untra (ADR 010 п. 5).
//! `HTMLVideoElement.getVideoPlaybackQuality()` и `VideoPlaybackQuality` (Blink
//! `modules/mediasource/html_video_element_media_source.cc`, `video_playback_quality.cc`).
//!
//! Счётчики берутся у `WebMediaPlayer` элемента (`DecodedFrameCount`, `DroppedFrameCount`,
//! `CorruptedFrameCount`); без плеера — 0. Плеера (декодера) в Untra нет, поэтому кадров не
//! бывает и счётчики всегда 0, как у Chrome для элемента без воспроизведения. Время создания —
//! `performance.now()` окна документа элемента; у документа без окна — 0.

use crate::{Dom, Node, Window};
use untra_bindings::{HTMLVideoElementMethods, VideoPlaybackQualityMethods};
use untra_js::{Gc, Scope, Trace, Wrappable, WrapperSlot};

/// Состояние плеера элемента: кадры декодированные, потерянные, испорченные.
#[derive(Clone, Copy, Default)]
struct Frames {
    total: u32,
    dropped: u32,
    corrupted: u32,
}

/// Счётчики плеера элемента `video`; плеера нет — нули (Blink: `GetWebMediaPlayer() == null`).
fn player_frames(_video: &Node) -> Frames {
    Frames::default()
}

/// `VideoPlaybackQuality`: снимок на момент вызова.
#[derive(Trace)]
pub struct VideoPlaybackQuality {
    wrapper: WrapperSlot,
    #[no_trace]
    creation_time: f64,
    #[no_trace]
    frames: Frames,
}

impl Wrappable for VideoPlaybackQuality {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "VideoPlaybackQuality"
    }
}

/// Окно документа элемента (Blink `document.domWindow()`).
fn window_of<'s>(cx: &mut Scope<'s, '_>, video: Gc<'s, Node>) -> Option<Gc<'s, Window>> {
    let doc = <Node as untra_bindings::NodeMethods<Dom>>::owner_document(video, cx).unwrap_or(video);
    crate::node::window_of(cx, doc)
}

impl HTMLVideoElementMethods<Dom> for Node {
    fn get_video_playback_quality<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, VideoPlaybackQuality> {
        let frames = player_frames(&this);
        let creation_time = match window_of(cx, this) {
            Some(w) => {
                let p = <Window as untra_bindings::WindowMethods<Dom>>::performance(w, cx);
                <crate::performance::Performance as untra_bindings::PerformanceMethods<Dom>>::now(p, cx)
            }
            None => 0.0,
        };
        Gc::new(cx, VideoPlaybackQuality { wrapper: WrapperSlot::new(), creation_time, frames })
    }
}

impl VideoPlaybackQualityMethods<Dom> for VideoPlaybackQuality {
    fn creation_time<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f64 {
        this.creation_time
    }
    fn total_video_frames<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> u32 {
        this.frames.total
    }
    fn dropped_video_frames<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> u32 {
        this.frames.dropped
    }
    fn corrupted_video_frames<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> u32 {
        this.frames.corrupted
    }
}
