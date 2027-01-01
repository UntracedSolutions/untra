//! `Selection` (Selection API) по Blink `DOMSelection` + `FrameSelection`: одно выделение
//! на документ с браузинг-контекстом. Состояние повторяет Blink:
//! - точки `anchor`/`focus` (`SelectionInDOMTree`) — внутренние схлопнутые живые
//!   диапазоны: правки дерева сдвигают их по правилам живых диапазонов
//!   (`SelectionEditor::NodeWillBeRemoved`, `DidUpdateCharacterData`, …);
//! - диапазон выделения (`DocumentCachedRange`) — `Range`, который видит страница; его
//!   правка методами `Range` переносится в выделение ([`range_updated`],
//!   Blink `Range::UpdateSelectionIfAddedToSelection`);
//! - направленность (`FrameSelection::is_directional_`): платформа профиля
//!   (`EditingBehavior`) или явная установка (`extend`, `setBaseAndExtent`).
//!
//! `selectionchange` ставится задачей на документ и схлопывается, пока событие не
//! разослано (Blink `CoalesceSelectionchangeEvent`).

use crate::node::{Node, doc_of, root_of, window_of};
use crate::range::{Pt, Range, bp_cmp, check_offset, node_len};
use crate::{Dom, Window};
use untra_bindings::{AbstractRangeMethods, RangeMethods, SelectionMethods};
use untra_js::event_loop::{TaskSource, post_task};
use untra_js::{Fallible, Gc, GcCell, Member, Root, Scope, Trace, Wrappable, WrapperSlot};

/// Blink `TextGranularity` выделения: чем его расширяет мышь.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) enum Granularity {
    #[default]
    Character,
    Word,
    Paragraph,
}

#[derive(Trace)]
pub struct Selection {
    wrapper: WrapperSlot,
    doc: Member<Node>,
    /// Blink `SelectionInDOMTree::anchor_` (пусто — выделения нет).
    anchor: Member<Range>,
    /// Blink `SelectionInDOMTree::focus_`.
    focus: Member<Range>,
    /// Blink `SelectionEditor::cached_range_`.
    range: Member<Range>,
    /// Blink `Document::has_scheduled_selectionchange_event_on_document_`.
    #[no_trace]
    change_queued: GcCell<bool>,
    /// Текстовый элемент управления, во внутреннем редакторе которого выделение кадра
    /// (точки для страницы — родитель и индекс поля, [`control_changed`]).
    control: Member<Node>,
    /// Выделение поля `control` (начало, конец, направление), о котором сообщено последним.
    #[no_trace]
    control_state: GcCell<(u32, u32, u8)>,
    /// Anchor выделения поля — его конец (у ненаправленного выделения в направлении поля не виден).
    #[no_trace]
    control_anchor_end: GcCell<bool>,
    /// Blink `FrameSelection::granularity_`.
    #[no_trace]
    granularity: GcCell<Granularity>,
}

impl Wrappable for Selection {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "Selection"
    }
}

/// Окно, в котором выделение документа доступно (Blink `DOMSelection::IsAvailable`):
/// документ показан в своём кадре, кадр не снят.
fn live_window<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<Gc<'s, Window>> {
    window_of(cx, doc).filter(|w| !w.is_closed(cx))
}

/// Blink `TreeScope::GetSelection` для документа: `null` без браузинг-контекста.
pub(crate) fn of_document<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<Gc<'s, Selection>> {
    live_window(cx, doc)?;
    let rare = doc.ensure_rare(cx);
    if let Some(s) = rare.selection.get(cx) {
        return Some(s);
    }
    let s = Gc::new(
        cx,
        Selection {
            wrapper: WrapperSlot::new(),
            doc: Member::empty(),
            anchor: Member::empty(),
            focus: Member::empty(),
            range: Member::empty(),
            change_queued: GcCell::new(false),
            control: Member::empty(),
            control_state: GcCell::new((0, 0, 0)),
            control_anchor_end: GcCell::new(false),
            granularity: GcCell::new(Granularity::Character),
        },
    );
    s.doc.set(cx, Some(doc));
    rare.selection.set(cx, Some(s));
    Some(s)
}

