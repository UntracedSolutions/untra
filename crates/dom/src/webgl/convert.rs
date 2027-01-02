//! Преобразование пикселей для загрузки текстур (Blink
//! `platform/graphics/gpu/webgl_image_conversion.cc`, `WebGLImageConversion`): данные
//! `ArrayBufferView` ([`extract`]) и пиксели источников `TexImageSource` ([`pack_source`], [`pack_into`]).

const UNSIGNED_BYTE: u32 = 0x1401;
const FLOAT: u32 = 0x1406;
const HALF_FLOAT: u32 = 0x140B;
const HALF_FLOAT_OES: u32 = 0x8D61;
const RGBA: u32 = 0x1908;
const LUMINANCE_ALPHA: u32 = 0x190A;
const RGBA_INTEGER: u32 = 0x8D99;

/// Есть ли формат данных (`GetDataFormat` ≠ `kDataFormatNumFormats`); у упакованных типов `format` не
/// смотрится — несоответствие отвергает GL.
fn known(format: u32, ty: u32) -> bool {
    match ty {
        // BYTE: RED, RG, RGB, RGBA и целочисленные.
        0x1400 => matches!(format, 0x1903 | 0x8227 | 0x1907 | RGBA | 0x8D94 | 0x8228 | 0x8D98 | RGBA_INTEGER),
        // UNSIGNED_BYTE: ещё SRGB(_ALPHA), ALPHA, LUMINANCE(_ALPHA).
        UNSIGNED_BYTE => matches!(
            format,
            0x1903 | 0x8227 | 0x1907 | RGBA | 0x8D94 | 0x8228 | 0x8D98 | RGBA_INTEGER | 0x8C40 | 0x8C42 | 0x1906 | 0x1909 | LUMINANCE_ALPHA
        ),
        // SHORT, INT: целочисленные; беззнаковые — ещё DEPTH_COMPONENT.
        0x1402 | 0x1404 => matches!(format, 0x8D94 | 0x8228 | 0x8D98 | RGBA_INTEGER),
        0x1403 | 0x1405 => matches!(format, 0x8D94 | 0x8228 | 0x8D98 | RGBA_INTEGER | 0x1902),
        HALF_FLOAT | HALF_FLOAT_OES => matches!(format, 0x1903 | 0x8227 | 0x1907 | RGBA | 0x1906 | 0x1909 | LUMINANCE_ALPHA),
        FLOAT => matches!(format, 0x1903 | 0x8227 | 0x1907 | RGBA | 0x1906 | 0x1909 | LUMINANCE_ALPHA | 0x1902),
        // 4_4_4_4, 5_5_5_1, 5_6_5, 5_9_9_9_REV, 24_8, 10F_11F_11F_REV, 2_10_10_10_REV.
        0x8033 | 0x8034 | 0x8363 | 0x8C3E | 0x84FA | 0x8C3B | 0x8368 => true,
        _ => false,
    }
}

/// `ConvertFloatToHalfFloat` (таблицы van der Zijp): младшие биты мантиссы отбрасываются, малые —
/// денормализованные или ноль, большие — бесконечность.
fn half(f: f32) -> u16 {
    let bits = f.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let e = ((bits >> 23) & 0xFF) as i32 - 127;
    let m = bits & 0x007F_FFFF;
    sign | match e {
        ..=-25 => 0,
        -24..=-15 => (0x0400u16 >> (-e - 14)) + (m >> (-e - 1)) as u16,
        -14..=15 => (((e + 15) as u16) << 10) + (m >> 13) as u16,
        16..=127 => 0x7C00,
        _ => 0x7C00 + (m >> 13) as u16,
    }
}

/// `half` с округлением к ближайшему чётному: запись `kRGBA_F16_SkColorType` растровым конвейером Skia
/// (`to_half` на NEON и F16C) для значений `[0, 1]`.
fn half_nearest(f: f32) -> u16 {
    let down = half(f);
    let (a, b) = (f64::from(from_half(down)), f64::from(from_half(down + 1)));
    let f = f64::from(f);
    if f - a > b - f || (f - a == b - f && down & 1 == 1) { down + 1 } else { down }
}

