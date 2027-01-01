//! `matchMedia` и `MediaQueryList` (CSSOM View §4.2) по Blink `MediaQueryMatcher` и
//! `MediaQueryList`: запрос разбирается `untra-css` (`MediaQuerySet::Create`: ошибочный запрос
//! — `not all`), вычисляется против медиа-среды стилей окна (`style::media_env_of`: профиль,
//! переопределения DevTools ADR 059, окно просмотра `Window::viewport_size`).
//!
//! Сопоставитель окна (Blink — у документа; со сменой документа в окне снимается) держит списки слабо в
//! порядке создания; список со слушателями `change` держит себя сам, пока жив контекст (Blink
//! `ActiveScriptWrappable::HasPendingActivity`). Смена среды (Blink
//! `Document::MediaQueryAffectingValueChanged` → `MediaQueryMatcher::MediaFeaturesChanged`)
//! пересчитывает списки: у изменившегося со слушателями `change` событие ставится в очередь
//! кадра и рассылается в шаге 10 «evaluate media queries and report changes»
//! ([`crate::rendering`]). `matches` пересчитывает и запоминает результат при каждом чтении
//! (`UpdateMatches`): как у Chrome, прочитанная до пересчёта перемена события не даёт.

use crate::events::{self, Listeners, Target};
use crate::node::Quirks;
use crate::{Dom, Window};
use untra_bindings::{
    AddEventListenerOptionsOrBoolean, BooleanOrEventListenerOptions, EventTargetMethods,
    MediaQueryListMethods, Platform,
};
use untra_css::{Context, MediaEnv, MediaList};
use untra_js::{Fallible, Gc, GcCell, JsObject, Member, MemberVec, Scope, Trace, WeakMember, Wrappable, WrapperSlot};

/// Список медиа-запросов `matchMedia` (Blink `MediaQueryList`).
#[derive(Trace)]
pub struct MediaQueryList {
    wrapper: WrapperSlot,
    pub(crate) listeners: Listeners,
    /// Окно сопоставителя (Blink `matcher_`, его документ).
    window: Member<Window>,
    /// Разобранный запрос (Blink `media_`).
    #[no_trace]
    media: MediaList,
    /// Последний результат (Blink `matches_`).
    #[no_trace]
    matches: GcCell<bool>,
    /// Свой хранитель в сопоставителе.
    keep: Member<Keep>,
}

/// Хранитель списка: `weak` — всегда, `strong` — пока есть слушатели `change` и жив контекст.
#[derive(Trace)]
struct Keep {
    weak: WeakMember<MediaQueryList>,
    strong: Member<MediaQueryList>,
}

/// Сопоставитель окна (Blink `MediaQueryMatcher`): списки в порядке создания.
#[derive(Trace)]
pub(crate) struct MediaQueryMatcher {
    lists: MemberVec<Keep>,
    /// Сверка ждёт пересчёта стиля (Blink `evaluate_media_queries_on_style_recalc_`).
    #[no_trace]
    pending: GcCell<bool>,
}

impl Wrappable for MediaQueryList {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "MediaQueryList"
    }
}

/// Медиа-среда окна для вычисления (Blink `MediaQueryMatcher::CreateEvaluator`): снятый кадр
/// или окно без профиля — вычислителя нет, всё ложно.
fn env_of<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Option<MediaEnv> {
    if w.is_closed(cx) {
        return None;
    }
    let vp = Window::media_viewport(w, cx)?;
    let profile = w.profile()?.clone();
    let doc = w.document(cx);
    let quirks = doc.quirks(cx) == Quirks::Full;
    Some(crate::style::media_env_of(&profile, quirks, vp, crate::color_scheme::preferred(cx, w)))
}

/// `MediaQueryMatcher::Evaluate`.
fn evaluate(media: &MediaList, env: Option<&MediaEnv>) -> bool {
    env.is_some_and(|e| media.matches(e))
}

impl MediaQueryList {
    /// `media`: сериализация запроса (Blink `MediaQuerySet::MediaText`).
    pub(crate) fn media_text(&self) -> String {
        self.media.media_text()
    }

    /// Blink `UpdateMatches`: новый результат запоминается; `true` — он изменился.
    fn update(&self, cx: &mut Scope<'_, '_>, env: Option<&MediaEnv>) -> bool {
        let now = evaluate(&self.media, env);
        let changed = now != self.matches.get(cx);
        self.matches.set(cx, now);
        changed
    }

