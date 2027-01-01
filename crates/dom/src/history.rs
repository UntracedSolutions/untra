//! `History` (HTML §7.4): история сеанса окна в пределах одного документа —
//! записи `pushState`/`replaceState` и навигации к фрагменту, переход по ним
//! (`go`, `back`, `forward`) задачей цикла с `popstate` и `hashchange`. Записи
//! других документов здесь не хранятся: их ведёт вызывающий по истории вкладки.

use crate::navigation::{self, Dispatch, NavType, Params};
use crate::{Dom, Window, address, events};
use untra_bindings::{HistoryMethods, ScrollRestoration};
use untra_js::event_loop::{TaskSource, post_task};
use untra_js::{
    Error, Fallible, Gc, GcCell, JsValue, Member, MemberVec, Root, Scope, Serialized, Trace, TracedRef,
    Wrappable, WrapperSlot,
};
use untra_url::Url;

/// Запись истории сеанса (HTML «session history entry»).
struct Entry {
    /// Сериализация `Url`.
    url: Box<str>,
    /// «classic history API state»; `None` — сериализованный `null`.
    state: Option<Serialized>,
    /// «scroll restoration mode»: `manual`.
    manual: bool,
    /// Ключ и номер записи для `navigation` (Blink `HistoryItem::GetNavigationApiKey`/`Id`).
    key: Box<str>,
    id: Box<str>,
    /// «navigation API state».
    nav_state: Option<Serialized>,
}

/// Запись истории глазами `navigation` (ключ, номер, URL, состояние API навигации).
pub(crate) struct EntryView {
    pub(crate) key: Box<str>,
    pub(crate) id: Box<str>,
    pub(crate) url: Box<str>,
    pub(crate) nav_state: Option<Serialized>,
}

/// Шаг очереди обходов: сдвиг (`history.go`) или ключ записи (`navigation.traverseTo`).
enum Step {
    Delta(i32),
    Key(Box<str>),
}

/// Как история меняется навигацией (HTML «history handling behavior»).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Handling {
    Push,
    Replace,
}

/// Прочитанное миром состояние истории.
#[derive(Trace)]
struct WorldState {
    #[no_trace]
    world: untra_js::WorldId,
    value: TracedRef,
}

/// Состояние записи, которое несёт `popstate` (Blink `PopStateEvent::serialized_state_` и
/// `history_`): объектов миров в нём нет.
#[derive(Trace)]
pub(crate) struct EventState {
    history: Member<History>,
    /// Номер записи: по нему запись — та же (Blink `History::IsSameAsCurrentState`).
    #[no_trace]
    id: Box<str>,
    #[no_trace]
    state: Option<Serialized>,
}

impl EventState {
    /// Blink `PopStateEvent::state`: `history.state` мира, пока запись не сменилась, иначе —
    /// своё прочтение (повторное чтение хранит обёртка события, `[CachedAttribute]`).
    pub(crate) fn read<'s>(&self, cx: &mut Scope<'s, '_>) -> JsValue<'s> {
        if let Some(h) = self.history.get(cx) {
            let i = h.index.get(cx);
            if h.entries.with(cx, |l| l[i].id == self.id) {
                return History::state_value(h, cx);
            }
        }
        match &self.state {
            Some(s) => s.deserialize(cx),
            None => JsValue::null(cx),
        }
    }
}

#[derive(Trace)]
pub struct History {
    wrapper: WrapperSlot,
    window: Member<Window>,
    #[no_trace]
    entries: GcCell<Vec<Entry>>,
    /// Номер активной записи.
    #[no_trace]
    index: GcCell<usize>,
    /// «history object state» — десериализованное состояние активной записи, своё у каждого
    /// мира (Blink `History::StateHelper`: значение — на обёртке мира); создаётся первым
    /// чтением, один и тот же объект, пока запись не сменилась.
    states: MemberVec<WorldState>,
    /// HTML «session history traversal queue»: ждущие обходы (сдвиги) и идёт ли
    /// обход — следующий начинается после задач предыдущего (`hashchange`).
    #[no_trace]
    traversals: GcCell<(std::collections::VecDeque<Step>, bool)>,
    /// `navigation` окна (создаётся первым обращением; новый документ кадра — новый).
    pub(crate) navigation: Member<navigation::Navigation>,
}