/// Хук `Range`: диапазон выделения изменён методом `setStart`/`setEnd`/`collapse`/
/// `selectNode`/`selectNodeContents` (Blink `RangeUpdateScope`). `old_doc` — документ
/// диапазона до правки; `start_only` — `Some(true)` для `setStart*`, `Some(false)` для
/// `setEnd*` (Blink `UpdateSelectionBehavior`).
pub(crate) fn range_updated<'s>(
    cx: &mut Scope<'s, '_>,
    range: Gc<'s, Range>,
    old_doc: Option<Gc<'s, Node>>,
    start_only: Option<bool>,
) {
    if !range.selected.get(cx) {
        return;
    }
    let Some(old_doc) = old_doc else { return };
    let Some(sel) = old_doc.rare(cx).and_then(|r| r.selection.get(cx)) else {
        return;
    };
    if live_window(cx, old_doc).is_none() {
        return;
    }
    // Blink `Range::RemoveFromSelectionIfInDifferentRoot`.
    let moved = range.owner_document(cx).is_none_or(|d| !Gc::ptr_eq(d, old_doc));
    if moved || !range.is_connected(cx) {
        sel.clear(cx);
        sel.cache(cx, None);
        return;
    }
    // Blink `Range::UpdateSelectionIfAddedToSelection`.
    let (sn, so, en, eo) = range.bounds(cx);
    let (mut start, mut end) = ((sn, so), (en, eo));
    if let Some((a, f)) = sel.points(cx) {
        let a_first = bp_cmp(cx, a, f) <= 0;
        let (s0, e0) = if a_first { (a, f) } else { (f, a) };
        match start_only {
            Some(true) => end = e0,
            Some(false) => start = s0,
            None => {}
        }
    }
    sel.set(cx, start, end);
    sel.cache(cx, Some(range));
}

/// Снятие кадра документа (Blink `FrameSelection::ContextDestroyed` →
/// `SelectionEditor::ContextDestroyed`): выделение сбрасывается без `selectionchange`.
pub(crate) fn context_destroyed<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) {
    let Some(sel) = doc.rare(cx).and_then(|r| r.selection.get(cx)) else {
        return;
    };
    sel.cache(cx, None);
    if let (Some(a), Some(f)) = (sel.anchor.get(cx), sel.focus.get(cx)) {
        Range::unregister(a, cx);
        Range::unregister(f, cx);
    }
    sel.anchor.set(cx, None);
    sel.focus.set(cx, None);
}

/// Точки `(anchor, focus)` выделения документа для правки пользователем (`rich_edit.rs`);
/// `None` — выделения нет.
pub(crate) fn points_of<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<(Pt<'s>, Pt<'s>)> {
    doc.rare(cx)?.selection.get(cx)?.points(cx)
}

/// Выделение по итогу правки или фокуса (Blink `FrameSelection::SetSelection` редактора):
/// новые точки, `selectionchange` при изменении.
pub(crate) fn set_points<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, anchor: Pt<'s>, focus: Pt<'s>) {
    if let Some(sel) = of_document(cx, doc) {
        let (s, e) = if bp_cmp(cx, anchor, focus) <= 0 { (anchor, focus) } else { (focus, anchor) };
        let range = sel.new_range(cx, s, e);
        sel.update(cx, anchor, focus, range);
    }
}

/// Выделение мышью (Blink `SelectionController::SetNonDirectionalSelectionIfNeeded`): от
/// `anchor` до `focus` — точки документа или, в поле `field`, смещения его значения.
pub(crate) fn set_user<'s>(
    cx: &mut Scope<'s, '_>,
    doc: Gc<'s, Node>,
    field: Option<Gc<'s, Node>>,
    anchor: Pt<'s>,
    focus: Pt<'s>,
    granularity: Granularity,
) {
    let Some(sel) = of_document(cx, doc) else { return };
    match field {
        Some(el) => {
            let (a, f) = (anchor.1, focus.1);
            let dir = match a.cmp(&f) {
                std::cmp::Ordering::Equal => 0,
                std::cmp::Ordering::Less => 1,
                std::cmp::Ordering::Greater => 2,
            };
            crate::text_edit::set_selection(cx, el, a.min(f), a.max(f), dir);
            sel.control_anchor_end.set(cx, f < a);
        }
        None => {
            let (s, e) = if bp_cmp(cx, anchor, focus) <= 0 { (anchor, focus) } else { (focus, anchor) };
            let range = sel.new_range(cx, s, e);
            sel.update(cx, anchor, focus, range);
        }
    }
    sel.granularity.set(cx, granularity);
}

