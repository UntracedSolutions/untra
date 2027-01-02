//! Содержимое вложенных кадров (`<iframe>`) на снимке и в кадре зрителя. Список отображения
//! документа оставляет на месте кадра `Item::Frame`; растр просит его содержимое, когда документ
//! родителя уже дочитан: раскладки двух документов одновременно не открыты.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};

use untra_gfx::{self as gfx, Contour, DisplayList, FrameContent, FrameSlot, Item};
use untra_js::{Gc, MemberVec, Scope};
use untra_layout::{BoxRects, DocumentText, Layout, PaintImages, PaintItem};

use super::images::{ImageSource, image_for, missing_outline};
use super::{CaptureLayout, ClipRect, ScrollbarTheme, blend, canvas_in_group, display_list, paint_screen, rgba};
use crate::paint_images::Reader;
use crate::rendering::WindowBag;
use crate::style::{self, LTree};
use crate::{Window, color_scheme, frame_geometry, frame_view, frames, render_blocking, watch};

type Drawn = Result<Option<FrameContent>, gfx::RasterError>;

/// Кадры документа, встреченные при сборке его списка отображения: номер — `Item::Frame::id`.
pub(super) struct Holes<'s> {
    windows: Gc<'s, WindowBag>,
    /// Размер вида по раскладке родителя.
    sizes: RefCell<Vec<(u32, u32)>>,
}

impl<'s> Holes<'s> {
    pub(super) fn new(cx: &mut Scope<'s, '_>) -> Self {
        Holes { windows: Gc::new(cx, WindowBag { v: MemberVec::new() }), sizes: RefCell::default() }
    }

    /// Место кадра замещаемого элемента; `None` — элемент не владелец кадра. Содержимое занимает
    /// весь блок содержимого: `object-fit` на кадр не действует (снято в Chrome 157).
    pub(super) fn item(&self, tree: &LTree<'_, '_, '_>, p: &PaintImages<'_>, rects: &BoxRects) -> Option<Item<'static>> {
        tree.with_element(p.el, |cx, el| {
            let w = frames::content_window(cx, el)?;
            self.windows.v.push(cx, w);
            Some(())
        })??;
        let mut sizes = self.sizes.borrow_mut();
        sizes.push(frame_geometry::view_size(p.content_box.size));
        let (b, c) = (rects.border, rects.content);
        let insets = [c.y - b.y, b.x + b.width - c.x - c.width, b.y + b.height - c.y - c.height, c.x - b.x];
        let clip = (!p.radii.is_zero()).then(|| Box::new(Contour { rect: b, radii: p.radii, insets }));
        Some(Item::Frame { id: sizes.len() as u32 - 1, dest: c, clip })
    }

    /// Окно кадра `id`, если его документ отрисовывается.
    fn window(&self, cx: &mut Scope<'s, '_>, id: u32) -> Option<Gc<'s, Window>> {
        let w = self.windows.v.get(cx, id as usize)?;
        (!w.is_closed(cx) && render_blocking::begins(cx, w)).then_some(w)
    }
}

/// Список отображения документа кадра на месте `slot` и прокрутка его окна. `canvas`, `base` — цвет холста
/// и цвет под ним ([`color_scheme::frame_ground`]).
fn list<'f>(
    l: &Layout,
    items: &[PaintItem<'_>],
    (canvas, base): (Option<untra_layout::Color>, Option<gfx::Rgba>),
    (scroll, slot): ((f32, f32), &FrameSlot),
    (text, bars): (Option<&DocumentText<'f>>, &ScrollbarTheme<'f>),
    (tree, holes, reader): (&LTree<'_, '_, '_>, &Holes<'_>, Reader),
) -> DisplayList<'f> {
    let vp = l.viewport();
    let viewport = ClipRect::new(scroll.0, scroll.1, vp.width.to_f32(), vp.height.to_f32());
    let mut fetch = |el: u32, src: ImageSource<'_>| image_for(tree, el, src, reader);
    let mut frame = |p: &PaintImages<'_>, r: &BoxRects| holes.item(tree, p, r).or_else(|| missing_outline(tree, p, r));
    let grouped = canvas_in_group(items);
    let mut list = display_list(l, items, grouped, slot.area(scroll), scroll, viewport, text, bars, &mut fetch, &mut frame);
    let ground = match (canvas.filter(|_| !grouped), base) {
        (Some(c), Some(b)) => Some(blend(b, c)),
        (c, b) => c.map(rgba).or(b),
    };
    if let Some(color) = ground {
        list.items.insert(0, Item::Fill { rect: slot.area(scroll), color });
    }
    if blends_with_view(items) {
        list.items.insert(0, Item::PushOpacity(1.0));
        list.items.push(Item::PopOpacity);
    }
    list
}

