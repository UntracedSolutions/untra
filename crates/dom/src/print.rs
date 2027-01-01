//! Печать документа в PDF (CDP `Page.printToPDF`; Chrome — `PrintRenderFrameHelper` и
//! `headless::PageHandler::PrintToPDF`). См. `SPEC.md`, раздел «Печать».
//!
//! Документ раскладывается один раз во всю высоту при окне просмотра размером с область
//! страницы, затем режется на страницы по неразрывным промежуткам (строки, монолитные боксы,
//! `break-inside: avoid`, `orphans`/`widows`) и принудительным разрывам `break-before`/`break-after`.
//! Разбиение внутри раскладки (фрагментация LayoutNG) — долг `layout`.

use crate::screenshot::{ClipRect, ImageSource, ScrollbarTheme, display_list, document_size, fetch_image, missing_outline, paint};
use crate::{Node, Window, emulation, events, rendering, style};
use std::collections::{HashMap, HashSet};
use untra_gfx::{self as gfx, PdfInfo, PdfLink, PdfPage, PdfPart, PdfTarget, PdfTime};
use untra_js::{Gc, Scope};
use untra_layout::{Child, Color, LayoutTree, PaintItem, PhysicalRect, TextMeasure};

/// Пунктов в дюйме.
const POINTS_PER_INCH: f64 = 72.0;
/// CSS px в пункте.
const PX_PER_POINT: f64 = 96.0 / 72.0;
/// Наибольшее увеличение раскладки под широкое содержимое (Blink
/// `PrintContext::kPrintingMaximumShrinkFactor`).
const MAX_SHRINK: f64 = 1.5;
/// НАШ предел листов одной печати, а не Chrome (у него `kMaxPageCount` — `i32::MAX`): PDF собирается в
/// памяти. Обоснование — `SPEC.md`, раздел «Печать».
const MAX_SHEETS: usize = 500_000;

/// Параметры печати (CDP `Page.printToPDF`); длины — в дюймах.
#[derive(Clone, Debug, PartialEq)]
pub struct PrintParams {
    pub landscape: bool,
    pub print_background: bool,
    pub scale: f64,
    pub paper_width: f64,
    pub paper_height: f64,
    pub margin_top: f64,
    pub margin_bottom: f64,
    pub margin_left: f64,
    pub margin_right: f64,
    /// Диапазоны страниц («1-5, 8, 11-13»); пусто — все.
    pub page_ranges: String,
}

/// Поле по умолчанию — 1 см (`headless::kDefaultMarginInInches`... `print_to_pdf_params.cc`).
const DEFAULT_MARGIN: f64 = 1.0 / 2.54;

impl Default for PrintParams {
    /// Как у Chrome headless: Letter, поля 1 см, масштаб 1, без фона.
    fn default() -> Self {
        PrintParams {
            landscape: false,
            print_background: false,
            scale: 1.0,
            paper_width: 8.5,
            paper_height: 11.0,
            margin_top: DEFAULT_MARGIN,
            margin_bottom: DEFAULT_MARGIN,
            margin_left: DEFAULT_MARGIN,
            margin_right: DEFAULT_MARGIN,
            page_ranges: String::new(),
        }
    }
}

/// Ошибка печати; текст — как у Chrome (`print_to_pdf::PdfPrintResult`, `GetPrintPagesParams`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrintError {
    Scale,
    MarginLeft,
    MarginRight,
    MarginTop,
    MarginBottom,
    PaperWidth,
    PaperHeight,
    ContentArea,
    RangeSyntax,
    RangeInvalid,
    RangeExceeds,
    /// Наш предел [`MAX_SHEETS`]; у Chrome такой ошибки нет.
    TooManySheets,
    Failed,
}

impl PrintError {
    /// Ошибка параметров (CDP `InvalidParams`), а не печати (`ServerError`).
    pub fn is_params(self) -> bool {
        !matches!(
            self,
            PrintError::RangeSyntax | PrintError::RangeInvalid | PrintError::RangeExceeds | PrintError::TooManySheets | PrintError::Failed
        )
    }
}

impl std::fmt::Display for PrintError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            PrintError::Scale => "scale is outside of [0.1 - 2] range",
            PrintError::MarginLeft => "left margin is negative",
            PrintError::MarginRight => "right margin is negative",
            PrintError::MarginTop => "top margin is negative",
            PrintError::MarginBottom => "bottom margin is negative",
            PrintError::PaperWidth => "paper width is zero or negative",
            PrintError::PaperHeight => "paper height is zero or negative",
            PrintError::ContentArea => "invalid print parameters: content area is empty",
            PrintError::RangeSyntax => "Page range syntax error",
            PrintError::RangeInvalid => "Page range is invalid (start > end)",
            PrintError::RangeExceeds => "Page range exceeds page count",
            PrintError::TooManySheets => return write!(f, "Printing failed: the document has more than {MAX_SHEETS} pages (Untra resource limit)"),
            PrintError::Failed => "Printing failed",
        })
    }
}

impl std::error::Error for PrintError {}

/// Лист в пунктах: размер и область содержимого.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Sheet {
    width: f64,
    height: f64,
    left: f64,
    top: f64,
    content_width: f64,
    content_height: f64,
}

/// Сторона листа в PDF: пункты, сведённые вниз до точек устройства печати 300 dpi
/// (`kDefaultPdfDpi`): A4 8.27 in — 596 pt — 2483 точки — 595.92 pt.
fn media(pt: f64) -> f32 {
    const DPI: f64 = 300.0;
    (pt * DPI / POINTS_PER_INCH).floor() as f32 * (POINTS_PER_INCH / DPI) as f32
}

/// Проверка параметров и лист в пунктах (`print_to_pdf::GetPrintPagesParams`): масштаб, поля,
/// бумага по порядку; лист — вверх до целых пунктов, поля — вниз; `landscape` меняет стороны листа.
fn sheet(p: &PrintParams) -> Result<Sheet, PrintError> {
    if !(0.1..=2.0).contains(&p.scale) {
        return Err(PrintError::Scale);
    }
    for (m, e) in [
        (p.margin_left, PrintError::MarginLeft),
        (p.margin_right, PrintError::MarginRight),
        (p.margin_top, PrintError::MarginTop),
        (p.margin_bottom, PrintError::MarginBottom),
    ] {
        if m < 0.0 || m.is_nan() {
            return Err(e);
        }
    }
    if p.paper_width <= 0.0 || p.paper_width.is_nan() {
        return Err(PrintError::PaperWidth);
    }
    if p.paper_height <= 0.0 || p.paper_height.is_nan() {
        return Err(PrintError::PaperHeight);
    }
    let pt = |inch: f64| (inch * POINTS_PER_INCH).min(f64::from(i32::MAX));
    let (mut width, mut height) = (pt(p.paper_width).ceil(), pt(p.paper_height).ceil());
    if p.landscape {
        std::mem::swap(&mut width, &mut height);
    }
    let (left, right, top, bottom) = (pt(p.margin_left).floor(), pt(p.margin_right).floor(), pt(p.margin_top).floor(), pt(p.margin_bottom).floor());
    let (content_width, content_height) = (width - left - right, height - top - bottom);
    if content_width <= 0.0 || content_height <= 0.0 {
        return Err(PrintError::ContentArea);
    }
    Ok(Sheet { width, height, left, top, content_width, content_height })
}

