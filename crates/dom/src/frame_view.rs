//! Размер вида вложенного кадра (Blink `LocalFrameView::Size`): состояние, а не вычисление.
//!
//! Пишет его раскладка родителя (`LayoutEmbeddedContent::UpdateGeometry`) — [`laid_out`] после
//! каждой раскладки документа с кадрами; фиксация документа переносит его ([`carry`], Blink
//! `HTMLFrameOwnerElement::SetEmbeddedContentView`). Сама фиксация, разбор, выбор изображений и
//! медиа-атрибутов читают готовое ([`passive`]) и раскладку родителя не запускают. Запускают её
//! `innerWidth`, медиа-списки и раскладка кадра — только при родителе в том же процессе
//! (`LocalFrame`); кадр другого сайта получает размер после раскладки или кадра отрисовки
//! родителя (`RemoteFrameView::PropagateFrameRects`). Снято в Chrome 157.

use crate::{DocumentReadyState, Node};
use crate::window::{Window, WindowFrames};
use std::cell::Cell;
use std::collections::HashSet;
use untra_js::{Gc, Scope, event_loop};
use untra_url::Origin;

/// Вид кадра.
#[derive(Clone, Copy, Default)]
pub(crate) struct View {
    size: (u32, u32),
    /// Родитель раскладывался с этим кадром.
    measured: bool,
    /// У владельца был бокс в последней раскладке родителя.
    boxed: bool,
    /// Документ кадра прошёл кадр отрисовки (Blink `DidFirstLayout`).
    rendered: bool,
    /// Размер или предпочтение схемы сменились: `srcset` и `picture` выбираются заново в следующем кадре.
    images: bool,
    /// Размер в раскладке родителя по листам печати.
    print: Option<(u32, u32)>,
    /// Номер документа кадра ([`document_id`]); 0 — ещё не спрашивали.
    document: u64,
    /// `image_size::epoch` последней смены изображений документа.
    pictures: u64,
    /// Номер последней смены содержимого холстов документа ([`canvas_changed`]).
    canvases: u64,
    /// Вне окна просмотра верхнего кадра или без бокса у владельца (Blink `hidden_for_throttling_`).
    hidden: bool,
    schemes: Schemes,
}

/// Схемы от владельца кадра (Blink `StyleEngine::owner_color_scheme_`,
/// `owner_preferred_color_scheme_`); пока стиля владельца не было — светлые. Ставит
/// [`crate::color_scheme`].
#[derive(Clone, Copy, Default, PartialEq)]
pub(crate) struct Schemes {
    /// Используемая схема владельца тёмная.
    pub(crate) owner_dark: bool,
    /// Предпочтение документа кадра — тёмная.
    pub(crate) prefers_dark: bool,
}

pub(crate) fn schemes<'s>(cx: &Scope<'s, '_>, w: Gc<'s, Window>) -> Schemes {
    w.frames_state(cx).map_or(Schemes::default(), |f| f.view.get().schemes)
}

/// `media` — сменилось предпочтение: `srcset` и `picture` выбираются заново в следующем кадре.
pub(crate) fn set_schemes<'s>(cx: &Scope<'s, '_>, w: Gc<'s, Window>, schemes: Schemes, media: bool) {
    if let Some(f) = w.frames_state(cx) {
        let v = f.view.get();
        f.view.set(View { schemes, images: v.images || media, ..v });
    }
}

thread_local! {
    static DOCUMENTS: Cell<u64> = const { Cell::new(0) };
    static PASSIVE: Cell<u32> = const { Cell::new(0) };
    static UPDATING: Cell<bool> = const { Cell::new(false) };
    static CANVASES: Cell<u64> = const { Cell::new(0) };
}

/// Область, где размер вида читается готовым.
pub(crate) struct Passive(());

pub(crate) fn passive() -> Passive {
    PASSIVE.set(PASSIVE.get() + 1);
    Passive(())
}

impl Drop for Passive {
    fn drop(&mut self) {
        PASSIVE.set(PASSIVE.get() - 1);
    }
}

/// Область, где раскладка видов не меняет: чтение боксов внутри [`laid_out`] и раскладка снимка по
/// размеру документа, а не окна.
pub(crate) struct Held(bool);

