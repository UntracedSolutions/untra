//! Блокировка отрисовки документа (HTML «render-blocking», Blink `RenderBlockingResourceManager`,
//! `Document::BeginLifecycleUpdatesIfRenderingReady`). Пока у документа окна не начата отрисовка,
//! «update the rendering» его пропускает целиком вместе с вложенными кадрами
//! ([`crate::rendering::update_the_rendering`]): ни событий кадра, ни `requestAnimationFrame`, ни
//! наблюдателей; у главного кадра кадр не идёт вовсе (Blink откладывает `BeginMainFrame`).
//!
//! Блокировщики добавляются, только пока у документа нет `body` (Blink `AddPending*` выходят при
//! `document.body()`), и только у HTML-документа:
//! - таблица `link` с совпадающим `media` и без `alternate`, вставленная разборщиком документа,
//!   либо вставленная иначе, но с `blocking=render` (Blink `ComputePendingSheetType…`: `kBlocking`
//!   и `kDynamicRenderBlocking`) — до загрузки со всеми `@import`;
//! - таблица `<style>` с теми же условиями (у `style` признак «создан разборщиком» постоянный) —
//!   пока грузятся её `@import`;
//! - скрипт с `blocking=render` или вставленный разборщиком классический без `async` и `defer`
//!   (Blink `HTMLScriptElement::IsPotentiallyRenderBlocking`) — до исполнения;
//! - предзагрузка `link rel=preload as=font` — до исхода загрузки, но не дольше 1500 мс от начала
//!   навигации и 100 мс после `body`, если остались только шрифты (Blink
//!   `kMaxBlockingTimeForRenderBlockingFonts`, `kMaxFCPDelay`).
//!
//! Блокировщик снимается с исходом ресурса, снятием элемента из документа, сменой таблицы или
//! предзагрузки элемента, а динамический — и снятием `blocking=render`. Отрисовка начинается
//! (необратимо, Blink `rendering_has_begun_`), когда блокировщиков нет и разборщик вставил `body`,
//! или разбор окончен, или блокировщик снят при `body`; у не-HTML документа — когда есть корневой
//! элемент или разбор окончен. Начало отрисовки заказывает кадр.

use crate::node::{DocType, Node};
use crate::rendering::AnimationFrames;
use crate::sheets::Parsed;
use crate::window::Window;
use std::cell::Cell;
use std::sync::Arc;
use std::time::Duration;
use untra_bindings::{DocumentMethods, DocumentReadyState};
use untra_js::event_loop::{self, TaskSource};
use untra_js::{Gc, GcCell, MemberVec, Root, Scope, Trace};

/// Blink `kMaxBlockingTimeForRenderBlockingFonts`: от начала навигации.
const FONT_MAX_BLOCKING: Duration = Duration::from_millis(1500);
/// Blink `kMaxFCPDelay`: после `body`, если блокируют только шрифты.
const FONT_MAX_FCP_DELAY: Duration = Duration::from_millis(100);

thread_local! {
    /// Идёт вставка узла разборщиком документа (Blink `CreatedByParser` у `link` до
    /// `FinishParsingChildren`, который у пустого элемента следует сразу за вставкой).
    static PARSER: Cell<bool> = const { Cell::new(false) };
}

/// `f` — вставка узла разборщиком: таблицы `link`, обработанные внутри, созданы разборщиком.
pub(crate) fn by_parser<R>(f: impl FnOnce() -> R) -> R {
    let prev = PARSER.replace(true);
    let r = f();
    PARSER.set(prev);
    r
}

/// Вид блокировщика.
#[derive(Clone)]
enum Kind {
    /// Таблица `link` с ключом ресурса; `dynamic` — по `blocking=render` (Blink
    /// `kDynamicRenderBlocking`), иначе вставлена разборщиком (`kBlocking`).
    Link { key: String, dynamic: bool },
    /// Таблица `<style>` с текстом `text`: ждёт свои `@import`.
    Style { text: String, parsed: Arc<Parsed>, dynamic: bool },
    /// Скрипт до исполнения; `parser` — вставлен разборщиком, классический, без `async`/`defer`.
    Script { parser: bool },
    /// Предзагрузка шрифта `link` с ключом ресурса (Blink `PendingLinkPreload`).
    FontPreload { key: String },
}