/// Гранулярность выделения документа.
pub(crate) fn granularity_of<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Granularity {
    match doc.rare(cx).and_then(|r| r.selection.get(cx)) {
        Some(sel) => sel.granularity.get(cx),
        None => Granularity::Character,
    }
}

/// Поле, во внутреннем редакторе которого выделение кадра, и лежит ли anchor в конце выделения.
pub(crate) fn control_in<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<(Gc<'s, Node>, bool)> {
    let sel = doc.rare(cx)?.selection.get(cx)?;
    let el = sel.control_of(cx)?;
    root_of(cx, el).is_document().then(|| (el, sel.control_anchor_end.get(cx)))
}

/// Снятие выделения пользователем (Blink `FrameSelection::Clear`): `selectionchange`, если
/// выделение было.
pub(crate) fn clear_points<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) {
    if let Some(sel) = of_document(cx, doc) {
        sel.clear(cx);
    }
}

/// Выделение кадра установлено во внутреннем редакторе текстового элемента управления `el`
/// (фокус, правка, движение каретки, мышь): страница видит точки (родитель, индекс поля) —
/// Blink `DOMSelection::ShadowAdjustedNode`/`ShadowAdjustedOffset`; `selectionchange` — у самого
/// поля (Blink `FrameSelection::DidSetSelectionDeprecated` с
/// `DispatchSelectionchangeEventPerElement`), не у документа; выделение прежнее — события нет
/// (Blink `FrameSelection::SetSelectionDeprecated`).
pub(crate) fn control_changed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    let Some(doc) = doc_of(cx, el) else { return };
    if !root_of(cx, el).is_document() {
        return;
    }
    let Some(sel) = of_document(cx, doc) else { return };
    crate::undo::close_typing(cx, doc);
    let Some(parent) = el.parent(cx) else { return };
    let p = (parent, crate::range::index_of(cx, el));
    let now = crate::text_edit::selection(cx, el);
    sel.granularity.set(cx, Granularity::Character);
    sel.control_anchor_end.set(cx, now.2 == 2);
    let same_control = sel.control.get(cx).is_some_and(|c| Gc::ptr_eq(c, el))
        && sel.points(cx).is_some_and(|(a, _)| Gc::ptr_eq(a.0, p.0) && a.1 == p.1);
    if same_control && sel.control_state.get(cx) == now {
        return;
    }
    sel.control_state.set(cx, now);
    sel.move_points(cx, p, p);
    let range = sel.new_range(cx, p, p);
    sel.cache(cx, Some(range));
    sel.control.set(cx, Some(el));
    crate::forms::schedule_selectionchange(cx, el);
    crate::mouse_select::selection_changed(cx, doc);
}

/// Хук правки текста: точки выделения сдвинулись (Blink `DidFinishTextChange`).
pub(crate) fn text_changed<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) {
    if let Some(sel) = doc.rare(cx).and_then(|r| r.selection.get(cx)) {
        sel.queue_change(cx);
    }
}

impl Selection {
    fn document<'s>(&self, cx: &mut Scope<'s, '_>) -> Gc<'s, Node> {
        self.doc.get(cx).expect("документ выделения")
    }