/// `ConvertHalfFloatToFloat` — точное.
fn from_half(h: u16) -> f32 {
    let sign = u32::from(h & 0x8000) << 16;
    let (e, m) = (u32::from(h >> 10) & 0x1F, u32::from(h & 0x3FF));
    f32::from_bits(match e {
        0 => sign | (m as f32 / 16_777_216.0).to_bits(),
        31 => sign | 0x7F80_0000 | (m << 13),
        _ => sign | ((e + 112) << 23) | (m << 13),
    })
}

/// Цвет `c`, умноженный на альфу `a / 255`, с усечением (`Pack<kDataFormatRGBA8, kAlphaDoPremultiply>`).
fn scale8(c: u8, a: u8) -> u8 {
    (f32::from(c) * (f32::from(a) / 255.0)) as u8
}

/// Премультипликация строки данных `format`/`type` на месте (`Unpack` и `Pack<…, kAlphaDoPremultiply>`).
/// У формата без альфы или без цвета (`HasAlpha`, `HasColor`) — ничего.
fn premultiply_row(row: &mut [u8], format: u32, ty: u32) {
    let channels = match format {
        RGBA | RGBA_INTEGER | 0x8C42 => 4,
        LUMINANCE_ALPHA => 2,
        _ => 0,
    };
    let c3 = channels.max(1) - 1;
    /// Каналы типа `$t` пикселя: цвет `$c` и альфа `$a` → цвет.
    macro_rules! each {
        ($t:ty, |$c:ident, $a:ident| $color:expr, |$x:ident| $alpha:expr) => {{
            const N: usize = size_of::<$t>();
            if channels == 0 {
                return;
            }
            for px in row.chunks_exact_mut(channels * N) {
                let at = |px: &[u8], i: usize| <$t>::from_ne_bytes(std::array::from_fn(|k| px[i * N + k]));
                let $x = at(px, c3);
                let $a = $alpha;
                for i in 0..c3 {
                    let $c = at(px, i);
                    let v: $t = $color;
                    px[i * N..][..N].copy_from_slice(&v.to_ne_bytes());
                }
                px[c3 * N..][..N].copy_from_slice(&$a.to_ne_bytes());
            }
        }};
    }
    match ty {
        UNSIGNED_BYTE => each!(u8, |c, a| scale8(c, a), |x| x),
        // Знаковые: наименьшее значение — как следующее (`ClampMin`).
        0x1400 => each!(i8, |c, a| (f32::from(c.max(-i8::MAX)) * (f32::from(a) / f32::from(i8::MAX))) as i8, |x| x.max(-i8::MAX)),
        0x1402 => each!(i16, |c, a| (f32::from(c.max(-i16::MAX)) * (f32::from(a) / f32::from(i16::MAX))) as i16, |x| x.max(-i16::MAX)),
        0x1404 => each!(i32, |c, a| (f64::from(c.max(-i32::MAX)) * (f64::from(a) / f64::from(i32::MAX))) as i32, |x| x.max(-i32::MAX)),
        0x1403 => each!(u16, |c, a| (f32::from(c) * (f32::from(a) / f32::from(u16::MAX))) as u16, |x| x),
        0x1405 => each!(u32, |c, a| (f64::from(c) * (f64::from(a) / f64::from(u32::MAX))) as u32, |x| x),
        HALF_FLOAT | HALF_FLOAT_OES => each!(u16, |c, a| half(from_half(c) * from_half(a)), |x| x),
        FLOAT => each!(f32, |c, a| c * a, |x| x),
        // Упакованные 4_4_4_4 и 5_5_5_1: каналы разворачиваются в 8 бит, результат усекается.
        0x8033 | 0x8034 => {
            for px in row.as_chunks_mut::<2>().0 {
                let v = u16::from_ne_bytes(*px);
                let v = if ty == 0x8033 {
                    let wide = |s: u32| ((v >> s) & 0xF) as u8 * 17;
                    let a = wide(0);
                    let c = |s: u32| u16::from(scale8(wide(s), a) >> 4) << s;
                    c(12) | c(8) | c(4) | (v & 0xF)
                } else if v & 1 == 1 {
                    v
                } else {
                    0
                };
                *px = v.to_ne_bytes();
            }
        }
        // 2_10_10_10_REV — через `float`.
        0x8368 => {
            for px in row.as_chunks_mut::<4>().0 {
                let v = u32::from_ne_bytes(*px);
                let a = (v >> 30) as f32 * (1.0 / 3.0);
                let c = |s: u32| ((((v >> s) & 0x3FF) as f32 * (1.0 / 1023.0) * a * 1023.0) as u32) << s;
                *px = (((a * 3.0) as u32) << 30 | c(20) | c(10) | c(0)).to_ne_bytes();
            }
        }
        _ => {}
    }
}

