// Copyright (c) 2026 Google Inc. All rights reserved.
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions are
// met:
//
//     * Redistributions of source code must retain the above copyright
// notice, this list of conditions and the following disclaimer.
//     * Redistributions in binary form must reproduce the above
// copyright notice, this list of conditions and the following disclaimer
// in the documentation and/or other materials provided with the
// distribution.
//     * Neither the name of Google Inc. nor the names of its
// contributors may be used to endorse or promote products derived from
// this software without specific prior written permission.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
// "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
// LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
// A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
// OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
// SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
// LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
// DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
// THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
// (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
// OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
//
// Перенесено из Chromium 157: third_party/blink/renderer/modules/canvas/canvas2d/
// canvas_rendering_context_2d.cc (`DisableAcceleration`, `DropAndRecreateExistingBacking`) и
// base_rendering_context_2d.cc (`getImageData`).

//! Отключение ускорения холста: откат с растра Graphite на CPU (`Canvas2D::disable_acceleration`).

use crate::canvas::{Canvas2D, CanvasRaster};
use crate::gpu::GraphiteRules;

impl Canvas2D {
    /// Холст ускорен (растр Graphite) — `BaseRenderingContext2D::IsAccelerated`.
    pub fn is_accelerated(&self) -> bool {
        self.raster == CanvasRaster::Graphite
    }

    /// `CanvasRenderingContext2D::DisableAcceleration` (canvas_rendering_context_2d.cc:1018-1030):
    /// `DropAndRecreateExistingBacking` (:1216-1244) сначала берёт `GetImage()` — открытый проход
    /// Graphite закрывается (`flush`: дизеринг отложенных рисований, resolve MSAA), и всё нарисованное
    /// до отката досчитано по правилам класса GPU; затем подложка заменяется CPU-подложкой с теми же
    /// пикселями (`RestoreBackBuffer` — копия RGBA8 premul без пересчёта). Состояние контекста
    /// (матрица, стили, клип, путь) лежит в рекордере и остаётся. Дальше — растеризация CPU, правила
    /// класса GPU не действуют, чтение — unpremul Skia на CPU. Холст без ускорения — без изменений.
    pub fn disable_acceleration(&mut self) {
        if !self.is_accelerated() {
            return;
        }
        self.flush();
        self.rules = GraphiteRules::default();
        self.raster = CanvasRaster::Cpu;
    }
}