    fn window<'s>(&self, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Window>> {
        let doc = self.document(cx);
        live_window(cx, doc)
    }

    fn cached<'s>(&self, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Range>> {
        self.range.get(cx)
    }

    /// `(anchor, focus)`; `None` — выделения нет.
    fn points<'s>(&self, cx: &mut Scope<'s, '_>) -> Option<(Pt<'s>, Pt<'s>)> {
        let a = self.anchor.get(cx)?;
        let f = self.focus.get(cx)?;
        Some((a.start_pt(cx), f.start_pt(cx)))
    }

    /// Blink `SelectionInDOMTree::IsAnchorFirst`.
    fn anchor_first(&self, cx: &mut Scope<'_, '_>) -> bool {
        match self.points(cx) {
            Some((a, f)) => bp_cmp(cx, a, f) <= 0,
            None => true,
        }
    }

    /// Blink `SelectionInDOMTree::IsCaret`.
    fn is_caret(&self, cx: &mut Scope<'_, '_>) -> bool {
        self.points(cx).is_some_and(|((an, ao), (fn_, fo))| Gc::ptr_eq(an, fn_) && ao == fo)
    }

    /// Blink `FrameSelection::SetSelection` (`SetSelectionDeprecated` +
    /// `DidSetSelectionDeprecated`): новые точки; `selectionchange`, если выделение
    /// изменилось. Направленность (`is_directional_`) не хранится: на Windows и Linux выделение всегда
    /// направленное (`EditingBehavior::ShouldConsiderSelectionAsDirectional`).
    fn set<'s>(&self, cx: &mut Scope<'s, '_>, anchor: Pt<'s>, focus: Pt<'s>) {
        let same = |x: Pt<'s>, y: Pt<'s>| Gc::ptr_eq(x.0, y.0) && x.1 == y.1;
        self.granularity.set(cx, Granularity::Character);
        // Blink `SetSelectionOptions::ShouldCloseTyping`: и при прежнем выделении.
        let doc = self.document(cx);
        crate::undo::close_typing(cx, doc);
        let left_control = self.control.get(cx).is_some();
        self.control.set(cx, None);
        let changed = left_control || self.points(cx).is_none_or(|(a, f)| !same(a, anchor) || !same(f, focus));
        if !changed {
            return;
        }
        self.move_points(cx, anchor, focus);
        self.queue_change(cx);
        crate::mouse_select::selection_changed(cx, doc);
    }

    /// Точки `anchor`/`focus` (внутренние живые диапазоны); кэш диапазона сброшен.
    fn move_points<'s>(&self, cx: &mut Scope<'s, '_>, anchor: Pt<'s>, focus: Pt<'s>) {
        self.cache(cx, None);
        match (self.anchor.get(cx), self.focus.get(cx)) {
            (Some(a), Some(f)) => {
                a.move_to(cx, anchor.0, anchor.1);
                f.move_to(cx, focus.0, focus.1);
            }
            _ => {
                let a = Range::point(cx, anchor.0, anchor.1);
                let f = Range::point(cx, focus.0, focus.1);
                self.anchor.set(cx, Some(a));
                self.focus.set(cx, Some(f));
            }
        }
    }

    /// Поле, в котором выделение кадра (см. [`control_changed`]).
    fn control_of<'s>(&self, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        self.control.get(cx)
    }

    /// Blink `FrameSelection::Clear`.
    fn clear(&self, cx: &mut Scope<'_, '_>) {
        self.control.set(cx, None);
        if let (Some(a), Some(f)) = (self.anchor.get(cx), self.focus.get(cx)) {
            self.cache(cx, None);
            Range::unregister(a, cx);
            Range::unregister(f, cx);
            self.anchor.set(cx, None);
            self.focus.set(cx, None);
            self.queue_change(cx);
            let doc = self.document(cx);
            crate::mouse_select::selection_changed(cx, doc);
        }
        self.granularity.set(cx, Granularity::Character);
    }

    /// Blink `FrameSelection::CacheRangeOfDocument` / `ClearDocumentCachedRange`.
    fn cache<'s>(&self, cx: &mut Scope<'s, '_>, range: Option<Gc<'s, Range>>) {
        if let Some(old) = self.range.get(cx) {
            old.selected.set(cx, false);
        }
        if let Some(r) = range {
            r.selected.set(cx, true);
        }
        self.range.set(cx, range);
    }

    /// Blink `DOMSelection::UpdateFrameSelection`.
    fn update<'s>(&self, cx: &mut Scope<'s, '_>, anchor: Pt<'s>, focus: Pt<'s>, range: Gc<'s, Range>) {
        self.set(cx, anchor, focus);
        self.cache(cx, Some(range));
    }

    /// Blink `Document::ScheduleSelectionchangeEvent` (схлопывание до рассылки).
    fn queue_change(&self, cx: &mut Scope<'_, '_>) {
        if self.change_queued.get(cx) {
            return;
        }
        self.change_queued.set(cx, true);
        let doc = self.document(cx);
        let target = Root::new(doc);
        // Blink ставит событие источником `kMiscPlatformAPI`; он делит очередь с
        // `kDOMManipulation` (`DeferrableTaskQueueTraits`).
        post_task(cx, TaskSource::DomManipulation, move |cx| {
            let doc = target.get(cx);
            if let Some(sel) = doc.rare(cx).and_then(|r| r.selection.get(cx)) {
                sel.change_queued.set(cx, false);
            }
            crate::events::fire(cx, crate::events::Target::Node(doc), "selectionchange", false);
            Ok(())
        });
    }

    /// Blink `DOMSelection::IsValidForPosition`: узел этого документа и подключён.
    fn valid_for_position<'s>(&self, cx: &mut Scope<'s, '_>, node: Gc<'s, Node>) -> bool {
        let doc = self.document(cx);
        doc_of(cx, node).is_some_and(|d| Gc::ptr_eq(d, doc)) && root_of(cx, node).is_document()
    }

    /// Новый живой диапазон документа выделения `(s)`–`(e)` (`s` не после `e`).
    fn new_range<'s>(&self, cx: &mut Scope<'s, '_>, s: Pt<'s>, e: Pt<'s>) -> Gc<'s, Range> {
        let r = Range::live(cx, s.0, s.1);
        let _ = Range::set_end(r, cx, e.0, e.1);
        r
    }

    /// Граница диапазона выделения: якорь (`true`) или фокус.
    /// Blink `DOMSelection::anchorNode` и др. идут через `rangeCount`: без кадра — `null`/0.
    fn end_of<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, anchor: bool) -> Option<Pt<'s>> {
        this.window(cx)?;
        let r = this.cached(cx)?;
        let (sn, so, en, eo) = r.bounds(cx);
        let at_start = anchor == this.anchor_first(cx);
        Some(if at_start { (sn, so) } else { (en, eo) })
    }
}