/// Снимок истории сеанса окна без исполнения кода страницы: URL записей по порядку и номер
/// активной (для автоматизации; тот же список, что видят `history.length` и обход).
pub fn history_entries<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, Window>) -> (Vec<String>, usize) {
    let h = Window::history(window, cx);
    let urls = h.entries.with(cx, |l| l.iter().map(|e| e.url.to_string()).collect());
    (urls, h.index.get(cx))
}

/// Предел записей истории (Chrome 157 `kMaxSessionHistoryEntries`: после 60
/// `pushState` — 50; старейшие отбрасываются).
const MAX_ENTRIES: usize = 50;

impl Wrappable for History {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "History"
    }
}

/// HTML «can have its URL rewritten»: схема, пользователь, пароль, хост, порт
/// те же; HTTP(S) — можно; `file:` — тот же путь; иначе отличаться могут только
/// запрос и фрагмент.
pub(crate) fn can_rewrite(doc: &Url, target: &Url) -> bool {
    if doc.protocol() != target.protocol()
        || doc.user() != target.user()
        || doc.pass() != target.pass()
        || doc.host() != target.host()
        || doc.port() != target.port()
    {
        return false;
    }
    if matches!(target.protocol(), "http" | "https") {
        return true;
    }
    if target.protocol() == "file" {
        return doc.path() == target.path();
    }
    doc.path() == target.path()
}

