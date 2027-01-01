//! Кадр (ADR 042 п. 2): колбэки `requestAnimationFrame` и очередь событий кадра окна,
//! шаг HTML «update the rendering» (event loop processing model) по документам дерева кадров.
//! Время кадра и заказ — у цикла событий (`event_loop::request_frame`); тело кадра зовёт
//! [`update_the_rendering`].

use crate::events::{Event, Target};
use crate::node_offsets::{List, NodeOffsets};
use crate::{Node, Window};
use decided::Edit;
use std::time::Duration;
use untra_js::event_loop;
use untra_js::{Gc, GcCell, JsFunction, JsValue, Member, MemberVec, Root, Scope, Trace, TracedRef};
use untra_layout::ScrollOffset;

mod counts;
pub(crate) mod decided;

/// Колбэки кадра и события кадра документа окна (Blink `ScriptedAnimationController`
/// с `FrameRequestCallbackCollection`): создаётся первым `requestAnimationFrame` или событием
/// кадра; новый документ окна — новый объект.
#[derive(Trace)]
pub(crate) struct AnimationFrames {
    /// HTML «map of animation frame callbacks»: записи в порядке регистрации (номера растут).
    callbacks: MemberVec<FrameCallback>,
    /// Номер последней регистрации (Blink `next_callback_id_`, с 1, не переиспользуются).
    #[no_trace]
    last: GcCell<u64>,
    /// События кадра с целью (Blink `event_queue_`): пара (цель, тип) — не больше одной
    /// (`EnqueuePerFrameEvent`).
    events: MemberVec<Event>,
    /// Прижатые раскладкой узлы и смещения, о которых страница знает: `scroll` и `scrollend` ставит
    /// обновление отрисовки (Blink `SetNeedsEnqueueDeferredScrollEvent`, `last_committed_scroll_offset_`).
    clamped: NodeOffsets,
    /// Наблюдатели размеров окна в порядке создания (Blink `ResizeObserverController::observers_`,
    /// слабые ячейки).
    pub(crate) resize_observers: MemberVec<crate::resize_observer::ObserverSlot>,
    /// Состояние цикла наблюдателей размеров: минимальная глубина прохода и «ошибка цикла уже
    /// отправлена» (Blink `min_depth_`, `loop_limit_error_dispatched_`).
    #[no_trace]
    pub(crate) resize_state: GcCell<(usize, bool)>,
    /// Наблюдатели пересечений с явным корнем в документе окна и с неявным корнем, чьи цели в
    /// документе окна, в порядке первого `observe` (Blink `IntersectionObserverController`:
    /// `tracked_explicit_root_observers_`, `tracked_implicit_root_observations_`).
    pub(crate) io_explicit: MemberVec<crate::intersection_observer::ObserverSlot>,
    pub(crate) io_implicit: MemberVec<crate::intersection_observer::ObserverSlot>,
    /// Наблюдатели окна с записями к доставке (Blink `pending_intersection_observers_`).
    pub(crate) io_pending: MemberVec<crate::IntersectionObserver>,
    /// Наблюдатель отложенной загрузки корневого документа (Blink
    /// `Document::lazy_load_media_observer_`), создаётся первым наблюдением.
    pub(crate) lazy_media: Member<crate::IntersectionObserver>,
    /// Блокировщики отрисовки документа и её начало ([`crate::render_blocking`]).
    pub(crate) blocking: crate::render_blocking::Blockers,
    /// Часы анимаций страницы (только у корня дерева кадров; `animation/timeline.rs`).
    #[no_trace]
    pub(crate) clock: GcCell<crate::animation::timeline::Clock>,
}

/// Ход кадра для заказов из него ([`order`]).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Serving {
    /// Кадра нет или его стиль и раскладка уже позади.
    No,
    Clean,
    /// Документы менялись после отметки `Clean`.
    Changed,
}

/// Наблюдения размеров и пересечений элемента (Blink `Element::ResizeObserverData`,
/// `ElementIntersectionObserverData`): элемент держит их сильно, наблюдение — своего
/// наблюдателя.
#[derive(Trace)]
pub(crate) struct ElementObservers {
    pub(crate) resize: MemberVec<crate::resize_observer::ResizeObservation>,
    pub(crate) intersection: MemberVec<crate::intersection_observer::IntersectionObservation>,
}

/// Наблюдения элемента `el`; создаются при первом обращении.
pub(crate) fn element_observers<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Gc<'s, ElementObservers> {
    let rare = el.ensure_rare(cx);
    if let Some(o) = rare.layout_observers.get(cx) {
        return o;
    }
    let o = Gc::new(cx, ElementObservers { resize: MemberVec::new(), intersection: MemberVec::new() });
    rare.layout_observers.set(cx, Some(o));
    o
}

/// Наблюдения элемента `el`, если они заводились.
pub(crate) fn element_observers_opt<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Gc<'s, ElementObservers>> {
    el.rare(cx)?.layout_observers.get(cx)
}

/// Окно корня дерева кадров документа `doc` (Blink `LocalFrame::LocalFrameRoot`); у документа
/// без окна — нет.
pub(crate) fn frame_root<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<Gc<'s, Window>> {
    let mut w = crate::node::window_of(cx, doc)?;
    while let Some(p) = w.parent_window(cx) {
        w = p;
    }
    Some(w)
}

/// Новое наблюдение размеров или пересечений: кадр для первой записи (Blink `observe` →
/// `ScheduleAnimation`).
pub(crate) fn observation_added(cx: &mut Scope<'_, '_>) {
    event_loop::request_frame(cx);
}