pub(crate) fn hold() -> Held {
    Held(UPDATING.replace(true))
}

impl Drop for Held {
    fn drop(&mut self) {
        UPDATING.set(self.0);
    }
}

/// `w` — окно кадра элемента-владельца, и размер вида сейчас не читается готовым.
pub(crate) fn active<'s>(cx: &Scope<'s, '_>, w: Gc<'s, Window>) -> bool {
    PASSIVE.get() == 0
        && w.frames_state(cx)
            .is_some_and(|f| f.frame_element.get(cx).is_some())
}

/// Размер вида кадра `w` с состоянием `f`. Родителя раскладывает активное чтение кадра того же
/// процесса. Кадр другого сайта, с которым родитель ещё не раскладывался, тоже ждёт раскладки: у
/// Chrome к первому сценарию чужого процесса кадр родителя уже прошёл. Нет кадров отрисовки (профиль
/// без `screen.refresh_rate`, ADR 042 п. 3) — размер обновить больше некому: раскладывает любое
/// активное чтение, а готовое — пока размер не измерен ни разу.
pub(crate) fn size<'s>(
    cx: &mut Scope<'s, '_>,
    w: Gc<'s, Window>,
    f: Gc<'s, WindowFrames>,
) -> (u32, u32) {
    let (active, measured) = (PASSIVE.get() == 0, f.view.get().measured);
    let now = if event_loop::frames_available(cx) {
        active && (!measured || in_process(cx, w))
    } else {
        active || !measured
    };
    if now
        && !UPDATING.get()
        && let Some(parent) = f.parent.get(cx)
    {
        crate::style::window_layout(cx, parent, |_, _| ());
    }
    let v = f.view.get();
    v.print
        .filter(|_| crate::emulation::printing())
        .unwrap_or(v.size)
}

/// Номер документа кадра `w`, единственный на потоке; у верхнего окна — 0. Новый документ в том же
/// окне получает новый ([`carry`]).
pub(crate) fn document_id<'s>(cx: &Scope<'s, '_>, w: Gc<'s, Window>) -> u64 {
    let Some(f) = w.frames_state(cx).filter(|f| f.frame_element.get(cx).is_some()) else { return 0 };
    let mut v = f.view.get();
    if v.document == 0 {
        v.document = DOCUMENTS.get() + 1;
        DOCUMENTS.set(v.document);
        f.view.set(v);
    }
    v.document
}

/// У владельца кадра `w` был бокс в последней раскладке родителя.
pub(crate) fn boxed<'s>(cx: &Scope<'s, '_>, w: Gc<'s, Window>) -> bool {
    w.frames_state(cx).is_some_and(|f| f.view.get().boxed)
}

/// Сменилось изображение документа окна `w`.
pub(crate) fn images_changed<'s>(cx: &Scope<'s, '_>, w: Gc<'s, Window>) {
    if let Some(f) = w.frames_state(cx) {
        f.view.set(View { pictures: crate::image_size::epoch(), ..f.view.get() });
    }
}

/// Номер последней смены изображений документа кадра `w`.
pub(crate) fn images_version<'s>(cx: &Scope<'s, '_>, w: Gc<'s, Window>) -> u64 {
    w.frames_state(cx).map_or(0, |f| f.view.get().pictures)
}

/// Сменилось содержимое холста `el`. Номер нужен только зрителю: без него не считается.
pub(crate) fn canvas_changed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    if !crate::rendering::decided::has_viewer() {
        return;
    }
    CANVASES.set(CANVASES.get() + 1);
    let win = Node::owner_document(el, cx).and_then(|d| crate::node::window_of(cx, d));
    if let Some(f) = win.and_then(|w| w.frames_state(cx)) {
        f.view.set(View { canvases: CANVASES.get(), ..f.view.get() });
    }
}

/// Номер последней смены содержимого холстов потока.
pub(crate) fn canvases() -> u64 {
    CANVASES.get()
}

/// Номер последней смены содержимого холстов документа кадра `w`.
pub(crate) fn canvases_version<'s>(cx: &Scope<'s, '_>, w: Gc<'s, Window>) -> u64 {
    w.frames_state(cx).map_or(0, |f| f.view.get().canvases)
}