impl History {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Gc<'s, History> {
        let url = w.kurl(cx).as_str().into();
        let h = Gc::new(
            cx,
            History {
                wrapper: WrapperSlot::new(),
                window: Member::empty(),
                entries: GcCell::new(vec![Entry {
                    url,
                    state: None,
                    manual: false,
                    key: crate::crypto::new_uuid().into(),
                    id: crate::crypto::new_uuid().into(),
                    nav_state: None,
                }]),
                index: GcCell::new(0),
                states: MemberVec::new(),
                traversals: GcCell::new((std::collections::VecDeque::new(), false)),
                navigation: Member::empty(),
            },
        );
        h.window.set(cx, Some(w));
        // `navigation` — с первой записью: её объект — `activation.entry`.
        navigation::attach(cx, h, w);
        h
    }

    fn window<'s>(&self, cx: &Scope<'s, '_>) -> Gc<'s, Window> {
        self.window.get(cx).expect("у History есть окно")
    }

    /// HTML «URL and history update steps»: запись добавляется (после активной
    /// отбрасываются) или заменяется; URL документа — новый; состояние истории —
    /// десериализованное состояние записи.
    pub(crate) fn update(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, url: Url, state: Option<Serialized>, how: Handling) {
        Self::update_with(this, cx, url, state, how, None);
    }

    /// [`History::update`] с состоянием API навигации новой записи. Ключ: новая запись — новый,
    /// замена — прежний; номер — всегда новый (Blink `DocumentLoader` при фиксации).
    fn update_with(
        this: Gc<'_, Self>,
        cx: &mut Scope<'_, '_>,
        url: Url,
        state: Option<Serialized>,
        how: Handling,
        nav_state: Option<Serialized>,
    ) {
        let w = this.window(cx);
        let text = url.as_str().into();
        let i = this.index.get(cx);
        let index = this.entries.with(cx, |list| {
            let manual = list[i].manual;
            let key = match how {
                Handling::Push => crate::crypto::new_uuid().into(),
                Handling::Replace => list[i].key.clone(),
            };
            let id = crate::crypto::new_uuid().into();
            let entry = Entry { url: text, state, manual, key, id, nav_state };
            match how {
                Handling::Push => {
                    list.truncate(i + 1);
                    list.push(entry);
                    // Предел: старейшие записи отбрасываются, номер активной сдвигается.
                    let extra = list.len().saturating_sub(MAX_ENTRIES);
                    list.drain(..extra);
                    list.len() - 1
                }
                Handling::Replace => {
                    list[i] = entry;
                    i
                }
            }
        });
        this.index.set(cx, index);
        w.set_url(cx, url);
        this.forget_states(cx);
    }

    /// HTML «navigate to a fragment»: новая запись (или замена активной) без
    /// состояния, затем сразу `popstate` и задачей — `hashchange`, если фрагмент
    /// другой.
    /// Сначала `navigate` (Blink `CommitSameDocumentNavigation`): отменённое или перехваченное —
    /// дальше ничего; состояние API навигации переносится в новую запись.
    /// `trusted`, `source` — `userInitiated` и `sourceElement` события (ссылка).
    pub(crate) fn navigate_to_fragment<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        url: Url,
        how: Handling,
        trusted: bool,
        source: Option<Gc<'s, crate::Node>>,
    ) {
        let w = this.window(cx);
        let mut params = Params::new(url.clone(), navigation::EventType::Fragment, how.into());
        params.user_initiated = trusted;
        if navigation::dispatch_navigate_from(cx, w, params, source) != Dispatch::Continue {
            return;
        }
        let old = w.kurl(cx);
        let carried = Self::current_view(this, cx).nav_state;
        Self::update_with(this, cx, url.clone(), None, how, carried);
        navigation::update_for_navigation(cx, w, how.into());
        let state = Self::event_state(this, cx);
        events::fire_popstate(cx, w, state);
        crate::document::process_fragment(cx, w, true, true);
        if old.fragment_identifier() != url.fragment_identifier() {
            events::queue_hashchange(cx, w, old.as_str().to_owned(), url.as_str().to_owned());
        }
    }

    /// Состояние активной записи для текущего мира (Blink `History::StateHelper`).
    fn state_value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsValue<'s> {
        let world = untra_js::current_world(cx);
        for i in 0..this.states.len(cx) {
            if let Some(v) = this.states.get(cx, i).filter(|s| s.world == world).and_then(|s| s.value.get(cx)) {
                return v;
            }
        }
        let i = this.index.get(cx);
        let Some(state) = this.entries.with(cx, |l| l[i].state.clone()) else {
            return JsValue::null(cx);
        };
        let v = state.deserialize(cx);
        let s = Gc::new(cx, WorldState { world, value: TracedRef::empty() });
        s.value.set(cx, Some(v));
        this.states.push(cx, s);
        v
    }

    /// Состояние активной записи для `popstate`.
    fn event_state<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, EventState> {
        let i = this.index.get(cx);
        let (id, state) = this.entries.with(cx, |l| (l[i].id.clone(), l[i].state.clone()));
        let s = Gc::new(cx, EventState { history: Member::empty(), id, state });
        s.history.set(cx, Some(this));
        s
    }

    fn forget_states(&self, cx: &mut Scope<'_, '_>) {
        while !self.states.is_empty(cx) {
            self.states.remove(cx, self.states.len(cx) - 1);
        }
    }

    /// HTML «shared history push/replace state steps».
    fn push_or_replace<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        data: JsValue<'s>,
        url: Option<String>,
        how: Handling,
    ) -> Fallible<()> {
        let serialized = Serialized::serialize(cx, data, true)?;
        let w = this.window(cx);
        let doc = w.kurl(cx);
        let mut new_url = doc.clone();
        if let Some(u) = url.filter(|u| !u.is_empty()) {
            let parsed = Window::encoding_parse(w, cx, &u);
            let ok = parsed.as_ref().is_ok_and(|p| can_rewrite(&doc, p));
            if !ok {
                let shown = parsed.map(|p| p.as_str().to_owned()).unwrap_or(u);
                return Err(Error::Dom {
                    name: "SecurityError",
                    message: format!(
                        "A history state object with URL '{shown}' cannot be created in a document with origin '{}' and URL '{}'.",
                        address::document_origin(&doc),
                        doc.as_str()
                    ),
                });
            }
            new_url = parsed.expect("проверено выше");
        }
        // Сериализованный `null` хранится как «нет состояния»: десериализуется в `null`.
        let state = (!data.is_null()).then_some(serialized);
        // Blink `History::StateObjectAdded`: сначала `navigate` (вид `kHistoryApi`).
        let mut params = Params::new(new_url.clone(), navigation::EventType::HistoryApi, how.into());
        params.state_object = state.clone();
        if navigation::dispatch_navigate(cx, w, params) != Dispatch::Continue {
            return Ok(());
        }
        Self::update(this, cx, new_url, state, how);
        navigation::update_for_navigation(cx, w, how.into());
        Ok(())
    }

    /// HTML «traverse the history by a delta» задачей цикла: запись вне истории —
    /// ничего; иначе — активная, URL документа и состояние её, `popstate`, затем
    /// задачей `hashchange`, если фрагмент другой.
    /// Обходы — по очереди (HTML «session history traversal queue»): следующий
    /// начинается задачей после задач предыдущего (`popstate`, `hashchange`; как
    /// Chrome 157: два `back()` — `pop, hc, pop, hc`).
    fn traverse(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, delta: i32) {
        Self::enqueue(this, cx, Step::Delta(delta));
    }

    /// Обход к записи с ключом `key` (`navigation.traverseTo`) — та же очередь.
    pub(crate) fn traverse_to_key(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, key: &str) {
        Self::enqueue(this, cx, Step::Key(key.into()));
    }

    fn enqueue(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, step: Step) {
        let start = this.traversals.with(cx, |(q, busy)| {
            q.push_back(step);
            !std::mem::replace(busy, true)
        });
        if start {
            Self::next_traversal(this, cx);
        }
    }

    /// Задача следующего обхода из очереди; очередь пуста — обхода нет.
    fn next_traversal(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) {
        let me = Root::new(this);
        post_task(cx, TaskSource::DomManipulation, move |cx| {
            let h = me.get(cx);
            let Some(step) = h.traversals.with(cx, |(q, busy)| {
                let d = q.pop_front();
                *busy = d.is_some();
                d
            }) else {
                return Ok(());
            };
            Self::traverse_now(h, cx, step);
            Self::next_traversal(h, cx);
            Ok(())
        });
    }

    /// Перед обходом — `navigate` (вид `traverse`, Blink `CommitSameDocumentNavigation`):
    /// отменённый или перехваченный — дальше ничего; ключа в истории нет — `traverseTo` отклоняется.
    fn traverse_now<'s>(h: Gc<'s, Self>, cx: &mut Scope<'s, '_>, step: Step) {
        {
            let i = h.index.get(cx);
            let len = h.entries.with(cx, |l| l.len());
            let w = h.window(cx);
            let target = match step {
                Step::Delta(delta) => i.checked_add_signed(delta as isize),
                Step::Key(ref k) => {
                    let found = h.entries.with(cx, |l| l.iter().position(|e| e.key == *k));
                    if found.is_none() {
                        navigation::traverse_cancelled(cx, w, k, navigation::Cancel::NotFound);
                    }
                    found
                }
            };
            let Some(target) = target.filter(|t| *t < len && *t != i) else {
                return;
            };
            let (url, key, nav_state) =
                h.entries.with(cx, |l| (l[target].url.clone(), l[target].key.clone(), l[target].nav_state.clone()));
            let url = Url::parse(&url);
            let mut params = Params::new(url.clone(), navigation::EventType::Fragment, NavType::Traverse);
            params.destination_key = Some(key.to_string());
            params.destination_state = nav_state;
            if navigation::dispatch_navigate(cx, w, params) != Dispatch::Continue {
                return;
            }
            let old = w.kurl(cx);
            Self::activate(h, cx, target, &url);
            navigation::update_for_navigation(cx, w, NavType::Traverse);
            let value = Self::event_state(h, cx);
            events::fire_popstate(cx, w, value);
            // Blink `FrameLoader::ProcessFragment`: обход истории прокрутку к фрагменту не
            // делает (смещение восстанавливается из записи; его хранения нет — долг).
            crate::document::process_fragment(cx, w, false, true);
            // Blink `DocumentLoader::UpdateForSameDocumentNavigation`: `hashchange` — только если адреса
            // равны без фрагмента (`EqualIgnoringFragmentIdentifier`) и фрагменты различаются.
            if old.fragment_identifier() != url.fragment_identifier() && equal_ignoring_fragment(old.as_str(), url.as_str()) {
                events::queue_hashchange(cx, w, old.as_str().to_owned(), url.as_str().to_owned());
            }
        }
    }

    /// Запись `target` — активная: URL документа и состояние истории — её.
    fn activate<'s>(h: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: usize, url: &Url) {
        let w = h.window(cx);
        h.index.set(cx, target);
        w.set_url(cx, url.clone());
        h.forget_states(cx);
    }

    /// Записи для `navigation` и номер активной.
    pub(crate) fn views(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> (Vec<EntryView>, usize) {
        let list = this.entries.with(cx, |l| l.iter().map(Entry::view).collect());
        (list, this.index.get(cx))
    }

    /// Активная запись для `navigation`.
    pub(crate) fn current_view(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> EntryView {
        let i = this.index.get(cx);
        this.entries.with(cx, |l| l[i].view())
    }

    /// Blink `NavigationHistoryEntry::SetAndSaveState` текущей записи.
    pub(crate) fn set_nav_state(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, s: Option<Serialized>) {
        let i = this.index.get(cx);
        this.entries.with(cx, |l| l[i].nav_state = s);
    }

    /// Blink `NavigateEvent::CommitNow` → `RunURLAndHistoryUpdateSteps` перехваченной навигации:
    /// запись по виду навигации, `currententrychange`, затем `popstate`, если нужен.
    pub(crate) fn commit_intercepted<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        p: &Params,
        fire_popstate: bool,
    ) {
        let w = this.window(cx);
        match p.nav_type {
            NavType::Push => Self::update(this, cx, p.url.clone(), p.state_object.clone(), Handling::Push),
            NavType::Replace => Self::update(this, cx, p.url.clone(), p.state_object.clone(), Handling::Replace),
            NavType::Reload => w.set_url(cx, p.url.clone()),
            NavType::Traverse => {
                let key = p.destination_key.as_deref().unwrap_or_default();
                let Some(t) = this.entries.with(cx, |l| l.iter().position(|e| &*e.key == key)) else { return };
                Self::activate(this, cx, t, &p.url);
            }
        }
        navigation::update_for_navigation(cx, w, p.nav_type);
        if fire_popstate {
            let value = Self::event_state(this, cx);
            events::fire_popstate(cx, w, value);
        }
    }
}