    /// `matches` (Blink `MediaQueryList::matches`): пересчёт по текущей среде окна.
    pub(crate) fn current_matches<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        let env = this.window.get(cx).and_then(|w| env_of(cx, w));
        this.update(cx, env.as_ref());
        this.matches.get(cx)
    }
}

/// `Window.matchMedia(query)` (Blink `MediaQueryMatcher::MatchMedia`): новый список на каждый
/// вызов; у снятого кадра — `None` (`null`, документ отсоединён).
pub(crate) fn match_media<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, query: &str) -> Option<Gc<'s, MediaQueryList>> {
    if w.is_closed(cx) {
        return None;
    }
    let platform = w.profile().map_or_else(Platform::host, |p| crate::style::platform_of(p));
    let enabled = move |name: &str| untra_bindings::runtime_enabled(name, platform);
    let ctx = Context { enabled: &enabled, ua_sheet: false, quirks: false };
    let media = MediaList::parse(query, &ctx);
    let list = Gc::new(
        cx,
        MediaQueryList {
            wrapper: WrapperSlot::new(),
            listeners: MemberVec::new(),
            window: Member::empty(),
            media,
            matches: GcCell::new(false),
            keep: Member::empty(),
        },
    );
    list.window.set(cx, Some(w));
    let keep = Gc::new(cx, Keep { weak: WeakMember::empty(), strong: Member::empty() });
    keep.weak.set(cx, Some(list));
    list.keep.set(cx, Some(keep));
    let m = matcher(cx, w);
    prune(cx, m);
    m.lists.push(cx, keep);
    let env = env_of(cx, w);
    list.update(cx, env.as_ref());
    Some(list)
}

/// Сопоставитель окна; создаётся первым `matchMedia` (Blink `GetMediaQueryMatcher`).
fn matcher<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Gc<'s, MediaQueryMatcher> {
    if let Some(m) = w.media_matcher(cx) {
        return m;
    }
    let m = Gc::new(cx, MediaQueryMatcher { lists: MemberVec::new(), pending: GcCell::new(false) });
    w.set_media_matcher(cx, Some(m));
    m
}

/// Убирает хранители собранных списков.
fn prune(cx: &mut Scope<'_, '_>, m: Gc<'_, MediaQueryMatcher>) {
    let mut i = 0;
    while let Some(k) = m.lists.get(cx, i) {
        if k.weak.get(cx).is_none() {
            m.lists.remove(cx, i);
        } else {
            i += 1;
        }
    }
}

/// Слушатели списка изменились: список держит себя, пока есть слушатели `change` и жив
/// контекст (Blink `MediaQueryList::HasPendingActivity`).
pub(crate) fn refresh(cx: &mut Scope<'_, '_>, l: Gc<'_, MediaQueryList>) {
    let alive = l.window.get(cx).is_some_and(|w| !w.is_closed(cx));
    let active = alive && events::has_listener(cx, &l.listeners, "change");
    if let Some(k) = l.keep.get(cx) {
        k.strong.set(cx, if active { Some(l) } else { None });
    }
}

/// Среда медиа-запросов окна `w` изменилась (Blink `Document::MediaQueryAffectingValueChanged`
/// → `MediaQueryMatcher::MediaFeaturesChanged`): списки пересчитываются в порядке создания;
/// изменившийся со слушателями `change` получает событие в шаге 10 следующего кадра.
pub(crate) fn media_features_changed<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let Some(m) = w.media_matcher(cx) else { return };
    if w.is_closed(cx) {
        return;
    }
    m.pending.set(cx, false);
    // Размер кадра — по последней раскладке: свежую просит только чтение `matches`.
    let env = {
        let _p = crate::frame_view::passive();
        env_of(cx, w)
    };
    let mut i = 0;
    while let Some(k) = m.lists.get(cx, i) {
        let Some(l) = k.weak.get(cx) else {
            m.lists.remove(cx, i);
            continue;
        };
        i += 1;
        if l.update(cx, env.as_ref()) && events::has_listener(cx, &l.listeners, "change") {
            crate::rendering::enqueue_media_query_change(cx, w, l);
        }
    }
}

/// Сменилась предпочитаемая схема документа окна `w` (Blink `Document::ColorSchemeChanged`): все его
/// стили пересчитываются, поэтому списки сверяет ближайший пересчёт ([`before_style`]), а не сама смена.
pub(crate) fn color_scheme_changed<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    if let Some(m) = w.media_matcher(cx) {
        m.pending.set(cx, true);
    }
}

