//! PDF из списков отображения (`SkPDF`; Chrome — `printing::MetafileSkia`). См. `SPEC.md`.

use skia_safe as sk;
use sk::{ClipOp, pdf};

use crate::raster::{DisplayList, Map, Outer, RasterError, Rect, Rgba, draw_items, no_frames};

/// Часть листа: команды `list` в CSS px на месте `area` листа.
pub struct PdfPart<'f> {
    pub list: DisplayList<'f>,
    /// Область листа в пунктах, за её пределами ничего не рисуется.
    pub area: Rect,
    /// Точка документа (CSS px) в верхнем левом углу `area`.
    pub origin: (f32, f32),
    /// Пунктов в одном CSS px.
    pub scale: f32,
    /// Ссылки; прямоугольники — в координатах документа, как команды `list`.
    pub links: Vec<PdfLink>,
    /// Именованные места документа, на которые ведут ссылки [`PdfTarget::Place`].
    pub places: Vec<(String, (f32, f32))>,
}

/// Ссылка на листе (Blink `GraphicsContext::SetURLForRect`, `SetURLFragmentForRect`).
#[derive(Debug, Clone, PartialEq)]
pub struct PdfLink {
    pub rect: Rect,
    pub target: PdfTarget,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PdfTarget {
    Url(String),
    /// Место [`PdfPart::places`] этого же документа.
    Place(String),
}

/// Лист PDF: размер в пунктах, фон всего листа и части снизу вверх.
pub struct PdfPage<'f> {
    pub width: f32,
    pub height: f32,
    pub background: Option<Rgba>,
    pub parts: Vec<PdfPart<'f>>,
}

/// Узел дерева структуры (`SkPDF::StructureElementNode`): `kind` — тип PDF (`Document`, `P`,
/// `H1`…), `id` — номер для [`crate::Item::Node`], больше нуля.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PdfNode {
    pub kind: &'static str,
    pub id: i32,
    pub alt: String,
    pub lang: String,
    pub children: Vec<PdfNode>,
}

/// Время UTC для `CreationDate` и `ModDate`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PdfTime {
    pub year: u16,
    pub month: u8,
    /// День недели, воскресенье — 0.
    pub day_of_week: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

/// Сведения о документе (`printing::MakePdfDocument`).
#[derive(Debug, Clone, Default)]
pub struct PdfInfo {
    pub title: String,
    pub creator: String,
    pub time: Option<PdfTime>,
    /// Дерево структуры; `None` — документ без тегов.
    pub structure: Option<PdfNode>,
    /// Оглавление по заголовкам `H1`–`H6` дерева структуры.
    pub outline: bool,
}

/// Разрешение растеризации того, что PDF не выражает (`SkPDF::Metadata::fRasterDPI` у Chrome).
const RASTER_DPI: f32 = 300.0;

/// PDF с листами `pages`. Картинки, градиенты и текст остаются векторными. Листы берутся по одному:
/// следующий — когда предыдущий записан и освобождён; после ошибки листы не берутся.
pub fn encode_pdf<'f>(pages: impl IntoIterator<Item = PdfPage<'f>>, info: &PdfInfo) -> Result<Vec<u8>, RasterError> {
    let side = |v: f32| v.is_finite() && v > 0.0;
    let mut pages = pages.into_iter().peekable();
    if pages.peek().is_none() {
        return Err(RasterError::Empty);
    }
    crate::skia_init::ensure();
    let time = info.time.map(|t| pdf::DateTime {
        time_zone_minutes: 0,
        year: t.year,
        month: t.month,
        day_of_week: t.day_of_week,
        day: t.day,
        hour: t.hour,
        minute: t.minute,
        second: t.second,
    });
    let outline = info.outline && info.structure.is_some();
    let meta = pdf::Metadata {
        title: info.title.clone(),
        creator: info.creator.clone(),
        creation: time,
        modified: time,
        lang: info.structure.as_ref().map(|s| s.lang.clone()).unwrap_or_default(),
        raster_dpi: Some(RASTER_DPI),
        structure_element_tree_root: info.structure.as_ref().map(node),
        outline: if outline { pdf::Outline::StructureElementHeaders } else { pdf::Outline::None },
        ..pdf::Metadata::default()
    };
    let mut out = Vec::new();
    let mut doc = pdf::new_document(&mut out, Some(&meta));
    for page in pages {
        if !side(page.width) || !side(page.height) {
            return Err(RasterError::Empty);
        }
        if page.parts.iter().any(|p| !side(p.scale)) {
            return Err(RasterError::BadScale);
        }
        let mut sheet = doc.begin_page((page.width, page.height), None);
        let drawn = draw_page(sheet.canvas(), &page);
        doc = sheet.end_page();
        drawn?;
    }
    doc.close();
    Ok(out)
}

