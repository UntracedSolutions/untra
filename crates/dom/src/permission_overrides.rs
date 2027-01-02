// Copyright 2018 The Chromium Authors (`content/browser/permissions/permission_overrides.cc`,
// Blink `modules/permissions/permission_status_listener.cc`; BSD-3-Clause, см. LICENSE Chromium).
// Перенос на Rust — Untra (ADR 010 п. 5).
//! Состояние разрешения страницы: замена, выданная автоматизацией (CDP `Browser.setPermission`,
//! `Browser.grantPermissions`), иначе профиль. Это единственное место, где решается состояние:
//! `permissions.query`, `navigator.clipboard` и `navigator.storage` спрашивают [`state`].
//!
//! Замены — у вкладки ([`PermissionOverrides`]): их видят документ, его кадры и воркеры. Без замен
//! ответ — только профиль (`features.permissions`), имени нет — ошибка профиля.
//!
//! Живые `PermissionStatus` держит окно или воркер (Blink `PermissionStatus::HasPendingActivity`: пока
//! жив контекст). Состояние у статусов одного вида права общее ([`Listener`]; Blink — один
//! `PermissionStatusListener` на вид). Смена замен ([`permission_overrides_changed`]) ставит окну
//! по задаче на каждый изменившийся вид: сначала меняется общее состояние, затем каждый статус
//! получает `change`.
//!
//! Воркеру смена приходит в его поток сама ([`PermissionOverrides::replace`]), каждая — отдельным
//! сообщением со снимком списка: занятый воркер получит все по порядку, как извещения браузера.

use crate::Window;
use crate::event_target::EventTargetImpl;
use crate::events::{self, Target};
use crate::global::Global;
use std::cell::{Cell, RefCell};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use untra_bindings::PermissionState;
use untra_js::event_loop::{Sender, TaskSource, channel, post_task};
use untra_js::{Error, Fallible, Gc, Root, Scope, Trace};
use untra_profile::Profile;
use untra_profile::types::PermissionState as Profiled;
use untra_url::{Origin, Url};

/// Замена состояния одного права.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermissionOverride {
    /// (запрашивающий, встраивающий) источники, сериализация [`Origin::serialize`]; `None` — все.
    pub origins: Option<(String, String)>,
    /// Вид права: имя CDP `Browser.PermissionType`.
    pub kind: String,
    pub state: Profiled,
}

/// Список замен и номер его смены.
#[derive(Debug, Default)]
struct List {
    version: u64,
    items: Vec<PermissionOverride>,
}

/// Получатели смен — воркеры ([`watch`]).
#[derive(Default)]
struct Watchers {
    next: u64,
    v: Vec<(u64, Sender<Arc<List>>)>,
}

#[derive(Default)]
struct Shared {
    list: RwLock<Arc<List>>,
    watchers: Mutex<Watchers>,
}

/// Замены вкладки; копии делят одно состояние (страница, её следующие документы и воркеры).
#[derive(Clone, Default)]
pub struct PermissionOverrides(Arc<Shared>);

impl std::fmt::Debug for PermissionOverrides {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PermissionOverrides").field("list", &self.list().items).field("workers", &self.watchers().v.len()).finish()
    }
}

impl PermissionOverrides {
    /// Ставит новый список целиком. При нескольких подходящих действует последняя запись.
    /// Живые воркеры извещаются сразу, живую страницу извещает [`permission_overrides_changed`].
    pub fn replace(&self, list: Vec<PermissionOverride>) {
        // Замок получателей — на всю смену: снимки приходят воркеру в порядке номеров.
        let watchers = self.watchers();
        let list = {
            let mut current = self.0.list.write().unwrap_or_else(|e| e.into_inner());
            *current = Arc::new(List { version: current.version + 1, items: list });
            current.clone()
        };
        for (_, worker) in &watchers.v {
            worker.send(list.clone());
        }
    }