impl SelectionMethods<Dom> for Selection {
    fn anchor_node<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        Self::end_of(this, cx, true).map(|p| p.0)
    }

    fn anchor_offset<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        Self::end_of(this, cx, true).map_or(0, |p| p.1)
    }

    fn focus_node<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        Self::end_of(this, cx, false).map(|p| p.0)
    }

    fn focus_offset<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        Self::end_of(this, cx, false).map_or(0, |p| p.1)
    }

    fn base_node<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        Self::anchor_node(this, cx)
    }

    fn base_offset<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        Self::anchor_offset(this, cx)
    }

    fn extent_node<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        Self::focus_node(this, cx)
    }

    fn extent_offset<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        Self::focus_offset(this, cx)
    }

    fn is_collapsed<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        if this.window(cx).is_none() {
            return true;
        }
        this.cached(cx).is_none_or(|r| Range::collapsed(r, cx))
    }

    fn range_count<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        u32::from(this.window(cx).is_some() && this.cached(cx).is_some())
    }

    fn type_<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        if this.window(cx).is_none() {
            return String::new();
        }
        if Self::range_count(this, cx) == 0 {
            "None"
        } else if this.is_caret(cx) {
            "Caret"
        } else {
            "Range"
        }
        .into()
    }

    /// Blink `DOMSelection::direction` (`SelectionCollapsedDirectionNone`: у каретки — `none`).
    fn direction<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        if this.window(cx).is_none() || this.is_caret(cx) || this.points(cx).is_none() {
            return "none".into();
        }
        if this.anchor_first(cx) { "forward" } else { "backward" }.into()
    }

    fn get_range_at<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Fallible<Gc<'s, Range>> {
        match this.cached(cx).filter(|_| index < Self::range_count(this, cx)) {
            Some(r) => Ok(r),
            None => Err(crate::node::dom_err("IndexSizeError", format!("{index} is not a valid index."))),
        }
    }

    fn add_range<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, range: Gc<'s, Range>) {
        if this.window(cx).is_none() {
            return;
        }
        let doc = this.document(cx);
        if range.owner_document(cx).is_none_or(|d| !Gc::ptr_eq(d, doc)) || !range.is_connected(cx) {
            return;
        }
        if Self::range_count(this, cx) == 0 {
            let (sn, so, en, eo) = range.bounds(cx);
            this.update(cx, (sn, so), (en, eo), range);
        }
    }

    /// Blink `SelectionRemoveRangeNotFoundError`: чужой диапазон — `NotFoundError`.
    fn remove_range<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, range: Gc<'s, Range>) -> Fallible<()> {
        if this.window(cx).is_some() && this.cached(cx).is_some_and(|r| Gc::ptr_eq(r, range)) {
            this.clear(cx);
            return Ok(());
        }
        Err(crate::node::dom_err("NotFoundError", "Range not found."))
    }

    fn remove_all_ranges<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        if this.window(cx).is_some() {
            this.clear(cx);
        }
    }

    fn empty<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        Self::remove_all_ranges(this, cx);
    }

    fn collapse<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, node: Option<Gc<'s, Node>>, offset: u32) -> Fallible<()> {
        if this.window(cx).is_none() {
            return Ok(());
        }
        let Some(node) = node else {
            this.clear(cx);
            return Ok(());
        };
        crate::range::check_node(&node)?;
        check_offset(cx, node, offset)?;
        if !this.valid_for_position(cx, node) {
            return Ok(());
        }
        let r = this.new_range(cx, (node, offset), (node, offset));
        this.update(cx, (node, offset), (node, offset), r);
        Ok(())
    }

    fn set_position<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        node: Option<Gc<'s, Node>>,
        offset: u32,
    ) -> Fallible<()> {
        Self::collapse(this, cx, node, offset)
    }

    fn collapse_to_start<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<()> {
        collapse_to(this, cx, true)
    }

    fn collapse_to_end<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<()> {
        collapse_to(this, cx, false)
    }

    fn extend<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, node: Gc<'s, Node>, offset: u32) -> Fallible<()> {
        if this.window(cx).is_none() || !this.valid_for_position(cx, node) {
            return Ok(());
        }
        if Self::range_count(this, cx) == 0 {
            return Err(crate::node::dom_err(
                "InvalidStateError",
                "This Selection object doesn't have any Ranges.",
            ));
        }
        crate::range::check_node(&node)?;
        check_offset(cx, node, offset)?;
        let Some((old_anchor, _)) = this.points(cx) else {
            return Ok(());
        };
        let new_focus = (node, offset);
        this.cache(cx, None);
        let r = if !Gc::ptr_eq(root_of(cx, old_anchor.0), root_of(cx, node)) {
            this.new_range(cx, new_focus, new_focus)
        } else if bp_cmp(cx, old_anchor, new_focus) <= 0 {
            this.new_range(cx, old_anchor, new_focus)
        } else {
            this.new_range(cx, new_focus, old_anchor)
        };
        let anchor = if Range::collapsed(r, cx) { new_focus } else { old_anchor };
        this.update(cx, anchor, new_focus, r);
        Ok(())
    }

    fn set_base_and_extent<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        base_node: Option<Gc<'s, Node>>,
        base_offset: u32,
        extent_node: Option<Gc<'s, Node>>,
        extent_offset: u32,
    ) -> Fallible<()> {
        if this.window(cx).is_none() {
            return Ok(());
        }
        // Blink без `SelectionSetBaseAndExtentNonNullNode` (не stable): `null` — сброс.
        let Some(base) = base_node else {
            this.clear(cx);
            return Ok(());
        };
        let extent_offset = if extent_node.is_some() { extent_offset } else { 0 };
        crate::range::check_node(&base)?;
        check_offset(cx, base, base_offset)?;
        if let Some(e) = extent_node {
            crate::range::check_node(&e)?;
            check_offset(cx, e, extent_offset)?;
        }
        if !this.valid_for_position(cx, base) || extent_node.is_some_and(|e| !this.valid_for_position(cx, e)) {
            return Ok(());
        }
        this.cache(cx, None);
        let b = (base, base_offset);
        let (r, focus) = match extent_node {
            None => (this.new_range(cx, b, b), b),
            Some(e) => {
                let e = (e, extent_offset);
                if bp_cmp(cx, b, e) < 0 {
                    (this.new_range(cx, b, e), e)
                } else {
                    (this.new_range(cx, e, b), e)
                }
            }
        };
        this.update(cx, b, focus, r);
        Ok(())
    }

    fn select_all_children<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, node: Gc<'s, Node>) -> Fallible<()> {
        let n = if node.is_char_data() || matches!(node.kind, crate::node::NodeKind::Doctype { .. }) {
            // Blink `CountChildren`: у символьных данных и doctype детей нет.
            0
        } else {
            node_len(cx, node)
        };
        Self::set_base_and_extent(this, cx, Some(node), 0, Some(node), n)
    }

    fn delete_from_document<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        if this.window(cx).is_none() {
            return;
        }
        if let Some(r) = this.cached(cx) {
            let _ = Range::delete_contents(r, cx);
        }
    }

    fn contains_node<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, node: Gc<'s, Node>, allow_partial: bool) -> bool {
        if this.window(cx).is_none() {
            return false;
        }
        let doc = this.document(cx);
        if doc_of(cx, node).is_none_or(|d| !Gc::ptr_eq(d, doc)) {
            return false;
        }
        let Some(r) = this.cached(cx) else { return false };
        let Some(parent) = node.parent(cx) else { return false };
        let (sn, so, en, eo) = r.bounds(cx);
        if !Gc::ptr_eq(root_of(cx, parent), root_of(cx, sn)) {
            return false;
        }
        let i = crate::range::index_of(cx, node);
        if bp_cmp(cx, (parent, i), (sn, so)) >= 0 && bp_cmp(cx, (parent, i + 1), (en, eo)) <= 0 {
            return true;
        }
        if bp_cmp(cx, (parent, i), (en, eo)) > 0 || bp_cmp(cx, (parent, i + 1), (sn, so)) < 0 {
            return false;
        }
        allow_partial || node.is_text()
    }

    /// Текст видимого выделения (Blink `PlainText` по `TextIterator`).
    fn to_string<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        // Выделение во внутреннем редакторе поля: его выделенный текст (`PlainText` по
        // теневому дереву агента).
        if this.window(cx).is_some()
            && let Some(el) = this.control_of(cx)
        {
            let (s, e, _) = crate::text_edit::selection(cx, el);
            let v: Vec<u16> = crate::text_edit::editor_text(cx, el).encode_utf16().collect();
            return String::from_utf16_lossy(&v[s as usize..e as usize]);
        }
        match this.cached(cx).filter(|_| this.window(cx).is_some()) {
            Some(r) => {
                let (sn, so, en, eo) = r.bounds(cx);
                crate::inner_text::text_iterator::selected_text(cx, (sn, so), (en, eo))
            }
            None => String::new(),
        }
    }
}

/// Blink `collapseToStart`/`collapseToEnd`.
fn collapse_to<'s>(this: Gc<'s, Selection>, cx: &mut Scope<'s, '_>, to_start: bool) -> Fallible<()> {
    if this.window(cx).is_none() {
        return Ok(());
    }
    let Some(cur) = this.cached(cx).filter(|_| Selection::range_count(this, cx) > 0) else {
        return Err(crate::node::dom_err("InvalidStateError", "there is no selection."));
    };
    let r = Range::clone_range(cur, cx);
    Range::collapse(r, cx, to_start);
    let p = r.start_pt(cx);
    this.update(cx, p, p, r);
    Ok(())
}