/// Полосы окна кадра `items` при его прокрутке `scroll`: отдельным списком — с содержимым не
/// прокручиваются и в его слой cc не входят.
fn window_bars<'f>(
    l: &Layout,
    items: &[PaintItem<'_>],
    theme: &ScrollbarTheme<'f>,
    (scroll, slot): ((f32, f32), &FrameSlot),
    (tree, reader): (&LTree<'_, '_, '_>, Reader),
) -> DisplayList<'f> {
    let mut fetch = |el: u32, src: ImageSource<'_>| image_for(tree, el, src, reader);
    let vp = l.viewport();
    let viewport = ClipRect::new(scroll.0, scroll.1, vp.width.to_f32(), vp.height.to_f32());
    display_list(l, items, false, slot.area(scroll), scroll, viewport, None, theme, &mut fetch, &mut |_, _| None)
}

/// Область прокрутки окна, если содержимое кадра — свой слой cc: пользователь его прокручивает,
/// а сглаживанию текста по субпикселям слой не мешает — плотность не ниже 1.5
/// (`WidgetBase::ComputeLCDTextPreference`, widget_base.cc:2028) или под содержимым непрозрачный фон
/// (`PaintArtifactCompositor::ComputeNeedsCompositedScrolling`, paint_artifact_compositor.cc:297).
fn scrolled(l: &Layout, list: &DisplayList<'_>, dpr: f64) -> Option<gfx::Rect> {
    let r = l.window_scroll_area()?;
    let area = gfx::Rect::new(r.offset.left.to_f32(), r.offset.top.to_f32(), r.size.width.to_f32(), r.size.height.to_f32());
    (dpr >= 1.5 || list.opaque_under(area)).then_some(area)
}