/// Без пробелов ASCII по краям (`base::kWhitespaceASCII`: в отличие от `str::trim_ascii`, и U+000B).
fn trim_ascii(s: &str) -> &str {
    s.trim_matches(|c| matches!(c, '\t'..='\r' | ' '))
}

/// Диапазоны страниц из текста (`print_to_pdf::TextPageRangesToPageRanges`): части через запятую,
/// «N», «A-B», «-B», «A-», «-»; пробелы ASCII — вокруг части и вокруг чисел «A-B»; у числа может быть
/// один «+» (`base::StringToUint`). Число страниц не нужно:
/// Chrome разбирает текст до печати.
fn page_ranges(text: &str) -> Result<Vec<(usize, usize)>, PrintError> {
    let number = |s: &str| -> Result<usize, PrintError> {
        let s = s.strip_prefix('+').unwrap_or(s);
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
            return Err(PrintError::RangeSyntax);
        }
        s.parse::<u32>().map(|n| n as usize).map_err(|_| PrintError::RangeSyntax)
    };
    let mut ranges = Vec::new();
    for part in text.split(',').map(trim_ascii).filter(|s| !s.is_empty()) {
        let (from, to) = if !part.contains('-') {
            let n = number(part)?;
            (n, n)
        } else if part == "-" {
            (1, usize::MAX)
        } else if let Some(to) = part.strip_prefix('-') {
            (1, number(to)?)
        } else if let Some(from) = part.strip_suffix('-') {
            (number(from)?, usize::MAX)
        } else {
            let bounds: Vec<&str> = part.split('-').map(trim_ascii).filter(|s| !s.is_empty()).collect();
            let [from, to] = bounds[..] else { return Err(PrintError::RangeSyntax) };
            (number(from)?, number(to)?)
        };
        if from < 1 || from > to {
            return Err(PrintError::RangeInvalid);
        }
        ranges.push((from, to));
    }
    Ok(ranges)
}

/// Номера страниц из `count` по возрастанию без повторов (`PageRange::Normalize`); диапазонов нет — все.
/// Части за концом документа отбрасываются; ошибка — только когда не осталось ни одной страницы
/// (у Chrome «1,99» — первая страница, «99» — ошибка).
fn page_numbers(ranges: &[(usize, usize)], count: usize) -> Result<Vec<usize>, PrintError> {
    if ranges.is_empty() {
        return Ok((1..=count).collect());
    }
    let mut ranges = ranges.to_vec();
    ranges.sort_unstable();
    let mut pages: Vec<usize> = Vec::new();
    for (from, to) in ranges {
        let from = from.max(pages.last().map_or(1, |last| last + 1));
        pages.extend(from..=to.min(count));
    }
    if pages.is_empty() { Err(PrintError::RangeExceeds) } else { Ok(pages) }
}

/// Последний лист, нужный диапазонам: дальше разбивать документ незачем.
fn last_needed(ranges: &[(usize, usize)]) -> usize {
    ranges.iter().map(|r| r.1).max().unwrap_or(usize::MAX)
}

/// Вход в код страницы (рассылка события печати) под сторожем: имя события и сама рассылка.
/// Прерванная рассылка печать не останавливает.
pub type PrintScript<'a, 's, 'i> = &'a mut dyn FnMut(&mut Scope<'s, 'i>, &str, &mut dyn FnMut(&mut Scope<'s, 'i>));

/// Печать окна `window` (верхнего уровня) в PDF. Порядок как у Chrome: `beforeprint` всем
/// документам дерева, среда печати (окно — область страницы, носитель `print`, `change`
/// медиа-запросов сразу), раскладка и страницы, возврат экранной среды (её `change` — в
/// следующем кадре), `afterprint`. Прокрутка окна и контейнеров после печати — прежняя, в том числе
/// после ошибки. Ошибки параметров и текста диапазонов — до событий. Код страницы (слушатели)
/// исполняется только внутри `script`.
pub fn print_to_pdf<'s, 'i>(
    cx: &mut Scope<'s, 'i>,
    window: Gc<'s, Window>,
    p: &PrintParams,
    script: PrintScript<'_, 's, 'i>,
) -> Result<Vec<u8>, PrintError> {
    let sheet = sheet(p)?;
    let ranges = page_ranges(&p.page_ranges)?;
    let profile = window.profile().ok_or(PrintError::Failed)?.clone();
    script(cx, "beforeprint", &mut |cx| fire_all(cx, window, "beforeprint"));
    let job = Job { p, ranges: &ranges, sheet: &sheet };
    // Область страницы в CSS px (Blink `PrintContext::BeginPrintMode`: размер вверх до целых px).
    let area = (sheet.content_width * PX_PER_POINT / p.scale, sheet.content_height * PX_PER_POINT / p.scale);
    let vp = |k: f64| ((area.0 * k).ceil().max(1.0) as u32, (area.1 * k).ceil().max(1.0) as u32);
    // Медиа-запросы и `vw`/`vh` — вниз до целых px (Chrome: 741 при области 741.33).
    let media = |k: f64| ((area.0 * k).floor().max(1.0) as u32, (area.1 * k).floor().max(1.0) as u32);
    let before = emulation::enter_print_media();
    // Прежде листов Chrome раскладывает окно, без рамок, с носителем `print` (Blink
    // `Document::InitiateStyleOrLayoutDependentLoadForPrint`): прижатое тут печать не вернёт.
    let doc = window.document(cx);
    if !style::scrolled(cx, doc).is_empty() {
        emulation::media_changed(cx, window, &[]);
        style::window_layout(cx, window, |_, _| ());
    }
    let mut scrolled = rendering::save_print_scroll(cx, window);
    emulation::enter_print(&profile, vp(1.0), media(1.0));
    rendering::keep_clamped_in_frames(cx, window, &mut scrolled);
    print_media(cx, window, script);
    let mut out = layout_pages(cx, window, &job, vp(1.0), 1.0);
    // Содержимое шире страницы: раскладка шире, не больше чем в `MAX_SHRINK` раз (Blink
    // `PrintContext::ComputePageRects`, `LocalFrameView::ForceLayoutForPagination`).
    if let Ok(Pages::Wide(k)) = out {
        let k = k.min(MAX_SHRINK);
        emulation::enter_print(&profile, vp(k), media(k));
        print_media(cx, window, script);
        out = layout_pages(cx, window, &job, vp(k), k);
    }
    rendering::restore_print_scroll(cx, window, scrolled);
    emulation::leave_print(before);
    emulation::media_changed(cx, window, &[]);
    script(cx, "afterprint", &mut |cx| fire_all(cx, window, "afterprint"));
    match out? {
        Pages::Done(pdf) => Ok(pdf),
        Pages::Wide(_) => Err(PrintError::Failed),
    }
}

