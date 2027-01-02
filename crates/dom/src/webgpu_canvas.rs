// Copyright 2022 The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file of Chromium.
//
// Перенесено из Chromium 157.0.8103.78, third_party/blink/renderer/:
//   modules/webgpu/gpu_canvas_context.cc (`GPUCanvasContext`: `getHTMLOrOffscreenCanvas`,
//   `unconfigure`, `getConfiguration`, `getCurrentTexture`, `TransferToImageBitmap`),
//   core/html/canvas/html_canvas_element.cc и core/offscreencanvas/offscreen_canvas.cc
//   (контекст холста — один, другой тип — `null`).

//! `GPUCanvasContext`: контекст холста для WebGPU. Настроить его нечем — `GPUDevice` нет (ADR 162),
//! поэтому состояние одно, «не настроен»: кадра нет, холст прозрачен.

use crate::Dom;
use crate::node::{Node, dom_err};
use crate::offscreen_canvas::{Host, HostSlot};
use untra_bindings::{GPUCanvasConfiguration, GPUCanvasContextMethods, GPUTextureMethods};
use untra_js::{Fallible, Gc, Scope, Trace, Wrappable, WrapperSlot};

/// `GPUCanvasContext` холста `host`.
#[derive(Trace)]
pub struct GpuCanvasContext {
    wrapper: WrapperSlot,
    host: HostSlot,
}

impl GpuCanvasContext {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, host: Host<'s>) -> Gc<'s, GpuCanvasContext> {
        let c = Gc::new(cx, GpuCanvasContext { wrapper: WrapperSlot::new(), host: HostSlot::empty_for(host) });
        c.host.set(cx, host);
        c
    }
}

impl Wrappable for GpuCanvasContext {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "GPUCanvasContext"
    }
}

/// `getContext(id)` элемента `el`, если решает WebGPU: запрошен `webgpu` или он у холста уже есть.
/// `Some(None)` — `null` (контекст другого типа), `None` — решают остальные типы.
pub(crate) fn element_context<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, id: &str) -> Option<Option<Gc<'s, GpuCanvasContext>>> {
    let rare = el.rare(cx);
    let own = rare.and_then(|r| r.webgpu_context.get(cx));
    match (id == "webgpu", own) {
        (false, None) => None,
        (false, Some(_)) => Some(None),
        (true, Some(c)) => Some(Some(c)),
        (true, None) => {
            let taken = rare.is_some_and(|r| {
                r.canvas_context.get(cx).is_some() || r.bitmap_context.get(cx).is_some() || r.webgl_context.get(cx).is_some()
            });
            Some((!taken).then(|| {
                let c = GpuCanvasContext::new(cx, Host::Element(el));
                el.ensure_rare(cx).webgpu_context.set(cx, Some(c));
                c
            }))
        }
    }
}

type Canvas<'s> = untra_bindings::HTMLCanvasElementOrOffscreenCanvas<'s, Dom>;

impl GPUCanvasContextMethods<Dom> for GpuCanvasContext {
    fn canvas<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Canvas<'s> {
        match this.host.get(cx) {
            Host::Element(el) => Canvas::HTMLCanvasElement(el),
            Host::Offscreen(c) => Canvas::OffscreenCanvas(c),
        }
    }

    /// Словарь требует `GPUDevice`; объектов этого интерфейса нет, и вызов кончается `TypeError`
    /// привязки раньше тела.
    fn configure<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, _: GPUCanvasConfiguration<'s>) -> Fallible<()> {
        unreachable!("GPUCanvasConfiguration без GPUDevice")
    }

    fn unconfigure<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>) {}

    fn get_configuration<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> Option<GPUCanvasConfiguration<'s>> {
        None
    }

    fn get_current_texture<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> Fallible<Gc<'s, GpuTexture>> {
        Err(dom_err("InvalidStateError", "context is not configured"))
    }
}

/// `GPUTexture`: создаёт только устройство, значений не бывает.
#[derive(Trace)]
pub struct GpuTexture {
    wrapper: WrapperSlot,
}

impl Wrappable for GpuTexture {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "GPUTexture"
    }
}

impl GPUTextureMethods<Dom> for GpuTexture {}