    fn list(&self) -> Arc<List> {
        self.0.list.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn watchers(&self) -> MutexGuard<'_, Watchers> {
        self.0.watchers.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Подписка воркера потока; снята — воркер смен не получает, и его цикл здесь не держится.
struct Watch {
    overrides: PermissionOverrides,
    id: u64,
}

impl Drop for Watch {
    fn drop(&mut self) {
        let id = self.id;
        self.overrides.watchers().v.retain(|(own, _)| *own != id);
    }
}

impl List {
    /// `PermissionOverrides::GetStatus`: замена для источников, затем общая.
    fn get(&self, kind: &str, scope: Option<&Scoped>) -> Option<Profiled> {
        let of_kind = || self.items.iter().rev().filter(|o| o.kind == kind);
        let own = scope.and_then(|s| of_kind().find(|o| o.origins.as_ref().is_some_and(|(r, e)| s.matches(kind, r, e))));
        let state = own.or_else(|| of_kind().find(|o| o.origins.is_none()))?.state;
        // Отказ Storage Access странице не показывается (privacycg.github.io/storage-access).
        Some(if kind == STORAGE_ACCESS && state == Profiled::Denied { Profiled::Prompt } else { state })
    }
}

const STORAGE_ACCESS: &str = "storageAccess";
const TOP_LEVEL_STORAGE_ACCESS: &str = "topLevelStorageAccess";

/// `net::SchemefulSite`: схема и регистрируемый домен; домена нет (IP, `localhost`) — хост.
fn site(origin: &str, domain: impl Fn(&str) -> Option<String>) -> (String, String) {
    let u = Url::parse(origin);
    let host = u.host().to_string();
    (u.protocol().to_string(), domain(&host).unwrap_or(host))
}

/// Источники запроса: кадра и верхнего документа; непрозрачный — `None`.
struct Scoped<'a> {
    requesting: Option<String>,
    embedding: Option<String>,
    domain: &'a dyn Fn(&str) -> Option<String>,
}

impl Scoped<'_> {
    /// `PermissionKey::MakeScopeData`: ключ Storage Access — (сайт, сайт), его верхнего уровня —
    /// (источник, сайт), прочих прав — источник верхнего документа.
    fn matches(&self, kind: &str, requesting: &str, embedding: &str) -> bool {
        let same_site = |own: &Option<String>, o: &str| own.as_deref().is_some_and(|own| site(own, self.domain) == site(o, self.domain));
        match kind {
            STORAGE_ACCESS => same_site(&self.requesting, requesting) && same_site(&self.embedding, embedding),
            TOP_LEVEL_STORAGE_ACCESS => self.requesting.as_deref() == Some(requesting) && same_site(&self.embedding, embedding),
            _ => self.embedding.as_deref() == Some(embedding),
        }
    }
}

thread_local! {
    /// Замены страницы (воркера) потока.
    static CURRENT: RefCell<PermissionOverrides> = RefCell::default();
    /// Подписка воркера этого потока.
    static WATCH: RefCell<Option<Watch>> = const { RefCell::new(None) };
}

fn current() -> Arc<List> {
    CURRENT.with(|c| c.borrow().list())
}

/// Подписывает воркер потока на смену его замен; зовётся в контексте воркера до первого скрипта.
pub(crate) fn watch(cx: &mut Scope<'_, '_>) {
    let worker = channel(cx, TaskSource::DomManipulation, |cx, list: Arc<List>| {
        worker_refresh(cx, &list);
        Ok(())
    });
    let overrides = CURRENT.with(|c| c.borrow().clone());
    let id = {
        let mut w = overrides.watchers();
        w.next += 1;
        let id = w.next;
        w.v.push((id, worker));
        id
    };
    let old = WATCH.with(|w| w.borrow_mut().replace(Watch { overrides, id }));
    drop(old);
}

/// Конец потока воркера: подписка снята.
pub(crate) fn context_destroyed_worker() {
    let watch = WATCH.with(|w| w.borrow_mut().take());
    drop(watch);
}

/// Ставит замены страницы или воркера потока — до первого скрипта, без событий; прежние стираются.
pub fn set_permission_overrides(o: PermissionOverrides) {
    CURRENT.with(|c| *c.borrow_mut() = o);
}