/// Готовый размер вида кадра `w`: раскладку не запускает.
pub(crate) fn ready_size<'s>(cx: &Scope<'s, '_>, w: Gc<'s, Window>) -> (u32, u32) {
    w.frames_state(cx).map_or((0, 0), |f| f.view.get().size)
}

/// Документ кадра `w` — в процессе родителя (`LocalFrame`). Chrome с изоляцией сайтов и песочницы
/// (`kIsolateSandboxedIframes`, `NavigationRequest`, `SiteInstanceImpl`): флаг песочницы
/// `allow-same-origin` у обоих документов один и тот же, и при этом сайт — а в песочнице
/// происхождение — тот же. `data:` и `about:` — в процессе инициатора (здесь — родителя), `blob:` —
/// своего происхождения. Начальный пустой документ — всегда у родителя.
pub(crate) fn in_process<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> bool {
    let (Some(f), Some(mut parent)) = (w.frames_state(cx), w.parent_window(cx)) else {
        return true;
    };
    if f.initial.get(cx) {
        return true;
    }
    let sandboxed = crate::frames::sandbox_of(cx, w).origin;
    if sandboxed != crate::frames::sandbox_of(cx, parent).origin {
        return false;
    }
    if inherits_process(cx, w) {
        return true;
    }
    while inherits_process(cx, parent)
        && let Some(p) = parent.parent_window(cx)
    {
        parent = p;
    }
    let (a, b) = (
        Origin::from_url(&w.origin_url(cx)),
        Origin::from_url(&parent.origin_url(cx)),
    );
    if sandboxed {
        return !a.is_opaque() && a == b;
    }
    let (
        Origin::Tuple { scheme, host, .. },
        Origin::Tuple { scheme: parent_scheme, host: parent_host, .. },
    ) = (a, b)
    else {
        return false;
    };
    let domain = |h: &str| {
        w.cookie_store()
            .and_then(|s| crate::submission::registrable_domain(&**s, h))
    };
    scheme == parent_scheme
        && (host == parent_host
            || domain(&host).is_some_and(|d| domain(&parent_host) == Some(d)))
}

/// Документ окна `w` исполняется в процессе того, кто его открыл: `about:blank`, `about:srcdoc`,
/// `data:`.
fn inherits_process<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> bool {
    matches!(w.url(cx).scheme(), "about" | "data")
}

/// Новый документ кадра `w` на месте документа с состоянием `old`: вид создаётся по боксу
/// владельца в последней раскладке родителя; без бокса он 0×0, а у кадра другого процесса — прежний.
pub(crate) fn carry<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, old: &WindowFrames) {
    let v = old.view.get();
    let size = if v.boxed || !in_process(cx, w) {
        v.size
    } else {
        (0, 0)
    };
    if let Some(f) = w.frames_state(cx) {
        f.view.set(View {
            size,
            measured: v.measured,
            boxed: v.boxed,
            print: v.print,
            schemes: v.schemes,
            ..View::default()
        });
    }
}

/// Документ окна `w` разложен: размеры видов его кадров — по боксам владельцев. Владелец без бокса
/// вид не трогает (Blink: `LayoutEmbeddedContent` нет, `SetFrameRect` не зовётся).
pub(crate) fn laid_out<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    if UPDATING.get() {
        return;
    }
    let Some(f) = w.frames_state(cx) else { return };
    let Some(first) = f.children.get(cx, 0) else {
        return;
    };
    // Схема владельца меняется и без новой раскладки.
    crate::color_scheme::embed(cx, w);
    let (count, printing) = (
        crate::style::layout_count_for_testing(),
        crate::emulation::printing(),
    );
    let fresh = |c: Gc<'s, Window>, cx: &Scope<'s, '_>| {
        c.frames_state(cx).is_none_or(|f| f.view.get().measured)
    };
    let mut all = fresh(first, cx);
    let mut n = 1;
    while let Some(c) = f.children.get(cx, n) {
        all &= fresh(c, cx);
        n += 1;
    }
    if all && f.laid_out.replace((count, printing)) == (count, printing) {
        return;
    }
    let _p = passive();
    let held = hold();
    let mut boxes = Vec::with_capacity(n);
    for i in 0..n {
        let owner = f
            .children
            .get(cx, i)
            .and_then(|c| crate::frame_geometry::owner(cx, c));
        boxes.push(owner.and_then(|o| crate::frame_geometry::content_size(cx, o)));
    }
    drop(held);
    f.laid_out
        .set((crate::style::layout_count_for_testing(), printing));
    for (i, size) in boxes.into_iter().enumerate() {
        let Some(c) = f.children.get(cx, i) else {
            break;
        };
        let Some(state) = c.frames_state(cx) else {
            continue;
        };
        let mut v = state.view.get();
        if printing {
            v.print = size;
            state.view.set(v);
            continue;
        }
        v.measured = true;
        let lost = v.boxed && size.is_none();
        v.boxed = size.is_some();
        v.print = None;
        let changed = size.is_some_and(|s| s != v.size);
        v.size = size.unwrap_or(v.size);
        v.images |= changed;
        state.view.set(v);
        if changed {
            resized(cx, c, v.rendered);
        }
        if lost {
            crate::rendering::forget_frame_clamped(cx, c);
        }
    }
}