/// Что печатать: проверенные параметры.
struct Job<'a> {
    p: &'a PrintParams,
    ranges: &'a [(usize, usize)],
    sheet: &'a Sheet,
}

enum Pages {
    Done(Vec<u8>),
    /// Содержимое шире области: во столько раз.
    Wide(f64),
}

/// Событие `type_` окнам всех документов дерева кадров по порядку.
fn fire_all<'s>(cx: &mut Scope<'s, '_>, top: Gc<'s, Window>, type_: &str) {
    let docs = rendering::documents(cx, top);
    let mut i = 0;
    while let Some(w) = docs.v.get(cx, i) {
        events::fire(cx, events::Target::Window(w), type_, false);
        i += 1;
    }
}

/// Медиа-запросы документов пересчитываются под печать, их `change` рассылаются сразу.
fn print_media<'s, 'i>(cx: &mut Scope<'s, 'i>, top: Gc<'s, Window>, script: PrintScript<'_, 's, 'i>) {
    emulation::media_changed(cx, top, &[]);
    script(cx, "print media change", &mut |cx| {
        let docs = rendering::documents(cx, top);
        let mut i = 0;
        while let Some(w) = docs.v.get(cx, i) {
            rendering::media_events(cx, w);
            i += 1;
        }
    });
}

/// Раскладка печати с окном `vp`, прокрученная в начало; прокрутка окна возвращается при любом
/// исходе `f`, прижатое самой раскладкой — после печати ([`rendering::restore_print_scroll`]).
fn unscrolled<'s, R>(
    cx: &mut Scope<'s, '_>,
    window: Gc<'s, Window>,
    vp: (u32, u32),
    f: impl FnOnce(&untra_layout::Layout, &style::LTree<'_, '_, '_>, &untra_layout::ScrollState) -> R,
) -> Option<R> {
    style::window_paint(cx, window, Some(vp), |l, tree, scroll| {
        let was = scroll.get(None);
        l.scroll_window(scroll, Some(0.0), Some(0.0));
        let out = f(l, tree, scroll);
        scroll.restore(None, was);
        out
    })
}

/// Элемент раскладки: плотный индекс, родитель и дети-элементы в порядке дерева.
struct Elem {
    idx: u32,
    parent: Option<usize>,
    children: Vec<usize>,
    border_box: Option<PhysicalRect>,
    inline: bool,
    replaced: bool,
    margin_top: f32,
    margin_bottom: f32,
}