/// Стиль или раскладка документа `doc` могли смениться: кадр, если отрисовка документа и всех
/// документов над ним начата ([`crate::render_blocking::begun`]; иначе кадр закажет её начало), как Blink
/// `LocalFrameView::ScheduleAnimation` из `Document::ScheduleLayoutTreeUpdate`. Правку внутри кадра до
/// конца шага наблюдателей размеров применяет он сам (`PageAnimator::ScheduleVisualUpdate` при
/// `servicing_animations_` ничего не заказывает). Кадр, который шаг пропускает, не заказывает ничего (Blink
/// `View::CanThrottleRendering`): стиль он догонит, когда станет виден.
pub(crate) fn order<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) {
    let Some(w) = crate::node::window_of(cx, doc) else { return };
    decided::visible(w);
    let mut top = w;
    loop {
        if top.is_closed(cx) || !crate::render_blocking::begun(cx, top) {
            return;
        }
        match top.parent_window(cx) {
            Some(p) => top = p,
            None => break,
        }
    }
    if crate::frame_view::throttled(cx, w) {
        return;
    }
    if top.serving.get(cx) != Serving::No {
        top.serving.set(cx, Serving::Changed);
        return;
    }
    event_loop::request_frame(cx);
}

/// Документ, где показан узел `n` (у теневого корня — его хозяин): последний проход стиля дал узлу стиль
/// вне `display: none` ([`Node::displayed`]), и узел в документе. Иначе правка у него и среди его
/// детей ничего не меняет (Blink `Node::ShouldSkipMarkingStyleDirty`: у родителя нет стиля); у узла,
/// которого проход ещё не видел, кадр уже заказан его вставкой. Стили не считает; дерево и его
/// версия согласованы.
fn shown<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    if n.is_document() {
        return Some(n);
    }
    let styled = crate::shadow::host_of(cx, n).unwrap_or(n);
    if styled.displayed.get(cx) { connected(cx, n) } else { None }
}

/// Документ узла `n`, если узел подключён.
fn connected<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let root = crate::shadow::including_root(cx, n);
    root.is_document().then_some(root)
}

/// [`shown`] родителя элемента `el` по плоскому дереву: сам `display: none` правка может снять.
fn shown_above<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    if el.is_shadow_root() {
        return shown(cx, el);
    }
    let p = crate::flat_tree::parent(cx, el)?;
    shown(cx, p)
}

/// Кадр, если узел `n` показан.
fn order_at<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) {
    if let Some(doc) = shown(cx, n) {
        order(cx, doc);
    }
}

/// Вставка или снятие `child` у `parent` — до правки дерева: кадр, если родитель показан, а у
/// ребёнка бывает стиль или бокс (элемент, текст). В невидимом родителе (`head`) на документ
/// действуют только таблицы, `base` и `meta` поддерева. О самой правке решено, когда она записана
/// (`node::bump_structure`).
pub(crate) fn child_changed<'s>(cx: &mut Scope<'s, '_>, parent: Gc<'s, Node>, child: Gc<'s, Node>) {
    if !child.is_element() && !child.is_text() {
        return;
    }
    if let Some(doc) = shown(cx, parent) {
        return order(cx, doc);
    }
    let mut acts = crate::cssom_sheets::is_style(&parent) || child.is_element() && crate::style::acts_on_document(cx, child);
    let mut cur = if acts || child.is_text() { None } else { crate::shadow::next_including(cx, child, child) };
    if !acts && cur.is_none() {
        return;
    }
    let Some(doc) = connected(cx, parent) else { return };
    while let Some(n) = cur.filter(|_| !acts) {
        acts = crate::style::acts_on_document(cx, n);
        cur = crate::shadow::next_including(cx, n, child);
    }
    if acts {
        order(cx, doc);
    }
}

/// Сменился текст ребёнка `parent`: кадр, если родитель показан или это текст таблицы `<style>`.
pub(crate) fn text_changed<'s>(cx: &mut Scope<'s, '_>, parent: Gc<'s, Node>, edit: Edit) {
    edit.decided();
    let doc = if crate::cssom_sheets::is_style(&parent) { connected(cx, parent) } else { shown(cx, parent) };
    if let Some(doc) = doc {
        order(cx, doc);
    }
}

/// Картинка `key` документа `doc` пришла или не загрузилась: кадр, если показан элемент, у которого
/// её брала раскладка ([`crate::style::image_used`]).
pub(crate) fn image_arrived<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, key: &str) {
    if crate::style::image_used(cx, doc, key, |cx, el| shown(cx, el).is_some_and(|d| Gc::ptr_eq(d, doc))) {
        order(cx, doc);
    }
}

/// Изображение элемента `el` пришло или не загрузилось: кадр, если элемент показан (Blink
/// `LayoutImage::ImageChanged`, `LayoutObject::ImageNotifyFinished`: раскладка или отрисовка бокса).
pub(crate) fn image_changed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    order_at(cx, el);
}

/// Сменилось плоское дерево под хозяином `host` (корень, назначение слотам): кадр, если он показан.
pub(crate) fn host_changed<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>, edit: Edit) {
    edit.decided();
    order_at(cx, host);
}

