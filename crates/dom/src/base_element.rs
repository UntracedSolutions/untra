//! Адрес элемента `<base>` (Blink `Document::ProcessBaseElement`, `base_element_url_`): `href`
//! первого `base` документа разбирается один раз — от запасного адреса (HTML «fallback base URL»)
//! на момент изменения самого `base` — и запоминается в данных документа ([`BaseElementUrl`]):
//! смена URL документа его не меняет. Изменение запоминает только запасной адрес, дерево
//! обходится при первом чтении после него.

use crate::node::{Node, next_in_tree, root_of};
use std::cell::Cell;
use untra_js::{Gc, Scope};
use untra_url::Url;

/// Адрес базы документа из его `<base>`.
#[derive(Default)]
pub(crate) enum BaseElementUrl {
    /// `base` с непустым `href` нет: действует текущий запасной адрес.
    #[default]
    None,
    /// `base` изменился при таком запасном адресе; `href` ещё не искали.
    Changed(Box<Url>),
    Frozen(Box<Frozen>),
}

pub(crate) struct Frozen {
    /// Значение `href`, из которого получен `url`.
    href: String,
    url: Url,
}

thread_local! {
    /// На потоке создавался HTML-элемент `base`: без него вставка и удаление его не ищут.
    static SEEN: Cell<bool> = const { Cell::new(false) };
    /// Обходы документа в поисках `base` ([`base_walk_count_for_testing`]).
    static WALKS: Cell<u64> = const { Cell::new(0) };
}

/// Число обходов документа в поисках `<base href>` на потоке: повторные чтения базового URL без
/// смены `base` документ не обходят.
pub fn base_walk_count_for_testing() -> u64 {
    WALKS.get()
}

pub(crate) fn saw_base() {
    SEEN.set(true);
}

/// Запомненный адрес `<base>` документа `doc`; `None` — действует запасной адрес.
pub(crate) fn frozen_url<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<Url> {
    let rare = doc.rare(cx)?;
    let changed = rare.base_url.with(cx, |b| match b {
        BaseElementUrl::Changed(fallback) => Some((**fallback).clone()),
        _ => None,
    });
    if let Some(fallback) = changed {
        let url = first_href(cx, doc).map_or(BaseElementUrl::None, |href| freeze(href, fallback));
        rare.base_url.set(cx, url);
    }
    rare.base_url.with(cx, |b| match b {
        BaseElementUrl::Frozen(f) => Some(f.url.clone()),
        _ => None,
    })
}

/// Blink `ProcessBaseElement` и `UpdateBaseURL`: пустой после обрезки `href` — базы нет, `data:` и
/// `javascript:` — сам `fallback`, недопустимый адрес — `about:blank` (`Document::BaseURL`).
fn freeze(href: String, fallback: Url) -> BaseElementUrl {
    let stripped = href.trim_matches(crate::hints::is_html_space);
    if stripped.is_empty() {
        return BaseElementUrl::None;
    }
    let mut url = Url::join(&fallback, stripped);
    if matches!(url.protocol(), "data" | "javascript") {
        url = fallback;
    }
    if !url.is_valid() {
        url = Url::parse(crate::node::ABOUT_BLANK);
    }
    BaseElementUrl::Frozen(Box::new(Frozen { href, url }))
}

fn first_href<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<String> {
    WALKS.set(WALKS.get() + 1);
    let mut cur = Some(doc);
    while let Some(n) = cur {
        if n.is_html_element("base")
            && let Some(href) = n.attribute(cx, "href")
        {
            return Some(href);
        }
        cur = next_in_tree(cx, n, doc);
    }
    None
}

/// Поддерево `child` (с тенями) вставлено в `parent` или снято с него (Blink
/// `HTMLBaseElement::InsertedInto`/`RemovedFrom`); зовётся после смены связей.
pub(crate) fn subtree_changed<'s>(cx: &mut Scope<'s, '_>, parent: Gc<'s, Node>, child: Gc<'s, Node>) {
    if !SEEN.get() {
        return;
    }
    let mut cur = Some(child);
    while let Some(n) = cur {
        if n.is_html_element("base") {
            let root = crate::shadow::including_root(cx, parent);
            if root.is_document() {
                changed(cx, root, false);
            }
            return;
        }
        cur = crate::shadow::next_including(cx, n, child);
    }
}

/// Атрибут `local` элемента `el` записан или снят (Blink `HTMLBaseElement::ParseAttribute`:
/// `href` и `target`, только в дереве документа).
pub(crate) fn attr_changed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, local: &str) {
    if !matches!(local, "href" | "target") || !el.is_html_element("base") {
        return;
    }
    let root = root_of(cx, el);
    if root.is_document() {
        changed(cx, root, local == "target");
    }
}

/// Пересчёт адреса от текущего запасного; `same_href` — `href` первого `base` прежний, искать его
/// заново не нужно.
fn changed<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, same_href: bool) {
    let fallback = crate::node::fallback_base_url(cx, doc);
    doc.ensure_rare(cx).base_url.with(cx, |b| {
        *b = match std::mem::take(b) {
            BaseElementUrl::None if same_href => BaseElementUrl::None,
            BaseElementUrl::Frozen(f) if same_href => freeze(f.href, fallback),
            _ => BaseElementUrl::Changed(Box::new(fallback)),
        }
    });
}