/// Право: ключ `features.permissions` профиля и вид CDP.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Permission {
    pub key: &'static str,
    pub kind: &'static str,
}

/// Состояние и его источник.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Answer {
    Override(PermissionState),
    Profile(PermissionState),
}

impl Answer {
    pub(crate) fn state(self) -> PermissionState {
        match self {
            Answer::Override(s) | Answer::Profile(s) => s,
        }
    }
}

fn convert(s: Profiled) -> PermissionState {
    match s {
        Profiled::Granted => PermissionState::Granted,
        Profiled::Denied => PermissionState::Denied,
        Profiled::Prompt => PermissionState::Prompt,
    }
}

fn origin_of(url: &Url) -> Option<String> {
    let o = Origin::from_url(url);
    (!o.is_opaque()).then(|| o.serialize())
}

fn window_origin<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Option<String> {
    if w.opaque(cx).is_some() {
        return None;
    }
    origin_of(&w.origin_url(cx))
}

/// Замена права `kind` из `list` для документа окна `w` (`None` — глобальный объект воркера).
/// `requested` — запрашивающий источник вместо источника документа ([`embedded_state`]).
fn override_of<'s>(cx: &mut Scope<'s, '_>, list: &List, w: Option<Gc<'s, Window>>, kind: &str, requested: Option<&Origin>) -> Option<Profiled> {
    if list.items.is_empty() {
        return None;
    }
    let Some(w) = w else {
        // Воркер: (источник, источник) — `GetPermissionResultForWorker`.
        let origin = crate::worker::current_scope(cx).and_then(|s| origin_of(&Url::parse(&s.origin())));
        return list.get(kind, Some(&Scoped { requesting: origin.clone(), embedding: origin, domain: &|_| None }));
    };
    let top = crate::submission::top(cx, w);
    let embedding = window_origin(cx, top);
    let requesting = match requested {
        Some(o) => (!o.is_opaque()).then(|| o.serialize()),
        None => window_origin(cx, w),
    };
    let store = top.cookie_store().cloned();
    let domain = |host: &str| store.as_deref().and_then(|s| crate::submission::registrable_domain(s, host));
    list.get(kind, Some(&Scoped { requesting, embedding, domain: &domain }))
}

/// Состояние права для документа окна `w` (`None` — воркер): замена автоматизации, иначе профиль.
pub(crate) fn state<'s>(cx: &mut Scope<'s, '_>, profile: Option<&Profile>, w: Option<Gc<'s, Window>>, p: Permission) -> Fallible<Answer> {
    resolve(cx, &current(), profile, w, p, None)
}

/// Состояние права, о котором документ окна `w` спросил от имени источника `requested`
/// (`requestedOrigin` у `top-level-storage-access`). Чужой источник учитывается только в верхнем
/// документе (`PermissionUtil::ValidateDomainOverride`,
/// `PermissionControllerImpl::GetPermissionResultForEmbeddedRequester`), в кадре ответ — как у [`state`].
pub(crate) fn embedded_state<'s>(
    cx: &mut Scope<'s, '_>,
    profile: Option<&Profile>,
    w: Option<Gc<'s, Window>>,
    p: Permission,
    requested: &Origin,
) -> Fallible<Answer> {
    let top = w.is_some_and(|w| w.parent_window(cx).is_none());
    resolve(cx, &current(), profile, w, p, top.then_some(requested))
}

/// Доступ к хранилищу без выдачи есть только у верхнего документа с обычным источником в безопасном
/// контексте: его состояние и снято в профиль. Кадр любого сайта, непрозрачный источник и
/// небезопасный контекст Chrome показывает как `prompt` (отказ этого права страница не видит).
fn has_storage_access<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> bool {
    w.parent_window(cx).is_none() && window_origin(cx, w).is_some() && w.secure_context(cx)
}