impl Kind {
    fn is_font(&self) -> bool {
        matches!(self, Kind::FontPreload { .. })
    }
}

/// Состояние документа.
#[derive(Clone, Copy, Default)]
struct State {
    /// Отрисовка начата (Blink `rendering_has_begun_`).
    begun: bool,
    /// Разборщик вставил `body` (Blink `WillInsertBody`).
    body_seen: bool,
    /// Таймер шрифтов сработал: шрифты больше не блокируют (Blink `font_preload_timer_has_fired_`).
    fonts_fired: bool,
    /// Таймеры шрифтов запущены: общий и после `body`.
    max_timer: bool,
    fcp_timer: bool,
}

/// Блокировщики отрисовки документа окна (Blink `RenderBlockingResourceManager`); живут в
/// [`AnimationFrames`] — у нового документа свои.
#[derive(Trace)]
pub(crate) struct Blockers {
    /// Элементы блокировщиков, параллельно `kinds`.
    els: MemberVec<Node>,
    #[no_trace]
    kinds: GcCell<Vec<Kind>>,
    #[no_trace]
    state: GcCell<State>,
}

impl Blockers {
    pub(crate) fn new() -> Self {
        Blockers { els: MemberVec::new(), kinds: GcCell::new(Vec::new()), state: GcCell::new(State::default()) }
    }
}

/// Объект кадра окна `w` создан ([`crate::rendering::frames_of`]): `body` уже есть — разборщик
/// вставил его, когда блокировщиков не было (Blink `WillInsertBody` без менеджера).
pub(crate) fn init<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, a: Gc<'s, AnimationFrames>) {
    let doc = w.document(cx);
    if doc.doc_type() == DocType::Html && <Node as DocumentMethods<crate::Dom>>::body(doc, cx).is_some() {
        a.blocking.state.set(cx, State { body_seen: true, ..State::default() });
    }
}

/// Токен `render` в атрибуте `blocking` (разбиение по пробелам HTML, точное совпадение; Blink
/// `BlockingAttribute::HasRenderToken`).
pub(crate) fn has_render_token<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    el.attribute(cx, "blocking").is_some_and(|v| v.split(crate::subresources::is_html_space).any(|t| t == "render"))
}

/// Документ окна может получить блокировщик: HTML без `body` (Blink: менеджер есть только у
/// HTML-документа, `AddPending*` выходят при `body`).
fn can_add<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> bool {
    let doc = w.document(cx);
    doc.doc_type() == DocType::Html && <Node as DocumentMethods<crate::Dom>>::body(doc, cx).is_none()
}

fn push<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, el: Gc<'s, Node>, kind: Kind) {
    let a = crate::rendering::frames_of(cx, w);
    let b = &a.blocking;
    b.els.push(cx, el);
    b.kinds.with(cx, |k| k.push(kind));
}

/// Блокирует ли уже элемент `el` (вид — `same`).
fn has<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, el: Gc<'s, Node>, same: impl Fn(&Kind) -> bool) -> bool {
    let Some(a) = w.animation_frames(cx) else { return false };
    let b = &a.blocking;
    (0..b.els.len(cx)).any(|i| b.els.get(cx, i).is_some_and(|e| Gc::ptr_eq(e, el)) && b.kinds.with(cx, |k| same(&k[i])))
}

/// Blink `LinkStyle::Process` → `AddPendingBlockingSheet`: таблица `link` с ключом `key` начала
/// загрузку; `alternate` — у `rel`.
pub(crate) fn link_sheet<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, link: Gc<'s, Node>, key: &str, alternate: bool) {
    let parser = PARSER.get();
    let dynamic = !parser && has_render_token(cx, link);
    if !(parser || dynamic) || alternate || !can_add(cx, w) || crate::sheets::complete(&w, key).is_some() {
        return;
    }
    let media = link.attribute(cx, "media").unwrap_or_default();
    if !media_matches(cx, w, &media) {
        return;
    }
    if has(cx, w, link, |k| matches!(k, Kind::Link { key: k, .. } if k.as_str() == key)) {
        return;
    }
    push(cx, w, link, Kind::Link { key: key.to_owned(), dynamic });
}