fn draw_page(canvas: &sk::Canvas, page: &PdfPage<'_>) -> Result<(), RasterError> {
    if let Some(c) = page.background {
        let mut p = sk::Paint::default();
        p.set_color(sk::Color::from_argb(c.a, c.r, c.g, c.b));
        canvas.draw_rect(sk::Rect::from_wh(page.width, page.height), &p);
    }
    for part in &page.parts {
        let save = canvas.save();
        let a = part.area;
        canvas.clip_rect(sk::Rect::from_xywh(a.x, a.y, a.width, a.height), ClipOp::Intersect, false);
        canvas.translate((a.x, a.y));
        canvas.scale((part.scale, part.scale));
        let drawn = draw_items(canvas, &part.list, Map { x: part.origin.0, y: part.origin.1, s: 1.0 }, true, Outer::default(), &mut no_frames);
        pdf::set_node_id(canvas, pdf::node_id::NOTHING);
        canvas.translate((-part.origin.0, -part.origin.1));
        for l in &part.links {
            let r = sk::Rect::from_xywh(l.rect.x, l.rect.y, l.rect.width, l.rect.height);
            match &l.target {
                PdfTarget::Url(u) => canvas.annotate_rect_with_url(r, &c_string(u)),
                PdfTarget::Place(n) => canvas.annotate_link_to_destination(r, &c_string(n)),
            };
        }
        for (name, at) in &part.places {
            canvas.annotate_named_destination(*at, &c_string(name));
        }
        canvas.restore_to_count(save);
        drawn?;
    }
    Ok(())
}

/// Данные аннотации Skia — строка с завершающим нулём (`SkData::MakeWithCString`).
fn c_string(s: &str) -> sk::Data {
    let mut v = s.as_bytes().to_vec();
    v.push(0);
    sk::Data::new_copy(&v)
}