/// Стиль элемента, что нужен разбиению и экономии цвета.
#[derive(Default, Clone)]
struct ElemStyle {
    break_before: Break,
    break_after: Break,
    avoid_inside: bool,
    /// Не блочный поток: flex, grid, таблицы, строчные блоки, контейнеры прокрутки.
    monolithic: bool,
    out_of_flow: bool,
    economy: bool,
    orphans: usize,
    widows: usize,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Break {
    #[default]
    Auto,
    Forced,
    Avoid,
}

fn break_value(v: Option<String>) -> Break {
    match v.as_deref() {
        Some("page" | "left" | "right" | "recto" | "verso" | "always") => Break::Forced,
        Some("avoid" | "avoid-page") => Break::Avoid,
        _ => Break::Auto,
    }
}

/// Раскладка с окном `vp`, страницы и PDF. `k` — во сколько раз раскладка шире области.
fn layout_pages<'s>(
    cx: &mut Scope<'s, '_>,
    window: Gc<'s, Window>,
    job: &Job<'_>,
    vp: (u32, u32),
    k: f64,
) -> Result<Pages, PrintError> {
    let Job { p, ranges, sheet } = *job;
    let doc = window.document(cx);
    // Структура: элементы с рамками и отступами, родитель текста.
    let walk = unscrolled(cx, window, vp, |l, tree, scroll| {
        let mut elems: Vec<Elem> = Vec::new();
        let mut texts: HashMap<u32, usize> = HashMap::new();
        let mut stack: Vec<(u32, Option<usize>)> = tree.document_element().map(|r| (r, None)).into_iter().collect();
        while let Some((idx, parent)) = stack.pop() {
            let me = elems.len();
            let model = l.box_model(scroll, idx);
            elems.push(Elem {
                idx,
                parent,
                children: Vec::new(),
                border_box: l.border_box(idx),
                inline: l.is_inline_box(idx),
                replaced: tree.replaced(idx).is_some(),
                margin_top: model.map_or(0.0, |m| m.margin.top.to_f32()),
                margin_bottom: model.map_or(0.0, |m| m.margin.bottom.to_f32()),
            });
            if let Some(par) = parent {
                elems[par].children.push(me);
            }
            let kids: Vec<Child> = tree.children(idx).collect();
            for c in kids.into_iter().rev() {
                match c {
                    Child::Element(e) => stack.push((e, Some(me))),
                    Child::Text(t) => {
                        texts.insert(t, me);
                    }
                }
            }
        }
        let width = document_size(l, tree).0;
        (elems, texts, width)
    })
    .ok_or(PrintError::Failed)?;
    let (elems, texts, width) = walk;
    // Дети собраны в обратном порядке обхода стека — вернуть порядок дерева.
    let elems: Vec<Elem> = elems.into_iter().map(|mut e| {
        e.children.sort_unstable();
        e
    }).collect();
    let area_width = (sheet.content_width * PX_PER_POINT / p.scale) * k;
    if k == 1.0 && f64::from(width) > area_width.ceil() + 0.5 {
        return Ok(Pages::Wide(f64::from(width) / area_width));
    }
    // Стили и ссылки (вне раскладки: чтение стиля может раскладывать).
    let mut styles = Vec::with_capacity(elems.len());
    let mut links: Vec<(u32, PdfTarget)> = Vec::new();
    let mut places: HashMap<u32, String> = HashMap::new();
    let base = crate::document_base_url(cx, window);
    for e in &elems {
        let Some(node) = style::style_element(cx, doc, e.idx) else {
            styles.push(ElemStyle::default());
            continue;
        };
        styles.push(elem_style(cx, node));
        if e.border_box.is_some() && node.is_html_element("a") && let Some(href) = node.attribute(cx, "href") {
            let Ok(url) = crate::node::encoding_parse_url(cx, node, &href) else { continue };
            let same_doc = url.fragment_identifier().is_some() && {
                let (mut a, mut b) = (url.clone(), base.clone());
                a.set_fragment_identifier(None);
                b.set_fragment(None);
                a.as_str() == b.as_str()
            };
            if same_doc {
                let name = url.fragment_identifier().unwrap_or_default().to_owned();
                if let Some(target) = crate::document::find_anchor(cx, doc, &name, false)
                    && let Some(t) = index_of(&elems, cx, doc, target)
                {
                    places.insert(t, name.clone());
                    links.push((e.idx, PdfTarget::Place(name)));
                }
            } else {
                links.push((e.idx, PdfTarget::Url(url.as_str().to_owned())));
            }
        }
    }
    let profile = window.profile().ok_or(PrintError::Failed)?.clone();
    let measure = style::text_measure(&profile);
    let faces = crate::fonts::DocFonts::new(window);
    let text = measure.as_ref().as_ref().map(|g| g.with_selector(&faces));
    let bars = ScrollbarTheme::new(&profile, measure.as_ref().as_ref());
    let info = PdfInfo {
        title: title(cx, window, doc),
        creator: profile.net.user_agent.clone(),
        time: Some(now()),
        ..PdfInfo::default()
    };
    let economy_canvas = !p.print_background;
    let pdf = unscrolled(cx, window, vp, |l, tree, scroll| {
        let items = paint(l, tree, scroll);
        let by_idx: HashMap<u32, usize> = elems.iter().enumerate().map(|(i, e)| (e.idx, i)).collect();
        let economy = |el: u32| !p.print_background && by_idx.get(&el).is_none_or(|&i| styles[i].economy);
        let height = (sheet.content_height * PX_PER_POINT / p.scale * k) as f32;
        let page_width = vp.0 as f32;
        // Начальный блок — область вверх до целых px (982 при 981.33): документ не выше его — один лист.
        let doc_height = Some(document_size(l, tree).1).filter(|&h| h > vp.1 as f32).unwrap_or(height);
        let plan = Plan::new(&elems, &styles, &texts, &items, text.as_ref(), height);
        let tops = plan.pages(height, doc_height, last_needed(ranges))?;
        let numbers = page_numbers(ranges, tops.len())?;
        // Экономия: фон бокса — белый, картинки фона и фон холста не рисуются, текст темнее.
        let mut owned_images = Vec::new();
        let with_images: HashSet<u32> = items
            .iter()
            .filter_map(|i| match i {
                PaintItem::Images(im) if !im.images.background.is_empty() => Some(im.el),
                _ => None,
            })
            .collect();
        for i in &items {
            if let PaintItem::Images(im) = i
                && economy(im.el)
            {
                let mut copy = im.images.clone();
                copy.background.clear();
                owned_images.push(copy);
            }
        }
        let mut owned = owned_images.iter();
        let items: Vec<PaintItem<'_>> = items
            .iter()
            .map(|i| match i {
                PaintItem::Box(b) if economy(b.el) => {
                    let mut b = *b;
                    if b.background.is_some_and(|c| c.a > 0.0) || with_images.contains(&b.el) {
                        b.background = Some(Color { r: 255.0, g: 255.0, b: 255.0, a: 1.0 });
                    }
                    PaintItem::Box(b)
                }
                PaintItem::Images(im) if economy(im.el) => {
                    let mut im = *im;
                    im.images = owned.next().expect("копия на каждую картинку");
                    PaintItem::Images(im)
                }
                PaintItem::Text(t) => {
                    let parent = match t.node {
                        Child::Text(id) => texts.get(&id).map(|&i| elems[i].idx),
                        Child::Element(e) => Some(e),
                    };
                    let mut t = t.clone();
                    if parent.is_none_or(economy) {
                        t.color = for_white_background(t.color);
                    }
                    PaintItem::Text(t)
                }
                i => i.clone(),
            })
            .collect();
        let canvas = !(economy_canvas && l.canvas_background().is_none_or(|c| economy(c.el)));
        let link_rects: Vec<(gfx::Rect, &PdfTarget)> = links
            .iter()
            .flat_map(|(el, t)| l.client_rects(scroll, *el).into_iter().map(move |r| (to_rect(r), t)))
            .filter(|(r, _)| r.width > 0.0 && r.height > 0.0)
            .collect();
        let anchors: Vec<(String, (f32, f32))> = places
            .iter()
            .filter_map(|(el, name)| l.border_box(*el).map(|r| (name.clone(), (r.offset.left.to_f32(), r.offset.top.to_f32()))))
            .collect();
        let px_to_pt = (p.scale / PX_PER_POINT / k) as f32;
        // Начало области — поле, сведённое вниз до целых CSS px (у Chrome 37 px при поле 28 pt).
        let edge = |m: f64| ((m * PX_PER_POINT).floor() / PX_PER_POINT) as f32;
        let area = gfx::Rect::new(edge(sheet.left), edge(sheet.top), sheet.content_width as f32, sheet.content_height as f32);
        let mut fetch = |el: u32, src: ImageSource<'_>| fetch_image(tree, el, src);
        // Лист строится, когда его просит `encode_pdf`: в памяти список отображения одного листа.
        let pages = numbers.iter().map(|&n| {
            let y0 = tops[n - 1];
            let y1 = tops.get(n).copied().unwrap_or(doc_height.max(y0 + height)).min(y0 + height);
            let page = ClipRect::new(0.0, y0, page_width, height);
            PdfPage {
                width: media(sheet.width),
                height: media(sheet.height),
                background: None,
                parts: vec![PdfPart {
                    list: display_list(l, &page_items(&items, y0, y1), canvas, page, (0.0, y0), page, text.as_ref(), &bars, &mut fetch, &mut |p, r| missing_outline(tree, p, r)),
                    area,
                    origin: (0.0, y0),
                    scale: px_to_pt,
                    links: link_rects
                        .iter()
                        .filter(|(r, _)| r.y < y1 && r.y + r.height > y0)
                        .map(|(r, t)| PdfLink { rect: *r, target: (*t).clone() })
                        .collect(),
                    places: anchors.iter().filter(|(_, (_, y))| *y >= y0 && *y < y1).cloned().collect(),
                }],
            }
        });
        gfx::encode_pdf(pages, &info).map_err(|_| PrintError::Failed)
    })
    .ok_or(PrintError::Failed)??;
    Ok(Pages::Done(pdf))
}