impl Entry {
    fn view(&self) -> EntryView {
        EntryView { key: self.key.clone(), id: self.id.clone(), url: self.url.clone(), nav_state: self.nav_state.clone() }
    }
}

impl HistoryMethods<Dom> for History {
    fn length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<u32> {
        Ok(this.entries.with(cx, |l| u32::try_from(l.len()).unwrap_or(u32::MAX)))
    }
    fn scroll_restoration<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<ScrollRestoration> {
        let i = this.index.get(cx);
        let manual = this.entries.with(cx, |l| l[i].manual);
        Ok(if manual { ScrollRestoration::Manual } else { ScrollRestoration::Auto })
    }
    fn set_scroll_restoration<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        value: ScrollRestoration,
    ) -> Fallible<()> {
        let i = this.index.get(cx);
        this.entries
            .with(cx, |l| l[i].manual = value == ScrollRestoration::Manual);
        Ok(())
    }
    fn state<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsValue<'s>> {
        Ok(Self::state_value(this, cx))
    }
    /// HTML: `go(0)` — перезагрузка документа (Blink `History::go` → `LocalFrame::Reload`).
    fn go<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, delta: i32) -> Fallible<()> {
        if delta == 0 {
            let w = this.window(cx);
            crate::location::reload(cx, w);
            return Ok(());
        }
        Self::traverse(this, cx, delta);
        Ok(())
    }
    fn back<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<()> {
        Self::traverse(this, cx, -1);
        Ok(())
    }
    fn forward<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<()> {
        Self::traverse(this, cx, 1);
        Ok(())
    }
    fn push_state<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        data: JsValue<'s>,
        _title: String,
        url: Option<String>,
    ) -> Fallible<()> {
        Self::push_or_replace(this, cx, data, url, Handling::Push)
    }
    fn replace_state<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        data: JsValue<'s>,
        _title: String,
        url: Option<String>,
    ) -> Fallible<()> {
        Self::push_or_replace(this, cx, data, url, Handling::Replace)
    }
}

/// Blink `EqualIgnoringFragmentIdentifier`: адреса совпадают до `#`.
fn equal_ignoring_fragment(a: &str, b: &str) -> bool {
    a.split('#').next() == b.split('#').next()
}