/// Прямоугольник `w`×`h` данных представления с `UNPACK_FLIP_Y_WEBGL`/`UNPACK_PREMULTIPLY_ALPHA_WEBGL`
/// (`ExtractTextureData` → `PackPixels`): строки `data` (первая — после пропусков `UNPACK_SKIP_*`) идут
/// через `stride` байт, последняя может быть короче; результат — строки плотно. `None` — сочетания
/// `format`/`type` нет.
pub(super) fn extract(data: &[u8], (w, h): (usize, usize), stride: usize, format: u32, ty: u32, flip: bool, premultiply: bool) -> Option<Vec<u8>> {
    let len = w * untra_webgl::bytes_per_pixel(format, ty).filter(|_| known(format, ty))?;
    let mut out = Vec::with_capacity(len * h);
    for y in 0..h {
        let at = if flip { h - 1 - y } else { y } * stride;
        let start = out.len();
        out.extend_from_slice(data.get(at..at + len)?);
        if premultiply {
            premultiply_row(&mut out[start..], format, ty);
        }
    }
    Some(out)
}

/// Умеет ли [`pack_source`] это сочетание.
pub(super) fn packable(format: u32, ty: u32) -> bool {
    known(format, ty) && untra_webgl::bytes_per_pixel(format, ty).is_some()
}

/// Прямоугольник `(x, y, w, h)` источника `px` (RGBA без премультипликации, строки сверху вниз) в
/// `format`/`type` (`modules/webgl/webgl_rendering_context_base.cc`, `TexImageSkImage` →
/// `PackSkPixmap`): `flip` — строки снизу вверх (прямоугольник отсчитан от низа источника),
/// `premultiply` — `(c·a + 127) / 255` (Skia `RGBA_to_rgbA`), у `RGBA` с `FLOAT`/`HALF_FLOAT` — в числах с
/// плавающей точкой (`DataFormatToSkColorType`: Skia пишет сразу `F32`/`F16`). Тип
/// `UNSIGNED_INT_10F_11F_11F_REV` сюда приходит как `FLOAT`. `None` — сочетания нет (`packImage error`).
pub(super) fn pack_source(px: &untra_gfx::Pixels, (x, y, w, h): (u32, u32, u32, u32), flip: bool, premultiply: bool, format: u32, ty: u32) -> Option<Vec<u8>> {
    if !known(format, ty) {
        return None;
    }
    let mut out = Vec::with_capacity(w as usize * h as usize * untra_webgl::bytes_per_pixel(format, ty)?);
    pack_into(&mut out, px, (x, y, w, h), flip, premultiply, format, ty)?;
    Some(out)
}

/// Объём `[ширина, высота, слои]` источника в байтах: строки и слои плотно. Больше `u32` или нет такого формата —
/// `INVALID_VALUE` (`PackSkPixmap` считает это до выделения памяти).
pub(super) fn volume_bytes(format: u32, ty: u32, size: [i32; 3]) -> Result<usize, u32> {
    let bytes = if known(format, ty) { untra_webgl::volume_size(format, ty, size, [1, 0, 0, 0, 0, 0]).ok() } else { None };
    bytes.map(|n| n as usize).ok_or(untra_webgl::consts::INVALID_VALUE)
}