/// Атрибут `name` элемента `el` сменился с `old` на нынешний (уже записан): кадр, если предки `el`
/// показаны, а стиль или раскладка от атрибута зависят ([`crate::style::attr_matters`]). То же
/// значение ничего не меняет.
pub(crate) fn attr_changed<'s>(
    cx: &mut Scope<'s, '_>,
    el: Gc<'s, Node>,
    name: &html5ever::QualName,
    old: Option<&str>,
    edit: Edit,
) {
    edit.decided();
    let same = el.with_attrs(cx, |a| a.iter().find(|x| crate::node::same_name(&x.name, name)).map(|x| x.value.as_str()) == old);
    if same {
        return;
    }
    if name.ns == html5ever::ns!() {
        // Назначение слоту: плоское дерево хозяина, где сам `el` может быть вне дерева.
        let host = match &*name.local {
            "slot" => el.parent(cx).filter(|p| crate::shadow::root_at(cx, *p).is_some()),
            "name" if el.is_html_element("slot") => {
                let root = crate::node::root_of(cx, el);
                crate::shadow::host_of(cx, root)
            }
            _ => None,
        };
        if let Some(host) = host {
            return order_at(cx, host);
        }
    }
    if let Some(doc) = shown_above(cx, el) {
        if crate::style::attr_matters(cx, doc, el, name, old) {
            order(cx, doc);
        }
    } else if crate::style::attr_acts_on_document(cx, el, name, old)
        && let Some(doc) = connected(cx, el)
    {
        order(cx, doc);
    }
}

/// В набор документа `doc` входит таблица `sheet`.
pub(crate) fn sheet_added<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, sheet: &std::sync::Arc<crate::sheets::Parsed>) {
    crate::style::keyframes_added(cx, doc, sheet);
    order(cx, doc);
}

/// Таблицы документа `doc` сменились без правки дерева (CSSOM): новый набор
/// ([`crate::style::sheets_changed`]) и кадр.
pub(crate) fn sheets_changed<'s>(cx: &mut Scope<'s, '_>, doc: Option<Gc<'s, Node>>) {
    let edit = crate::style::sheets_changed();
    match doc {
        Some(d) => set_changed(cx, d, edit),
        None => edit.silent("таблицы нет ни в одном документе"),
    }
}

/// Набор таблиц документа `doc` будет другим: кадр.
pub(crate) fn set_changed<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, edit: Edit) {
    edit.decided();
    order(cx, doc);
}

/// Выборка анимаций элемента `el` другая: последняя раскладка картинку больше не показывает, если предки
/// `el` показаны. Кадр здесь не заказан: его заказывает таймлайн (`animation::timeline`). Выборка, сменившаяся
/// только ходом времени, сюда не приходит: до кадра показана фаза последнего.
pub(crate) fn animation_changed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, edit: Edit) {
    edit.decided();
    if let Some(w) = shown_above(cx, el).and_then(|doc| crate::node::window_of(cx, doc)) {
        decided::visible(w);
    }
}

/// Смена фокуса, указателя или клавиши в документе `doc` ([`crate::style::pseudo_state_changed`]) и
/// кадр. Есть ли у сменившегося элемента правила с `:hover`, `:focus` или `:active`, здесь не известно
/// (ADR 142, долги).
pub(crate) fn pseudo_state_changed<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) {
    crate::style::pseudo_state_changed().decided();
    order(cx, doc);
}

/// Другие элементы документа окна `w` под указателем или нажаты: кадр заказан и у окна, чья отрисовка не
/// начата или пропускается (Blink `Document::UpdateHoverActiveState`).
pub(crate) fn pointed_changed(cx: &mut Scope<'_, '_>, w: Gc<'_, Window>) {
    crate::style::pseudo_state_changed().decided();
    decided::visible(w);
    event_loop::request_frame(cx);
}

/// Сменилось состояние элемента `el` без правки дерева (значение поля, верхний слой, `:state()`), от
/// которого зависят и бокс, и стиль: кадр, если предки `el` показаны.
pub(crate) fn element_state_changed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, edit: Edit) {
    edit.decided();
    if let Some(doc) = shown_above(cx, el) {
        order(cx, doc);
    }
}

/// Сменились псевдоклассы `states` элемента `el`, действующие только через селекторы: кадр, если
/// предки `el` показаны и состояние есть в правилах.
pub(crate) fn pseudo_class_changed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, states: &[untra_style::DomState], edit: Edit) {
    edit.decided();
    if let Some(doc) = shown_above(cx, el)
        && crate::style::states_matter(cx, doc, states)
    {
        order(cx, doc);
    }
}

/// Элемент `el` перешёл в другой документ (DOM «adopt», Blink `Element::DidMoveToNewDocument`):
/// пересечения с неявным корнем — в контроллер окна нового документа, наблюдениям — кадр.
pub(crate) fn adopted<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    let Some(data) = element_observers_opt(cx, el) else { return };
    let observed = !data.resize.is_empty(cx) || !data.intersection.is_empty(cx);
    crate::intersection_observer::adopted(cx, el, data);
    if observed {
        event_loop::request_frame(cx);
    }
}

/// Запись колбэка: номер регистрации и вид отметки (`webkitRequestAnimationFrame` —
/// псевдо-настенное время).
#[derive(Trace)]
struct FrameCallback {
    #[no_trace]
    seq: u64,
    #[no_trace]
    legacy: bool,
    callback: TracedRef,
}

impl FrameCallback {
    /// Номер для страницы (WebIDL `long`): у Blink — `int` со счётчиком с 1.
    fn id(&self) -> i32 {
        self.seq as i32
    }
}

impl AnimationFrames {
    fn new() -> Self {
        AnimationFrames {
            callbacks: MemberVec::new(),
            last: GcCell::new(0),
            events: MemberVec::new(),
            clamped: NodeOffsets::new(List::Clamped),
            resize_observers: MemberVec::new(),
            resize_state: GcCell::new((0, false)),
            io_explicit: MemberVec::new(),
            io_implicit: MemberVec::new(),
            io_pending: MemberVec::new(),
            lazy_media: Member::empty(),
            blocking: crate::render_blocking::Blockers::new(),
            clock: GcCell::new(crate::animation::timeline::Clock::new()),
        }
    }