/// Запрос таблицы `link` или `<style>` `el` блокирует отрисовку (Blink
/// `ComputePendingSheetTypeAndRenderBlockingBehavior` = `kBlocking`): `parser` — элемент создан
/// разборщиком; тогда таблица внутри `body` блокирует только разборщик.
fn sheet_blocks<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, el: Gc<'s, Node>, parser: bool) -> bool {
    let media = el.attribute(cx, "media").unwrap_or_default();
    if !media_matches(cx, w, &media) {
        return false;
    }
    if !parser {
        return has_render_token(cx, el);
    }
    let body = <Node as DocumentMethods<crate::Dom>>::body(w.document(cx), cx);
    let mut cur = el.parent(cx);
    while let Some(n) = cur {
        if body.is_some_and(|b| Gc::ptr_eq(b, n)) {
            return false;
        }
        cur = n.parent(cx);
    }
    true
}

/// [`sheet_blocks`] у `link`, который сейчас обрабатывается; `alternate` — у `rel`.
pub(crate) fn link_blocks<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, link: Gc<'s, Node>, alternate: bool) -> bool {
    !alternate && sheet_blocks(cx, w, link, PARSER.get())
}

/// [`sheet_blocks`] у `<style>` (для его `@import`).
pub(crate) fn style_blocks<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, el: Gc<'s, Node>) -> bool {
    let parser = el.rare(cx).is_some_and(|r| r.image.with(cx, |s| s.style_by_parser));
    sheet_blocks(cx, w, el, parser)
}

/// Blink `StyleElement::CreateSheet` → `AddPendingBlockingSheet`: таблица `<style>` `el` с текстом
/// `text` создана; блокирует, пока грузятся её `@import`. `by_parser` — элемент создан
/// разборщиком.
pub(crate) fn style_sheet<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, el: Gc<'s, Node>, text: &str, parsed: &Arc<Parsed>) {
    let parser = el.rare(cx).is_some_and(|r| r.image.with(cx, |s| s.style_by_parser));
    let dynamic = !parser && has_render_token(cx, el);
    if !(parser || dynamic) || !can_add(cx, w) || crate::sheets::imports_loaded(&w, parsed) {
        return;
    }
    let media = el.attribute(cx, "media").unwrap_or_default();
    if !media_matches(cx, w, &media) {
        return;
    }
    if has(cx, w, el, |k| matches!(k, Kind::Style { parsed: p, .. } if Arc::ptr_eq(p, parsed))) {
        return;
    }
    push(cx, w, el, Kind::Style { text: text.to_owned(), parsed: parsed.clone(), dynamic });
}

fn media_matches<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, media: &str) -> bool {
    let quirks = w.document(cx).quirks(cx) == crate::node::Quirks::Full;
    crate::subresources::Env::of(cx, w, quirks).media_matches(media)
}

/// Blink `PreloadHelper` → `AddPendingFontPreload`: предзагрузка шрифта `link` начата (ключ — в
/// её ожидании).
pub(crate) fn font_preload<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, link: Gc<'s, Node>) {
    let Some(key) = link.rare(cx).and_then(|r| r.image.with(cx, |s| s.preload.clone())) else { return };
    let a = crate::rendering::frames_of(cx, w);
    if a.blocking.state.get(cx).fonts_fired || !can_add(cx, w) {
        return;
    }
    push(cx, w, link, Kind::FontPreload { key });
    ensure_font_timer(cx, w, a, false);
}

