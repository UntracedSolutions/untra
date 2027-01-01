// Copyright (C) 2010 Google Inc. All rights reserved.
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions
// are met:
//
// 1.  Redistributions of source code must retain the above copyright
//     notice, this list of conditions and the following disclaimer.
// 2.  Redistributions in binary form must reproduce the above copyright
//     notice, this list of conditions and the following disclaimer in the
//     documentation and/or other materials provided with the distribution.
//
// THIS SOFTWARE IS PROVIDED BY APPLE AND ITS CONTRIBUTORS "AS IS" AND ANY
// EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED
// WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
// DISCLAIMED. IN NO EVENT SHALL APPLE OR ITS CONTRIBUTORS BE LIABLE FOR ANY
// DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES
// (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES;
// LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND
// ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
// (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF
// THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
//
// Перенесено из Chromium 157.0.8103.78, third_party/blink/renderer/modules/webaudio/
//   audio_param.cc.

//! `AudioParam` (Blink `audio_param.cc`, `audio_param_handler.cc`): значение и `setValueAtTime`
//! движка `untra_audio`; границы номинального диапазона — как у конструкторов узлов Blink.

use super::Ctx;
use crate::Dom;
use untra_audio::{NodeId, Param as EngineParam};
use untra_bindings::AudioParamMethods;
use untra_js::{Fallible, Gc, Member, Scope, Trace, Wrappable, WrapperSlot};

#[derive(Trace)]
pub struct Param {
    wrapper: WrapperSlot,
    ctx: Member<Ctx>,
    #[no_trace]
    id: NodeId,
    #[no_trace]
    param: EngineParam,
    /// `defaultValue`, `minValue`, `maxValue`.
    #[no_trace]
    bounds: (f32, f32, f32),
}

impl Wrappable for Param {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "AudioParam"
    }
}

/// Номинальный диапазон параметра (Blink `GainNode`, `DynamicsCompressorNode`, `OscillatorNode`
/// конструкторы: `min_value`, `max_value`).
fn range(param: EngineParam, sample_rate: f32) -> (f32, f32) {
    match param {
        EngineParam::Gain | EngineParam::PlaybackRate => (f32::MIN, f32::MAX),
        EngineParam::Threshold => (-100.0, 0.0),
        EngineParam::Knee => (0.0, 40.0),
        EngineParam::Ratio => (1.0, 20.0),
        EngineParam::Attack | EngineParam::Release => (0.0, 1.0),
        EngineParam::Frequency => (-(sample_rate / 2.0), sample_rate / 2.0),
        EngineParam::Detune => {
            let m = 1200.0 * f32::MAX.log2();
            (-m, m)
        }
    }
}

impl Param {
    pub(super) fn make<'s>(
        cx: &mut Scope<'s, '_>,
        ctx: Gc<'s, Ctx>,
        id: NodeId,
        param: EngineParam,
    ) -> Gc<'s, Param> {
        let (default, rate) = Ctx::engine_read(ctx, cx, |e| (e.param(id, param).unwrap_or(0.0), e.sample_rate()));
        let (min, max) = range(param, rate);
        let p = Gc::new(cx, Param { wrapper: WrapperSlot::new(), ctx: Member::empty(), id, param, bounds: (default, min, max) });
        p.ctx.set(cx, Some(ctx));
        p
    }

    pub(super) fn ctx<'s>(this: Gc<'s, Self>, cx: &Scope<'s, '_>) -> Gc<'s, Ctx> {
        this.ctx.get(cx).expect("контекст параметра")
    }
}

impl AudioParamMethods<Dom> for Param {
    fn value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f32 {
        let (id, p) = (this.id, this.param);
        Ctx::with_engine(Self::ctx(this, cx), cx, |e| e.param(id, p)).unwrap_or_default()
    }

    /// Blink `AudioParam::setValue`: приведение к диапазону и `setValueAtTime(value, currentTime)`.
    fn set_value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: f32) -> Fallible<()> {
        let (id, p) = (this.id, this.param);
        Ctx::with_engine(Self::ctx(this, cx), cx, |e| e.set_param(id, p, value))
    }

    fn default_value<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f32 {
        this.bounds.0
    }

    fn min_value<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f32 {
        this.bounds.1
    }

    fn max_value<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f32 {
        this.bounds.2
    }

    fn set_value_at_time<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: f32, time: f64) -> Fallible<Gc<'s, Self>> {
        let (id, p) = (this.id, this.param);
        Ctx::with_engine(Self::ctx(this, cx), cx, |e| e.set_param_at_time(id, p, value, time))?;
        Ok(this)
    }
}
