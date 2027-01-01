//! `link rel=modulepreload` (HTML «link type modulepreload», Blink `HTMLLinkElement::Process` →
//! `LinkLoader::LoadLink` → `PreloadHelper::ModulePreloadIfNeeded`): запрос модуля в карту модулей
//! документа — у исполнителя скриптов документа ([`crate::ScriptHost::module_preload`]).

use crate::node::{self, Node, Quirks, window_of};
use crate::parser::doc_host;
use crate::subresources::{CrossOrigin, Env, cross_origin, dangling, is_html_space, strip};
use untra_js::event_loop::{TaskSource, post_task};
use untra_js::{Gc, Root, Scope};
use std::cell::Cell;

thread_local! {
    /// На потоке создавался HTML-элемент `link`: без него вставка `link` не ищет.
    static SEEN: Cell<bool> = const { Cell::new(false) };
}

/// Создан HTML-элемент `local`.
pub(crate) fn element_created_name(local: &str) {
    if local == "link" {
        SEEN.set(true);
    }
}

/// Тип модуля `link rel=modulepreload` по `as` (Blink `ModulePreloadIfNeeded`, флаг
/// `ModulePreloadStyleJson` включён): назначение запроса и тип записи карты модулей.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModulePreloadAs {
    /// Нет `as`, пустой или `script`: модуль JavaScript, назначение `script`.
    Script,
    /// `style`: модуль CSS, назначение `style`.
    Style,
    /// `json`: модуль JSON, назначение `json`.
    Json,
}

/// Запрос `link rel=modulepreload` (Blink `ModuleScriptFetchRequest` из `ModulePreloadIfNeeded`):
/// разобранный `href`, тип модуля и атрибуты запроса как есть.
pub struct ModulePreload {
    pub url: url::Url,
    pub module: ModulePreloadAs,
    pub cross_origin: Option<CrossOrigin>,
    /// Значение `referrerpolicy` как есть.
    pub referrer_policy: Option<String>,
    /// Значение `integrity` как есть.
    pub integrity: Option<String>,
    /// `nonce` элемента — для CSP (Blink `ModulePreloadIfNeeded`).
    pub nonce: String,
}

/// Ожидание итога `link rel=modulepreload` (Blink `PendingLinkPreload`): новая обработка `link`
/// и его снятие отменяют прежнее (`LinkLoader::Abort`).
pub struct PendingModulePreload {
    link: Root<Node>,
    /// Номер обработки `link` ([`crate::node::NodeRare::module_preload`]).
    turn: u32,
}

impl PendingModulePreload {
    /// Итог загрузки: `load` (`ok`) или `error` у `link` задачей `Networking` (Blink
    /// `ModuleMap::Entry::DispatchFinishedNotificationAsync` → `LinkLoader::NotifyModuleLoadFinished`),
    /// если ожидание к ней не отменено. `load` окна не задерживает (Blink
    /// `IsLoadEventBlockingResourceType`: скрипт — нет).
    pub fn finish(self, cx: &mut Scope<'_, '_>, ok: bool) {
        post_task(cx, TaskSource::Networking, move |cx| {
            let el = self.link.get(cx);
            let current = el.rare(cx).is_some_and(|r| r.module_preload.get(cx) == self.turn);
            let doc = crate::shadow::including_root(cx, el);
            if current && doc.is_document() && doc_host(cx, doc).is_some_and(|h| h.strong_count() > 0) {
                crate::fire_element_event(cx, el, if ok { "load" } else { "error" });
            }
            Ok(())
        });
    }
}

/// `link` вставлен: каждый подключённый `link` вставленных деревьев от `first` до `until` (не
/// включая) — [`process`] (Blink `HTMLLinkElement::InsertedInto` → `Process`).
pub(crate) fn inserted<'s>(cx: &mut Scope<'s, '_>, first: Option<Gc<'s, Node>>, until: Option<Gc<'s, Node>>) {
    let Some(first) = first.filter(|_| SEEN.get()) else { return };
    let doc = crate::shadow::including_root(cx, first);
    if !doc.is_document() || doc_host(cx, doc).is_none() {
        return;
    }
    let mut root = Some(first);
    while let Some(r) = root.filter(|r| !until.is_some_and(|u| Gc::ptr_eq(*r, u))) {
        root = r.next_sibling(cx);
        let mut cur = Some(r);
        while let Some(n) = cur {
            if n.is_html_element("link") {
                process(cx, n);
            }
            cur = crate::shadow::next_including(cx, n, r);
        }
    }
}