/// Скрипт `el` вставлен разборщиком, классический (`classic`), без `async` и `defer`.
fn parser_blocking<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, classic: bool) -> bool {
    classic
        && crate::script::parser_inserted(cx, el)
        && el.attribute(cx, "async").is_none()
        && el.attribute(cx, "defer").is_none()
}

/// Запрос скрипта `el` блокирует отрисовку (Blink `HTMLScriptElement::IsPotentiallyRenderBlocking`)
/// — для `renderBlockingStatus`. `classic` — вид скрипта.
pub(crate) fn script_blocks<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, classic: bool) -> bool {
    parser_blocking(cx, el, classic) || has_render_token(cx, el)
}

/// HTML «block rendering» на скрипте `el` (Blink `ScriptLoader::PrepareScript` →
/// `AddPendingScript`): с `blocking=render` или вставленный разборщиком классический без `async`
/// и `defer`. `classic` — вид скрипта при подготовке.
pub(crate) fn script_prepared<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, classic: bool) {
    let Some((_, w)) = crate::subresources::active_window(cx, el) else { return };
    let parser = parser_blocking(cx, el, classic);
    if !(parser || has_render_token(cx, el)) || !can_add(cx, w) || has(cx, w, el, |k| matches!(k, Kind::Script { .. })) {
        return;
    }
    push(cx, w, el, Kind::Script { parser });
}

/// HTML «unblock rendering» на скрипте `el` (Blink `RemovePendingScript` в `ExecuteScriptBlock`).
pub(crate) fn script_done<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    let Some((_, w)) = crate::subresources::active_window(cx, el) else { return };
    let Some(a) = w.animation_frames(cx) else { return };
    let b = &a.blocking;
    let mut removed = false;
    for i in (0..b.els.len(cx)).rev() {
        if b.els.get(cx, i).is_some_and(|e| Gc::ptr_eq(e, el)) && b.kinds.with(cx, |k| matches!(k[i], Kind::Script { .. })) {
            remove(cx, b, i);
            removed = true;
        }
    }
    if removed {
        unblocked(cx, w, true);
    }
}

fn remove<'s>(cx: &mut Scope<'s, '_>, b: &Blockers, i: usize) {
    b.els.remove(cx, i);
    b.kinds.with(cx, |k| {
        k.remove(i);
    });
}

/// Блокировщик `i` ещё держит отрисовку.
fn holds<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, el: Gc<'s, Node>, kind: &Kind) -> bool {
    if !crate::shadow::is_connected(cx, el) || crate::node::doc_of(cx, el).is_none_or(|d| !Gc::ptr_eq(d, w.document(cx))) {
        return false;
    }
    match kind {
        Kind::Link { key, dynamic } => {
            el.rare(cx).is_some_and(|r| r.image.with(cx, |s| s.sheet.as_deref() == Some(key.as_str())))
                && crate::sheets::complete(&w, key).is_none()
                && (!dynamic || has_render_token(cx, el))
        }
        Kind::Style { text, parsed, dynamic } => {
            crate::style::style_sheet_of(cx, el).is_some_and(|(t, _)| t == *text)
                && !crate::sheets::imports_loaded(&w, parsed)
                && (!dynamic || has_render_token(cx, el))
        }
        Kind::Script { parser } => *parser || has_render_token(cx, el),
        Kind::FontPreload { key } => el.rare(cx).is_some_and(|r| r.image.with(cx, |s| s.preload.as_deref() == Some(key.as_str()))),
    }
}

/// Снимает отпущенные блокировщики: `true` — что-то снято.
fn prune<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, a: Gc<'s, AnimationFrames>) -> bool {
    let b = &a.blocking;
    let mut removed = false;
    for i in (0..b.els.len(cx)).rev() {
        let Some(el) = b.els.get(cx, i) else { continue };
        let kind = b.kinds.with(cx, |k| k[i].clone());
        if !holds(cx, w, el, &kind) {
            remove(cx, b, i);
            removed = true;
        }
    }
    removed
}

/// Отрисовка документа окна `w` ещё не начата (Blink: `BeginMainFrame` отложен, кадр подкадра
/// пропускается). Проверка без заказа кадра: её зовёт сам кадр.
pub(crate) fn blocked<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> bool {
    !try_begin(cx, w, false, false)
}