/// [`pack_source`] в конец `out`: слои объёма собираются одним буфером.
pub(super) fn pack_into(
    out: &mut Vec<u8>,
    px: &untra_gfx::Pixels,
    (x, y, w, h): (u32, u32, u32, u32),
    flip: bool,
    premultiply: bool,
    format: u32,
    ty: u32,
) -> Option<()> {
    // Каналы источника по порядку формата; упакованные типы — все четыре.
    let channels: &[usize] = match format {
        _ if matches!(ty, 0x8033 | 0x8034 | 0x8363 | 0x8368) => &[0, 1, 2, 3],
        RGBA | RGBA_INTEGER | 0x8C42 => &[0, 1, 2, 3],
        0x1907 | 0x8D98 | 0x8C40 => &[0, 1, 2],
        0x8227 | 0x8228 => &[0, 1],
        0x1906 => &[3],
        LUMINANCE_ALPHA => &[0, 3],
        _ => &[0],
    };
    const UNIT: f32 = 1.0 / 255.0;
    let direct = format == RGBA && matches!(ty, FLOAT | HALF_FLOAT | HALF_FLOAT_OES);
    for r in 0..h {
        let sy = if flip { px.height() - y - 1 - r } else { y + r };
        for c in 0..w {
            let q = px.pixel(x + c, sy)?;
            let mut p = [q.r, q.g, q.b, q.a];
            if direct {
                let a = f32::from(p[3]) * UNIT;
                for (i, v) in p.into_iter().enumerate() {
                    let v = f32::from(v) * UNIT * if premultiply && i < 3 { a } else { 1.0 };
                    if ty == FLOAT { out.extend_from_slice(&v.to_ne_bytes()) } else { out.extend_from_slice(&half_nearest(v).to_ne_bytes()) }
                }
                continue;
            }
            if premultiply && p[3] != 255 {
                let a = u32::from(p[3]);
                for v in &mut p[..3] {
                    *v = ((u32::from(*v) * a + 127) / 255) as u8;
                }
            }
            let wide = p.map(u16::from);
            match ty {
                UNSIGNED_BYTE => out.extend(channels.iter().map(|&i| p[i])),
                FLOAT => channels.iter().for_each(|&i| out.extend_from_slice(&(f32::from(p[i]) * UNIT).to_ne_bytes())),
                HALF_FLOAT | HALF_FLOAT_OES => channels.iter().for_each(|&i| out.extend_from_slice(&half(f32::from(p[i]) * UNIT).to_ne_bytes())),
                0x8363 => out.extend_from_slice(&((wide[0] & 0xF8) << 8 | (wide[1] & 0xFC) << 3 | wide[2] >> 3).to_ne_bytes()),
                0x8033 => out.extend_from_slice(&((wide[0] & 0xF0) << 8 | (wide[1] & 0xF0) << 4 | (wide[2] & 0xF0) | wide[3] >> 4).to_ne_bytes()),
                0x8034 => out.extend_from_slice(&((wide[0] & 0xF8) << 8 | (wide[1] & 0xF8) << 3 | (wide[2] & 0xF8) >> 2 | wide[3] >> 7).to_ne_bytes()),
                0x8368 => {
                    let f = |i: usize, max: f32| (f32::from(p[i]) * UNIT * max) as u32;
                    out.extend_from_slice(&(f(3, 3.0) << 30 | f(2, 1023.0) << 20 | f(1, 1023.0) << 10 | f(0, 1023.0)).to_ne_bytes());
                }
                // Прочие типы у источников не допущены (`ValidateTexImageSourceFormatAndType`).
                _ => return None,
            }
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `g_base_table`/`g_shift_table` (webgl_image_conversion.cc): степени −24…15, усечение, пределы.
    #[test]
    fn half_floats() {
        for (f, h) in [(0.0, 0), (1.0, 0x3C00), (-2.0, 0xC000), (0.5, 0x3800), (65504.0, 0x7BFF), (65536.0, 0x7C00), (f32::INFINITY, 0x7C00)] {
            assert_eq!(half(f), h, "{f}");
        }
        assert_eq!(half(2f32.powi(-24)), 1);
        assert_eq!(half(2f32.powi(-25)), 0);
        assert_eq!(half(2f32.powi(-14)), 0x0400);
        // 1 + 1.9 младшего разряда: таблицы отбрасывают, Skia округляет.
        let f = 1.0 + 1.9 / 1024.0;
        assert_eq!((half(f), half_nearest(f)), (0x3C01, 0x3C02));
        for h in 0..=u16::MAX {
            if h & 0x7C00 != 0x7C00 {
                assert_eq!(half(from_half(h)), h, "{h:#x}");
            }
        }
    }

    /// Предел — `u32`: 2048×2048 RGBA по 255 слоёв ещё проходят, 256 — уже 2³² байт.
    #[test]
    fn volume_is_held_to_uint32() {
        let err = Err(untra_webgl::consts::INVALID_VALUE);
        assert_eq!(volume_bytes(RGBA, UNSIGNED_BYTE, [2048, 2048, 255]), Ok(2048 * 2048 * 4 * 255));
        assert_eq!(volume_bytes(RGBA, UNSIGNED_BYTE, [2048, 2048, 256]), err);
        assert_eq!(volume_bytes(RGBA, UNSIGNED_BYTE, [2048; 3]), err);
        assert_eq!(volume_bytes(RGBA, FLOAT, [2048, 512, 256]), err);
        assert_eq!(volume_bytes(RGBA, 0x1234, [1; 3]), err);
    }

    /// `ExtractTextureData`: последняя строка без выравнивания, `UNPACK_ROW_LENGTH`, оба флага.
    #[test]
    fn extract_rows() {
        // RGB 1×2, строки по 4 байта, последняя — 3.
        let rgb = [1, 2, 3, 99, 4, 5, 6];
        assert_eq!(extract(&rgb, (1, 2), 4, 0x1907, UNSIGNED_BYTE, true, true), Some(vec![4, 5, 6, 1, 2, 3]));
        // Премультипликация усекает: 200·(128/255) = 100.39, 255·(128/255) = 128.
        assert_eq!(extract(&[200, 255, 3, 128], (1, 1), 4, RGBA, UNSIGNED_BYTE, false, true), Some(vec![100, 128, 1, 128]));
        assert_eq!(extract(&[200, 128], (1, 1), 2, LUMINANCE_ALPHA, UNSIGNED_BYTE, false, true), Some(vec![100, 128]));
        // ALPHA — без цвета: как есть.
        assert_eq!(extract(&[200, 128], (2, 1), 2, 0x1906, UNSIGNED_BYTE, false, true), Some(vec![200, 128]));
        let words = |v: &[u16]| v.iter().flat_map(|v| v.to_ne_bytes()).collect::<Vec<u8>>();
        // 4_4_4_4: 0xF·17 = 255, альфа 8·17 = 136: 255·136/255 = 136 → 8.
        assert_eq!(extract(&words(&[0xF0F8]), (1, 1), 2, RGBA, 0x8033, false, true), Some(words(&[0x8088])));
        // 5_5_5_1: альфа 0 — ноль, 1 — без изменений.
        assert_eq!(extract(&words(&[0xFFFE, 0xF83F]), (2, 1), 4, RGBA, 0x8034, false, true), Some(words(&[0, 0xF83F])));
        let floats = |v: &[f32]| v.iter().flat_map(|v| v.to_ne_bytes()).collect::<Vec<u8>>();
        assert_eq!(extract(&floats(&[1.0, 2.0, 4.0, 0.5]), (1, 1), 16, RGBA, FLOAT, false, true), Some(floats(&[0.5, 1.0, 2.0, 0.5])));
        // SHORT с RGBA (только `EXT_texture_norm16`) у Blink формата данных нет.
        assert_eq!(extract(&[0; 8], (1, 1), 8, RGBA, 0x1402, true, false), None);
    }
}
