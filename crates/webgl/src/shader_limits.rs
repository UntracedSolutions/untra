//! Пределы шейдеров, где профиль объявляет меньше, чем умеет рендерер (ADR 159). `gl_Max*` в исходнике
//! заменяются числами профиля перед компиляцией (исходник страницы не меняется). Программа, которая могла
//! превысить объявленное, компонуется ещё раз с добавкой: uniform, текстуры, блоки и varying на разницу
//! пределов. Не уместилась с добавкой — не уместилась бы и в Chrome; отказ и журнал при этом даёт сама ANGLE.

use crate::ffi::{Angle, Get};
use crate::{Context, Program, Shader, Version, consts as c};
use crate::{GL_ACTIVE_UNIFORM_BLOCKS, GL_ACTIVE_UNIFORM_MAX_LENGTH, GL_ACTIVE_UNIFORMS, GL_SHADER_TYPE};

const CURRENT_PROGRAM: u32 = 0x8B8D;
const MAX_DRAW_BUFFERS: u32 = 0x8824;
const MAX_VERTEX_OUTPUT_COMPONENTS: u32 = 0x9122;
const MAX_FRAGMENT_INPUT_COMPONENTS: u32 = 0x9125;
const MIN_PROGRAM_TEXEL_OFFSET: u32 = 0x8904;
const MAX_PROGRAM_TEXEL_OFFSET: u32 = 0x8905;
const MAX_COMBINED_CLIP_AND_CULL_DISTANCES: u32 = 0x82FA;
/// Пределы программы по этапам (вершинный, фрагментный) с именами из журнала ANGLE.
const UNIFORMS: [(u32, &str); 2] =
    [(c::MAX_VERTEX_UNIFORM_VECTORS, "MAX_VERTEX_UNIFORM_VECTORS"), (c::MAX_FRAGMENT_UNIFORM_VECTORS, "MAX_FRAGMENT_UNIFORM_VECTORS")];
const SAMPLERS: [(u32, &str); 2] =
    [(c::MAX_VERTEX_TEXTURE_IMAGE_UNITS, "MAX_VERTEX_TEXTURE_IMAGE_UNITS"), (c::MAX_TEXTURE_IMAGE_UNITS, "MAX_TEXTURE_IMAGE_UNITS")];
/// `MAX_*_UNIFORM_BLOCKS`; в журнале ANGLE имя другое (`ProgramLinkedResources.cpp` `GetInterfaceBlockLimitName`).
const BLOCKS: [(u32, &str); 2] = [(0x8A2B, "GL_MAX_VERTEX_UNIFORM_BUFFERS"), (0x8A2D, "GL_MAX_FRAGMENT_UNIFORM_BUFFERS")];
const VARYING: &str = "untra_y";

/// Слово или знак исходника; `directive` — директива препроцессора, внутри которой он стоит, `first` — первым
/// (у `#define` — имя макроса).
#[derive(Clone, Copy)]
struct Token<'a> {
    text: &'a str,
    at: usize,
    directive: Option<&'a str>,
    first: bool,
}

/// Разбор на слова и знаки без комментариев и пробелов.
fn tokens(src: &str) -> Vec<Token<'_>> {
    let b = src.as_bytes();
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let (mut out, mut i, mut line_start, mut directive, mut first) = (Vec::new(), 0, true, None, false);
    // Перевод строки после `\` строку не кончает (GLSL ES 3.00, 3.1).
    let joined = |i: usize| i > 0 && (b[i - 1] == b'\\' || (i > 1 && b[i - 1] == b'\r' && b[i - 2] == b'\\'));
    while i < b.len() {
        let start = i;
        i += 1;
        match b[start] {
            b'\n' if !joined(start) => (line_start, directive) = (true, None),
            b'/' if b.get(i) == Some(&b'/') => {
                while i < b.len() && (b[i] != b'\n' || joined(i)) {
                    i += 1;
                }
            }
            b'/' if b.get(i) == Some(&b'*') => i = src[i + 1..].find("*/").map_or(b.len(), |n| i + 1 + n + 2),
            b'#' if line_start => {
                while matches!(b.get(i), Some(b' ' | b'\t')) {
                    i += 1;
                }
                let name = i;
                while i < b.len() && word(b[i]) {
                    i += 1;
                }
                (line_start, directive, first) = (false, Some(&src[name..i]), true);
            }
            ch if ch.is_ascii_whitespace() || ch == b'\\' || !ch.is_ascii() => {}
            ch => {
                // Число — одно слово вместе с точкой и показателем: `1e5`, `2.0f`.
                while word(ch) && i < b.len() && (word(b[i]) || (ch.is_ascii_digit() && b[i] == b'.')) {
                    i += 1;
                }
                line_start = false;
                out.push(Token { text: &src[start..i], at: start, directive, first: std::mem::take(&mut first) && directive.is_some() });
            }
        }
    }
    out
}