fn node(n: &PdfNode) -> pdf::StructureElementNode<'static> {
    let mut out = pdf::StructureElementNode::new(n.kind);
    out.set_node_id(n.id);
    if !n.alt.is_empty() {
        out.set_alt(&n.alt);
    }
    if !n.lang.is_empty() {
        out.set_lang(&n.lang);
    }
    for c in &n.children {
        out.append_child(node(c));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FontQuery, Fonts, Item};
    use skrifa::MetadataProvider;

    fn has(data: &[u8], what: &str) -> bool {
        data.windows(what.len()).any(|w| w == what.as_bytes())
    }

    fn fonts() -> Fonts {
        crate::testfonts::setup();
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/linux-x64-cft157-ref.json");
        Fonts::new(&untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap().fonts).unwrap()
    }

    fn one_page(items: Vec<Item<'_>>, info: &PdfInfo) -> Result<Vec<u8>, RasterError> {
        let link = |y, target| PdfLink { rect: Rect::new(8.0, y, 40.0, 16.0), target };
        let part = PdfPart {
            list: DisplayList { items },
            area: Rect::new(28.0, 28.0, 556.0, 736.0),
            origin: (0.0, 0.0),
            scale: 0.75,
            links: vec![link(8.0, PdfTarget::Url("https://e.test/a".into())), link(40.0, PdfTarget::Place("there".into()))],
            places: vec![("there".into(), (0.0, 100.0))],
        };
        encode_pdf([PdfPage { width: 612.0, height: 792.0, background: None, parts: vec![part] }], info)
    }

    /// Текст попадает в файл шрифтом, а не картинкой; лист и сведения — как заданы.
    #[test]
    fn text_is_vector_and_info_is_written() {
        let fonts = fonts();
        let font = fonts.font(&FontQuery { families: &["DejaVu Sans"], size_px: 16.0, weight: 400, italic: false }).unwrap();
        let text = Item::Text { font, text: "Hello".into(), x: 8.0, baseline: 20.0, color: Rgba::new(0, 0, 0, 255), spacing: crate::Spacing::default() };
        let time = PdfTime { year: 2026, month: 12, day_of_week: 0, day: 20, hour: 10, minute: 11, second: 12 };
        let info = PdfInfo { title: "T1".into(), creator: "UA".into(), time: Some(time), ..PdfInfo::default() };
        let out = one_page(vec![text], &info).unwrap();
        assert!(out.starts_with(b"%PDF-1."));
        assert!(has(&out, "/MediaBox [0 0 612 792]"), "размер листа");
        assert!(has(&out, "/FontFile2") || has(&out, "/FontFile3"), "шрифт встроен");
        assert!(!has(&out, "/Subtype /Image"), "текст не растровый");
        assert!(has(&out, "/Title (T1)") && has(&out, "/Creator (UA)") && has(&out, "20261220101112"));
        assert!(has(&out, "/URI (https://e.test/a)") && has(&out, "/Dest /there"), "ссылки");
        assert!(!has(&out, "/StructTreeRoot"));
    }

    /// Контур глифа из шрифта (разбор `skrifa`, не FreeType и не HarfBuzz) командами содержимого PDF.
    #[derive(Default)]
    struct Outline(Vec<(char, Vec<f32>)>);

    impl skrifa::outline::OutlinePen for Outline {
        fn move_to(&mut self, x: f32, y: f32) {
            self.0.push(('m', vec![x, -y]));
        }
        fn line_to(&mut self, x: f32, y: f32) {
            self.0.push(('l', vec![x, -y]));
        }
        fn quad_to(&mut self, _: f32, _: f32, _: f32, _: f32) {
            panic!("в CFF квадратичных кривых нет");
        }
        fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
            self.0.push(('c', vec![ax, -ay, bx, -by, x, -y]));
        }
        fn close(&mut self) {
            self.0.push(('h', vec![]));
        }
    }

    /// Команды контура из потока глифа Type3; прочие (`d1`, `f`) пропускаются.
    fn stream_outline(s: &str) -> Vec<(char, Vec<f32>)> {
        let (mut out, mut args) = (Vec::new(), Vec::new());
        for t in s.split_ascii_whitespace() {
            match (t.parse::<f32>(), t) {
                (Ok(n), _) => args.push(n),
                (_, "m" | "l" | "c" | "h") => out.push((t.chars().next().unwrap(), std::mem::take(&mut args))),
                _ => args.clear(),
            }
        }
        out
    }

    /// Без отрезка к началу контура перед `h`: FreeType пишет его явно, `skrifa` — нет.
    fn implicit_close(outline: Vec<(char, Vec<f32>)>) -> Vec<(char, Vec<f32>)> {
        let mut out: Vec<(char, Vec<f32>)> = Vec::new();
        let mut start = Vec::new();
        for (op, args) in outline {
            match op {
                'm' => start.clone_from(&args),
                'h' if out.last().is_some_and(|l| l.0 == 'l' && l.1 == start) => drop(out.pop()),
                _ => {}
            }
            out.push((op, args));
        }
        out
    }

    /// Распакованные потоки PDF, которые начинаются как глиф Type3 (`… d1`).
    fn glyph_streams(pdf: &[u8]) -> Vec<String> {
        let find = |from: usize, what: &[u8]| pdf[from..].windows(what.len()).position(|w| w == what).map(|i| from + i);
        let (mut out, mut at) = (Vec::new(), 0);
        while let Some(start) = find(at, b"stream\n").map(|i| i + 7) {
            let end = find(start, b"endstream").unwrap();
            let mut text = String::new();
            let raw = &pdf[start..end];
            let unpacked = std::io::Read::read_to_string(&mut flate2::read::ZlibDecoder::new(raw), &mut text).is_ok();
            let text = if unpacked { text } else { String::from_utf8_lossy(raw).into_owned() };
            if text.split_ascii_whitespace().nth(6) == Some("d1") {
                out.push(text);
            }
            at = end + 9;
        }
        out
    }

    /// Гарнитуры CFF и CFF2 (и статичная, и вариативная) уходят в Type3, как у Chrome 157:
    /// `SkPDFFont::FontType` не встраивает их файлом, подмножество HarfBuzz для них не строится.
    /// Текст извлекается по ToUnicode, контуры глифов — ровно контуры шрифта.
    #[test]
    fn cff_faces_are_type3() {
        let fonts = fonts();
        let q = crate::WebFontQuery {
            computed_size: 32.0,
            specified_size: 32.0,
            request: crate::FontSelectionRequest::new(400.0, 100.0, 0.0),
            italic_keyword: false,
            synthesis_weight: true,
            synthesis_style: true,
            optical_sizing: true,
            variation_settings: &[],
        };
        for (file, text) in [
            ("SourceSansPro-Regular.abc.otf", "abc"),
            ("AdobeVFPrototype.abc.static.otf", "abc"),
            ("Cantarell-VF-ABC.otf", "ABC"),
        ] {
            let data = std::fs::read(format!("{}/tests/data/pdf/{file}", env!("CARGO_MANIFEST_DIR"))).unwrap();
            let face = fonts.web_typeface(&data).unwrap();
            let font = fonts.web_font(&face, &crate::FaceDescriptors::default(), &q);
            let item = Item::Text { font, text: text.into(), x: 8.0, baseline: 40.0, color: Rgba::new(0, 0, 0, 255), spacing: crate::Spacing::default() };
            let out = one_page(vec![item], &PdfInfo::default()).unwrap();
            assert!(has(&out, "/Subtype /Type3"), "{file}: Type3");
            assert!(!has(&out, "/FontFile"), "{file}: файл шрифта не встроен");
            assert!(has(&out, "/ToUnicode"), "{file}: текст извлекается");
            let font = skrifa::FontRef::new(&data).unwrap();
            let glyphs = font.outline_glyphs();
            let drawn: Vec<_> = glyph_streams(&out).iter().map(|s| implicit_close(stream_outline(s))).collect();
            // Первым в шрифте Type3 идёт `.notdef` (у одних шрифтов пустой).
            let want: Vec<_> = std::iter::once(skrifa::GlyphId::NOTDEF)
                .chain(text.chars().map(|c| font.charmap().map(c).unwrap()))
                .map(|g| {
                    let mut pen = Outline::default();
                    let size = skrifa::instance::Size::unscaled();
                    glyphs.get(g).unwrap().draw((size, skrifa::instance::LocationRef::default()), &mut pen).unwrap();
                    assert!(g == skrifa::GlyphId::NOTDEF || pen.0.len() > 4, "{file}: {g}: контур в шрифте");
                    implicit_close(pen.0)
                })
                .collect();
            assert_eq!(drawn, want, "{file}: контуры");
        }
    }

    /// Дерево структуры и оглавление — только когда заданы; пустой документ и разбаланс — ошибки.
    #[test]
    fn structure_outline_and_errors() {
        let fonts = fonts();
        let font = fonts.font(&FontQuery { families: &["DejaVu Sans"], size_px: 16.0, weight: 400, italic: false }).unwrap();
        let text = Item::Text { font, text: "Head".into(), x: 8.0, baseline: 20.0, color: Rgba::new(0, 0, 0, 255), spacing: crate::Spacing::default() };
        let head = PdfNode { kind: "H1", id: 2, ..PdfNode::default() };
        let root = PdfNode { kind: "Document", id: 1, lang: "en".into(), children: vec![head], ..PdfNode::default() };
        let info = PdfInfo { structure: Some(root), outline: true, ..PdfInfo::default() };
        let out = one_page(vec![Item::Node(2), text], &info).unwrap();
        assert!(has(&out, "/StructTreeRoot") && has(&out, "/Outlines"));
        assert!(matches!(encode_pdf([], &PdfInfo::default()), Err(RasterError::Empty)));
        assert!(matches!(one_page(vec![Item::PopClip], &PdfInfo::default()), Err(RasterError::Unbalanced)));
    }

    /// Лист `n`: заливки в отсечении, ссылка на адрес, ссылка на следующий лист и место этого листа.
    fn sheet<'f>(n: usize, mut items: Vec<Item<'f>>) -> PdfPage<'f> {
        let y = n as f32 * 100.0;
        let fill = |x, w, color| Item::Fill { rect: Rect::new(x, y + 10.0, w, 20.0), color };
        items.extend([
            Item::PushClip(Rect::new(0.0, y, 90.0, 60.0)),
            fill(4.0, (n % 80) as f32 + 0.5, Rgba::new((n % 256) as u8, 40, 200, 255)),
            fill(30.0, 80.0, Rgba::new(10, (n / 4) as u8, 0, 128)),
            Item::PopClip,
        ]);
        let link = |x, target| PdfLink { rect: Rect::new(x, y + 40.0, 30.0, 16.0), target };
        PdfPage {
            width: 144.0,
            height: 72.0,
            background: n.is_multiple_of(3).then_some(Rgba::new(250, 250, 240, 255)),
            parts: vec![PdfPart {
                list: DisplayList { items },
                area: Rect::new(6.0, 6.0, 132.0, 60.0),
                origin: (0.0, y),
                scale: 0.75,
                links: vec![link(0.0, PdfTarget::Url(format!("https://e.test/{n}"))), link(40.0, PdfTarget::Place(format!("p{}", n + 1)))],
                places: vec![(format!("p{n}"), (0.0, y))],
            }],
        }
    }

    /// Листы по одному дают тот же файл, что все листы, построенные заранее, как было до правки. Число —
    /// FNV-1a файла прежнего `encode_pdf(&[PdfPage])` на этих листах; меняется вместе со Skia. На других
    /// процессорах zlib Skia сжимает иначе, поэтому сверка с ним только на x86-64.
    #[test]
    fn thousand_sheets_one_by_one_are_the_same_file() {
        let info = PdfInfo { title: "T".into(), ..PdfInfo::default() };
        let out = encode_pdf((0..1000).map(|n| sheet(n, vec![])), &info).unwrap();
        assert!(has(&out, "/Count 1000"));
        if cfg!(target_arch = "x86_64") {
            let hash = out.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
            assert_eq!((out.len(), hash), (822_684, 0x3259_63b0_11ba_6e1b));
        }
        let fonts = fonts();
        let font = fonts.font(&FontQuery { families: &["DejaVu Sans"], size_px: 16.0, weight: 400, italic: false }).unwrap();
        let text = |n: usize| {
            let text = format!("Sheet {n} {}", char::from_u32(0x410 + n as u32 % 64).unwrap());
            sheet(n, vec![Item::Text { font: font.clone(), text, x: 2.0, baseline: n as f32 * 100.0 + 30.0, color: Rgba::new(0, 0, 0, 255), spacing: crate::Spacing::default() }])
        };
        let ready: Vec<PdfPage<'_>> = (0..1000).map(text).collect();
        assert!(encode_pdf(ready, &info).unwrap() == encode_pdf((0..1000).map(text), &info).unwrap(), "файлы разные");
    }

    /// Лист берётся, только когда нужен: после негодного листа следующие не строятся.
    #[test]
    fn sheets_after_an_error_are_not_built() {
        let mut built = 0;
        let pages = (0..1000).map(|n| {
            built += 1;
            sheet(n, if n == 2 { vec![Item::PopClip] } else { vec![] })
        });
        assert!(matches!(encode_pdf(pages, &PdfInfo::default()), Err(RasterError::Unbalanced)));
        assert_eq!(built, 3);
        let flat = PdfPage { height: 0.0, ..sheet(1, vec![]) };
        assert!(matches!(encode_pdf([sheet(0, vec![]), flat], &PdfInfo::default()), Err(RasterError::Empty)));
        let mut unscaled = sheet(1, vec![]);
        unscaled.parts[0].scale = 0.0;
        assert!(matches!(encode_pdf([sheet(0, vec![]), unscaled], &PdfInfo::default()), Err(RasterError::BadScale)));
    }
}