/// `top-level-storage-access` без замены отклонено сразу: контекст небезопасен либо запрашивающий
/// источник непрозрачен или без доверия (http, ftp). У верхнего документа в `sandbox` вместо
/// своего источника берётся источник его URL (`PermissionUtil::GetLastCommittedOriginAsURL`).
fn cannot_embed<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, requested: Option<&Origin>) -> bool {
    let refused = match requested {
        Some(o) => o.is_opaque() || !crate::address::trustworthy(&Url::parse(&o.serialize())),
        None => w.parent_window(cx).is_some() && window_origin(cx, w).is_none(),
    };
    refused || !w.secure_context(cx)
}

fn resolve<'s>(
    cx: &mut Scope<'s, '_>,
    list: &List,
    profile: Option<&Profile>,
    w: Option<Gc<'s, Window>>,
    p: Permission,
    requested: Option<&Origin>,
) -> Fallible<Answer> {
    if let Some(s) = override_of(cx, list, w, p.kind, requested) {
        return Ok(Answer::Override(convert(s)));
    }
    let Some(e) = profile.and_then(|f| f.features.permissions.iter().find(|e| e.name == p.key)) else {
        return Err(Error::Type(format!("Profile error: features.permissions has no state for permission '{}'.", p.key)));
    };
    let state = convert(e.state);
    let Some(w) = w else { return Ok(Answer::Profile(worker_state(cx, p.kind, state))) };
    Ok(Answer::Profile(match p.kind {
        STORAGE_ACCESS if !has_storage_access(cx, w) => PermissionState::Prompt,
        TOP_LEVEL_STORAGE_ACCESS if cannot_embed(cx, w, requested) => PermissionState::Denied,
        _ => state,
    }))
}

/// Состояние без замены в воркере; `of_document` — снятое в профиль у верхнего документа (съёмка
/// Chrome 157). Непрозрачному источнику (`data:`) и небезопасному контексту отказано во всём, отказ
/// Storage Access виден как `prompt`. Выдача `background-fetch` — у документа вкладки
/// (`DownloadRequestLimiter`), у воркера вкладки нет.
fn worker_state(cx: &mut Scope<'_, '_>, kind: &str, of_document: PermissionState) -> PermissionState {
    let trusted = crate::worker::current_scope(cx).is_some_and(|s| s.secure() && origin_of(&Url::parse(&s.origin())).is_some());
    match kind {
        STORAGE_ACCESS => PermissionState::Prompt,
        _ if !trusted => PermissionState::Denied,
        "backgroundFetch" if of_document == PermissionState::Granted => PermissionState::Prompt,
        _ => of_document,
    }
}

/// Состояние вида права в одном контексте: Blink `PermissionStatusListener` вместе с подпиской
/// браузера (`PermissionServiceContext::ObserverSubscription`). Имя и право — первого запроса.
#[derive(Trace)]
pub(crate) struct Listener {
    #[no_trace]
    pub(crate) name: &'static str,
    #[no_trace]
    permission: Permission,
    /// Состояние, видимое странице; его ставит и каждый новый `query` этого вида.
    #[no_trace]
    pub(crate) state: Cell<PermissionState>,
    /// Состояние, о котором страница извещена или вот-вот будет (`last_known_status_` браузера).
    #[no_trace]
    known: Cell<PermissionState>,
    /// Ответ для самого документа при последней смене замен: `requestedOrigin` подписка не знает
    /// (`PermissionControllerImpl::GetSubscriptionCurrentResult`).
    #[no_trace]
    current: Cell<Option<PermissionState>>,
    /// Номер последней учтённой смены: более ранние извещения подписка не застала.
    #[no_trace]
    version: Cell<u64>,
}

/// Статус номер `i` контекста; у окна без статусов `WindowActivity` не создаётся.
fn status_at<'s>(cx: &mut Scope<'s, '_>, g: Global<'s>, i: usize) -> Option<Gc<'s, EventTargetImpl>> {
    match g {
        Global::Window(w) => w.activity(cx)?.permission_statuses.get(cx, i),
        Global::Worker(s) => s.permission_statuses.get(cx, i),
    }
}