fn is_essl3(tokens: &[Token]) -> bool {
    tokens.first().is_some_and(|t| t.directive == Some("version") && t.text == "300")
}

/// Заменить константы `gl_*` числами `value(имя, ESSL 3.00, включён clip_cull_distance)`; `None` — нечего.
/// Препроцессор этих имён не знает: в `#if` и подобных они остаются.
fn substitute(src: &str, value: impl Fn(&str, bool, bool) -> Option<i64>) -> Option<String> {
    if !src.contains("gl_M") {
        return None;
    }
    let tokens = tokens(src);
    let es3 = is_essl3(&tokens);
    let (mut clip, mut out, mut copied) = (false, String::new(), 0);
    for (i, t) in tokens.iter().enumerate() {
        match t.directive {
            Some("extension") => clip |= t.text == "GL_ANGLE_clip_cull_distance" && tokens.get(i + 2).is_some_and(|t| t.text != "disable"),
            // Имя макроса — не выражение.
            Some("define") if i == 0 || tokens[i - 1].directive != t.directive || src[tokens[i - 1].at..t.at].contains('#') => {}
            None | Some("define") => {
                if let Some(v) = value(t.text, es3, clip) {
                    out.push_str(&src[copied..t.at]);
                    out.push_str(&if v < 0 { format!("({v})") } else { v.to_string() });
                    copied = t.at + t.text.len();
                }
            }
            Some(_) => {}
        }
    }
    out.push_str(&src[copied..]);
    (copied > 0).then_some(out)
}

/// Оценка сверху числа векторов varying вершинного шейдера и имя последнего; `None` — не посчитать без
/// препроцессора (структура, размер массива — не число).
fn varying_rows(tokens: &[Token]) -> Option<(i64, String)> {
    let es3 = is_essl3(tokens);
    let is_varying = |t: &Token| t.text == "varying" || (es3 && t.text == "out");
    let (mut total, mut last) = (0i64, String::new());
    for (i, _) in tokens.iter().enumerate().filter(|(_, t)| is_varying(t)) {
        if tokens[i].directive == Some("define") {
            // `#define varying out` — то же слово; в других макросах объявление не посчитать.
            if tokens[i].first || (i > 0 && tokens[i - 1].first && tokens[i - 1].text == "varying") {
                continue;
            }
            return None;
        }
        let rest = &tokens[i + 1..];
        let qualifiers = ["highp", "mediump", "lowp", "flat", "smooth", "centroid", "invariant", "noperspective"];
        let kind = rest.iter().position(|t| !qualifiers.contains(&t.text))?;
        let mut base = match rest[kind].text {
            "float" | "int" | "uint" => 1,
            t if ["vec", "ivec", "uvec"].iter().any(|v| t.strip_prefix(v).is_some_and(|n| ["2", "3", "4"].contains(&n))) => 1,
            t => t.strip_prefix("mat").and_then(|n| n.get(..1)).and_then(|n| n.parse::<i64>().ok())?,
        };
        let (mut rows, mut named) = (base, false);
        for (j, t) in rest.iter().enumerate().skip(kind + 1) {
            match t.text {
                ";" | ")" => break,
                "," => {
                    total = total.saturating_add(rows);
                    rows = base;
                }
                "[" => {
                    let n = rest.get(j + 1)?.text.parse::<i64>().ok()?;
                    rows = rows.saturating_mul(n);
                    if !named {
                        base = rows;
                    }
                }
                "]" => {}
                w if w.as_bytes()[0].is_ascii_digit() => {}
                w => (named, last) = (true, w.to_string()),
            }
        }
        total = total.saturating_add(rows);
    }
    Some((total, last))
}