/// Сменился размер вида кадра `c` (Blink `Document::LayoutViewportWasResized`): `resize` — если
/// документ уже отрисовывался или загружен, медиа-списки и изображения — всегда.
fn resized<'s>(cx: &mut Scope<'s, '_>, c: Gc<'s, Window>, rendered: bool) {
    let doc = c.document(cx);
    if rendered || doc.ready(cx) == DocumentReadyState::Complete {
        Window::viewport_resized(c, cx);
    } else {
        crate::match_media::media_features_changed(cx, c);
    }
    if event_loop::frames_available(cx) {
        event_loop::request_frame(cx);
    } else {
        update_images(cx, c);
    }
}

/// Шаг медиа-запросов кадра: изображения документа окна `w`, если размер его вида сменился (Blink
/// `HTMLImageElement::NotifyViewportChanged`).
pub(crate) fn update_images<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let Some(f) = w.frames_state(cx) else { return };
    let mut v = f.view.get();
    if !std::mem::take(&mut v.images) {
        return;
    }
    f.view.set(v);
    let doc = w.document(cx);
    crate::subresources::viewport_changed(cx, doc);
}

/// Шаг стиля и раскладки кадра отрисовки: стили документа окна `w` и их ресурсы, затем раскладка,
/// если она отстала (Blink `LocalFrameView::UpdateStyleAndLayoutIfNeededRecursive`: родитель — раньше
/// кадров); годная повторно не считается.
pub(crate) fn render<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    update_style(cx, w);
    crate::style::window_layout(cx, w, |_, _| ());
    if let Some(f) = w.frames_state(cx) {
        f.view.set(View {
            rendered: true,
            ..f.view.get()
        });
    }
}

/// Шаг стиля и раскладки пропускает документ окна `w` (Blink `LocalFrameView::CanThrottleRendering`): он
/// или предок невидим и чужого верхнему окну происхождения. Невидимый кадр того же происхождения,
/// в том числе `display: none`, считается всегда.
pub(crate) fn throttled<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> bool {
    let hidden = |cx: &Scope<'s, '_>, w: Gc<'s, Window>| w.frames_state(cx).is_some_and(|f| f.view.get().hidden);
    let mut cur = w;
    loop {
        let Some(parent) = cur.parent_window(cx) else { return false };
        if hidden(cx, cur) && foreign(cx, cur) {
            return true;
        }
        cur = parent;
    }
}

/// Blink `Frame::IsCrossOriginToNearestMainFrame`.
fn foreign<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> bool {
    let mut top = w;
    while let Some(p) = top.parent_window(cx) {
        top = p;
    }
    !w.same_origin(cx, &top)
}

/// Окно документа узла `n` или его предок — кадр, у чьего владельца по последней раскладке нет бокса.
pub(crate) fn unboxed<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
    let mut cur = crate::node::doc_of(cx, n).and_then(|d| crate::node::window_of(cx, d));
    while let Some(w) = cur {
        if w.frames_state(cx).is_some_and(|f| f.view.get().measured && !f.view.get().boxed) {
            return w.parent_window(cx).is_some();
        }
        cur = w.parent_window(cx);
    }
    false
}