/// Корень или элемент верхнего слоя смешивается с холстом. `LayoutView` кадра — стековый контекст
/// (`NeedsEffect`, paint_property_tree_builder.cc:1927): документ родителя в смешивании не участвует.
fn blends_with_view(items: &[PaintItem<'_>]) -> bool {
    let mut groups = 0;
    items.iter().any(|i| {
        match i {
            PaintItem::BlendBegin { .. } if groups == 0 => return true,
            PaintItem::OpacityBegin { .. } | PaintItem::BlendBegin { .. } | PaintItem::FilterBegin { .. } | PaintItem::MaskBegin { .. } => groups += 1,
            PaintItem::OpacityEnd | PaintItem::BlendEnd | PaintItem::FilterEnd | PaintItem::MaskEnd(_) => groups -= 1,
            _ => {}
        }
        false
    })
}

/// Кадр снимка (`Page.captureScreenshot`): документ раскладывается, если его раскладка отстала.
/// Нарушение CSP картинкой `data:` отчёта не даёт: Chrome 157 сообщает о нём при расчёте стиля, а
/// снимок к отчётам ничего не добавляет.
pub(super) fn page<'s>(cx: &mut Scope<'s, '_>, holes: &Holes<'s>, id: u32, slot: &FrameSlot) -> Drawn {
    let Some(w) = holes.window(cx, id) else { return Ok(None) };
    let Some(profile) = w.profile().cloned() else { return Ok(None) };
    let measure = style::text_measure(&profile);
    let faces = crate::fonts::DocFonts::new(w);
    let text = measure.as_ref().as_ref().map(|g| g.with_selector(&faces));
    let bars = ScrollbarTheme::new(&profile, measure.as_ref().as_ref());
    let inner = Holes::new(cx);
    // Родитель уже нарисован: размер вида готов, предков ради него заново не раскладывают.
    let passive = frame_view::passive();
    let dpr = w.device_scale();
    let owner = color_scheme::owner_dark(cx, w);
    let drawn = style::window_paint(cx, w, None, |l, tree, scroll| {
        let o = l.window_scroll(scroll);
        let shift = (o.x as f32, o.y as f32);
        let ground = (l.canvas_background().and_then(|c| c.color), color_scheme::frame_ground(owner, l.dark_root()));
        let list = list(l, &paint_screen(l, tree, scroll, text.as_ref().map(|t| (t, dpr as f32))), ground, (shift, slot), (text.as_ref(), &bars), (tree, &inner, Reader::Viewer));
        let area = scrolled(l, &list, dpr);
        let over = window_bars(l, &l.paint_window_scrollbars(scroll, None), &bars, (shift, slot), (tree, Reader::Viewer));
        (list, over, shift, area)
    });
    drop(passive);
    let Some((list, over, scroll, area)) = drawn else { return Ok(None) };
    gfx::record_frame(&list, &over, scroll, area, slot, &mut |id, slot| page(cx, &inner, id, slot)).map(Some)
}

/// Раскладывает документы дерева кадров `top`, у которых есть вложенные: виды кадров всех уровней
/// получают размер до съёма, который видов не меняет ([`frame_view::hold`]). Кадры без бокса и всё
/// внутри них снимок не рисует — их документы не трогаются.
pub(super) fn measure<'s>(cx: &mut Scope<'s, '_>, top: Gc<'s, Window>) {
    if top.child_frame(cx, 0).is_none() {
        return;
    }
    let all = crate::rendering::documents(cx, top);
    // Родитель разложен раньше кадра: размер вида готов, и предков заново никто не раскладывает.
    let _passive = frame_view::passive();
    let mut shown = HashSet::new();
    for i in 0..all.v.len(cx) {
        let Some(w) = all.v.get(cx, i) else { continue };
        let inside = w.parent_window(cx).is_some_and(|p| shown.contains(&frame_view::document_id(cx, p)));
        if i > 0 && !(inside && frame_view::boxed(cx, w)) {
            continue;
        }
        shown.insert(frame_view::document_id(cx, w));
        if w.child_frame(cx, 0).is_some() {
            style::window_layout(cx, w, |_, _| ());
        }
    }
}

/// Последняя запись документа кадра.
struct Kept {
    content: FrameContent,
    /// Документы, чьё содержимое в записи или место в ней пусто: сам и вложенные.
    documents: Vec<u64>,
    /// [`Viewing::version`] съёма.
    version: u64,
    /// Из `documents` — не готовые к съёму: на их месте прежняя запись или пусто.
    unready: Vec<u64>,
}

/// Последние готовые записи кадров страницы: пока раскладка кадра не готова, зритель видит
/// прежнюю, а не пустое место. Держит их съём; документы они не удерживают.
#[derive(Default)]
pub struct FrameShots {
    kept: RefCell<HashMap<u64, Kept>>,
    /// Последний съём неполон ([`Self::partial`]).
    unready: Cell<bool>,
    recorded: Cell<u64>,
}