/// «Attribute change steps» `link` (Blink `HTMLLinkElement::ParseAttribute`): `rel`, `href`,
/// `type`, `as`, `media` — при новом значении, `sizes` — всегда, снятие `disabled` — [`process`].
/// `old` — прежнее значение, новое — у элемента.
pub(crate) fn attr_changed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, local: &str, old: Option<&str>) {
    if !el.is_html_element("link") {
        return;
    }
    let new = el.attribute(cx, local);
    let process_now = match local {
        "rel" | "href" | "type" | "as" => new.as_deref() != old,
        // Blink хранит `media` в нижнем регистре и сравнивает с прежним как есть.
        "media" => new.map(|m| m.to_ascii_lowercase()).as_deref() != old,
        "sizes" => true,
        "disabled" => old.is_some() && new.is_none(),
        _ => false,
    };
    if process_now {
        process(cx, el);
    }
}

/// Blink `LinkLoader::LoadLink`: прежнее ожидание отменяется, затем `ShouldLoadLink` и
/// `ModulePreloadIfNeeded` для `link` `el` с `modulepreload` в `rel`:
/// `link` в дереве документа окна с исполнителем скриптов, без `expect` в `rel`, `href` без
/// висячей разметки; пустой или неразборный `href`, несовпавший `media` — ничего (Chrome —
/// предупреждение консоли); недопустимый `as` — `error` задачей `Networking` без запроса; иначе
/// запрос исполнителю.
fn process<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    if let Some(r) = el.rare(cx) {
        let turn = r.module_preload.get(cx);
        r.module_preload.set(cx, turn.wrapping_add(1));
    }
    let doc = crate::shadow::including_root(cx, el);
    if !doc.is_document() {
        return;
    }
    let Some(w) = window_of(cx, doc) else { return };
    let Some(host) = doc_host(cx, doc).and_then(|h| h.upgrade()) else { return };
    let rel = el.attribute(cx, "rel").unwrap_or_default();
    let has = |t: &str| rel.split(is_html_space).any(|x| x.eq_ignore_ascii_case(t));
    if !has("modulepreload") || has("expect") {
        return;
    }
    let href = el.attribute(cx, "href").unwrap_or_default();
    let href = strip(&href);
    if dangling(href) || href.is_empty() {
        return;
    }
    let module = match el.attribute(cx, "as").unwrap_or_default().to_ascii_lowercase().as_str() {
        "" | "script" => ModulePreloadAs::Script,
        "style" => ModulePreloadAs::Style,
        "json" => ModulePreloadAs::Json,
        _ => {
            pending(cx, el).finish(cx, false);
            return;
        }
    };
    let Ok(url) = node::encoding_parse_url(cx, el, href) else { return };
    let Some(url) = crate::address::to_boundary(&url) else { return };
    if let Some(media) = el.attribute(cx, "media").filter(|m| !m.is_empty()) {
        let quirks = doc.quirks(cx) == Quirks::Full;
        if !Env::cached(cx, w, quirks).media_matches(&media.to_ascii_lowercase()) {
            return;
        }
    }
    let request = ModulePreload {
        url,
        module,
        cross_origin: cross_origin(el.attribute(cx, "crossorigin").as_deref()),
        referrer_policy: el.attribute(cx, "referrerpolicy"),
        integrity: el.attribute(cx, "integrity"),
        nonce: crate::csp::element_nonce(cx, el),
    };
    let pending = pending(cx, el);
    host.module_preload(cx, request, pending);
}

/// Ожидание текущей обработки `link` `el`.
fn pending<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> PendingModulePreload {
    let turn = el.ensure_rare(cx).module_preload.get(cx);
    PendingModulePreload { link: Root::new(el), turn }
}