/// Конец кадра: видимость кадров чужого происхождения из `docs` по готовой раскладке родителей (Blink
/// `FrameView::UpdateViewportIntersection`; у прочих она ни на что не влияет). Кадр нулевого размера
/// невидимым не считается. `true` — пропускавшийся кадр показался, нужен ещё кадр
/// (`RenderThrottlingStatusChanged`).
pub(crate) fn update_hidden<'s>(cx: &mut Scope<'s, '_>, docs: Gc<'s, crate::rendering::WindowBag>) -> bool {
    let _ready = passive();
    let mut seen = false;
    for i in 0..docs.v.len(cx) {
        let Some(w) = docs.v.get(cx, i) else { continue };
        let (Some(f), Some(parent)) = (w.frames_state(cx), w.parent_window(cx)) else { continue };
        if w.is_closed(cx) || !foreign(cx, w) || throttled(cx, parent) {
            continue;
        }
        let size = f.frame_element.get(cx).and_then(|o| Some((o, crate::frame_geometry::content_size(cx, o)?)));
        let hidden = match size {
            None => true,
            Some((_, (0, _) | (_, 0))) => false,
            Some((owner, size)) => !crate::intersection_observer::frame_in_view(cx, owner, parent, size),
        };
        let mut v = f.view.get();
        seen |= v.hidden && !hidden;
        v.hidden = hidden;
        f.view.set(v);
    }
    seen
}

/// Обновление стилей документа окна `w` с загрузкой их ресурсов (Blink
/// `Document::UpdateStyleAndLayoutTree`): у кадра — при готовом размере вида, а при
/// [`parent_layout_upgrade`] — после раскладки родителя (решает чтение стиля корня).
pub(crate) fn update_style<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    if active(cx, w) && w.profile().is_some() && !crate::render_blocking::sheets_pending(cx, w) {
        let doc = w.document(cx);
        if let Some(root) = crate::document::document_element(cx, doc) {
            crate::style::computed_style(cx, root);
        }
    }
    let _p = passive();
    crate::sheets::update_style_resources(cx, w);
}

/// Что в таблицах автора документа зависит от размера окна.
#[derive(Default)]
pub(crate) struct SheetsUse {
    media: bool,
    /// Имена `@property`, чьё начальное значение — в единицах окна.
    properties: Vec<String>,
}

/// Стили документа кадра `w` зависят от его размера, и родитель раскладывается до их чтения (Blink
/// `ParentLayoutUpgrade::ShouldUpgrade`): медиа-запросы к размеру окна, регистрации свойств с
/// начальным значением в единицах окна, владелец внутри контейнера размера. Родитель в другом
/// процессе не раскладывается. Набор стилей документа — на месте; `set` — номер его таблиц
/// (`DocStyles::sheet_set`): обход таблиц — один на набор.
pub(crate) fn parent_layout_upgrade<'s>(
    cx: &mut Scope<'s, '_>,
    w: Gc<'s, Window>,
    set: u64,
) -> bool {
    sheets_use(cx, w, set) || crate::style::frame_owner_in_container(cx, w)
}

thread_local! {
    static SHEET_SCANS: Cell<u64> = const { Cell::new(0) };
}

/// Число обходов таблиц документов кадров ради зависимости от размера окна на потоке.
#[doc(hidden)]
pub fn sheet_scan_count_for_testing() -> u64 {
    SHEET_SCANS.get()
}

fn sheets_use<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, set: u64) -> bool {
    let Some(f) = w.frames_state(cx) else {
        return false;
    };
    let doc = w.document(cx);
    if f.viewport_media.borrow().as_ref().is_none_or(|(k, _)| *k != set) {
        let Some(profile) = w.profile() else {
            return false;
        };
        let platform = crate::style::platform_of(profile);
        let enabled = move |name: &str| untra_bindings::runtime_enabled(name, platform);
        let ctx = untra_css::Context {
            enabled: &enabled,
            ua_sheet: false,
            quirks: false,
        };
        SHEET_SCANS.set(SHEET_SCANS.get() + 1);
        let mut seen = HashSet::new();
        let mut found = SheetsUse::default();
        for (sheet, media) in crate::style::author_sheets(cx, doc) {
            found.media |= media
                .as_deref()
                .is_some_and(|m| depends(&untra_css::MediaList::parse(m, &ctx)));
            scan_sheet(&w, &sheet, &mut seen, &mut found);
        }
        *f.viewport_media.borrow_mut() = Some((set, found));
    }
    let memo = f.viewport_media.borrow();
    let Some((_, found)) = memo.as_ref() else {
        return false;
    };
    found.media || crate::style::viewport_registrations(cx, doc, &found.properties)
}