    /// Есть работа для кадра (Blink `HasScheduledFrameTasks` в пределах среза).
    fn has_work(&self, cx: &Scope<'_, '_>) -> bool {
        !self.callbacks.is_empty(cx) || !self.events.is_empty(cx)
    }
}

/// Объект кадра окна; создаётся при первом обращении.
pub(crate) fn frames_of<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Gc<'s, AnimationFrames> {
    ensure(cx, w)
}

fn ensure<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Gc<'s, AnimationFrames> {
    if let Some(a) = w.animation_frames(cx) {
        return a;
    }
    let a = Gc::new(cx, AnimationFrames::new());
    w.set_animation_frames(cx, Some(a));
    crate::render_blocking::init(cx, w, a);
    a
}

/// HTML «AnimationFrameProvider»: `requestAnimationFrame` (`legacy` — `webkit…`). Снятый
/// кадр (контекста нет) — 0 без записи (Blink `ScriptedAnimationController::RegisterFrameCallback`);
/// иначе запись и заказ кадра у цикла.
pub(crate) fn request<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, f: JsFunction<'s>, legacy: bool) -> i32 {
    if w.is_closed(cx) {
        return 0;
    }
    let a = ensure(cx, w);
    let seq = a.last.get(cx) + 1;
    a.last.set(cx, seq);
    let entry = Gc::new(
        cx,
        FrameCallback {
            seq,
            legacy,
            callback: TracedRef::empty(),
        },
    );
    entry.callback.set(cx, Some(f.into()));
    a.callbacks.push(cx, entry);
    event_loop::request_frame(cx);
    entry.id()
}

/// `cancelAnimationFrame`: запись с номером уходит из списка — ожидающая и ещё не
/// вызванная в идущем кадре (HTML: обход берёт только существующие записи).
pub(crate) fn cancel<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, id: i32) {
    let Some(a) = w.animation_frames(cx) else { return };
    let mut i = 0;
    while let Some(e) = a.callbacks.get(cx, i) {
        if e.id() == id {
            a.callbacks.remove(cx, i);
            return;
        }
        i += 1;
    }
}

/// Снятый кадр: заказанные колбэки и события отбрасываются (ADR 042 п. 5).
pub(crate) fn discard<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    w.set_animation_frames(cx, None);
    crate::view_transition::context_destroyed(cx, w);
    crate::animation::timeline::context_destroyed(cx, w);
}

/// HTML «run the animation frame callbacks»: записи, существующие к началу (новые — в
/// следующий кадр), по порядку; каждая перед вызовом уходит из списка; исключение
/// сообщается и не прерывает обход; после каждого — контрольная точка микрозадач (стек JS
/// пуст). Снятый колбэком кадр прерывает обход (Blink `IsContextDestroyed`).
fn run_callbacks<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, now: f64, legacy_now: f64) {
    let Some(a) = w.animation_frames(cx) else { return };
    let last = a.last.get(cx);
    loop {
        if w.is_closed(cx) {
            break;
        }
        let Some(e) = a.callbacks.get(cx, 0) else { break };
        if e.seq > last {
            break;
        }
        a.callbacks.remove(cx, 0);
        let Some(f) = e.callback.get(cx).and_then(JsValue::as_function) else {
            continue;
        };
        let t = JsValue::number(cx, if e.legacy { legacy_now } else { now });
        let this = JsValue::undefined(cx);
        if let Err(exc) = f.call_caught(cx, this, &[t]) {
            event_loop::report_caught(cx, exc);
        }
    }
}

/// Шаг «update the rendering», по которому событие кадра рассылается (Blink
/// `PageAnimator::ServiceScriptedAnimations`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum EventStep {
    /// 8: «run the resize steps».
    Resize,
    /// 9: «run the scroll steps».
    Scroll,
    /// 10: «evaluate media queries and report changes» (`MediaQueryListEvent`).
    Media,
    /// 11: прочие события кадра («update animations and send events»).
    Other,
}

/// Шаг для события кадра (Blink — фильтры `ServiceScriptedAnimations`): `MediaQueryListEvent`
/// — по интерфейсу, прочие — по типу.
fn step_of(cx: &mut Scope<'_, '_>, e: &Event) -> EventStep {
    if e.kind() == crate::EventKind::MediaQueryList {
        return EventStep::Media;
    }
    e.type_with(cx, event_step)
}

/// Шаг для события кадра типа `type_` (`pagereveal` в срезе не ставится).
pub(crate) fn event_step(type_: &str) -> EventStep {
    match type_ {
        "resize" => EventStep::Resize,
        "scroll" | "scrollend" | "scrollsnapchange" | "scrollsnapchanging" => EventStep::Scroll,
        _ => EventStep::Other,
    }
}

/// Ставит событие кадра в очередь окна `w` с единственностью пары (цель, тип) и заказывает
/// кадр (Blink `EnqueuePerFrameEvent`). Снятый кадр — без события.
fn enqueue_event<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, target: Target<'s>, type_: &str, bubbles: bool) {
    enqueue_unique(cx, w, target, type_, None, |cx| Event::for_frame(cx, target, type_, bubbles));
}