/// Плотный индекс элемента `target` среди элементов раскладки.
fn index_of<'s>(elems: &[Elem], cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, target: Gc<'s, Node>) -> Option<u32> {
    elems.iter().map(|e| e.idx).find(|&i| style::style_element(cx, doc, i).is_some_and(|n| Gc::ptr_eq(n, target)))
}

fn elem_style<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>) -> ElemStyle {
    let Some(v) = style::computed_style(cx, node) else { return ElemStyle::default() };
    let get = |n: &str| v.value(n);
    let display = get("display").unwrap_or_default();
    let scrolls = |n: &str| get(n).is_some_and(|o| o != "visible" && o != "clip");
    let count = |n: &str| get(n).and_then(|s| s.parse::<usize>().ok()).unwrap_or(2).max(1);
    ElemStyle {
        break_before: break_value(get("break-before")),
        break_after: break_value(get("break-after")),
        avoid_inside: matches!(get("break-inside").as_deref(), Some("avoid" | "avoid-page")),
        monolithic: !matches!(display.as_str(), "block" | "flow-root" | "list-item" | "inline" | "contents" | "block flow" | "block flow-root" | "list-item block" | "block flow list-item")
            || scrolls("overflow-x")
            || scrolls("overflow-y"),
        out_of_flow: matches!(get("position").as_deref(), Some("absolute" | "fixed")) || get("float").is_some_and(|f| f != "none"),
        economy: get("print-color-adjust").as_deref() != Some("exact"),
        orphans: count("orphans"),
        widows: count("widows"),
    }
}

/// Заголовок PDF: `document.title`, пустой — адрес документа (`PrintMsg_PrintPages_Params::title`
/// headless — `WebContents::GetTitle`).
fn title<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, doc: Gc<'s, Node>) -> String {
    let t = crate::document_title(cx, doc);
    if t.is_empty() { window.kurl(cx).as_str().to_owned() } else { t }
}

/// Текущее время UTC (`SkPDF::Metadata::fCreation`, `fModified`).
fn now() -> PdfTime {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    time_of(secs)
}

/// Секунды от эпохи Unix → дата и время UTC (алгоритм `days_from_civil` наоборот, Х. Хиннант).
fn time_of(secs: u64) -> PdfTime {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u8;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u8;
    let year = (yoe + era * 400 + i64::from(month <= 2)) as u16;
    PdfTime {
        year,
        month,
        day_of_week: ((days + 4).rem_euclid(7)) as u8,
        day,
        hour: (rem / 3600) as u8,
        minute: (rem / 60 % 60) as u8,
        second: (rem % 60) as u8,
    }
}

/// Цвет текста на белом листе (Blink `TextPaintStyle::TextColorForWhiteBackground`): близкий к
/// белому — `Color::Dark()`.
fn for_white_background(c: Color) -> Color {
    let d = |v: f32| (255.0 - v.round()).powi(2);
    if d(c.r) + d(c.g) + d(c.b) > 65_025.0 {
        return c;
    }
    let (r, g, b) = (c.r.round() / 255.0, c.g.round() / 255.0, c.b.round() / 255.0);
    if r >= 1.0 && g >= 1.0 && b >= 1.0 {
        return Color { r: 171.0, g: 171.0, b: 171.0, a: c.a };
    }
    let v = r.max(g).max(b);
    let m = if v == 0.0 { 0.0 } else { ((v - 0.33) / v).max(0.0) };
    let scale = 256.0f32.next_down();
    let ch = |x: f32| ((m * x * scale) as i32) as f32;
    Color { r: ch(r), g: ch(g), b: ch(b), a: c.a }
}

fn to_rect(r: PhysicalRect) -> gfx::Rect {
    gfx::Rect::new(r.offset.left.to_f32(), r.offset.top.to_f32(), r.size.width.to_f32(), r.size.height.to_f32())
}

/// Матрицы открытых скобок `TransformBegin`, перемноженные от внешней.
#[derive(Default)]
struct Planes(Vec<[f64; 9]>);

impl Planes {
    fn push(&mut self, m: &[f64; 9]) {
        let m = match self.0.last() {
            Some(o) => std::array::from_fn(|i| (0..3).map(|k| o[i / 3 * 3 + k] * m[k * 3 + i % 3]).sum()),
            None => *m,
        };
        self.0.push(m);
    }

    /// Ордината точки команды на странице; `None` — точка за наблюдателем или под вырожденной
    /// матрицей.
    fn y(&self, x: f32, y: f32) -> Option<f32> {
        let Some(m) = self.0.last() else { return Some(y) };
        let row = |r: usize| m[r] * f64::from(x) + m[r + 1] * f64::from(y) + m[r + 2];
        let w = row(6);
        (w > 0.0).then(|| (row(3) / w) as f32)
    }

    /// Верх и низ описанного прямоугольника образа `r`; точка за наблюдателем — без границ.
    fn span(&self, r: PhysicalRect) -> (f32, f32) {
        let r = to_rect(r);
        let corners = [(r.x, r.y), (r.x + r.width, r.y), (r.x, r.y + r.height), (r.x + r.width, r.y + r.height)];
        corners.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), &(x, y)| match self.y(x, y) {
            Some(y) => (lo.min(y), hi.max(y)),
            None => (f32::NEG_INFINITY, f32::INFINITY),
        })
    }
}

/// Команды страницы `[y0, y1)`: боксы и картинки, что её пересекают, текст с базовой линией на
/// ней, `fixed` — на каждой; скобки отсечения, прозрачности, масок и преобразований — все. Место
/// содержимого преобразованного бокса — по его образу: страницы Blink делит до `transform`.
fn page_items<'a>(items: &[PaintItem<'a>], y0: f32, y1: f32) -> Vec<PaintItem<'a>> {
    let mut planes = Planes::default();
    let meets = |planes: &Planes, r: PhysicalRect| {
        let (top, bottom) = planes.span(r);
        top < y1 && bottom > y0
    };
    items
        .iter()
        .filter(|i| match i {
            PaintItem::Box(b) => b.fixed || meets(&planes, b.border_box),
            PaintItem::Images(im) => im.fixed || meets(&planes, im.border_box),
            PaintItem::Scrollbars(b) => b.fixed || meets(&planes, b.border_box),
            PaintItem::Text(t) => {
                let middle = t.x.to_f32() + t.width.to_f32() / 2.0;
                t.fixed || planes.y(middle, t.baseline.to_f32()).is_none_or(|y| y >= y0 && y < y1)
            }
            PaintItem::TransformBegin { matrix, .. } => {
                planes.push(matrix);
                true
            }
            PaintItem::TransformEnd => {
                planes.0.pop();
                true
            }
            _ => true,
        })
        .cloned()
        .collect()
}

