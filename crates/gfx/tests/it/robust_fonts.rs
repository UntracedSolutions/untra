//! Вражеские веб-шрифты: маленький файл не разворачивается в гигабайты и не роняет процесс.

use untra_gfx::{Canvas2D, FaceDescriptors, FontSelectionRequest, Fonts, WebFontError, WebFontQuery};

type Tables = Vec<([u8; 4], Vec<u8>)>;

fn fonts() -> Fonts {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/linux-x64-cft157-ref.json");
    let text = std::fs::read_to_string(path).unwrap();
    Fonts::new(&untra_profile::load(&text).unwrap().fonts).unwrap()
}

fn katex() -> Vec<u8> {
    std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/webfont/KaTeX_Main-Regular.ttf")).unwrap()
}

fn be32(d: &[u8], at: usize) -> usize {
    u32::from_be_bytes(d[at..at + 4].try_into().unwrap()) as usize
}

fn tables(sfnt: &[u8]) -> Tables {
    let n = usize::from(u16::from_be_bytes([sfnt[4], sfnt[5]]));
    (0..n)
        .map(|i| {
            let r = 12 + 16 * i;
            let off = be32(sfnt, r + 8);
            (sfnt[r..r + 4].try_into().unwrap(), sfnt[off..off + be32(sfnt, r + 12)].to_vec())
        })
        .collect()
}

fn sfnt(mut tables: Tables) -> Vec<u8> {
    tables.sort_by_key(|t| t.0);
    let mut out = vec![0, 1, 0, 0];
    out.extend((tables.len() as u16).to_be_bytes());
    out.extend([0; 6]);
    let start = 12 + 16 * tables.len();
    let mut body = Vec::new();
    for (tag, t) in &tables {
        out.extend(tag);
        out.extend([0; 4]);
        out.extend(((start + body.len()) as u32).to_be_bytes());
        out.extend((t.len() as u32).to_be_bytes());
        body.extend(t);
        body.resize(body.len().next_multiple_of(4), 0);
    }
    out.extend(body);
    out
}

/// Поток Brotli из несжатых метаблоков (RFC 7932, разд. 9.2).
fn brotli_stored(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for (i, chunk) in data.chunks(1 << 16).enumerate() {
        // ISLAST = 0, MNIBBLES = 4, MLEN - 1, ISUNCOMPRESSED = 1; перед первым — WBITS = 16 (бит 0).
        let header = (((chunk.len() as u32 - 1) << 3) | (1 << 19)) << u32::from(i == 0);
        out.extend(&header.to_le_bytes()[..3]);
        out.extend(chunk);
    }
    // ISLAST = 1, ISLASTEMPTY = 1.
    out.push(3);
    out
}

/// WOFF2 без преобразований таблиц; `fonts` — индексы таблиц шрифтов коллекции, пусто — один
/// шрифт из всех таблиц.
fn woff2(tables: &Tables, fonts: &[Vec<u8>]) -> Vec<u8> {
    let mut dir = Vec::new();
    let mut stream = Vec::new();
    for (tag, t) in tables {
        // Тег следует явно; у glyf и loca «без преобразования» — версия 3.
        dir.push(if tag == b"glyf" || tag == b"loca" { 0xFF } else { 0x3F });
        dir.extend(tag);
        let n = t.len() as u32;
        for shift in [28, 21, 14, 7, 0].into_iter().filter(|&s| s == 0 || n >> s != 0) {
            dir.push(((n >> shift) as u8 & 0x7F) | if shift == 0 { 0 } else { 0x80 });
        }
        stream.extend(t);
    }
    if !fonts.is_empty() {
        dir.extend([0, 1, 0, 0, fonts.len() as u8]);
        for f in fonts {
            dir.push(f.len() as u8);
            dir.extend([0, 1, 0, 0]);
            dir.extend(f);
        }
    }
    let packed = brotli_stored(&stream);
    let len = (48 + dir.len() + packed.len()).next_multiple_of(4);
    let mut out = b"wOF2".to_vec();
    out.extend(if fonts.is_empty() { [0, 1, 0, 0] } else { *b"ttcf" });
    out.extend((len as u32).to_be_bytes());
    out.extend((tables.len() as u16).to_be_bytes());
    out.extend([0; 2]);
    out.extend((2 * len as u32).to_be_bytes());
    out.extend((packed.len() as u32).to_be_bytes());
    out.resize(48, 0);
    out.extend(dir);
    out.extend(packed);
    out.resize(len, 0);
    out
}