/// Отрисовка документа окна `w` начата или начнётся с ближайшим кадром. В отличие от [`blocked`]
/// состояния не меняет: спрашивает съём, которого страница не видит.
pub(crate) fn begins<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> bool {
    let Some(a) = w.animation_frames(cx) else { return free(cx, w) };
    let b = &a.blocking;
    let st = b.state.get(cx);
    if st.begun {
        return true;
    }
    let count = b.els.len(cx);
    for i in 0..count {
        let Some(el) = b.els.get(cx, i) else { continue };
        let kind = b.kinds.with(cx, |k| k[i].clone());
        if holds(cx, w, el, &kind) {
            return false;
        }
    }
    ready(cx, w, st, count > 0)
}

/// Готовность документа без объекта кадра: блокировщиков у него не было, а `body` вставлен
/// разборщиком (иначе — [`init`]).
fn free<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> bool {
    let doc = w.document(cx);
    let html = doc.doc_type() == DocType::Html;
    (html && <Node as DocumentMethods<crate::Dom>>::body(doc, cx).is_some())
        || doc.ready(cx) != DocumentReadyState::Loading
        || (!html && crate::document::document_element(cx, doc).is_some())
}

/// Отрисовка документа окна `w` начата — для заказа кадра правкой документа. Пока блокировщики есть,
/// их не перебирает: начало отрисовки закажет кадр само ([`changed`]).
pub(crate) fn begun<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> bool {
    if let Some(a) = w.animation_frames(cx) {
        let b = &a.blocking;
        if b.state.get(cx).begun {
            return true;
        }
        if !b.els.is_empty(cx) {
            return false;
        }
    }
    !blocked(cx, w)
}

/// Блокировщики таблиц есть (Blink `HaveRenderBlockingStylesheetsLoaded` ложно).
pub(crate) fn sheets_pending<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> bool {
    let Some(a) = w.animation_frames(cx) else { return false };
    let b = &a.blocking;
    if b.els.is_empty(cx) {
        return false;
    }
    prune(cx, w, a);
    b.kinds.with(cx, |k| k.iter().any(|k| matches!(k, Kind::Link { .. } | Kind::Style { .. })))
}

/// Что-то могло отпустить блокировку документа окна `w` (исход ресурса, снятие элемента, смена
/// атрибута): Blink `RenderBlockingResourceUnblocked` → начало отрисовки при `body`.
pub(crate) fn changed<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    if w.animation_frames(cx).is_some_and(|a| a.blocking.state.get(cx).begun) {
        return;
    }
    try_begin(cx, w, true, false);
}

/// Изменения у элемента `el` (атрибут `blocking`, снятие из документа): [`changed`] его окна.
pub(crate) fn changed_at<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    let Some(doc) = crate::node::doc_of(cx, el) else { return };
    let Some(w) = crate::node::window_of(cx, doc) else { return };
    let Some(a) = w.animation_frames(cx) else { return };
    let b = &a.blocking;
    if b.state.get(cx).begun || b.els.is_empty(cx) {
        return;
    }
    try_begin(cx, w, true, false);
}

fn unblocked<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, request: bool) {
    try_begin(cx, w, request, true);
}

/// Разборщик вставляет `body` документа окна `w` (Blink `Document::WillInsertBody`).
pub(crate) fn body_inserted<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    // Объекта кадра нет — блокировщиков не было: отрисовка начинается сейчас, а объект, созданный
    // позже, застанет `body` ([`init`]).
    let Some(a) = w.animation_frames(cx) else { return event_loop::request_frame(cx) };
    let b = &a.blocking;
    let mut st = b.state.get(cx);
    if st.begun {
        return;
    }
    st.body_seen = true;
    b.state.set(cx, st);
    try_begin(cx, w, true, false);
}

/// Разбор документа окна `w` окончен (Blink `Document::FinishedParsing`).
pub(crate) fn parsing_finished<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    changed(cx, w);
}