/// Общая часть [`enqueue_event`]: событие `make` с целью `target` и типом `type_`. `before` — такое
/// же ищется только среди первых событий очереди (`None` — всех): дальше его заведомо нет.
fn enqueue_unique<'s>(
    cx: &mut Scope<'s, '_>,
    w: Gc<'s, Window>,
    target: Target<'s>,
    type_: &str,
    before: Option<usize>,
    make: impl FnOnce(&mut Scope<'s, '_>) -> Gc<'s, Event>,
) {
    if w.is_closed(cx) {
        return;
    }
    let a = ensure(cx, w);
    let mut i = 0;
    while let Some(e) = a.events.get(cx, i).filter(|_| before.is_none_or(|n| i < n)) {
        if e.raw_target(cx).is_some_and(|t| t.same(target)) && e.is_type(cx, type_) {
            return;
        }
        i += 1;
    }
    let e = make(cx);
    a.events.push(cx, e);
    event_loop::request_frame(cx);
}

/// `change` списка медиа-запроса окна `w` в шаге 10 следующего кадра (Blink
/// `MediaQueryMatcher::MediaFeaturesChanged` → `EnqueueUniqueAnimationFrameEvent`): одно на
/// кадр для списка.
pub(crate) fn enqueue_media_query_change<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, list: Gc<'s, crate::MediaQueryList>) {
    enqueue_unique(cx, w, Target::Mql(list), "change", None, |cx| Event::for_media_query_list(cx, list));
}

/// Событие анимации в следующем кадре (Blink `Document::EnqueueAnimationEvent`): без
/// единственности пары (цель, тип).
pub(crate) fn enqueue_animation_event<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, e: Gc<'s, Event>) {
    if w.is_closed(cx) {
        return;
    }
    ensure(cx, w).events.push(cx, e);
    event_loop::request_frame(cx);
}

/// `select` текстового поля в следующем кадре (Blink `TextControlElement::ScheduleSelectEvent`
/// → `Document::EnqueueAnimationFrameEvent`): доверенное, всплывает, не отменяется; без
/// единственности пары (цель, тип) — каждый вызов ставит своё событие. Окно — документа узла
/// (и у неподключённого); документа без окна — без события.
pub(crate) fn enqueue_select_event<'s>(cx: &mut Scope<'s, '_>, target: Gc<'s, Node>) {
    let Some(w) = Node::owner_document(target, cx).and_then(|d| crate::node::window_of(cx, d)) else { return };
    if w.is_closed(cx) {
        return;
    }
    let e = Event::for_frame(cx, Target::Node(target), "select", true);
    let a = ensure(cx, w);
    a.events.push(cx, e);
    event_loop::request_frame(cx);
}

/// `resize` окна в следующем кадре (Blink `Document::EnqueueResizeEvent`): не всплывает, одно
/// на кадр.
pub(crate) fn enqueue_resize_event<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    enqueue_event(cx, w, Target::Window(w), "resize", false);
}

/// `resize` визуальной области окна в следующем кадре (Blink
/// `Document::EnqueueVisualViewportResizeEvent`): не всплывает, одно на кадр.
pub(crate) fn enqueue_viewport_resize_event<'s>(
    cx: &mut Scope<'s, '_>,
    w: Gc<'s, Window>,
    v: Gc<'s, crate::viewport::VisualViewport>,
) {
    enqueue_event(cx, w, Target::Viewport(v), "resize", false);
}

/// `scroll` (`end` — `scrollend`) у узла в следующем кадре (Blink
/// `Document::EnqueueScrollEventForNode`): у документа — всплывает (CSSOM View), одно на
/// кадр для пары (узел, тип). Окно — документа узла; документа без окна — без события.
pub(crate) fn enqueue_scroll_event<'s>(cx: &mut Scope<'s, '_>, target: Gc<'s, Node>, end: bool) {
    let doc = if target.is_document() { Some(target) } else { Node::owner_document(target, cx) };
    let Some(w) = doc.and_then(|d| crate::node::window_of(cx, d)) else { return };
    let type_ = if end { "scrollend" } else { "scroll" };
    enqueue_event(cx, w, Target::Node(target), type_, target.is_document());
}

/// Кадр окна документа узла `n`.
fn frames_at<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, AnimationFrames>> {
    let w = crate::node::doc_of(cx, n).and_then(|d| crate::node::window_of(cx, d))?;
    (!w.is_closed(cx)).then(|| ensure(cx, w))
}

/// Узлы окна документа `doc`, чьё прижатие ждёт обновления отрисовки.
pub(crate) fn clamped_nodes<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Vec<Root<Node>> {
    let a = crate::node::window_of(cx, doc).and_then(|w| w.animation_frames(cx));
    a.map_or_else(Vec::new, |a| a.clamped.all(cx).into_iter().map(|(n, _)| n).collect())
}

/// Сколько узлов в [`clamped_nodes`].
pub(crate) fn clamped_count<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> usize {
    let a = crate::node::window_of(cx, doc).and_then(|w| w.animation_frames(cx));
    a.map_or(0, |a| a.clamped.len(cx))
}

/// Прокрутки узла `n` больше нет (бокс пропал, узел снят): о прижатии страница не узнает (Blink
/// `PaintLayerScrollableArea::HasBeenDisposed`).
pub(crate) fn forget_clamped<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) {
    if let Some(a) = frames_at(cx, n) {
        a.clamped.take(cx, n);
    }
}