/// Оценка сверху числа строк varying под встроенные переменные обоих этапов: ANGLE раскладывает их вместе с
/// объявленными (`VaryingPacking.cpp` `collectAndPackUserVaryings`), кроме `gl_Position`.
fn builtin_rows(stages: [&[Token]; 2]) -> i64 {
    let names: std::collections::BTreeSet<&str> = stages.into_iter().flatten().map(|t| t.text).filter(|t| t.starts_with("gl_")).collect();
    let rows = |name: &&str| match *name {
        "gl_Position" => 0,
        // `float[8]`.
        "gl_ClipDistance" | "gl_CullDistance" => 8,
        _ => 1,
    };
    names.iter().map(rows).sum()
}

/// Журнал говорит, что программа не уместилась в пределы.
fn over_limits(log: &str) -> bool {
    log.contains(" exceeds MAX_") || log.contains(" exceeds GL_MAX_") || log.contains("Could not pack varying")
}

/// Насколько объявленное меньше настоящего: по этапам и varying.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
struct Pads {
    uniforms: [i64; 2],
    samplers: [i64; 2],
    blocks: [i64; 2],
    varyings: i64,
}

/// Исходник этапа (0 — вершинный) с добавкой, которая занимает разницу пределов.
fn padded(src: &str, stage: usize, pads: Pads) -> String {
    let tokens = tokens(src);
    let es3 = is_essl3(&tokens);
    // `#version` должна остаться первой.
    let version = tokens.first().filter(|t| t.directive == Some("version"));
    let head = version.map_or(0, |t| src[t.at..].find('\n').map_or(src.len(), |n| t.at + n + 1));
    let (u, t, b, y) = (pads.uniforms[stage], pads.samplers[stage], pads.blocks[stage], pads.varyings);
    let (mut declared, mut varying, mut used) = (String::new(), String::new(), String::from("highp float untra_s = 0.0;\n"));
    if u > 0 {
        declared += &format!("uniform highp vec4 untra_u{stage}[{u}];\n");
        used += &format!("untra_s += untra_u{stage}[0].x;\n");
    }
    if t > 0 {
        declared += &format!("uniform sampler2D untra_t{stage}[{t}];\n");
        let texture = if es3 { "texture" } else { "texture2D" };
        used += &format!("untra_s += {texture}(untra_t{stage}[0], vec2(0.0)).x;\n");
    }
    if b > 0 && es3 {
        declared += &format!("uniform untra_B{stage} {{ highp vec4 v; }} untra_b{stage}[{b}];\n");
        used += &format!("untra_s += untra_b{stage}[0].v.x;\n");
    }
    if y > 0 {
        let qualifier = ["varying", ["out", "in"][stage]][usize::from(es3)];
        varying = format!("{qualifier} highp vec4 {VARYING}[{y}];\n");
        used += &if stage == 0 { format!("{VARYING}[0] = vec4(untra_s);\n") } else { format!("untra_s += {VARYING}[0].x;\n") };
    }
    used += if stage == 0 { "gl_Position += vec4(untra_s);\n" } else { "if (untra_s == 0.5) discard;\n" };
    // ANGLE раскладывает varying по порядку объявления: добавка — первой, тогда не помещается тот же varying, что в
    // Chrome. Раньше `#extension` нельзя.
    let start = tokens.iter().position(|t| !matches!(t.directive, Some("version" | "extension" | "pragma")));
    let at = match start {
        Some(i) if tokens[i..].iter().all(|t| t.directive != Some("extension")) => {
            if tokens[i].directive.is_some() { src[..tokens[i].at].rfind('#').unwrap_or(head) } else { tokens[i].at }
        }
        _ => src.len(),
    };
    let (head, body, rest) = (&src[..head], &src[head..at], &src[at..]);
    format!("{head}\n#define main untra_main\n{body}\n{varying}{rest}\n#undef main\n{declared}void main() {{\nuntra_main();\n{used}}}\n")
}

/// Тип uniform — текстура.
fn is_sampler(ty: u32) -> bool {
    matches!(ty, 0x8B5E..=0x8B64 | 0x8DC1..=0x8DC5 | 0x8DCA..=0x8DD7)
}