/// Документ окна `w` без блокировщиков готов к отрисовке; `released` — как у [`try_begin`].
fn ready<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, st: State, released: bool) -> bool {
    let doc = w.document(cx);
    doc.ready(cx) != DocumentReadyState::Loading
        || if doc.doc_type() == DocType::Html {
            st.body_seen || (released && <Node as DocumentMethods<crate::Dom>>::body(doc, cx).is_some())
        } else {
            crate::document::document_element(cx, doc).is_some()
        }
}

/// Blink `BeginLifecycleUpdatesIfRenderingReady`: блокировщиков нет и документ готов — отрисовка
/// начата (необратимо), `request` — заказ кадра. `released` — блокировщик снят сейчас: тогда
/// достаточно `body` (Blink `RenderBlockingResourceUnblocked`). `true` — отрисовка начата.
fn try_begin<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, request: bool, released: bool) -> bool {
    let doc = w.document(cx);
    let html = doc.doc_type() == DocType::Html;
    let body = html && <Node as DocumentMethods<crate::Dom>>::body(doc, cx).is_some();
    // Объекта кадра нет — блокировщиков не было, а `body` вставлен разборщиком (иначе — [`init`]).
    let Some(a) = w.animation_frames(cx) else {
        let ready = free(cx, w);
        if ready && request {
            event_loop::request_frame(cx);
        }
        return ready;
    };
    let b = &a.blocking;
    let st = b.state.get(cx);
    if st.begun {
        return true;
    }
    let released = prune(cx, w, a) || released;
    if !b.els.is_empty(cx) {
        // Blink `WillInsertDocumentBody`, `RenderBlockingResourceUnblocked`: остались только
        // шрифты и `body` есть — ещё не больше 100 мс.
        let fonts_only = b.kinds.with(cx, |k| k.iter().all(Kind::is_font));
        if fonts_only && (st.body_seen || body) {
            ensure_font_timer(cx, w, a, true);
        }
        return false;
    }
    if !ready(cx, w, st, released) {
        return false;
    }
    b.state.set(cx, State { begun: true, ..st });
    if request {
        event_loop::request_frame(cx);
    }
    true
}

/// Blink `EnsureStartFontPreloadMaxBlockingTimer` (`fcp` — `…MaxFCPDelayTimer`): по сроку шрифты
/// перестают блокировать.
fn ensure_font_timer<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, a: Gc<'s, AnimationFrames>, fcp: bool) {
    let b = &a.blocking;
    let mut st = b.state.get(cx);
    if st.fonts_fired || (if fcp { st.fcp_timer } else { st.max_timer }) {
        return;
    }
    let delay = if fcp {
        st.fcp_timer = true;
        FONT_MAX_FCP_DELAY
    } else {
        st.max_timer = true;
        (w.time_origin(cx) + FONT_MAX_BLOCKING).saturating_sub(event_loop::now(cx))
    };
    b.state.set(cx, st);
    let (win, frames) = (Root::new(w), Root::new(a));
    event_loop::post_delayed_task(cx, TaskSource::DomManipulation, delay, move |cx| {
        let (w, a) = (win.get(cx), frames.get(cx));
        // Документ сменился — у нового свои блокировщики.
        if !w.animation_frames(cx).is_some_and(|cur| Gc::ptr_eq(cur, a)) {
            return Ok(());
        }
        fonts_fired(cx, w, a);
        Ok(())
    });
}

/// Blink `FontPreloadingTimerFired`: шрифты больше не блокируют.
fn fonts_fired<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, a: Gc<'s, AnimationFrames>) {
    let b = &a.blocking;
    let mut st = b.state.get(cx);
    if st.fonts_fired {
        return;
    }
    st.fonts_fired = true;
    b.state.set(cx, st);
    for i in (0..b.els.len(cx)).rev() {
        if b.kinds.with(cx, |k| k[i].is_font()) {
            remove(cx, b, i);
        }
    }
    unblocked(cx, w, true);
}
