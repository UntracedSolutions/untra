//! Описание поиска (OpenSearch), которое браузер сам запрашивает после `load` главного кадра
//! (ADR 151). Blink: `Document::OpenSearchDescriptionURL` (`document.cc`) → браузерный
//! `SearchEngineTabHelper` → `TemplateURLFetcher`. Страница в этом не участвует: ссылка читается
//! из DOM, запрос идёт загрузчиком страницы. Ответ не разбирается — запрос единственный
//! наблюдаемый эффект. Правило браузерной части — по пробе Chrome 157: главный документ с путём
//! `/` (адрес `/deep/page`, `/index.html` не запрашиваются), один запрос на адрес описания.

use crate::fetcher::CancelOnDrop;
use crate::lifecycle::Lifecycles;
use crate::loader::{Cancel, Destination, LoadResult, Reply, ResourceLoader};
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;
use untra_bindings::DocumentMethods;
use untra_dom::{Node, Window};
use untra_js::event_loop::{self, TaskSource};
use untra_js::{Gc, Root, Scope};
use url::Url;

const OSD_TYPE: &str = "application/opensearchdescription+xml";

/// Подключение к странице: после каждого `load` главного кадра — поиск ссылки и запрос.
pub(crate) fn watch<'s>(_cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, loader: Option<Arc<dyn ResourceLoader>>, log: &Lifecycles) {
    let window = Root::new(window);
    let asked = Rc::new(RefCell::new(HashSet::<Url>::new()));
    log.on_main_load(move |cx| {
        let w = window.get(cx);
        update(cx, w, &loader, &asked);
    });
}

fn update<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, loader: &Option<Arc<dyn ResourceLoader>>, asked: &Rc<RefCell<HashSet<Url>>>) {
    let doc_url = w.url(cx);
    if !crate::resources::fetchable(&doc_url) || doc_url.path() != "/" {
        return;
    }
    let Some(url) = description_url(cx, w) else { return };
    if !crate::resources::fetchable(&url) || !asked.borrow_mut().insert(url.clone()) {
        return;
    }
    // Запрос браузера, не страницы: учётные данные хоста, без реферера, CSP документа не
    // применяется (проба: `default-src 'none'` запрос не останавливает).
    let mut request = crate::resources::request(cx, w, url, Destination::Empty, None, None);
    request.referrer = None;
    let cancel = Cancel::default();
    let abandon = CancelOnDrop(cancel.clone());
    // Ответ не разбирается; сбой сети страницу не трогает. Ожидание брошено циклом — отмена.
    let reply = Reply::to_loop(event_loop::remote(cx, TaskSource::Networking, move |_cx, _r: Option<LoadResult>| {
        let _abandon = abandon;
        Ok(())
    }))
    .with_cancel(cancel);
    match loader {
        Some(loader) => loader.start(request, reply),
        None => reply.send(Err(crate::loader::LoadError("no loader".into()))),
    }
}

/// `Document::OpenSearchDescriptionURL`: первая ссылка среди детей `<head>` (не потомков) с
/// `type` и `rel` целиком — без учёта ASCII-регистра — и непустым разобранным `href`.
fn description_url<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Option<Url> {
    let doc = w.document(cx);
    let head = <Node as DocumentMethods<untra_dom::Dom>>::head(doc, cx)?;
    let base = untra_dom::document_base_url(cx, w);
    let mut cur = head.first_child(cx);
    while let Some(n) = cur {
        cur = n.next_sibling(cx);
        if !n.is_html_element("link") {
            continue;
        }
        let is = |cx: &mut Scope<'_, '_>, name: &str, want: &str| n.attribute(cx, name).is_some_and(|v| v.eq_ignore_ascii_case(want));
        if !is(cx, "type", OSD_TYPE) || !is(cx, "rel", "search") {
            continue;
        }
        let raw = n.attribute(cx, "href").unwrap_or_default();
        let raw = raw.trim_matches(|c: char| matches!(c, '\t' | '\n' | '\x0c' | '\r' | ' '));
        if raw.is_empty() {
            continue;
        }
        // Первая подходящая ссылка решает: адрес не разобран — запроса нет.
        return base.join(raw).ok();
    }
    None
}