fn hold<'s>(cx: &mut Scope<'s, '_>, g: Global<'s>, status: Gc<'s, EventTargetImpl>) {
    match g {
        Global::Window(w) => Window::ensure_activity(w, cx).permission_statuses.push(cx, status),
        Global::Worker(s) => s.permission_statuses.push(cx, status),
    }
}

/// Окно контекста (`None` — воркер) для [`state`].
fn window<'s>(g: Global<'s>) -> Option<Gc<'s, Window>> {
    match g {
        Global::Window(w) => Some(w),
        Global::Worker(_) => None,
    }
}

fn same_kind<'s>(cx: &mut Scope<'s, '_>, g: Global<'s>, kind: &str) -> Option<Gc<'s, Listener>> {
    let mut i = 0;
    while let Some(status) = status_at(cx, g, i) {
        i += 1;
        if let Some(l) = status.permission.get(cx).filter(|l| l.permission.kind == kind) {
            return Some(l);
        }
    }
    None
}

/// Разобранный дескриптор `query`: имя `PermissionStatus.name` (Blink `PermissionNameToString`),
/// право (вид — Blink `PermissionDescriptorInfoToPermissionType`) и `requestedOrigin`.
pub(crate) struct Query {
    pub(crate) name: &'static str,
    pub(crate) permission: Permission,
    pub(crate) requested: Option<Origin>,
}

impl Query {
    pub(crate) fn answer<'s>(&self, cx: &mut Scope<'s, '_>, profile: Option<&Profile>, w: Option<Gc<'s, Window>>) -> Fallible<PermissionState> {
        Ok(match &self.requested {
            Some(o) => embedded_state(cx, profile, w, self.permission, o)?,
            None => state(cx, profile, w, self.permission)?,
        }
        .state())
    }
}

/// `PermissionStatus` с ответом `answer` на `query`, подписанный на смену замен (Blink
/// `Permissions::TaskComplete`, `PermissionStatus::Take`).
pub(crate) fn listen<'s>(cx: &mut Scope<'s, '_>, query: &Query, answer: PermissionState) -> Gc<'s, EventTargetImpl> {
    let g = Global::current(cx).filter(|g| !g.closed(cx));
    if let Some(g) = g
        && let Some(l) = same_kind(cx, g, query.permission.kind)
    {
        l.state.set(answer);
        let status = EventTargetImpl::new_permission(cx, l);
        hold(cx, g, status);
        return status;
    }
    let l = Gc::new(
        cx,
        Listener {
            name: query.name,
            permission: query.permission,
            state: Cell::new(answer),
            known: Cell::new(answer),
            current: Cell::new(None),
            version: Cell::new(0),
        },
    );
    let status = EventTargetImpl::new_permission(cx, l);
    if let Some(g) = g {
        hold(cx, g, status);
        let (profile, w, list) = (g.profile(), window(g), current());
        l.version.set(list.version);
        l.current.set(resolve(cx, &list, profile.as_deref(), w, query.permission, None).ok().map(Answer::state));
        // Замены могли смениться между запросом и ответом (`CreateSubscription` сверяет их заново).
        if let Ok(now) = query.answer(cx, profile.as_deref(), w)
            && l.known.replace(now) != now
        {
            notify(cx, l, now);
        }
    }
    status
}

/// Контекст окна уничтожен: его статусы больше не держатся и не извещаются.
pub(crate) fn context_destroyed<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let Some(held) = w.activity(cx) else { return };
    while let Some(i) = held.permission_statuses.len(cx).checked_sub(1) {
        held.permission_statuses.remove(cx, i);
    }
}

/// Замены страницы изменились: статусы окон дерева кадров `top` пересчитываются, изменившиеся
/// получают `change` задачей цикла.
pub fn permission_overrides_changed<'s>(cx: &mut Scope<'s, '_>, top: Gc<'s, Window>) {
    let docs = crate::rendering::documents(cx, top);
    let mut i = 0;
    while let Some(w) = docs.v.get(cx, i) {
        i += 1;
        refresh(cx, w);
        crate::geolocation::permission_changed(cx, w);
    }
}

