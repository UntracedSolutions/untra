//! Растягивание картинки своими силами — когда сервер этого не умеет.

/// Сколько байт занимает картинка BGRA без отступов между строками.
pub(crate) fn bytes((w, h): (u32, u32)) -> Option<usize> {
    usize::try_from(w).ok()?.checked_mul(usize::try_from(h).ok()?)?.checked_mul(4)
}

/// Помещается ли картинка в протокол Wayland: длины там — знаковые 32 бита.
pub(crate) fn fits(size: (u32, u32)) -> bool {
    bytes(size).is_some_and(|bytes| i32::try_from(bytes).is_ok())
}

/// Соседние отсчёты по оси и вес второго (из 256) для каждого пикселя результата. Отсчёт — в середине пикселя.
fn axis(from: u32, to: u32) -> Vec<(usize, usize, u32)> {
    let last = u64::from(from - 1);
    let sample = |at: u32| {
        let middle = (2 * u64::from(at) + 1) * u64::from(from) * 128 / u64::from(to);
        let at = middle.saturating_sub(128).min(last * 256);
        let near = at / 256;
        (near as usize, (near + 1).min(last) as usize, (at % 256) as u32)
    };
    (0..to).map(sample).collect()
}

/// Картинка размера `to` с билинейной выборкой. `None` — неверная длина, нулевая сторона или слишком большой размер.
pub(crate) fn stretch(src: &[u8], from: (u32, u32), to: (u32, u32)) -> Option<Vec<u8>> {
    if bytes(from) != Some(src.len()) || src.is_empty() || to.0 == 0 || to.1 == 0 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes(to)?);
    if from == to {
        out.extend_from_slice(src);
        return Some(out);
    }
    let (columns, rows) = (axis(from.0, to.0), axis(from.1, to.1));
    let stride = from.0 as usize * 4;
    for (top, bottom, down) in rows {
        let (top, bottom) = (&src[top * stride..][..stride], &src[bottom * stride..][..stride]);
        for &(left, right, along) in &columns {
            for channel in 0..4 {
                let mix = |row: &[u8]| {
                    u32::from(row[left * 4 + channel]) * (256 - along) + u32::from(row[right * 4 + channel]) * along
                };
                out.push(((mix(top) * (256 - down) + mix(bottom) * down + 0x8000) >> 16) as u8);
            }
        }
    }
    Some(out)
}

/// Картинка с каймой в один пиксель, повторяющей её края, и размер вместе с ней. `None` — неверная длина или нулевая
/// сторона.
pub(crate) fn edged(src: &[u8], (w, h): (u32, u32)) -> Option<((u32, u32), Vec<u8>)> {
    if bytes((w, h)) != Some(src.len()) || src.is_empty() {
        return None;
    }
    let size = (w.checked_add(2)?, h.checked_add(2)?);
    let mut out = Vec::with_capacity(bytes(size)?);
    let mut rows = src.chunks_exact(w as usize * 4);
    let (first, last) = (rows.clone().next()?, rows.clone().next_back()?);
    let mut line = |row: &[u8]| {
        out.extend_from_slice(&row[..4]);
        out.extend_from_slice(row);
        out.extend_from_slice(&row[row.len() - 4..]);
    };
    line(first);
    rows.by_ref().for_each(&mut line);
    line(last);
    Some((size, out))
}

#[cfg(test)]
mod tests {
    use super::{bytes, edged, stretch};

    #[test]
    fn edge_repeats_nearest_pixel() {
        let px = |v: u8| [v; 4];
        let (size, out) = edged(&[1, 2, 3, 4, 5, 6].map(px).concat(), (3, 2)).expect("размеры верные");
        assert_eq!(size, (5, 4));
        let wanted = [1, 1, 2, 3, 3, 1, 1, 2, 3, 3, 4, 4, 5, 6, 6, 4, 4, 5, 6, 6];
        assert_eq!(out, wanted.map(px).concat());
        assert_eq!(edged(&[7; 4], (1, 1)), Some(((3, 3), vec![7; 36])));
        assert_eq!(edged(&[0; 15], (2, 2)), None);
        assert_eq!(edged(&[], (0, 0)), None);
    }

    #[test]
    fn flat_picture_stays_flat() {
        let src = [10, 20, 30, 255].repeat(35);
        for to in [(1, 1), (7, 5), (3, 11), (64, 2), (200, 200)] {
            let out = stretch(&src, (7, 5), to).expect("размеры верные");
            assert_eq!(Some(out.len()), bytes(to));
            assert!(out.chunks(4).all(|px| px == [10, 20, 30, 255]), "{to:?}");
        }
    }

    #[test]
    fn same_size_is_a_copy() {
        let src: Vec<u8> = (0..48).collect();
        assert_eq!(stretch(&src, (4, 3), (4, 3)), Some(src));
    }

    #[test]
    fn edges_keep_their_colour_and_middle_blends() {
        let src = [[0; 4], [200; 4]].concat();
        let out = stretch(&src, (2, 1), (4, 1)).expect("размеры верные");
        let line: Vec<u8> = out.chunks(4).map(|px| px[0]).collect();
        assert_eq!(line, [0, 50, 150, 200]);
    }

    #[test]
    fn wrong_input_is_refused() {
        assert_eq!(stretch(&[0; 15], (2, 2), (4, 4)), None);
        assert_eq!(stretch(&[], (0, 0), (4, 4)), None);
        assert_eq!(stretch(&[0; 16], (2, 2), (0, 4)), None);
        if usize::BITS == 64 {
            assert_eq!(bytes((u32::MAX, u32::MAX)), None);
        }
    }
}