impl FrameShots {
    /// Забывает записи документов, которых в дереве кадров окна `top` больше нет: кадр удалён или
    /// перешёл к другому документу. Зовётся при смене картинки: ждать ей нечего ([`Self::partial`]).
    pub fn prune<'s>(&self, cx: &mut Scope<'s, '_>, top: Gc<'s, Window>) {
        self.unready.set(false);
        let mut kept = self.kept.borrow_mut();
        if kept.is_empty() {
            return;
        }
        let all = crate::rendering::documents(cx, top);
        let mut live = HashSet::new();
        for i in 0..all.v.len(cx) {
            if let Some(w) = all.v.get(cx, i) {
                live.insert(frame_view::document_id(cx, w));
            }
        }
        kept.retain(|_, k| k.documents.iter().all(|d| live.contains(d)));
    }

    /// Готовая раскладка окна не подошла: съём стоил расчёта частей отрисовки.
    pub(super) fn refused(&self) {
        self.unready.set(true);
    }

    /// Последний съём этой картинки был с неготовым кадром или без кадра вовсе, хотя раскладка окна
    /// готова: части отрисовки не сопоставились. Он повторяется, пока причина не уйдёт.
    pub fn partial(&self) -> bool {
        self.unready.get()
    }

    /// Число записей.
    pub fn len(&self) -> usize {
        self.kept.borrow().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Сколько раз документы кадров записывались: кадр без перемен не записывается заново.
    pub fn recorded(&self) -> u64 {
        self.recorded.get()
    }
}

/// Версия по номеру документа и размеру вида.
type Versions = HashMap<(u64, (u32, u32)), u64>;

/// Съём кадра зрителя.
pub(super) struct Viewing<'a> {
    shots: &'a FrameShots,
    /// Документы, встреченные к этому моменту.
    drawn: RefCell<Vec<u64>>,
    /// Из них — без готовой раскладки.
    unready: RefCell<Vec<u64>>,
    /// Посчитанные версии ([`Self::version`]).
    versions: RefCell<Versions>,
}

impl<'a> Viewing<'a> {
    pub(super) fn new(shots: &'a FrameShots) -> Self {
        Viewing { shots, drawn: RefCell::default(), unready: RefCell::default(), versions: RefCell::default() }
    }

    /// Съём окончен: был ли какой-то кадр не готов.
    pub(super) fn finish(&self) -> bool {
        let partial = !self.unready.borrow().is_empty();
        self.shots.unready.set(partial);
        partial
    }