/// Стиль документа окна `w` пересчитывается (Blink `Document::EvaluateMediaQueryListIfNeeded`). В шаге
/// стиля кадра шаг 10 уже прошёл: `change` уходит в следующем.
pub(crate) fn before_style<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    if w.media_matcher(cx).is_some_and(|m| m.pending.get(cx)) {
        media_features_changed(cx, w);
    }
}

/// Документ окна сменился, а окно осталось (`Window::reuse`; Blink `MediaQueryMatcher::DocumentDetached`
/// из `Document::Shutdown`): списки прежнего документа вычислять не на чем — `matches` ложно, событий
/// нет; слушатели остаются.
pub(crate) fn document_replaced<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let Some(m) = w.media_matcher(cx) else { return };
    w.set_media_matcher(cx, None);
    let mut i = 0;
    while let Some(k) = m.lists.get(cx, i) {
        i += 1;
        k.strong.set(cx, None);
        if let Some(l) = k.weak.get(cx) {
            l.window.set(cx, None);
        }
    }
}

/// Контекст окна уничтожен (Blink `MediaQueryMatcher::DocumentDetached`,
/// `MediaQueryList::ContextDestroyed`): слушатели списков сняты, списки больше не держатся и
/// не пересчитываются.
pub(crate) fn context_destroyed<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let Some(m) = w.media_matcher(cx) else { return };
    w.set_media_matcher(cx, None);
    let mut i = 0;
    while let Some(k) = m.lists.get(cx, i) {
        i += 1;
        k.strong.set(cx, None);
        if let Some(l) = k.weak.get(cx) {
            while let Some(j) = l.listeners.len(cx).checked_sub(1) {
                l.listeners.remove(cx, j);
            }
        }
    }
}

impl EventTargetMethods<Dom> for MediaQueryList {
    fn add_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<AddEventListenerOptionsOrBoolean<'s>>,
    ) {
        events::add_event_listener(cx, Target::Mql(this), type_, listener, options);
    }
    fn remove_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<BooleanOrEventListenerOptions>,
    ) {
        events::remove_event_listener(cx, Target::Mql(this), &type_, listener, options);
    }
    fn dispatch_event<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        event: Gc<'s, crate::Event>,
    ) -> Fallible<bool> {
        let r = events::dispatch_event(cx, Target::Mql(this), event);
        // Слушатели `once` сняты рассылкой.
        refresh(cx, this);
        r
    }
}

impl MediaQueryListMethods<Dom> for MediaQueryList {
    fn media<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.media_text()
    }
    fn matches<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        MediaQueryList::current_matches(this, cx)
    }
    /// Blink `addDeprecatedListener`: `addEventListener('change', listener)`.
    fn add_listener<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, listener: Option<JsObject<'s>>) {
        events::add_event_listener(cx, Target::Mql(this), "change".into(), listener, None);
    }
    /// Blink `removeDeprecatedListener`: `removeEventListener('change', listener)`.
    fn remove_listener<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, listener: Option<JsObject<'s>>) {
        events::remove_event_listener(cx, Target::Mql(this), "change", listener, None);
    }
    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        events::event_handler(cx, &this.listeners, name)
    }
    fn set_event_handler<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        name: &'static str,
        value: Option<JsObject<'s>>,
    ) {
        events::set_event_handler(cx, &this.listeners, name, value);
        refresh(cx, this);
    }
}

/// `StyleMedia.type` (Blink `FrameView::MediaType`): тип носителя среды окна; у снятого кадра — пусто.
pub(crate) fn media_type<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> String {
    env_of(cx, w).map(|e| e.media_type).unwrap_or_default()
}

/// `StyleMedia.matchMedium(query)` (Blink `StyleMedia::matchMedium`): без корневого элемента или у
/// снятого кадра — `false`, иначе запрос против среды окна (ошибочный — `not all`).
pub(crate) fn match_medium<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, query: &str) -> bool {
    let Some(env) = env_of(cx, w) else { return false };
    let doc = w.document(cx);
    if crate::document::document_element(cx, doc).is_none() {
        return false;
    }
    let platform = w.profile().map_or_else(Platform::host, |p| crate::style::platform_of(p));
    let enabled = move |name: &str| untra_bindings::runtime_enabled(name, platform);
    let ctx = Context { enabled: &enabled, ua_sheet: false, quirks: false };
    MediaList::parse(query, &ctx).matches(&env)
}
