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
// 3.  Neither the name of Apple Computer, Inc. ("Apple") nor the names of
//     its contributors may be used to endorse or promote products derived
//     from this software without specific prior written permission.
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
//   audio_buffer.cc.

//! `AudioBuffer` (Blink `audio_buffer.cc`): каналы — `Float32Array` страницы, один и тот же
//! объект на каждый вызов `getChannelData` (запись в массив видна буферу).

use super::{dom_err, outside_range};
use crate::Dom;
use untra_audio::AudioBuffer as EngineBuffer;
use untra_bindings::AudioBufferMethods;
use untra_js::{BufferKind, Error, Fallible, Gc, JsBuffer, MemberVec, Scope, Trace, TracedRef, Wrappable, WrapperSlot};

#[derive(Trace)]
pub struct Buffer {
    wrapper: WrapperSlot,
    #[no_trace]
    sample_rate: f32,
    #[no_trace]
    length: usize,
    channels: MemberVec<Channel>,
}

/// Канал буфера: `Float32Array` лежит в поле GC-объекта (ссылки допустимы только там).
#[derive(Trace)]
struct Channel {
    data: TracedRef,
}

impl Wrappable for Buffer {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "AudioBuffer"
    }
}

fn memory() -> Error {
    dom_err("NotSupportedError", "The audio buffer could not be created due to memory limitations.")
}

impl Buffer {
    /// Blink `AudioBuffer::Create(channels, frames, sampleRate, exception_state)`.
    pub(super) fn create<'s>(cx: &mut Scope<'s, '_>, channels: u32, frames: u32, sample_rate: f32) -> Fallible<Gc<'s, Buffer>> {
        if channels == 0 || channels > untra_audio::MAX_CHANNELS {
            return Err(dom_err(
                "NotSupportedError",
                outside_range("number of channels", channels, 1, untra_audio::MAX_CHANNELS),
            ));
        }
        if !(3000.0..=768000.0).contains(&sample_rate) {
            return Err(dom_err("NotSupportedError", outside_range("sample rate", sample_rate, 3000, 768000)));
        }
        if frames == 0 {
            return Err(dom_err(
                "NotSupportedError",
                "The number of frames provided (0) is less than or equal to the minimum bound (0).",
            ));
        }
        let data = EngineBuffer::new(channels, frames as usize, sample_rate).map_err(super::engine_err)?;
        Self::from_engine(cx, &data)
    }

    /// Буфер страницы из буфера движка (результат рендера): данные копируются в `Float32Array`.
    pub(super) fn from_engine<'s>(cx: &mut Scope<'s, '_>, data: &EngineBuffer) -> Fallible<Gc<'s, Buffer>> {
        let this = Gc::new(
            cx,
            Buffer { wrapper: WrapperSlot::new(), sample_rate: data.sample_rate(), length: data.length(), channels: MemberVec::new() },
        );
        for i in 0..data.number_of_channels() {
            let samples = data.channel(i).unwrap_or(&[]);
            let bytes: Vec<u8> = samples.iter().flat_map(|v| v.to_le_bytes()).collect();
            let array = JsBuffer::new(cx, BufferKind::Float32, bytes).ok_or_else(memory)?;
            let ch = Gc::new(cx, Channel { data: TracedRef::empty() });
            ch.data.set(cx, Some(array.into()));
            this.channels.push(cx, ch);
        }
        Ok(this)
    }

    fn channel<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Fallible<JsBuffer<'s>> {
        let n = this.channels.len(cx);
        let Some(r) = this.channels.get(cx, index as usize) else {
            return Err(dom_err(
                "IndexSizeError",
                format!("channel index ({index}) exceeds number of channels ({n})"),
            ));
        };
        r.data.get(cx).and_then(|v| v.as_buffer()).ok_or_else(memory)
    }

    fn checked_channel<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, number: u32) -> Fallible<JsBuffer<'s>> {
        let n = this.channels.len(cx);
        if number as usize >= n {
            return Err(dom_err("IndexSizeError", outside_range("channelNumber", number as i32, 0, n as i64 - 1)));
        }
        Self::channel(this, cx, number)
    }

    fn floats<'s>(cx: &mut Scope<'s, '_>, array: JsBuffer<'s>) -> Fallible<Vec<f32>> {
        if array.kind() != BufferKind::Float32 {
            return Err(Error::Type("The provided value is not of type 'Float32Array'.".into()));
        }
        Ok(array.to_vec(cx).as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect())
    }
}

impl AudioBufferMethods<Dom> for Buffer {
    fn length<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> u32 {
        this.length as u32
    }

    /// Blink `AudioBuffer::duration`: `length / sampleRate`.
    fn duration<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f64 {
        this.length as f64 / f64::from(this.sample_rate)
    }

    fn sample_rate<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f32 {
        this.sample_rate
    }

    fn number_of_channels<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        this.channels.len(cx) as u32
    }

    fn get_channel_data<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Fallible<JsBuffer<'s>> {
        Self::channel(this, cx, index)
    }

    /// Blink `AudioBuffer::copyFromChannel`.
    fn copy_from_channel<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        destination: JsBuffer<'s>,
        channel_number: u32,
        buffer_offset: u32,
    ) -> Fallible<()> {
        let mut dst = Self::floats(cx, destination)?;
        if dst.is_empty() {
            return Ok(());
        }
        let channel = Self::checked_channel(this, cx, channel_number)?;
        let src = Self::floats(cx, channel)?;
        let offset = buffer_offset as usize;
        if offset >= src.len() {
            return Ok(());
        }
        let count = dst.len().min(src.len() - offset);
        dst[..count].copy_from_slice(&src[offset..offset + count]);
        let bytes: Vec<u8> = dst.iter().flat_map(|v| v.to_le_bytes()).collect();
        destination.write(cx, &bytes);
        Ok(())
    }

    /// Blink `AudioBuffer::copyToChannel`.
    fn copy_to_channel<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        source: JsBuffer<'s>,
        channel_number: u32,
        buffer_offset: u32,
    ) -> Fallible<()> {
        let src = Self::floats(cx, source)?;
        if src.is_empty() {
            return Ok(());
        }
        let array = Self::checked_channel(this, cx, channel_number)?;
        let mut dst = Self::floats(cx, array)?;
        let offset = buffer_offset as usize;
        if offset >= dst.len() {
            return Ok(());
        }
        let count = src.len().min(dst.len() - offset);
        dst[offset..offset + count].copy_from_slice(&src[..count]);
        let bytes: Vec<u8> = dst.iter().flat_map(|v| v.to_le_bytes()).collect();
        array.write(cx, &bytes);
        Ok(())
    }
}