fn scan_sheet(
    w: &Window,
    sheet: &crate::sheets::Parsed,
    seen: &mut HashSet<String>,
    found: &mut SheetsUse,
) {
    scan_rules(&sheet.sheet.rules, found);
    for i in sheet.imports.iter().flatten() {
        if seen.insert(i.key.clone())
            && let Some(child) = w.with_sheets(|s| s.parsed(&i.key))
        {
            scan_sheet(w, &child, seen, found);
        }
    }
}

fn scan_rules(rules: &[untra_css::Rule], found: &mut SheetsUse) {
    for r in rules {
        match r {
            untra_css::Rule::Media(m) => {
                found.media |= depends(&m.media);
                scan_rules(&m.rules, found);
            }
            untra_css::Rule::Import(i) => found.media |= depends(&i.media),
            untra_css::Rule::Style(s) => scan_rules(&s.rules, found),
            untra_css::Rule::Supports(s) => scan_rules(&s.rules, found),
            untra_css::Rule::LayerBlock(l) => scan_rules(&l.rules, found),
            untra_css::Rule::Unparsed(u) => {
                if let Some(c) = u.container() {
                    scan_rules(&c.rules, found);
                } else if let Some(p) = u.property()
                    && p.initial().is_some_and(|v| viewport_units(&v.value))
                {
                    found.properties.push(p.name().to_owned());
                }
            }
            _ => {}
        }
    }
}

/// Blink `PropertyRegistration::GetViewportUnitFlags`: единицы окна в числе или математической
/// функции (`CSSPrimitiveValue`); списки и нетипизированные значения не в счёт.
pub(crate) fn viewport_units(v: &untra_css::Value) -> bool {
    match v {
        untra_css::Value::Numeric(_, u) => viewport_unit(*u),
        untra_css::Value::Math(m) => math_units(m.root()),
        _ => false,
    }
}

fn math_units(n: untra_css::MathNode<'_>) -> bool {
    match n.kind() {
        untra_css::MathNodeKind::Literal(_, u) => viewport_unit(u),
        _ => n.operands().any(math_units),
    }
}

fn viewport_unit(u: untra_css::Unit) -> bool {
    let untra_css::Unit::Length(name) = u else {
        return false;
    };
    let name = name.strip_prefix(['s', 'l', 'd']).unwrap_or(name);
    matches!(name, "vw" | "vh" | "vi" | "vb" | "vmin" | "vmax")
}

fn depends(m: &untra_css::MediaList) -> bool {
    m.queries()
        .iter()
        .any(|q| q.condition.as_ref().is_some_and(condition_depends))
}

/// Blink `MediaQueryExp::IsViewportDependent`.
fn condition_depends(c: &untra_css::Condition) -> bool {
    use untra_css::Condition as C;
    match c {
        C::Not(a) | C::Nested(a) | C::Function(_, a) => condition_depends(a),
        C::And(a, b) | C::Or(a, b) => condition_depends(a) || condition_depends(b),
        C::Feature(f) => {
            let name = f
                .name
                .strip_prefix("min-")
                .or_else(|| f.name.strip_prefix("max-"))
                .unwrap_or(&f.name);
            // `min-resolution` и `max-resolution` Chrome сюда не относит.
            matches!(name, "width" | "height" | "orientation" | "aspect-ratio")
                || matches!(
                    f.name.as_str(),
                    "resolution"
                        | "-webkit-device-pixel-ratio"
                        | "-webkit-min-device-pixel-ratio"
                        | "-webkit-max-device-pixel-ratio"
                )
        }
        C::Unknown(_) => false,
    }
}