/// У владельца кадра `w` не стало бокса: нет боксов и у содержимого, и у вложенных кадров (Blink
/// `LayoutView::CanHaveChildren`). Прокрутка самих окон остаётся.
pub(crate) fn forget_frame_clamped<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let docs = documents(cx, w);
    for i in 0..docs.v.len(cx) {
        let doc = docs.v.get(cx, i).expect("документ дерева кадров").document(cx);
        for n in clamped_nodes(cx, doc) {
            let n = n.get(cx);
            if !n.is_document() {
                forget_clamped(cx, n);
            }
        }
    }
}

/// Раскладка прижала смещение узла `n` (документ — окно), прежнее — `from`. В кадре без
/// бокса прокруток нет ([`forget_frame_clamped`]), но под печать раскладывается и он (Blink
/// `LayoutView::CanHaveChildren`), кроме чужого процесса ([`printed`]): прижатое ею печать вернёт.
pub(crate) fn scroll_clamped<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, from: ScrollOffset) {
    if !n.is_document() && crate::frame_view::unboxed(cx, n) {
        let w = crate::node::doc_of(cx, n).and_then(|d| crate::node::window_of(cx, d));
        if !crate::emulation::printing() || w.is_some_and(|w| !printed(cx, w)) {
            return;
        }
    }
    if let Some(a) = frames_at(cx, n) {
        a.clamped.keep(cx, n, from);
        event_loop::request_frame(cx);
    }
}

/// Узел `n` прокручен не раскладкой: отличается ли смещение от того, что известно странице.
pub(crate) fn scroll_moved<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
    let Some(from) = frames_at(cx, n).and_then(|a| a.clamped.take(cx, n)) else { return true };
    let doc = crate::node::doc_of(cx, n);
    doc.and_then(|d| crate::style::saved_scroll(cx, d, n)) != Some(from)
}

/// Прокрученное в документах дерева `top` на начало печати (Blink `LocalFrame::EnsureSaveScrollOffset`).
pub(crate) type PrintScroll = Vec<(Root<Window>, Vec<(Root<Node>, ScrollOffset)>)>;

pub(crate) fn save_print_scroll<'s>(cx: &mut Scope<'s, '_>, top: Gc<'s, Window>) -> PrintScroll {
    let docs = documents(cx, top);
    let mut all = Vec::new();
    for i in 0..docs.v.len(cx) {
        let w = docs.v.get(cx, i).expect("документ дерева кадров");
        let doc = w.document(cx);
        all.push((Root::new(w), crate::style::scrolled(cx, doc)));
    }
    all
}

/// Доходит ли печать до документа кадра `w`. Кадр другого процесса печатается отдельно, по просьбе
/// родителя при рисовании листа (Blink `RemoteFrameView::Paint`, `PrintCrossProcessSubframe`): нет
/// бокса у него или выше — просьбы нет, а с ней раскладки и событий (снято в Chrome 157: песочница).
fn printed<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> bool {
    let mut cur = w;
    while let Some(parent) = cur.parent_window(cx) {
        if !crate::frame_view::in_process(cx, cur) {
            let doc = cur.document(cx);
            return !crate::frame_view::unboxed(cx, doc);
        }
        cur = parent;
    }
    true
}

/// Рамки разложены под печать `top`: из их областей в `saved` остаются прижатые. Прочие Blink заново
/// не раскладывает и не запоминает (`LocalFrame::EnsureSaveScrollOffset` — из
/// `ClampScrollOffsetAfterOverflowChange`), окно рамки — всегда (`LocalFrame::SetPrinting`).
/// Рамок, до которых печать не доходит ([`printed`]), в `saved` не остаётся.
pub(crate) fn keep_clamped_in_frames<'s>(cx: &mut Scope<'s, '_>, top: Gc<'s, Window>, saved: &mut PrintScroll) {
    saved.retain(|(w, _)| {
        let w = w.get(cx);
        printed(cx, w)
    });
    let frames: Vec<usize> = (0..saved.len()).filter(|&i| !saved[i].1.is_empty() && !Gc::ptr_eq(saved[i].0.get(cx), top)).collect();
    if frames.is_empty() {
        return;
    }
    crate::emulation::media_changed(cx, top, &[]);
    for i in frames {
        let (w, was) = &mut saved[i];
        let w = w.get(cx);
        crate::style::window_layout(cx, w, |_, _| ());
        let clamped = w.animation_frames(cx);
        was.retain(|(n, _)| {
            let n = n.get(cx);
            n.is_document() || clamped.is_some_and(|a| a.clamped.has(cx, n))
        });
    }
}

/// Конец печати дерева `top`: прокрутка — какой была в её начале, что бы ни сделали с ней раскладка
/// листов и слушатели (Blink `LocalFrame::RestoreScrollOffsets`). О прижатом страница узнаёт, о
/// возвращённом — одним `scroll`; печать ставит окно в начало, и Chrome сообщает о нём оба события.
pub(crate) fn restore_print_scroll<'s>(cx: &mut Scope<'s, '_>, top: Gc<'s, Window>, saved: PrintScroll) {
    for (w, was) in saved {
        let w = w.get(cx);
        if w.is_closed(cx) {
            continue;
        }
        let doc = w.document(cx);
        let main = Gc::ptr_eq(w, top);
        let back = crate::style::restore_scrolled(cx, w, &was, main);
        if main
            && let Some((_, at)) = was.iter().find(|(n, _)| n.get(cx).is_document())
        {
            scroll_clamped(cx, doc, *at);
        }
        clamped_events(cx, w);
        for n in back {
            let n = n.get(cx);
            enqueue_scroll_event(cx, n, false);
        }
    }
}