fn refresh<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let list = current();
    for (l, now) in changed(cx, Global::Window(w), &list) {
        let wrapper = untra_js::to_js(cx, w);
        untra_js::with_context_of(cx, wrapper, |cx| {
            let l = l.get(cx);
            notify(cx, l, now);
        });
    }
}

/// Извещение дошло до воркера: оно само — задача его цикла, поэтому события наступают сразу.
fn worker_refresh(cx: &mut Scope<'_, '_>, list: &List) {
    let Some(g) = Global::current(cx) else { return };
    for (l, now) in changed(cx, g, list) {
        let l = l.get(cx);
        deliver(cx, l, now);
    }
}

/// Подписки контекста, чьё состояние по списку `list` странице ещё не известно
/// (`ObserverSubscription::OnPermissionStatusChanged`).
fn changed<'s>(cx: &mut Scope<'s, '_>, g: Global<'s>, list: &List) -> Vec<(Root<Listener>, PermissionState)> {
    let (profile, w) = (g.profile(), window(g));
    let mut listeners: Vec<Root<Listener>> = Vec::new();
    let mut i = 0;
    while let Some(status) = status_at(cx, g, i) {
        i += 1;
        if let Some(l) = status.permission.get(cx).filter(|l| !listeners.iter().any(|known| Gc::ptr_eq(known.get(cx), *l))) {
            listeners.push(Root::new(l));
        }
    }
    let mut out = Vec::new();
    for root in listeners {
        let l = root.get(cx);
        if list.version <= l.version.get() {
            continue;
        }
        l.version.set(list.version);
        // Замена снята, а в профиле права нет: нового состояния нет.
        let Ok(now) = resolve(cx, list, profile.as_deref(), w, l.permission, None).map(Answer::state) else { continue };
        if l.current.replace(Some(now)) != Some(now) && l.known.replace(now) != now {
            out.push((root, now));
        }
    }
    out
}

/// Новое состояние — задачей текущего контекста.
fn notify<'s>(cx: &mut Scope<'s, '_>, l: Gc<'s, Listener>, now: PermissionState) {
    let l = Root::new(l);
    post_task(cx, TaskSource::DomManipulation, move |cx| {
        let l = l.get(cx);
        deliver(cx, l, now);
        Ok(())
    });
}