/// Разбиение на страницы: неразрывные промежутки `[верх, низ)` и принудительные разрывы.
struct Plan {
    units: Vec<(f32, f32)>,
    /// Принудительный разрыв: новая страница начинается с этой точки.
    forced: Vec<f32>,
    /// Верхи боксов и строк — где начинается содержимое после пустоты.
    starts: Vec<f32>,
    /// Боксы `[верх, низ)`: пустота внутри бокса — не отступ, её не пропускать.
    boxes: Vec<(f32, f32)>,
    /// Верхи боксов вне потока: пустота перед ними — смещение, а не отступ.
    pinned: Vec<f32>,
}

impl Plan {
    fn new(
        elems: &[Elem],
        styles: &[ElemStyle],
        texts: &HashMap<u32, usize>,
        items: &[PaintItem<'_>],
        text: Option<&untra_layout::DocumentText<'_>>,
        height: f32,
    ) -> Plan {
        let span = |r: PhysicalRect| (r.offset.top.to_f32(), r.offset.top.to_f32() + r.size.height.to_f32());
        let mut units = Vec::new();
        let mut starts = Vec::new();
        let mut boxes = Vec::new();
        let mut pinned = Vec::new();
        // Строки по блокам: ближайший блочный предок текста.
        let block_of = |mut i: usize| {
            while elems[i].inline && let Some(p) = elems[i].parent {
                i = p;
            }
            i
        };
        let mut lines: HashMap<usize, Vec<(f32, f32)>> = HashMap::new();
        for it in items {
            match it {
                PaintItem::Text(t) if !t.fixed => {
                    let base = t.baseline.to_f32();
                    let (a, d) = text.map_or((0.0, 0.0), |m| {
                        let fm = m.metrics(t.style);
                        (fm.ascent.to_f32(), fm.descent.to_f32())
                    });
                    let line = (base - a, base + d);
                    starts.push(line.0);
                    let owner = match t.node {
                        Child::Text(id) => texts.get(&id).copied(),
                        Child::Element(e) => elems.iter().position(|x| x.idx == e),
                    };
                    match owner {
                        Some(o) => lines.entry(block_of(o)).or_default().push(line),
                        None => units.push(line),
                    }
                }
                PaintItem::Images(im) if !im.fixed && im.images.content.is_some() => units.push(span(im.border_box)),
                _ => {}
            }
        }
        // Строки блока: одна строка — один промежуток (по верху и низу самых высоких отрезков);
        // первые `orphans` и последние `widows` неразрывны.
        for (block, mut ls) in lines {
            ls.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut merged: Vec<(f32, f32)> = Vec::new();
            for l in ls {
                match merged.last_mut() {
                    Some(m) if l.0 < m.1 => m.1 = m.1.max(l.1),
                    _ => merged.push(l),
                }
            }
            let s = &styles[block];
            if merged.len() >= 2 {
                let head = &merged[..s.orphans.min(merged.len())];
                let tail = &merged[merged.len().saturating_sub(s.widows)..];
                for g in [head, tail] {
                    let u = (g[0].0, g[g.len() - 1].1);
                    if u.1 - u.0 <= height {
                        units.push(u);
                    }
                }
            }
            units.extend(merged);
        }
        // Монолитные боксы и `break-inside: avoid` не выше страницы.
        for (e, s) in elems.iter().zip(styles) {
            let Some(r) = e.border_box.filter(|_| !e.inline) else { continue };
            let u = span(r);
            starts.push(u.0);
            boxes.push(u);
            if s.out_of_flow {
                pinned.push(u.0);
            }
            if (e.replaced || s.monolithic || s.avoid_inside) && u.1 - u.0 <= height && u.1 > u.0 {
                units.push(u);
            }
        }
        // Верх бокса — вместе с первой его неразрывной единицей; `avoid` между соседями склеивает
        // последнюю единицу первого и первую второго.
        let first_in = |units: &[(f32, f32)], (t, b): (f32, f32)| units.iter().filter(|u| u.0 >= t && u.1 <= b).min_by(|x, y| x.0.total_cmp(&y.0)).copied();
        let last_in = |units: &[(f32, f32)], (t, b): (f32, f32)| units.iter().filter(|u| u.0 >= t && u.1 <= b).max_by(|x, y| x.1.total_cmp(&y.1)).copied();
        let mut joined = Vec::new();
        for e in elems {
            let Some(r) = e.border_box.filter(|_| !e.inline) else { continue };
            let me = span(r);
            if let Some(f) = first_in(&units, me)
                && f.1 - me.0 <= height
            {
                joined.push((me.0, f.1));
            }
            let flow: Vec<usize> = e.children.iter().copied().filter(|&c| !styles[c].out_of_flow && !elems[c].inline && elems[c].border_box.is_some()).collect();
            for w in flow.windows(2) {
                let (a, b) = (w[0], w[1]);
                if (styles[a].break_after == Break::Avoid || styles[b].break_before == Break::Avoid)
                    && let (Some(ra), Some(rb)) = (elems[a].border_box, elems[b].border_box)
                    && let (Some(x), Some(y)) = (last_in(&units, span(ra)), first_in(&units, span(rb)))
                    && y.1 - x.0 <= height
                {
                    joined.push((x.0, y.1));
                }
            }
        }
        units.extend(joined);
        // Принудительные разрывы: значение первого (последнего) ребёнка в потоке поднимается к
        // родителю, кроме монолитных (Blink `PropagateBreakBetweenValues`).
        let n = elems.len();
        let mut before = vec![false; n];
        let mut after = vec![false; n];
        for i in (0..n).rev() {
            let flow: Vec<usize> = elems[i].children.iter().copied().filter(|&c| !styles[c].out_of_flow && elems[c].border_box.is_some()).collect();
            let up = !styles[i].monolithic && !elems[i].replaced;
            before[i] = styles[i].break_before == Break::Forced || (up && flow.first().is_some_and(|&c| before[c]));
            after[i] = styles[i].break_after == Break::Forced || (up && flow.last().is_some_and(|&c| after[c]));
        }
        let mut forced = Vec::new();
        for i in 0..n {
            let Some(r) = elems[i].border_box.filter(|_| !elems[i].inline) else { continue };
            // Разрыв возможен только между соседями: у корня их нет.
            if elems[i].parent.is_none() {
                continue;
            }
            let parent_flow = |first: bool| {
                elems[i].parent.and_then(|p| {
                    let mut flow = elems[p].children.iter().copied().filter(|&c| !styles[c].out_of_flow && elems[c].border_box.is_some());
                    if first { flow.next() } else { flow.next_back() }
                })
            };
            let par = elems[i].parent;
            let lifted = |own: &[bool], first: bool| par.is_some_and(|p| own[p] && !styles[p].monolithic && parent_flow(first) == Some(i));
            let (t, b) = span(r);
            if before[i] && !lifted(&before, true) {
                forced.push(t - elems[i].margin_top.max(0.0));
            }
            if after[i] && !lifted(&after, false) {
                forced.push(b + elems[i].margin_bottom.max(0.0));
            }
        }
        forced.sort_by(f32::total_cmp);
        starts.sort_by(f32::total_cmp);
        Plan { units, forced, starts, boxes, pinned }
    }

    /// Верхи страниц в координатах документа: все до листа `need` и ещё один — низ листа `need`.
    /// Листов больше [`MAX_SHEETS`] — ошибка, как только это стало известно.
    fn pages(&self, height: f32, doc_height: f32, need: usize) -> Result<Vec<f32>, PrintError> {
        let mut tops = vec![0.0f32];
        let mut y0 = 0.0f32;
        while tops.len() <= need {
            if tops.len() > MAX_SHEETS {
                return Err(PrintError::TooManySheets);
            }
            let mut limit = y0 + height;
            if let Some(&f) = self.forced.iter().find(|&&f| f > y0 + 0.5 && f < limit) {
                limit = f;
                if limit >= doc_height {
                    break;
                }
                tops.push(limit);
                y0 = limit;
                continue;
            }
            if limit >= doc_height {
                break;
            }
            // Предел сдвигается к верху пересечённой единицы; дошёл до верха страницы — режется.
            loop {
                let cut = self.units.iter().filter(|u| u.0 > y0 && u.0 < limit && u.1 > limit).map(|u| u.0).fold(limit, f32::min);
                if cut == limit {
                    break;
                }
                limit = cut;
            }
            if limit <= y0 + 0.5 {
                limit = y0 + height;
            }
            // После непринудительного разрыва пустота до следующего содержимого отбрасывается
            // (усечение отступа, CSS Fragmentation 3 §5.2), если это отступ: в ней не кончается
            // бокс и за ней не стоит бокс вне потока.
            let next = self.starts.iter().copied().find(|&s| s >= limit);
            let solid = |n: f32| self.boxes.iter().any(|&(t, b)| t < n && b > limit && b <= n) || self.pinned.contains(&n);
            let start = match next {
                Some(n) if !solid(n) => n,
                _ => limit,
            };
            // При листе ниже шага `f32` на этой высоте (от 2^24 — 2 px) `y0 + height == y0`.
            let start = start.max(y0.next_up());
            if start >= doc_height {
                break;
            }
            tops.push(start);
            y0 = start;
        }
        Ok(tops)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Место содержимого — по образу под всеми открытыми матрицами: перенос на 100 вниз внутри
    /// поворота на 180° вокруг (0, 100) даёт `y → 100 − y`; точка за наблюдателем границ не даёт.
    #[test]
    fn page_place_is_taken_under_transforms() {
        let unit = untra_layout::LayoutUnit::from_int;
        let r = PhysicalRect {
            offset: untra_layout::PhysicalOffset { left: unit(10), top: unit(20) },
            size: untra_layout::PhysicalSize { width: unit(30), height: unit(40) },
        };
        let mut p = Planes::default();
        assert_eq!(p.span(r), (20.0, 60.0));
        p.push(&[-1.0, 0.0, 0.0, 0.0, -1.0, 200.0, 0.0, 0.0, 1.0]);
        assert_eq!(p.span(r), (140.0, 180.0));
        p.push(&[1.0, 0.0, 0.0, 0.0, 1.0, 100.0, 0.0, 0.0, 1.0]);
        assert_eq!(p.span(r), (40.0, 80.0));
        assert_eq!(p.y(0.0, 30.0), Some(70.0));
        p.push(&[0.0; 9]);
        assert_eq!((p.y(0.0, 30.0), p.span(r)), (None, (f32::NEG_INFINITY, f32::INFINITY)));
    }

    #[test]
    fn ranges_like_chrome() {
        let numbers = |text: &str, count| page_ranges(text).and_then(|r| page_numbers(&r, count));
        assert_eq!(numbers("", 3), Ok(vec![1, 2, 3]));
        assert_eq!(numbers(" 3 , 1-2, ,", 5), Ok(vec![1, 2, 3]));
        assert_eq!(numbers("-", 3), Ok(vec![1, 2, 3]));
        assert_eq!(numbers("-2", 3), Ok(vec![1, 2]));
        assert_eq!(numbers("2-", 3), Ok(vec![2, 3]));
        assert_eq!(numbers("2-9", 3), Ok(vec![2, 3]));
        assert_eq!(numbers("a", 3), Err(PrintError::RangeSyntax));
        assert_eq!(numbers("1-2-3", 3), Err(PrintError::RangeSyntax));
        assert_eq!(numbers("0", 3), Err(PrintError::RangeInvalid));
        assert_eq!(numbers("3-2", 3), Err(PrintError::RangeInvalid));
        assert_eq!(numbers("4", 3), Err(PrintError::RangeExceeds));
        assert_eq!(numbers("1,99", 3), Ok(vec![1]));
        assert_eq!(numbers("4-9, 5", 3), Err(PrintError::RangeExceeds));
        // Пустые куски между дефисами отбрасываются, но только когда дефис не с краю.
        assert_eq!(numbers("1--3", 3), Ok(vec![1, 2, 3]));
        assert_eq!(numbers("1 - 2", 3), Ok(vec![1, 2]));
        for bad in ["--3", "3--", "- 2", "2 -", "++1", "+", "+ 1", "+-3", "4294967296", "\u{a0}1", "1\u{a0}"] {
            assert_eq!(numbers(bad, 3), Err(PrintError::RangeSyntax), "{bad}");
        }
        // `base::StringToUint` пропускает один «+».
        assert_eq!(numbers("+1", 3), Ok(vec![1]));
        assert_eq!(numbers("+1-2", 3), Ok(vec![1, 2]));
        assert_eq!(numbers("-+3", 3), Ok(vec![1, 2, 3]));
        assert_eq!(numbers("\u{b}\u{c}\t2\r\n", 3), Ok(vec![2]));
        // Ошибка — первой по порядку негодной части.
        assert_eq!(numbers("3-2,x", 3), Err(PrintError::RangeInvalid));
        assert_eq!(numbers("99,x", 3), Err(PrintError::RangeSyntax));
    }

    /// Лист ниже шага `f32` на высоте документа: страницы всё равно продвигаются. Без продвижения цикл
    /// бесконечен, поэтому он в своём потоке; единиц много, чтобы зависший цикл не успел занять память.
    #[test]
    fn tiny_sheet_far_down_advances() {
        const FAR: f32 = 17_000_000.0;
        let plan = Plan { units: vec![(0.0, 0.0); 20_000], forced: vec![], starts: vec![0.0, FAR], boxes: vec![(FAR, FAR + 18.0)], pinned: vec![] };
        let (send, recv) = std::sync::mpsc::channel();
        std::thread::spawn(move || send.send(plan.pages(2.0 / 3.0, FAR + 18.0, usize::MAX)));
        let tops = recv.recv_timeout(std::time::Duration::from_secs(20)).expect("разбиение не кончилось").unwrap();
        assert_eq!(tops[..2], [0.0, FAR]);
        assert!(tops.windows(2).all(|w| w[0] < w[1]) && tops.len() == 10, "{tops:?}");
    }

    /// Один бокс во весь документ: листов — высота на высоту листа.
    fn solid(doc_height: f32) -> Plan {
        Plan { units: vec![], forced: vec![], starts: vec![0.0], boxes: vec![(0.0, doc_height)], pinned: vec![] }
    }

    #[test]
    fn sheets_over_the_limit_are_an_error() {
        let max = MAX_SHEETS as f32;
        assert_eq!(solid(max).pages(1.0, max, usize::MAX).unwrap().len(), MAX_SHEETS);
        assert_eq!(solid(max + 1.0).pages(1.0, max + 1.0, usize::MAX), Err(PrintError::TooManySheets));
        // 25,5 млн листов: диапазон до предела печатается, за ним — та же ошибка.
        const FAR: f32 = 17_000_000.0;
        let need = |text: &str| last_needed(&page_ranges(text).unwrap());
        assert_eq!(solid(FAR).pages(2.0 / 3.0, FAR, need("")), Err(PrintError::TooManySheets));
        assert_eq!(solid(FAR).pages(2.0 / 3.0, FAR, need("7-")), Err(PrintError::TooManySheets));
        assert_eq!(solid(FAR).pages(2.0 / 3.0, FAR, need("1,4294967295")), Err(PrintError::TooManySheets));
        assert_eq!(solid(FAR).pages(2.0 / 3.0, FAR, need("500000")).unwrap().len(), MAX_SHEETS + 1);
        assert!(!PrintError::TooManySheets.is_params());
    }

    /// С диапазонами разбиение кончается на низе последнего нужного листа, верхи — те же, что у всего документа.
    #[test]
    fn ranges_stop_the_split() {
        let all = solid(1000.0).pages(10.0, 1000.0, usize::MAX).unwrap();
        assert_eq!(all.len(), 100);
        let part = |text: &str| {
            let ranges = page_ranges(text).unwrap();
            let tops = solid(1000.0).pages(10.0, 1000.0, last_needed(&ranges)).unwrap();
            assert_eq!(tops, all[..tops.len()]);
            (tops.len(), page_numbers(&ranges, tops.len()))
        };
        assert_eq!(part("1"), (2, Ok(vec![1])));
        assert_eq!(part("5, 2-3, 3-4"), (6, Ok(vec![2, 3, 4, 5])));
        assert_eq!(part("100"), (100, Ok(vec![100])));
        assert_eq!(part("99-4294967295"), (100, Ok(vec![99, 100])));
        assert_eq!(part("101"), (100, Err(PrintError::RangeExceeds)));
    }

    #[test]
    fn sheet_defaults_and_errors() {
        let s = sheet(&PrintParams::default()).unwrap();
        assert_eq!((s.width, s.height, s.left, s.top, s.content_width, s.content_height), (612.0, 792.0, 28.0, 28.0, 556.0, 736.0));
        let l = sheet(&PrintParams { landscape: true, ..PrintParams::default() }).unwrap();
        assert_eq!((l.width, l.height), (792.0, 612.0));
        let a4 = sheet(&PrintParams { paper_width: 8.27, paper_height: 11.7, ..PrintParams::default() }).unwrap();
        assert_eq!((a4.width, a4.height, a4.content_width), (596.0, 843.0, 540.0));
        assert_eq!((media(a4.width), media(a4.height), media(612.0)), (2483.0 * 0.24, 3512.0 * 0.24, 612.0));
        let e = |p: PrintParams| sheet(&p).unwrap_err().to_string();
        assert_eq!(e(PrintParams { scale: 2.5, margin_left: -1.0, ..PrintParams::default() }), "scale is outside of [0.1 - 2] range");
        assert_eq!(e(PrintParams { margin_top: -1.0, margin_left: -1.0, ..PrintParams::default() }), "left margin is negative");
        assert_eq!(e(PrintParams { paper_width: 0.0, ..PrintParams::default() }), "paper width is zero or negative");
        assert_eq!(e(PrintParams { margin_left: 5.0, margin_right: 5.0, ..PrintParams::default() }), "invalid print parameters: content area is empty");
    }

    #[test]
    fn dark_text_for_white_paper() {
        let c = |r, g, b| Color { r, g, b, a: 1.0 };
        assert_eq!(for_white_background(c(0.0, 0.0, 0.0)), c(0.0, 0.0, 0.0));
        assert_eq!(for_white_background(c(255.0, 255.0, 255.0)), c(171.0, 171.0, 171.0));
        let y = for_white_background(c(255.0, 255.0, 0.0));
        assert_eq!((y.r, y.g, y.b), (171.0, 171.0, 0.0));
    }

    #[test]
    fn utc_time() {
        let t = time_of(1_797_724_800 + 3_723);
        assert_eq!((t.year, t.month, t.day, t.hour, t.minute, t.second), (2026, 12, 20, 1, 2, 3));
        assert_eq!(t.day_of_week, 0);
    }
}