/// События прижатых областей окна `w` (Blink `LocalFrameView::ProcessDeferredScrollEvents`).
fn clamped_events<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let Some(a) = w.animation_frames(cx) else { return };
    // Узлы списка разные: искать событие среди только что поставленных незачем.
    let before = Some(a.events.len(cx));
    for (n, _) in a.clamped.drain(cx) {
        let n = n.get(cx);
        for type_ in ["scroll", "scrollend"] {
            let target = Target::Node(n);
            enqueue_unique(cx, w, target, type_, before, |cx| Event::for_frame(cx, target, type_, n.is_document()));
        }
        crate::user_state::scroll_finished(cx, n);
    }
}

/// Рассылает поставленные `change` медиа-запросов окна `w`, не дожидаясь кадра: печать
/// обновляет отрисовку синхронно (Blink `LocalFrame::SetPrinting`).
pub(crate) fn media_events<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    dispatch_events(cx, w, EventStep::Media);
}

/// Рассылает события кадра окна `w` шага `step` (Blink `DispatchEvents` с фильтром): из
/// очереди уходят все подходящие, затем рассылаются по порядку постановки; поставленные
/// при рассылке ждут своего шага.
fn dispatch_events<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, step: EventStep) {
    let Some(a) = w.animation_frames(cx) else { return };
    let picked = Gc::new(cx, EventBag { v: MemberVec::new() });
    let mut i = 0;
    while let Some(e) = a.events.get(cx, i) {
        if step_of(cx, &e) == step {
            a.events.remove(cx, i);
            picked.v.push(cx, e);
        } else {
            i += 1;
        }
    }
    let mut i = 0;
    while let Some(e) = picked.v.get(cx, i) {
        if let Some(t) = e.raw_target(cx) {
            crate::events::dispatch(cx, t, e, None);
            // Слушатели `once` сняты рассылкой.
            crate::events::listeners_changed(cx, t);
        }
        i += 1;
    }
}

/// Отметка кадра документа: мс от начала навигации окна до времени кадра (кадр раньше
/// начала — 0, как Blink `DocumentTimeline::CalculateZeroTime`), огрублено как
/// `performance.now()`; псевдо-настенная — `timeOrigin` плюс отметка.
pub(crate) fn frame_timestamps(frame_time: Duration, origin: Duration, wall_origin: f64) -> (f64, f64) {
    let now = crate::performance::coarsen(frame_time.saturating_sub(origin));
    (now, wall_origin + now)
}

/// Список окон или событий на время шага (GC-ссылки — только в полях объектов кучи).
#[derive(Trace)]
pub(crate) struct WindowBag {
    pub(crate) v: MemberVec<Window>,
}

#[derive(Trace)]
struct EventBag {
    v: MemberVec<Event>,
}

/// Документы кадра: окна дерева кадров от `top` в прямом порядке (Blink `GetAllDocuments`,
/// `TraverseNext`), без снятых.
pub(crate) fn documents<'s>(cx: &mut Scope<'s, '_>, top: Gc<'s, Window>) -> Gc<'s, WindowBag> {
    tree(cx, top, false)
}

/// Окна дерева кадров от `top` в прямом порядке без снятых; `rendered` — и без документов, чья
/// отрисовка не начата, вместе с их вложенными кадрами ([`crate::render_blocking`]).
fn tree<'s>(cx: &mut Scope<'s, '_>, top: Gc<'s, Window>, rendered: bool) -> Gc<'s, WindowBag> {
    let out = Gc::new(cx, WindowBag { v: MemberVec::new() });
    let stack = Gc::new(cx, WindowBag { v: MemberVec::new() });
    stack.v.push(cx, top);
    while let Some(last) = stack.v.len(cx).checked_sub(1) {
        let w = stack.v.get(cx, last).expect("вершина стека");
        stack.v.remove(cx, last);
        if w.is_closed(cx) || (rendered && crate::render_blocking::blocked(cx, w)) {
            continue;
        }
        out.v.push(cx, w);
        let mut n = 0;
        while w.child_frame(cx, n).is_some() {
            n += 1;
        }
        for i in (0..n).rev() {
            if let Some(c) = w.child_frame(cx, i) {
                stack.v.push(cx, c);
            }
        }
    }
    out
}