    /// Версия документа окна `w` с видом `size` и документов его кадров.
    fn version<'s>(&self, cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, size: (u32, u32)) -> u64 {
        let key = (frame_view::document_id(cx, w), size);
        if let Some(&v) = self.versions.borrow().get(&key) {
            return v;
        }
        let mut h = DefaultHasher::new();
        watch::frame_revision(cx, w, size).hash(&mut h);
        let mut i = 0;
        while let Some(c) = w.child_frame(cx, i) {
            let size = frame_view::ready_size(cx, c);
            self.version(cx, c, size).hash(&mut h);
            i += 1;
        }
        let v = h.finish();
        self.versions.borrow_mut().insert(key, v);
        v
    }

    /// Прежняя запись документа `document`; `unready` — кто из её документов не готов сейчас.
    fn reuse(&self, document: u64, unready: Vec<u64>) -> Option<FrameContent> {
        let shots = self.shots.kept.borrow();
        let k = shots.get(&document)?;
        self.drawn.borrow_mut().extend(&k.documents);
        self.unready.borrow_mut().extend(unready);
        Some(k.content.clone())
    }

    /// Прежняя запись, если новая вышла бы такой же.
    fn same<'s>(&self, cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, vp: (u32, u32), slot: &FrameSlot) -> Option<FrameContent> {
        let document = frame_view::document_id(cx, w);
        let fits = |k: &&Kept| k.content.fits(slot);
        let (version, was, documents) =
            self.shots.kept.borrow().get(&document).filter(fits).map(|k| (k.version, k.unready.clone(), k.documents.clone()))?;
        if version != self.version(cx, w, vp) {
            return None;
        }
        let mut now = Vec::new();
        unready(cx, w, vp, &documents, &mut now);
        now.sort_unstable();
        // Дождались вложенного: на его месте в записи — прежнее.
        (was.is_empty() || was == now).then(|| self.reuse(document, now)).flatten()
    }

    /// Кадр `id`: прежняя запись, если с неё в нём и его кадрах ничего не менялось, иначе новая —
    /// только с раскладки, которую документ кадра посчитал сам: своей зритель ему не считает. Не
    /// готова — прежняя запись на текущем месте, до первой — пусто.
    pub(super) fn frame<'s>(&self, cx: &mut Scope<'s, '_>, holes: &Holes<'s>, id: u32, slot: &FrameSlot) -> Drawn {
        let Some(w) = holes.window(cx, id) else { return Ok(None) };
        let Some(profile) = w.profile().cloned() else { return Ok(None) };
        let vp = holes.sizes.borrow()[id as usize];
        let listing = super::cost::listing();
        if let Some(c) = self.same(cx, w, vp, slot) {
            return Ok(Some(c));
        }
        let document = frame_view::document_id(cx, w);
        let version = self.version(cx, w, vp);
        let measure = style::text_measure(&profile);
        let faces = crate::fonts::ViewedFonts::new(w);
        let text = measure.as_ref().as_ref().map(|g| g.with_selector(&faces));
        let bars = ScrollbarTheme::new(&profile, measure.as_ref().as_ref());
        let inner = Holes::new(cx);
        let dpr = w.device_scale();
        let owner = color_scheme::owner_dark(cx, w);
        let drawn = style::window_view(cx, w, Some(vp), CaptureLayout::Ready, |l, fresh, tree, scroll| {
            let o = l.window_scroll(scroll);
            let shift = (o.x as f32, o.y as f32);
            let canvas = fresh.map_or_else(|| l.canvas_background(), |f| f.canvas_background()).and_then(|c| c.color);
            let dark = fresh.map_or_else(|| l.dark_root(), |f| f.dark_root());
            let ground = (canvas, color_scheme::frame_ground(owner, dark));
            let list = list(l, &l.paint_screen_with(tree, scroll, fresh, text.as_ref().map(|t| (t, dpr as f32))), ground, (shift, slot), (text.as_ref(), &bars), (tree, &inner, Reader::Viewer));
            let area = scrolled(l, &list, dpr);
            let over = window_bars(l, &l.paint_window_scrollbars(scroll, fresh), &bars, (shift, slot), (tree, Reader::Viewer));
            (list, over, shift, area)
        });
        let (list, over, scroll, area) = match drawn {
            None => return Ok(None),
            Some(None) => {
                let kept = self.reuse(document, vec![document]);
                if kept.is_none() {
                    self.drawn.borrow_mut().push(document);
                    self.unready.borrow_mut().push(document);
                }
                return Ok(kept);
            }
            Some(Some(d)) => d,
        };
        drop(listing);
        let (start, waiting) = (self.drawn.borrow().len(), self.unready.borrow().len());
        self.drawn.borrow_mut().push(document);
        let content = gfx::record_frame(&list, &over, scroll, area, slot, &mut |id, slot| self.frame(cx, &inner, id, slot))?;
        self.shots.recorded.set(self.shots.recorded.get() + 1);
        super::cost::recorded();
        let documents = self.drawn.borrow()[start..].to_vec();
        let mut unready = self.unready.borrow()[waiting..].to_vec();
        unready.sort_unstable();
        self.shots.kept.borrow_mut().insert(document, Kept { content: content.clone(), documents, version, unready });
        Ok(Some(content))
    }
}

/// Документы из `among` в поддереве окна `w` с видом `size`, чья раскладка к съёму не готова.
fn unready<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, size: (u32, u32), among: &[u64], out: &mut Vec<u64>) {
    let document = frame_view::document_id(cx, w);
    if among.contains(&document) && !style::view_ready(cx, w, size) {
        out.push(document);
    }
    let mut i = 0;
    while let Some(c) = w.child_frame(cx, i) {
        let size = frame_view::ready_size(cx, c);
        unready(cx, c, size, among, out);
        i += 1;
    }
}
