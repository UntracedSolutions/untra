//! PNG `toDataURL`/`toBlob` canvas, как `SkPngRustEncoder` с `CompressionLevel::kLow` в Blink
//! (`image_encoder.cc`): крейт `png` (`StreamWriter`), deflate уровня 1 (flate2), фильтр `Up`
//! для всех строк, IDAT кусками по 4096 байт; перед завершением — сброс потока (`Sync`), отсюда
//! отдельный последний IDAT. RGBA 8 бит без sBIT/sRGB/iCCP (ADR 069).

use std::io::Write;

use crate::{Pixels, RasterError};

/// Размер буфера IDAT в `StreamWriter` крейта `png`.
const IDAT_CHUNK: usize = 4096;

/// Пиксели без премультипликации -> байты PNG как у Chrome.
pub fn encode_canvas_png(p: &Pixels) -> Result<Vec<u8>, RasterError> {
    let (w, h) = (p.width() as usize, p.height() as usize);
    if w == 0 || h == 0 {
        return Err(RasterError::Empty);
    }
    let stride = w * 4;
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::new(1));
    let mut row = vec![0u8; stride + 1];
    row[0] = 2;
    let data = p.data();
    let mut idat = Vec::new();
    let mut chunks: Vec<Vec<u8>> = Vec::new();
    for y in 0..h {
        let cur = &data[y * stride..(y + 1) * stride];
        for x in 0..stride {
            let up = if y == 0 { 0 } else { data[(y - 1) * stride + x] };
            row[x + 1] = cur[x].wrapping_sub(up);
        }
        z.write_all(&row).map_err(|_| RasterError::Encode)?;
        drain(z.get_mut(), &mut idat, &mut chunks);
    }
    z.flush().map_err(|_| RasterError::Encode)?;
    drain(z.get_mut(), &mut idat, &mut chunks);
    if !idat.is_empty() {
        chunks.push(std::mem::take(&mut idat));
    }
    let tail = z.finish().map_err(|_| RasterError::Encode)?;
    chunks.push(tail);

    let mut out = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&(w as u32).to_be_bytes());
    ihdr.extend_from_slice(&(h as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    for c in chunks.iter().filter(|c| !c.is_empty()) {
        chunk(&mut out, b"IDAT", c);
    }
    chunk(&mut out, b"IEND", &[]);
    Ok(out)
}

/// Переносит сжатое из кодера в буфер IDAT, выпуская полные куски по `IDAT_CHUNK`.
fn drain(z: &mut Vec<u8>, idat: &mut Vec<u8>, chunks: &mut Vec<Vec<u8>>) {
    let mut src = &z[..];
    while !src.is_empty() {
        let n = (IDAT_CHUNK - idat.len()).min(src.len());
        idat.extend_from_slice(&src[..n]);
        src = &src[n..];
        if idat.len() == IDAT_CHUNK {
            chunks.push(std::mem::take(idat));
        }
    }
    z.clear();
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// CRC-32 (ISO 3309, многочлен 0xEDB88320) блока PNG.
fn crc32(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in data {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
    }
    !c
}