/// HTML «update the rendering» для дерева кадров окна `top` во время кадра `frame_time` (по
/// часам цикла событий; ADR 042 п. 2). Каждый шаг — по всем документам в прямом порядке,
/// затем следующий: 8 `resize`, 9 `scroll`/`scrollend`, 10 `change` списков медиа-запросов
/// (`MediaQueryListEvent`), 11 прочие события кадра, 14 колбэки `requestAnimationFrame` с
/// отметкой документа, 15 стиль и отставшая раскладка, 16 наблюдатели размеров, 19
/// пересечения (доставка — задачей). Шаги 6–7, 12, 13 (`pagereveal`, автофокус, полноэкранный
/// режим) в срезе не имеют работы. После шагов — повторный заказ кадра, если у документов осталась работа.
/// Документ, чья отрисовка не начата, пропускается со всеми шагами и вложенными кадрами, его работа
/// кадра не заказывает: кадр закажет начало отрисовки ([`crate::render_blocking`]).
pub fn update_the_rendering<'s>(cx: &mut Scope<'s, '_>, top: Gc<'s, Window>, frame_time: Duration) {
    let docs = tree(cx, top, true);
    crate::view_transition::drop_paused(cx, docs);
    let count = docs.v.len(cx);
    if count == 0 {
        return;
    }
    let begun = counts::begin();
    top.serving.set(cx, Serving::Clean);
    // Отметки — до шагов (Blink: `SetCurrentFrameTimeMs` до рассылки).
    let mut stamps = Vec::with_capacity(count);
    for i in 0..count {
        let w = docs.v.get(cx, i).expect("документ кадра");
        let (origin, wall) = (w.time_origin(cx), w.wall_origin(cx));
        stamps.push(frame_timestamps(frame_time, origin, wall));
    }
    // Blink `WebFrameWidgetImpl::BeginMainFrame`: `:hover` — раньше шагов кадра.
    for i in 0..count {
        let w = docs.v.get(cx, i).expect("документ кадра");
        crate::user_state::begin_frame(cx, w);
    }
    crate::animation::timeline::begin_frame(cx, top, docs, frame_time);
    for step in [EventStep::Resize, EventStep::Scroll, EventStep::Media, EventStep::Other] {
        for i in 0..count {
            let w = docs.v.get(cx, i).expect("документ кадра");
            if !w.is_closed(cx) {
                dispatch_events(cx, w, step);
                if step == EventStep::Media {
                    crate::frame_view::update_images(cx, w);
                }
            }
        }
    }
    for (i, &(now, legacy_now)) in stamps.iter().enumerate() {
        let w = docs.v.get(cx, i).expect("документ кадра");
        if !w.is_closed(cx) {
            run_callbacks(cx, w, now, legacy_now);
        }
    }
    top.serving.set(cx, Serving::Clean);
    render(cx, docs);
    crate::resize_observer::run(cx, docs);
    // Правки колбэков наблюдателей — в этом же кадре (Blink
    // `LocalFrameView::RunPostLifecycleSteps` после повторного прохода жизненного цикла).
    if top.serving.get(cx) == Serving::Changed {
        top.serving.set(cx, Serving::Clean);
        render(cx, docs);
    }
    let changed = top.serving.get(cx) == Serving::Changed;
    top.serving.set(cx, Serving::No);
    if changed {
        event_loop::request_frame(cx);
    }
    crate::view_transition::run_steps(cx, docs, frame_time);
    crate::intersection_observer::run(cx, docs);
    let seen = crate::frame_view::update_hidden(cx, docs);
    crate::view_transition::will_commit(cx, docs);
    crate::webgl::composite(cx, docs);
    let mut script_waits = false;
    for i in 0..count {
        let w = docs.v.get(cx, i).expect("документ кадра");
        script_waits |= w.animation_frames(cx).is_some_and(|a| !a.callbacks.is_empty(cx));
    }
    crate::animation::timeline::end_frame(cx, top, docs, script_waits);
    let mut pending = false;
    for i in 0..count {
        let w = docs.v.get(cx, i).expect("документ кадра");
        if !w.is_closed(cx) {
            crate::user_state::end_frame(cx, w);
        }
        pending |= !w.is_closed(cx) && w.animation_frames(cx).is_some_and(|a| a.has_work(cx));
    }
    if pending || seen || appeared(cx, top, docs) {
        event_loop::request_frame(cx);
    }
    counts::end(cx, top, docs, begun);
}

/// Шаг 15 кадра у документов `docs`, кроме пропускаемых ([`crate::frame_view::throttled`]): стиль, его
/// изображения и раскладка.
fn render<'s>(cx: &mut Scope<'s, '_>, docs: Gc<'s, WindowBag>) {
    // Родитель в `docs` раньше кадра и уже разложен: размер вида готов.
    let _ready = crate::frame_view::passive();
    for i in 0..docs.v.len(cx) {
        let w = docs.v.get(cx, i).expect("документ кадра");
        if !w.is_closed(cx) && !crate::frame_view::throttled(cx, w) {
            crate::match_media::before_style(cx, w);
            crate::frame_view::render(cx, w);
            let doc = w.document(cx);
            crate::focus::clear_if_needed(cx, doc);
            clamped_events(cx, w);
        }
    }
}

/// За время кадра отрисовку начал документ, которого в кадре `docs` не было: его правки кадр отметил
/// ([`order`]), но не показал.
fn appeared<'s>(cx: &mut Scope<'s, '_>, top: Gc<'s, Window>, docs: Gc<'s, WindowBag>) -> bool {
    let now = tree(cx, top, true);
    (0..now.v.len(cx)).any(|i| {
        let w = now.v.get(cx, i).expect("документ дерева кадров");
        !(0..docs.v.len(cx)).any(|k| docs.v.get(cx, k).is_some_and(|d| Gc::ptr_eq(d, w)))
    })
}

#[cfg(test)]
mod tests {
    use super::{EventStep, event_step, frame_timestamps};
    use std::time::Duration;

    /// Отметка — от начала навигации, вниз до 100 мкс; кадр раньше начала — 0;
    /// псевдо-настенная — `timeOrigin` плюс отметка.
    #[test]
    fn timestamps_from_frame_time() {
        let ms = Duration::from_millis;
        assert_eq!(frame_timestamps(ms(48), ms(10), 1_000.5), (38.0, 1_038.5));
        assert_eq!(frame_timestamps(Duration::from_micros(16_699), Duration::ZERO, 0.0), (16.6, 16.6));
        assert_eq!(frame_timestamps(ms(5), ms(10), 7.0), (0.0, 7.0));
    }

    /// Шаги событий кадра — как фильтры Blink `ServiceScriptedAnimations`.
    #[test]
    fn event_steps() {
        assert_eq!(event_step("resize"), EventStep::Resize);
        for t in ["scroll", "scrollend", "scrollsnapchange", "scrollsnapchanging"] {
            assert_eq!(event_step(t), EventStep::Scroll);
        }
        assert_eq!(event_step("animationend"), EventStep::Other);
    }
}