impl Context {
    /// `uniform1i[v]` текстуры с номером блока за `MAX_COMBINED_TEXTURE_IMAGE_UNITS` — ошибка декодера; `true` —
    /// вызов дальше не идёт. Прочие ошибки (отрицательный номер, лишние элементы) важнее: их даёт ANGLE.
    pub(crate) fn sampler_unit_over(&mut self, location: i32, units: &[i32]) -> bool {
        // Выше объявленного (`INVALID_VALUE`) важнее, чем выше настоящего (`OUT_OF_MEMORY`).
        let over = units.iter().filter_map(|&u| self.over(c::MAX_COMBINED_TEXTURE_IMAGE_UNITS, i64::from(u) + 1)).min();
        let Some(err) = over.filter(|_| units.iter().all(|&u| u >= 0)) else { return false };
        let Some(gl) = self.gl() else { return true };
        let program = gl.get(Get::Int(CURRENT_PROGRAM))[0] as u32;
        if program == 0 {
            return false;
        }
        let (count, longest) = (gl.program_param(program, GL_ACTIVE_UNIFORMS), gl.program_param(program, GL_ACTIVE_UNIFORM_MAX_LENGTH));
        let sampler = (0..count.max(0) as u32).any(|i| {
            let (size, ty, name) = gl.active_info(true, program, i, longest);
            is_sampler(ty)
                && match name.strip_suffix("[0]") {
                    Some(base) => (0..size).any(|n| gl.uniform_location(program, &format!("{base}[{n}]")) == location),
                    None => units.len() == 1 && gl.uniform_location(program, &name) == location,
                }
        });
        sampler && self.decoder_error(err)
    }

    fn pads(&self) -> Pads {
        let lower = |pname: u32| {
            let (declared, real) = self.limit(pname);
            (real - declared.max(0)).max(0)
        };
        Pads {
            uniforms: UNIFORMS.map(|(p, _)| lower(p)),
            samplers: SAMPLERS.map(|(p, _)| lower(p)),
            blocks: BLOCKS.map(|(p, _)| lower(p)),
            varyings: lower(c::MAX_VARYING_VECTORS),
        }
    }

    /// Число профиля для константы `name` шейдера, если рендерер подставил бы другое.
    fn shader_constant(&self, name: &str, es3: bool, clip: bool) -> Option<i64> {
        let (pname, per_vector) = match name {
            "gl_MaxVertexAttribs" => (c::MAX_VERTEX_ATTRIBS, 1),
            "gl_MaxVertexUniformVectors" => (c::MAX_VERTEX_UNIFORM_VECTORS, 1),
            "gl_MaxVertexTextureImageUnits" => (c::MAX_VERTEX_TEXTURE_IMAGE_UNITS, 1),
            "gl_MaxCombinedTextureImageUnits" => (c::MAX_COMBINED_TEXTURE_IMAGE_UNITS, 1),
            "gl_MaxTextureImageUnits" => (c::MAX_TEXTURE_IMAGE_UNITS, 1),
            "gl_MaxFragmentUniformVectors" => (c::MAX_FRAGMENT_UNIFORM_VECTORS, 1),
            // Без `WEBGL_draw_buffers` у WebGL1 это не предел профиля.
            "gl_MaxDrawBuffers" if self.version == Version::WebGl2 || self.extension_enabled("WEBGL_draw_buffers") => (MAX_DRAW_BUFFERS, 1),
            "gl_MaxVaryingVectors" if !es3 => (c::MAX_VARYING_VECTORS, 1),
            "gl_MaxVertexOutputVectors" if es3 => (MAX_VERTEX_OUTPUT_COMPONENTS, 4),
            "gl_MaxFragmentInputVectors" if es3 => (MAX_FRAGMENT_INPUT_COMPONENTS, 4),
            "gl_MinProgramTexelOffset" if es3 => (MIN_PROGRAM_TEXEL_OFFSET, 1),
            "gl_MaxProgramTexelOffset" if es3 => (MAX_PROGRAM_TEXEL_OFFSET, 1),
            "gl_MaxCombinedClipAndCullDistances" if es3 && clip => (MAX_COMBINED_CLIP_AND_CULL_DISTANCES, 1),
            _ => return None,
        };
        let (declared, real) = self.limit(pname);
        (declared != real).then_some(declared / per_vector)
    }

    pub fn compile_shader(&mut self, shader: Shader) {
        let Some(gl) = self.gl() else { return };
        if let Some(src) = self.shader_sources.get(&shader.0) {
            let text = substitute(src, |name, es3, clip| self.shader_constant(name, es3, clip));
            if let Some(text) = &text {
                gl.shader_source(shader.0, text);
            }
            if self.pads() != Pads::default() {
                let text = text.unwrap_or_else(|| src.clone());
                self.compiled_sources.insert(shader.0, text);
            }
        }
        gl.compile_shader(shader.0);
    }