/// Повтор индекса таблицы у шрифта 0 коллекции Chrome отвергает (`ReconstructFont`,
/// woff2_dec.cc): иначе каждый повтор — ещё одна копия куска распакованного потока.
#[test]
fn woff2_collection_rejects_repeated_table_index() {
    let fonts = fonts();
    let tables = tables(&katex());
    let all: Vec<u8> = (0..tables.len() as u8).collect();
    assert!(fonts.web_typeface(&woff2(&tables, &[])).is_ok(), "один шрифт");
    assert!(fonts.web_typeface(&woff2(&tables, &[all.clone(), all.clone()])).is_ok(), "общие таблицы двух шрифтов");
    let mut twice = all.clone();
    twice.push(0);
    let repeated = Some(WebFontError::Directory("duplicate table"));
    assert_eq!(fonts.web_typeface(&woff2(&tables, &[twice])).err(), repeated);
    // Вне коллекции — повтор тега в каталоге.
    let mut same_tag = tables.clone();
    same_tag.push(tables[0].clone());
    assert_eq!(fonts.web_typeface(&woff2(&same_tag, &[])).err(), repeated);
}

/// Число красных точек глифа «M», чей граф красок COLR версии 1 — `prefix`, а за ним контур
/// «M» с красной заливкой. Обычный контур чёрный.
fn red_pixels(prefix: &[u8]) -> usize {
    let plain = katex();
    let tf = skia_safe::FontMgr::new().new_from_data(skia_safe::Data::new_copy(&plain), None).unwrap();
    let [hi, lo] = tf.unichar_to_glyph('M' as i32).to_be_bytes();
    // BaseGlyphList @34: одна запись, краска сразу за ней.
    let mut colr = vec![0u8; 34];
    (colr[1], colr[17]) = (1, 34);
    colr.extend([0, 0, 0, 1, hi, lo, 0, 0, 0, 10]);
    colr.extend(prefix);
    colr.extend([10, 0, 0, 6, hi, lo, 2, 0, 0, 0x40, 0]);
    let mut t = tables(&plain);
    t.push((*b"COLR", colr));
    t.push((*b"CPAL", vec![0, 0, 0, 1, 0, 1, 0, 1, 0, 0, 0, 14, 0, 0, 0, 0, 255, 255]));
    let fonts = fonts();
    let face = fonts.web_typeface(&sfnt(t)).unwrap();
    let q = WebFontQuery {
        computed_size: 32.0,
        specified_size: 32.0,
        request: FontSelectionRequest::new(400.0, 100.0, 0.0),
        italic_keyword: false,
        synthesis_weight: true,
        synthesis_style: true,
        optical_sizing: true,
        variation_settings: &[],
    };
    let font = fonts.web_font(&face, &FaceDescriptors::default(), &q);
    let mut c = Canvas2D::new(60, 40).unwrap();
    c.fill_text(&font, "M", 5.0, 30.0, false);
    let image = c.snapshot().unwrap();
    let painted = image.data().chunks(4).filter(|p| p[3] > 0).count();
    let red = image.data().chunks(4).filter(|p| p[3] > 0 && p[0] > 200 && p[1] < 50).count();
    assert_eq!(painted > 0, red > 0, "глиф либо цветной, либо не нарисован вовсе");
    red
}

/// `PaintTranslate` на ноль: длинная цепочка — глубина рекурсии рисования.
#[test]
fn colr_deep_chain_is_not_painted() {
    let chain = |n: usize| red_pixels(&[14u8, 0, 0, 8, 0, 0, 0, 0].repeat(n));
    let plain = chain(0);
    assert!(plain > 0);
    assert_eq!(chain(60), plain);
    assert_eq!(chain(100), 0);
}

/// `PaintComposite`, обе ветви которого — следующая краска: 8 байт на удвоение работы.
#[test]
fn colr_shared_branches_are_not_painted() {
    let dag = |n: usize| red_pixels(&[32u8, 0, 0, 8, 3, 0, 0, 8].repeat(n));
    assert!(dag(3) > 0);
    // 14 уровней — 49151 краска при пределе 16384.
    assert_eq!(dag(14), 0);
}