/// Blink `PermissionStatusListener::OnPermissionStatusChange`: состояние у статусов общее, поэтому
/// меняется у всех до первого события; контекст закрыт — события нет. `close()` воркера в обработчике
/// контекст не уничтожает: остальные статусы событие получают.
fn deliver<'s>(cx: &mut Scope<'s, '_>, l: Gc<'s, Listener>, now: PermissionState) {
    let Some(g) = Global::current(cx).filter(|g| !g.closed(cx)) else { return };
    if l.state.replace(now) == now {
        return;
    }
    let mut own: Vec<Root<EventTargetImpl>> = Vec::new();
    let mut i = 0;
    while let Some(status) = status_at(cx, g, i) {
        i += 1;
        if status.permission.get(cx).is_some_and(|its| Gc::ptr_eq(its, l)) {
            own.push(Root::new(status));
        }
    }
    for status in &own {
        if window(g).is_some() && g.closed(cx) {
            return;
        }
        let status = status.get(cx);
        events::fire(cx, Target::Plain(status), "change", false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(origins: Option<(&str, &str)>, kind: &str, state: Profiled) -> PermissionOverride {
        PermissionOverride { origins: origins.map(|(r, e)| (r.into(), e.into())), kind: kind.into(), state }
    }

    /// Домены: два последних ярлыка имени, у IP и `localhost` домена нет.
    fn domain(host: &str) -> Option<String> {
        let mut dots = host.rmatch_indices('.');
        dots.next()?;
        if host.ends_with(|c: char| c.is_ascii_digit()) {
            return None;
        }
        Some(dots.next().map_or(host, |(i, _)| &host[i + 1..]).to_owned())
    }

    fn get(list: &[PermissionOverride], kind: &str, requesting: Option<&str>, embedding: Option<&str>) -> Option<Profiled> {
        let o = PermissionOverrides::default();
        o.replace(list.to_vec());
        o.list().get(kind, Some(&Scoped { requesting: requesting.map(Into::into), embedding: embedding.map(Into::into), domain: &domain }))
    }

    const A: &str = "https://a.test";
    const B: &str = "https://b.test";

    #[test]
    fn default_key_is_the_top_origin() {
        let list = [set(Some((A, A)), "geolocation", Profiled::Granted)];
        assert_eq!(get(&list, "geolocation", Some(A), Some(A)), Some(Profiled::Granted));
        assert_eq!(get(&list, "geolocation", Some(B), Some(A)), Some(Profiled::Granted));
        assert_eq!(get(&list, "geolocation", None, Some(A)), Some(Profiled::Granted));
        assert_eq!(get(&list, "geolocation", Some(A), Some(B)), None);
        assert_eq!(get(&list, "geolocation", Some(A), None), None);
        assert_eq!(get(&list, "geolocation", Some("https://a.test:8443"), Some("https://a.test:8443")), None);
        assert_eq!(get(&list, "midi", Some(A), Some(A)), None);
    }

    #[test]
    fn own_origin_wins_over_the_general_one() {
        let list = [set(Some((A, A)), "geolocation", Profiled::Denied), set(None, "geolocation", Profiled::Granted)];
        assert_eq!(get(&list, "geolocation", Some(A), Some(A)), Some(Profiled::Denied));
        assert_eq!(get(&list, "geolocation", Some(B), Some(B)), Some(Profiled::Granted));
        assert_eq!(get(&list, "geolocation", None, None), Some(Profiled::Granted));
    }

    #[test]
    fn storage_access_is_keyed_by_sites_and_hides_denial() {
        let list = [set(Some(("https://x.b.test", A)), STORAGE_ACCESS, Profiled::Granted)];
        assert_eq!(get(&list, STORAGE_ACCESS, Some("https://y.b.test:444"), Some("https://w.a.test")), Some(Profiled::Granted));
        assert_eq!(get(&list, STORAGE_ACCESS, Some("http://x.b.test"), Some(A)), None);
        assert_eq!(get(&list, STORAGE_ACCESS, Some(A), Some(A)), None);
        let ip = [set(Some(("http://127.0.0.1:1", "http://127.0.0.1:1")), STORAGE_ACCESS, Profiled::Granted)];
        assert_eq!(get(&ip, STORAGE_ACCESS, Some("http://127.0.0.1:2"), Some("http://127.0.0.1:1")), Some(Profiled::Granted));
        assert_eq!(get(&ip, STORAGE_ACCESS, Some("http://localhost:1"), Some("http://127.0.0.1:1")), None);
        let denied = [set(None, STORAGE_ACCESS, Profiled::Denied)];
        assert_eq!(get(&denied, STORAGE_ACCESS, Some(A), Some(A)), Some(Profiled::Prompt));
    }

    #[test]
    fn top_level_storage_access_is_keyed_by_origin_and_site() {
        let list = [set(Some(("https://x.b.test", A)), TOP_LEVEL_STORAGE_ACCESS, Profiled::Granted)];
        assert_eq!(get(&list, TOP_LEVEL_STORAGE_ACCESS, Some("https://x.b.test"), Some("https://w.a.test")), Some(Profiled::Granted));
        assert_eq!(get(&list, TOP_LEVEL_STORAGE_ACCESS, Some("https://y.b.test"), Some(A)), None);
    }

    #[test]
    fn last_record_of_the_same_key_wins() {
        let list = [
            set(Some(("https://x.a.test", A)), STORAGE_ACCESS, Profiled::Granted),
            set(Some((A, A)), STORAGE_ACCESS, Profiled::Denied),
        ];
        assert_eq!(get(&list, STORAGE_ACCESS, Some(A), Some(A)), Some(Profiled::Prompt));
    }
}