    pub fn link_program(&mut self, program: Program) {
        let Some(gl) = self.gl() else { return };
        self.link_logs.remove(&program.0);
        gl.link_program(program.0);
        let pads = self.pads();
        let linked = gl.program_param(program.0, c::LINK_STATUS) != 0;
        // Не уместившееся и в пределы рендерера компонуется ещё раз ради журнала: в нём — числа профиля.
        if pads == Pads::default() || (!linked && !over_limits(&gl.program_info_log(program.0))) {
            return;
        }
        let mut sources = [None, None];
        for shader in gl.attached_shaders(program.0) {
            let stage = usize::from(gl.shader_param(shader, GL_SHADER_TYPE) as u32 == c::FRAGMENT_SHADER);
            sources[stage] = self.compiled_sources.get(&shader).map(|src| (shader, src.as_str()));
        }
        let [Some(vertex), Some(fragment)] = sources else { return };
        let (vertex_tokens, fragment_tokens) = (tokens(vertex.1), tokens(fragment.1));
        let builtin = builtin_rows([&vertex_tokens, &fragment_tokens]);
        let last = match varying_rows(&vertex_tokens) {
            Some((rows, _)) if linked && rows.saturating_add(builtin) <= self.limit(c::MAX_VARYING_VECTORS).0 && self.fits(&gl, program) => return,
            rows => rows.map(|(_, last)| last).unwrap_or_default(),
        };
        let stages = [vertex, fragment];
        for (stage, (shader, src)) in stages.into_iter().enumerate() {
            gl.shader_source(shader, &padded(src, stage, pads));
            gl.compile_shader(shader);
        }
        let compiled = stages.iter().all(|(s, _)| gl.shader_param(*s, c::COMPILE_STATUS) != 0);
        if compiled {
            gl.link_program(program.0);
        }
        let log = gl.program_info_log(program.0);
        // Прочие отказы — от самой добавки: программа остаётся годной.
        let refused = compiled
            && gl.program_param(program.0, c::LINK_STATUS) == 0
            && over_limits(&log);
        for (shader, src) in stages {
            gl.shader_source(shader, src);
            gl.compile_shader(shader);
            // Исходник, заданный после компиляции, ждёт следующей.
            if let Some(src) = self.shader_sources.get(&shader) {
                gl.shader_source(shader, src);
            }
        }
        if !refused {
            if compiled {
                gl.link_program(program.0);
            }
            return;
        }
        let mut log = log.replace(&format!("{VARYING}[0]"), &last).replace(VARYING, &last);
        for (pname, name) in UNIFORMS.into_iter().chain(SAMPLERS).chain(BLOCKS) {
            let (declared, real) = self.limit(pname);
            for space in ["", " "] {
                log = log.replace(&format!("{name}{space}({real})"), &format!("{name}{space}({declared})"));
            }
        }
        self.link_logs.insert(program.0, log);
    }

    /// Активные uniform, текстуры и блоки программы укладываются в объявленное каждого этапа, даже если
    /// все стоят в обоих.
    fn fits(&self, gl: &Angle, program: Program) -> bool {
        let least = |limits: [(u32, &str); 2]| limits.map(|(p, _)| self.limit(p).0).into_iter().min().unwrap_or(0);
        let (count, longest) = (gl.program_param(program.0, GL_ACTIVE_UNIFORMS), gl.program_param(program.0, GL_ACTIVE_UNIFORM_MAX_LENGTH));
        let (mut vectors, mut samplers) = (0, 0);
        for i in 0..count.max(0) as u32 {
            let (size, ty, _) = gl.active_info(true, program.0, i, longest);
            let size = i64::from(size.max(0));
            match ty {
                // Матрицы: не больше четырёх векторов.
                0x8B5A..=0x8B5C | 0x8B65..=0x8B6A => vectors += 4 * size,
                ty if is_sampler(ty) => samplers += size,
                _ => vectors += size,
            }
        }
        let blocks = if self.version == Version::WebGl2 { gl.program_param(program.0, GL_ACTIVE_UNIFORM_BLOCKS) } else { 0 };
        vectors <= least(UNIFORMS) && samplers <= least(SAMPLERS) && i64::from(blocks) <= least(BLOCKS)
    }

    pub fn program_info_log(&mut self, program: Program) -> String {
        match self.link_logs.get(&program.0) {
            Some(log) if !self.lost => log.clone(),
            _ => self.with(|gl| gl.program_info_log(program.0)),
        }
    }
}

#[cfg(test)]
#[path = "shader_limits_tests.rs"]
mod tests;
