//! Таблицы стилей ресурсов окна (Blink `CSSStyleSheetResource` → `StyleSheetContents`):
//! декодирование ответа, разбор, запросы `@import` и полнота таблицы с импортами.
//!
//! Ответ таблицы (`subresources::subresource_done`) разбирается один раз на окно: текст — только
//! у пригодного ответа ([`can_use`], Blink `CanUseSheet`), иначе таблица пустая. Правила
//! `@import` верхнего уровня запрашиваются сразу после разбора (Blink
//! `StyleSheetContents::ParserAppendRule` → `StyleRuleImport::RequestStyleSheet`): адрес — от
//! адреса ответа родителя, кодировка по умолчанию — родителя, реферер — адрес родителя, политика
//! реферера — `referrer-policy()` правила, иначе заголовок `Referrer-Policy` ответа родителя
//! (`CSSStyleSheetResource::GetReferrerPolicy`), иначе политика документа. Таблица `<style>`
//! создаётся при разборе закрывающего тега, вставке в документ и смене текста (Blink
//! `StyleElement::Process`), тогда же запрашиваются её импорты ([`style_changed`]).
//! У Blink каждый `link` и каждое правило `@import` — свой экземпляр таблицы: цикл импорта зависит
//! от предков экземпляра ([`Chain`], [`instance`]), разобранная таблица ресурса — общая.
//! Таблица в каскаде, когда загружены она и все импорты ([`complete`], Blink
//! `StyleSheetContents::IsLoading`); набор таблиц документа собирает `style.rs`.

use crate::cssom_sheets::{Overlay, SheetKey, overlay};
use crate::events::{self, Target};
use crate::node::{Node, Quirks};
use crate::subresources::{self, Delivery, Entry, Fetch, Subresource};
use crate::window::Window;
use encoding_rs::Encoding;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::Arc;
use untra_css::{self as css, Context};
use untra_js::event_loop::{TaskSource, post_task};
use untra_js::{Gc, Root, Scope};

/// Разобранная таблица ресурса окна.
pub(crate) struct Parsed {
    /// Адрес ответа (после перенаправлений) — база `url()` и `@import`.
    pub(crate) url: String,
    pub(crate) sheet: Arc<css::StyleSheet>,
    /// Правила `@import` верхнего уровня по порядку (`None` — адрес не разобрался или это адрес
    /// самой таблицы).
    pub(crate) imports: Vec<Option<Import>>,
    /// Среди прямых импортов есть негодный адрес: таблица загружена с ошибкой (Blink
    /// `StyleSheetContents::DidLoadErrorOccur`).
    pub(crate) bad_import: bool,
    /// Политика реферера из заголовка `Referrer-Policy` ответа.
    pub(crate) referrer_policy: Option<String>,
    /// Таблицу создал изолированный мир (Blink `CSSParserContext::JavascriptWorld`): её импорты и
    /// шрифты грузятся без записи `resource`.
    pub(crate) isolated: bool,
}

/// Адреса (без фрагмента) предков экземпляра таблицы — ответа и запроса каждого.
pub(crate) type Chain = BTreeSet<String>;

/// Правило `@import` разобранной таблицы.
#[derive(Clone)]
pub(crate) struct Import {
    /// Ключ ресурса.
    pub(crate) key: String,
    /// Адрес без фрагмента.
    target: String,
    /// Адреса (без фрагмента) таблицы с правилом: ответа и запроса.
    sheet: Arc<[String]>,
    fetch: Fetch,
    /// Кодировка по умолчанию — таблицы с правилом (Blink `FetchParameters::SetCharset`).
    encoding: &'static Encoding,
}

impl Import {
    /// Ключ ресурса импортированной таблицы.
    pub(crate) fn key(&self) -> &str {
        &self.key
    }

    /// Предки импортированной таблицы, если таблица с правилом — экземпляр с предками `chain`;
    /// `None` — цикл (Blink `StyleRuleImport::RequestStyleSheet`: адрес есть в цепочке родителей).
    fn enter(&self, chain: &Chain) -> Option<Chain> {
        if chain.contains(&self.target) {
            return None;
        }
        let mut chain = chain.clone();
        chain.extend(self.sheet.iter().cloned());
        Some(chain)
    }
}

/// Таблицы стилей ресурсов окна.
#[derive(Default)]
pub(crate) struct Store {
    parsed: HashMap<String, Arc<Parsed>>,
    /// Таблицы `<style>` по тексту и базовому адресу (Blink `StyleEngine::text_to_sheet_cache_`).
    inline: HashMap<(String, String), Arc<Parsed>>,
    /// Кодировки запрошенных таблиц по умолчанию.
    encodings: HashMap<String, &'static Encoding>,
    /// Ключи таблиц, запрошенных с блокировкой отрисовки: их импорты блокируют тоже (Blink
    /// `StyleRuleImport::RequestStyleSheet`: `GetRenderBlockingBehavior` корневой таблицы).
    blocking: HashSet<String>,
    /// Ключи чужих таблиц — ответов без CORS другого источника (Blink
    /// `CSSParserContext::IsOriginClean` ложно).
    dirty: HashSet<String>,
    /// Ключи таблиц, запрошенных изолированным миром ([`Parsed::isolated`]).
    isolated: HashSet<String>,
    /// Экземпляры таблиц по ключу ресурса: предки каждого (у таблицы `link` — пусто); экземпляра с
    /// лишними предками против другого импорта нет ([`Store::enter`]).
    instances: HashMap<String, Vec<Chain>>,
    /// Ключи загрузок без элемента — импорты и изображения стилей: пока грузятся, задерживают
    /// `load` окна (Blink: загрузчик документа, `ResourceFetcher` без `IsLinkPreload`).
    own: HashSet<String>,
    /// Имя предпочитаемого набора таблиц (Blink `StyleEngine::preferred_stylesheet_set_name_`):
    /// первое заданное остаётся.
    preferred: Option<String>,
    /// Политика реферера документа ([`Window::referrer_policy`]).
    pub(crate) referrer_policy: Option<&'static str>,
}

/// Таблица ресурса как источник запросов `url()` (Blink `CSSParserContext`).
#[derive(Clone, Debug)]
pub(crate) struct Source {
    /// Адрес ответа таблицы — реферер.
    pub(crate) url: url::Url,
    /// Политика реферера.
    pub(crate) policy: String,
    /// Таблица чужая ([`Fetch::untimed`]).
    pub(crate) dirty: bool,
}

impl Store {
    /// Таблица `key` запрошена с блокировкой отрисовки.
    pub(crate) fn block(&mut self, key: &str) {
        self.blocking.insert(key.to_owned());
    }

    pub(crate) fn parsed(&self, key: &str) -> Option<Arc<Parsed>> {
        self.parsed.get(key).cloned()
    }

    /// Источник запросов изображений таблицы ресурса с адресом ответа `base` (без фрагмента;
    /// Blink `CSSImageValue::PrepareFetch`): реферер — адрес таблицы и политика её заголовка, без него —
    /// по умолчанию платформы (`MojoReferrerPolicyResolveDefault`), не документа. `None` — не
    /// таблица ресурса. У ответов одного адреса (режимы CORS) — первый по ключу.
    pub(crate) fn source(&self, base: &str) -> Option<Source> {
        let same = |p: &Parsed| p.url.split('#').next() == Some(base);
        let (key, p) = self.parsed.iter().filter(|(_, p)| same(p)).min_by_key(|(k, _)| *k)?;
        Some(Source {
            url: url::Url::parse(&p.url).ok()?,
            policy: p.referrer_policy.as_deref().unwrap_or(subresources::DEFAULT_POLICY).to_owned(),
            dirty: self.dirty.contains(key),
        })
    }

    /// Новый экземпляр таблицы `key` с предками `chain`: её разбор, если она уже пришла. Экземпляр,
    /// предки которого включают всех предков другого, новых импортов не даёт (больше предков —
    /// больше циклов) и не заводится: у взаимных импортов N таблиц экземпляров Blink до N!. Таблица
    /// `link` снимается до ответа ([`finished`]) и потому других не заменяет.
    fn enter(&mut self, key: &str, chain: &Chain) -> Option<Arc<Parsed>> {
        let v = self.instances.entry(key.to_owned()).or_default();
        if v.iter().any(|c| c == chain || !c.is_empty() && c.is_subset(chain)) {
            return None;
        }
        if !chain.is_empty() {
            v.retain(|c| c.is_empty() || !chain.is_subset(c));
        }
        v.push(chain.clone());
        self.parsed(key)
    }

    pub(crate) fn preferred(&self) -> Option<&str> {
        self.preferred.as_deref()
    }

    /// Blink `StyleEngine::SetPreferredStylesheetSetNameIfNotSet` (пустое имя не задаёт).
    #[must_use]
    pub(crate) fn set_preferred_if_not_set(&mut self, name: &str) -> Option<crate::rendering::decided::Edit> {
        if self.preferred.is_some() || name.is_empty() {
            return None;
        }
        self.preferred = Some(name.to_owned());
        Some(crate::style::sheets_changed())
    }

    /// Оставить таблицы `<style>`, для которых `keep` истинно.
    pub(crate) fn retain_inline(&mut self, mut keep: impl FnMut(&str, &str) -> bool) {
        self.inline.retain(|(t, b), _| keep(t, b));
    }
}

/// Запрос таблицы `url` с режимом `co` для окна `w` (ключ `key` уже заявлен): `data:` разбирается
/// сразу, иначе — хозяину страницы; без хозяина — ошибка сети. `encoding` — кодировка по
/// умолчанию.
pub(crate) fn request<'s>(
    cx: &mut Scope<'s, '_>,
    w: Gc<'s, Window>,
    key: &str,
    fetch: Fetch,
    encoding: &'static Encoding,
) {
    let isolated = !untra_js::current_world(cx).is_main();
    w.with_sheets(|s| {
        s.encodings.insert(key.to_owned(), encoding);
        if isolated {
            s.isolated.insert(key.to_owned());
        }
        if fetch.render_blocking {
            s.block(key);
        }
    });
    let co = fetch.cross_origin;
    if fetch.url.scheme() == "data" {
        // CSP — до разбора `data:` (`base_fetch_context.cc:280`); сведения `link` (у `@import` — пусто).
        let a = crate::csp::take_link_attrs();
        let c = crate::csp::Check {
            nonce: &a.nonce,
            integrity: &a.integrity,
            parser_inserted: a.parser_inserted,
            ..crate::csp::Check::url(crate::csp::Directive::StyleSrcElem, &fetch.url)
        };
        let allowed = crate::csp::allow_request(cx, w, &c, false);
        let delivery = subresources::data_url(&fetch.url).filter(|_| allowed).map(|(mime, body)| Delivery {
            status: 200,
            content_type: Some(mime),
            body,
            cors_same_origin: true,
            ..Delivery::default()
        });
        subresources::subresource_done(cx, w, Subresource::Style, co, &fetch.url, delivery);
        return;
    }
    match subresources::host() {
        Some(host) => host.stylesheet(cx, w, fetch),
        None => subresources::subresource_done(cx, w, Subresource::Style, co, &fetch.url.clone(), None),
    }
}

/// Ответ таблицы `key` (адрес запроса `url`; `delivery` — `None` при ошибке сети, `ok` — без
/// ошибки ресурса) пришёл: разбор в режиме документа окна и запросы `@import`.
pub(crate) fn finished<'s>(
    cx: &mut Scope<'s, '_>,
    w: Gc<'s, Window>,
    key: &str,
    url: &url::Url,
    delivery: Option<&Delivery>,
    ok: bool,
) {
    let doc = w.document(cx);
    let quirks = doc.quirks(cx) == Quirks::Full;
    let fallback = w.with_sheets(|s| s.encodings.get(key).copied()).unwrap_or_else(|| w.encoding());
    let base = delivery.and_then(|d| d.url.clone()).unwrap_or_else(|| url.clone());
    let (text, encoding) = match delivery {
        Some(d) if ok && can_use(d, quirks) => decode(&d.body, d.content_type.as_deref(), fallback),
        _ => (String::new(), fallback),
    };
    let sheet = parse(&w, &text, quirks);
    let referrer_policy = delivery.and_then(|d| d.referrer_policy.clone());
    let own = [bare(&base), bare(url)];
    let dirty = delivery.is_some_and(|d| !d.cors_same_origin);
    let isolated = w.with_sheets(|s| s.isolated.contains(key));
    let parent = Parent { referrer_policy: referrer_policy.as_deref(), referrer: Some(&base), dirty, isolated };
    let (imports, bad_import) = imports(&sheet, &base, parent, own.into(), encoding);
    let sheet = Arc::new(sheet);
    let parsed = Arc::new(Parsed { url: base.to_string(), sheet, imports, bad_import, referrer_policy, isolated });
    // Импорты запрашивает только владелец таблицы (Blink `CSSStyleSheetResource` без
    // `StyleSheetResourceClient` не разбирается): не предзагрузка и не `link`, который сняли или
    // которому сменили адрес до ответа.
    let owned = subresources::any_loading_sheet_link(cx, w, |cx, l| {
        crate::shadow::is_connected(cx, l)
            && l.rare(cx).is_some_and(|r| r.image.with(cx, |s| s.sheet.as_deref() == Some(key)))
    });
    let instances = w.with_sheets(|s| {
        s.parsed.insert(key.to_owned(), parsed.clone());
        if dirty {
            s.dirty.insert(key.to_owned());
        }
        let Some(v) = s.instances.get_mut(key) else { return Vec::new() };
        v.retain(|c| owned || !c.is_empty());
        v.clone()
    });
    // Кадр — в [`sheet_arrived`]: задача `load` у `link` встаёт раньше него.
    crate::style::sheets_changed().silent("картинка отмечена здесь же, кадр закажет sheet_arrived");
    crate::rendering::decided::visible(w);
    crate::style::keyframes_added(cx, doc, &parsed);
    let blocking = w.with_sheets(|s| s.blocking.contains(key));
    for chain in &instances {
        start_imports(cx, w, &parsed, chain, blocking);
    }
}

/// Экземпляр таблицы ресурса `key` с предками `chain` (пусто — таблица `link`): у разобранной
/// таблицы сразу запрашиваются импорты, которых окно ещё не запрашивало, у прочих — после разбора
/// ([`finished`]).
pub(crate) fn instance<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, key: &str, chain: Chain) {
    if let Some(parsed) = w.with_sheets(|s| s.enter(key, &chain)) {
        let blocking = w.with_sheets(|s| s.blocking.contains(key));
        start_imports(cx, w, &parsed, &chain, blocking);
    }
}

/// Разбор текста таблицы автора в режиме документа окна `w` (`quirks` — режим причуд).
fn parse(w: &Window, text: &str, quirks: bool) -> css::StyleSheet {
    PARSES.with(|n| n.set(n.get() + 1));
    let platform = w.profile().map(|p| crate::style::platform_of(p));
    let enabled = move |name: &str| platform.is_some_and(|p| untra_bindings::runtime_enabled(name, p));
    css::parse_stylesheet(text, &Context { enabled: &enabled, ua_sheet: false, quirks })
}

/// Адрес без фрагмента (Blink `EqualIgnoringFragmentIdentifier`).
fn bare(u: &url::Url) -> String {
    let mut u = u.clone();
    u.set_fragment(None);
    u.into()
}

/// Изменился HTML-элемент `style` или его текст (Blink `StyleElement::ChildrenChanged`,
/// `DidNotifySubtreeInsertionsToDocument`, `FinishParsingChildren`): таблица подключённого
/// элемента создаётся заново ([`inline_sheet`]); элемент, ещё открытый у разборщика, ждёт
/// закрывающего тега. Каждый вызов даёт своё событие `load` или `error` ([`post_event`]).
pub(crate) fn style_changed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    if el.qual_name().is_some_and(|q| q.ns == html5ever::ns!(svg) && &*q.local == "style") {
        source_attr_changed(cx, el);
        return;
    }
    if !el.is_html_element("style") || el.rare(cx).is_some_and(|r| r.image.with(cx, |s| s.style_parsing)) {
        return;
    }
    if QUIET.get() || !crate::shadow::is_connected(cx, el) {
        return;
    }
    let base = crate::cssom_sheets::note_base(cx, el);
    let run = el.ensure_rare(cx).image.with(cx, |s| {
        s.style_run = s.style_run.wrapping_add(1);
        s.style_run
    });
    let Some(doc) = crate::node::doc_of(cx, el) else { return };
    let denied = csp_denies(cx, doc, el);
    if denied {
        post_event(cx, el, doc, false);
    }
    let Some((text, _)) = crate::style::style_sheet_of(cx, el) else { return };
    let Some(w) = crate::node::window_of(cx, doc) else {
        if !denied && crate::node::execution_window(cx, doc).is_some() {
            let ok = !crate::cssom_sheets::windowless_fails(cx, el, &text, &base);
            post_event(cx, el, doc, ok);
        }
        return;
    };
    let quirks = w.document(cx).quirks(cx) == Quirks::Full;
    let blocking = crate::render_blocking::style_blocks(cx, w, el);
    let parsed = create_inline(cx, w, &text, &base, quirks, blocking);
    crate::render_blocking::style_sheet(cx, w, el, &text, &parsed);
    crate::rendering::sheet_added(cx, doc, &parsed);
    if denied {
        return;
    }
    if imports_loaded(&w, &parsed) {
        let ok = imports_ok(&w, &parsed);
        post_event(cx, el, doc, ok);
    } else {
        let (window, el) = (Root::new(w), Root::new(el));
        WAITING.with_borrow_mut(|v| v.push(Waiting { window, el, run, parsed }));
    }
}

/// `<style>` окна ждёт свои `@import`: запуск `run` ([`style_changed`]) создал таблицу `parsed`.
struct Waiting {
    window: Root<Window>,
    el: Root<Node>,
    run: u32,
    parsed: Arc<Parsed>,
}

thread_local! {
    static WAITING: RefCell<Vec<Waiting>> = const { RefCell::new(Vec::new()) };
    /// Обработка `<style>` отложена ([`without_events`]).
    static QUIET: Cell<bool> = const { Cell::new(false) };
}

/// Новая страница: ожидания прежней сняты.
pub(crate) fn reset() {
    drop(WAITING.take());
}

/// Окно `w` уничтожено: событий его `<style>` никто не ждёт.
pub(crate) fn context_destroyed<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let mut all = WAITING.take();
    all.retain(|x| !Gc::ptr_eq(x.window.get(cx), w));
    WAITING.with_borrow_mut(|v| v.extend(all));
}

/// Элемент `el` создал разборщик XML: `<style>` обрабатывается при закрытии ([`finish_parsing`]).
pub(crate) fn parser_created<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    if el.is_html_element("style") {
        el.ensure_rare(cx).image.with(cx, |s| {
            s.style_parsing = true;
            s.style_by_parser = true;
        });
    }
}

/// Разборщик XML закрыл `el` (Blink `StyleElement::FinishParsingChildren`).
pub(crate) fn finish_parsing<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    if el.is_html_element("style") {
        el.ensure_rare(cx).image.with(cx, |s| s.style_parsing = false);
        style_changed(cx, el);
    }
}

/// `f` без обработки `<style>`: разбор фрагмента (его временный документ для Blink — не документ:
/// узлы фрагмента не подключены) и снятие детей по одному.
pub(crate) fn without_events<R>(f: impl FnOnce() -> R) -> R {
    let was = QUIET.replace(true);
    let r = f();
    QUIET.set(was);
    r
}

/// Снятие `remove` всех детей `parent` разом — одно изменение `<style>` (Blink
/// `ContainerNode::RemoveChildren` → `ChildrenChange::kAllChildrenRemoved`).
pub(crate) fn removing_children<'s, 'i>(cx: &mut Scope<'s, 'i>, parent: Gc<'s, Node>, remove: impl FnOnce(&mut Scope<'s, 'i>)) {
    if !parent.is_html_element("style") {
        return remove(cx);
    }
    without_events(|| remove(cx));
    style_changed(cx, parent);
}

/// CSP документа `doc` запрещает `<style>` `el`: событие `error` при любом `type` (Blink
/// `StyleElement::CreateSheetOrModule`: проверка — раньше типа).
fn csp_denies<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, el: Gc<'s, Node>) -> bool {
    if !crate::csp::any_inline_style() {
        return false;
    }
    let Some(w) = crate::node::execution_window(cx, doc) else { return false };
    let Some(csp) = crate::csp::InlineStyle::new(cx, w, el) else { return false };
    !csp.allows(&crate::node::child_text_content(cx, el))
}

/// Прямые импорты загруженной таблицы `parsed` — без ошибки (Blink
/// `StyleSheetContents::NotifyLoadedSheet`: ошибка вложенного дальше не поднимается).
fn imports_ok(w: &Window, parsed: &Parsed) -> bool {
    !parsed.bad_import
        && parsed.imports.iter().flatten().all(|i| matches!(w.with_subresources(|m| m.get(&i.key).copied()), Some(Entry::Done(true))))
}

/// Ресурс `key` входит в импорты таблицы `parsed` на любой глубине.
fn reaches(w: &Window, parsed: &Arc<Parsed>, key: &str) -> bool {
    let mut seen = HashSet::new();
    let mut todo = vec![parsed.clone()];
    while let Some(p) = todo.pop() {
        for i in p.imports.iter().flatten() {
            if i.key == key {
                return true;
            }
            if seen.insert(i.key.clone()) {
                todo.extend(w.with_sheets(|s| s.parsed(&i.key)));
            }
        }
    }
    false
}

/// Таблица `key` окна `w` пришла: `<style>`, чьи импорты загружены ею до конца, получают событие в
/// порядке вставки (Blink `StyleSheetContents::CheckLoaded` поднимается от пришедшей таблицы к
/// корню; расхождение: там корни обходятся в порядке `HeapHashSet` `loading_clients_`,
/// style_sheet_contents.cc:517, и порядок событий между ними со вставкой не связан — в Chrome 157
/// снято s3,s2,s1 и s3,s1,s2). Импорт, который сняли через CSSOM, до корня не доходит; снятый или
/// обработанный заново элемент этого события не ждёт.
pub(crate) fn release_styles<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, key: &str) {
    let mut rest = Vec::new();
    for x in WAITING.take() {
        let el = x.el.get(cx);
        if !el.rare(cx).is_some_and(|r| r.image.with(cx, |s| s.style_run) == x.run) {
            continue;
        }
        if !Gc::ptr_eq(x.window.get(cx), w) {
            rest.push(x);
            continue;
        }
        let parsed = crate::cssom_sheets::mutated_contents(cx, el).unwrap_or_else(|| x.parsed.clone());
        if !imports_loaded(&w, &parsed) || !reaches(&w, &parsed, key) {
            rest.push(x);
            continue;
        }
        if let Some((doc, _)) = subresources::active_window(cx, el).filter(|(_, now)| Gc::ptr_eq(*now, w))
            && crate::shadow::is_connected(cx, el)
        {
            let ok = imports_ok(&w, &parsed);
            post_event(cx, el, doc, ok);
        }
    }
    WAITING.with_borrow_mut(|v| {
        rest.append(v);
        *v = rest;
    });
}

/// Событие `load` (`ok`) или `error` HTML-элемента `style` `el` задачей `Networking` документа `doc`
/// (Blink `HTMLStyleElement::NotifyLoadedSheetAndAllCriticalSubresources` →
/// `DispatchPendingEvent`): до неё `load` окна задержан. Элемент, снятый до задачи, событие
/// получает; документ, потерявший окно, задач не исполняет.
fn post_event<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, doc: Gc<'s, Node>, ok: bool) {
    let w = crate::node::window_of(cx, doc);
    let count = |w: &Window, up: bool| {
        let c = w.posted_subresource_events();
        c.set(if up { c.get() + 1 } else { c.get().saturating_sub(1) });
    };
    if let Some(w) = w {
        count(&w, true);
    }
    let (root, doc, window) = (Root::new(el), Root::new(doc), w.map(Root::new));
    let task = move |cx: &mut Scope<'_, '_>| {
        let (el, doc) = (root.get(cx), doc.get(cx));
        let w = window.map(|w| w.get(cx));
        if let Some(w) = w {
            count(&w, false);
        }
        let alive = match w {
            Some(w) => crate::node::window_of(cx, doc).is_some_and(|now| Gc::ptr_eq(now, w)),
            None => crate::node::execution_window(cx, doc).is_some(),
        };
        // Blink `DispatchPendingEvent`: `load` без слушателя, который мог бы его получить, не
        // рассылается; признак смотрят здесь, а не при постановке задачи. `error` — всегда.
        if alive && (!ok || load_heard(cx, el)) {
            events::fire(cx, Target::Node(el), if ok { "load" } else { "error" }, false);
        }
        if let Some(w) = w {
            crate::frames::settle(cx, w);
        }
    };
    let here = crate::node::current_window(cx);
    match w.filter(|w| !here.is_some_and(|h| Gc::ptr_eq(h, *w))) {
        // Очередь задач — документа элемента, а не кода, который его вставил.
        Some(w) => {
            let posted = untra_js::with_main_world_of(cx, w, |cx| {
                post_task(cx, TaskSource::Networking, move |cx| {
                    task(cx);
                    Ok(())
                });
            });
            if posted.is_none() {
                count(&w, false);
            }
        }
        None => post_task(cx, TaskSource::Networking, move |cx| {
            task(cx);
            Ok(())
        }),
    }
}

/// Есть ли кому получить `load` элемента `style` `el`: событие не всплывает, поэтому это его
/// собственные слушатели или слушатели захвата (Blink `HasListenerType` признака
/// `kLoadListenerAtCapturePhaseOrAtStyleElement`).
fn load_heard<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    events::node_has_listener(cx, el, "load", false)
        || Node::owner_document(el, cx).is_some_and(|d| crate::small_members::load_captured(cx, d))
}

thread_local! {
    /// Число разборов таблиц документов на потоке ([`parse`]).
    static PARSES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Число разборов таблиц `link` и `style` на потоке: посторонний атрибут разбора не вызывает.
pub fn sheet_parse_count_for_testing() -> u64 {
    PARSES.with(std::cell::Cell::get)
}

/// Атрибут решает, входит ли таблица `link` или `style` в набор документа.
pub(crate) fn is_source_attr(link: bool, name: &str) -> bool {
    matches!(name, "type" | "media" | "title") || link && matches!(name, "rel" | "href" | "disabled")
}

/// Дешёвая проверка до разбора: в тексте может быть `@keyframes` (и с префиксом) или `@import`.
/// Имя с CSS-экранированием считается подходящим.
fn may_have_keyframes(text: &str) -> bool {
    text.split('@').skip(1).any(|t| {
        let end = t.find(|c: char| c.is_ascii() && !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_' | '\\'));
        let name = t[..end.unwrap_or(t.len())].to_ascii_lowercase();
        name.contains('\\') || name.ends_with("keyframes") || name == "import"
    })
}

/// Атрибут `link` или `style` мог ввести в набор уже полученную таблицу `el`: с `@keyframes` нужен
/// кадр. Так же — новый текст `style` из SVG, таблицу которого создаёт только сборка стилей.
/// Изменённая через CSSOM таблица смотрится по её содержимому. Таблица HTML-элемента `style`, которой у
/// окна нет (другой `type`, не входила в набор), создаётся здесь же и запрашивает импорты.
pub(crate) fn source_attr_changed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    if !crate::shadow::is_connected(cx, el) {
        return;
    }
    let Some((_, w)) = subresources::active_window(cx, el) else { return };
    let doc = w.document(cx);
    if !crate::style::keyframes_unknown(cx, doc) {
        return;
    }
    let (link, html) = (el.is_html_element("link"), el.is_html_element("style"));
    if html && el.rare(cx).is_some_and(|r| r.image.with(cx, |s| s.style_parsing)) {
        return;
    }
    let (key, text) = if link {
        let Some(key) = link_sheet(cx, el, &w) else { return };
        (key, String::new())
    } else {
        let Some((text, _)) = crate::style::style_sheet_of(cx, el) else { return };
        (String::new(), text)
    };
    let sheet = match overlay(cx, el, |k| matches!(k, SheetKey::Link(a) if *a == key)) {
        Overlay::Disabled => None,
        Overlay::Contents(c) => Some(c),
        Overlay::Source if link => w.with_sheets(|s| s.parsed(&key)),
        Overlay::Source => may_have_keyframes(&text).then(|| {
            let base = crate::cssom_sheets::style_base(cx, el);
            let quirks = doc.quirks(cx) == Quirks::Full;
            if html {
                return inline_sheet(cx, w, &text, &base, quirks);
            }
            let k = (text, base.to_string());
            let known = w.with_sheets(|s| s.inline.get(&k).cloned());
            known.unwrap_or_else(|| Arc::new(parse_inline(cx, w, &k.0, &k.1, quirks)))
        }),
    };
    if let Some(sheet) = sheet {
        crate::rendering::sheet_added(cx, doc, &sheet);
    }
}

/// Изменились данные текстового узла `n`: у ребёнка `style` — [`style_changed`].
pub(crate) fn text_changed<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) {
    if let Some(p) = n.parent(cx) {
        style_changed(cx, p);
    }
}

/// Таблица `<style>` с текстом `text` и базовым адресом `base` (Blink `StyleEngine::CreateSheet`;
/// та же пара — та же таблица): при создании запрашиваются её `@import` в кодировке документа,
/// реферер — документ, политика — документа; импорт адреса `base` — цикл.
pub(crate) fn inline_sheet<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, text: &str, base: &str, quirks: bool) -> Arc<Parsed> {
    create_inline(cx, w, text, base, quirks, false)
}

/// [`inline_sheet`]; `blocking` — её импорты блокируют отрисовку.
fn create_inline<'s>(
    cx: &mut Scope<'s, '_>,
    w: Gc<'s, Window>,
    text: &str,
    base: &str,
    quirks: bool,
    blocking: bool,
) -> Arc<Parsed> {
    let k = (text.to_owned(), base.to_owned());
    if let Some(p) = w.with_sheets(|s| s.inline.get(&k).cloned()) {
        return p;
    }
    let parsed = Arc::new(parse_inline(cx, w, text, base, quirks));
    w.with_sheets(|s| s.inline.insert(k, parsed.clone()));
    start_imports(cx, w, &parsed, &Chain::new(), blocking);
    parsed
}

/// [`inline_sheet`] для кадра зрителя ([`crate::style::window_view`]): таблица окна или разбор без
/// запроса `@import`, который окну не достаётся.
pub(crate) fn viewed_inline_sheet<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, text: &str, base: &str, quirks: bool) -> Arc<Parsed> {
    let k = (text.to_owned(), base.to_owned());
    match w.with_sheets(|s| s.inline.get(&k).cloned()) {
        Some(p) => p,
        None => Arc::new(parse_inline(cx, w, text, base, quirks)),
    }
}

/// Разбор таблицы `<style>` без запроса её `@import`.
fn parse_inline<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, text: &str, base: &str, quirks: bool) -> Parsed {
    let isolated = !untra_js::current_world(cx).is_main();
    let sheet = parse(&w, text, quirks);
    let encoding = w.encoding();
    let (imports, bad_import) = match url::Url::parse(base) {
        Ok(b) => imports(&sheet, &b, Parent { isolated, ..Parent::default() }, [bare(&b)].into(), encoding),
        Err(_) => (Vec::new(), false),
    };
    Parsed { url: base.to_owned(), sheet: Arc::new(sheet), imports, bad_import, referrer_policy: None, isolated }
}

/// Таблица с правилами `@import`; по умолчанию — `<style>`.
#[derive(Default)]
struct Parent<'a> {
    /// Политика таблицы (`referrer-policy()` правила важнее).
    referrer_policy: Option<&'a str>,
    /// Адрес таблицы (`None` — документ).
    referrer: Option<&'a url::Url>,
    /// Таблица чужая ([`Fetch::untimed`]).
    dirty: bool,
    /// Таблицу создал изолированный мир ([`Parsed::isolated`]).
    isolated: bool,
}

/// Правила `@import` верхнего уровня таблицы `parent` с адресом `base` (Blink
/// `StyleRuleImport::RequestStyleSheet`): `own` — адреса таблицы без
/// фрагмента: импорт такого адреса — цикл в любом экземпляре, `encoding` — кодировка таблицы.
/// Правило с ложным `supports()` не запрашивается. Второе значение — [`Parsed::bad_import`].
fn imports(
    sheet: &css::StyleSheet,
    base: &url::Url,
    parent: Parent<'_>,
    own: Arc<[String]>,
    encoding: &'static Encoding,
) -> (Vec<Option<Import>>, bool) {
    let mut bad = false;
    let rules = sheet.rules.iter().filter_map(|rule| match rule {
        css::Rule::Import(i) => Some(i),
        _ => None,
    });
    let imports = rules
        .map(|i| {
            if !i.supported {
                return None;
            }
            let url = match base.join(&i.href) {
                Ok(url) => url,
                Err(e) => {
                    // Относительный адрес при непрозрачной базе (`about:blank`, `data:`) в Blink пуст,
                    // как и `CompleteURL("")` документа, — цикл, а не ошибка.
                    bad |= e != url::ParseError::RelativeUrlWithCannotBeABaseBase;
                    return None;
                }
            };
            let target = bare(&url);
            if own.contains(&target) {
                return None;
            }
            let cross_origin = subresources::cross_origin(i.modifiers.cross_origin.map(|v| v.name()));
            let referrer_policy = i.modifiers.referrer_policy.map(|v| v.name()).or(parent.referrer_policy).map(str::to_owned);
            Some(Import {
                key: subresources::key(Subresource::Style, cross_origin, &url),
                target,
                sheet: own.clone(),
                fetch: Fetch {
                    url,
                    cross_origin,
                    referrer_policy,
                    referrer: parent.referrer.cloned(),
                    initiator: "css",
                    render_blocking: false,
                    untimed: parent.dirty || parent.isolated,
                },
                encoding,
            })
        })
        .collect();
    (imports, bad)
}

/// Дешёвая проверка до разбора: в тексте может быть `@import` (имя с CSS-экранированием — да).
pub(crate) fn may_have_import(text: &str) -> bool {
    text.split('@').skip(1).any(|t| t.get(..6).is_some_and(|n| n.eq_ignore_ascii_case("import")) || t.contains('\\'))
}

/// Таблица `<style>` с адресом `base` начала бы загрузку импорта или у импорта негодный адрес.
pub(crate) fn starts_import(sheet: &css::StyleSheet, base: &str) -> bool {
    let Ok(base) = url::Url::parse(base) else { return false };
    let (imports, bad) = imports(sheet, &base, Parent::default(), [bare(&base)].into(), encoding_rs::UTF_8);
    bad || imports.iter().any(Option::is_some)
}

/// Экземпляры импортов таблицы `sheet` с предками `chain` и запросы тех, которых окно ещё не
/// запрашивало; у пришедших раньше — так же вглубь, по уровням. `blocking` — корневая таблица
/// блокирует отрисовку.
fn start_imports<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, sheet: &Arc<Parsed>, chain: &Chain, blocking: bool) {
    let mut todo = VecDeque::from([(sheet.clone(), chain.clone())]);
    while let Some((sheet, chain)) = todo.pop_front() {
        for i in sheet.imports.iter().flatten() {
            let Some(chain) = i.enter(&chain) else { continue };
            let parsed = w.with_sheets(|s| s.enter(&i.key, &chain));
            todo.extend(parsed.map(|p| (p, chain)));
            if claim(&w, &i.key) {
                if sheet.isolated {
                    w.with_sheets(|s| s.isolated.insert(i.key.clone()));
                }
                request(cx, w, &i.key, Fetch { render_blocking: blocking, ..i.fetch.clone() }, i.encoding);
            }
        }
    }
}

/// Ресурс `key` окна заявлен загрузкой без элемента; `true` — окно его ещё не запрашивало.
pub(crate) fn claim(w: &Window, key: &str) -> bool {
    let fresh = w.with_subresources(|m| {
        let fresh = !m.contains_key(key);
        m.entry(key.to_owned()).or_insert(Entry::Pending);
        fresh
    });
    if fresh {
        w.with_sheets(|s| s.own.insert(key.to_owned()));
    }
    fresh
}

/// Импорт или изображение стиля окна `w` ещё грузится (задерживает `load` окна).
pub(crate) fn delaying(w: &Window) -> bool {
    let own: Vec<String> = w.with_sheets(|s| s.own.iter().cloned().collect());
    let pending: Vec<&String> =
        own.iter().filter(|k| matches!(w.with_subresources(|m| m.get(k.as_str()).copied()), Some(Entry::Pending))).collect();
    if pending.len() < own.len() {
        let keep: HashSet<String> = pending.iter().map(|k| (*k).clone()).collect();
        w.with_sheets(|s| s.own = keep);
    }
    !pending.is_empty()
}

/// Таблица или импорт пришли: блокировка отрисовки могла сняться ([`crate::render_blocking`]),
/// после разбора документа — заказ кадра, который обновит стиль и загрузит его изображения
/// ([`crate::rendering::update_the_rendering`], шаг стиля). Не в задаче загрузки: Blink
/// `StyleEngine::RemovePendingBlockingSheet` → `MarkDocumentDirty` →
/// `Document::ScheduleLayoutTreeUpdateIfNeeded` только отмечает набор таблиц и заказывает кадр —
/// таблицы, пришедшие до кадра, дают один пересчёт. Кадров у цикла нет (профиль без
/// `screen.refresh_rate`, ADR 042 п. 3) — стиль и его ресурсы обновляются сразу, иначе
/// изображения и шрифты таблицы не запросились бы вовсе (в Chrome кадры есть всегда).
pub(crate) fn sheet_arrived<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    crate::render_blocking::changed(cx, w);
    let doc = w.document(cx);
    if doc.ready(cx) == untra_bindings::DocumentReadyState::Loading {
        crate::rendering::order(cx, doc);
        return;
    }
    if untra_js::event_loop::frames_available(cx) {
        untra_js::event_loop::request_frame(cx);
    } else {
        update_style_resources(cx, w);
    }
}

/// Адрес изображения — из подсказки оформления `background` какого-либо элемента: его имя.
fn background_hint<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, url: &url::Url) -> Option<&'static str> {
    const HINTS: [&str; 8] = ["body", "table", "thead", "tbody", "tfoot", "tr", "td", "th"];
    let mut cur = doc.first_child(cx);
    while let Some(n) = cur {
        if let Some(tag) = HINTS.iter().find(|t| n.is_html_element(t))
            && let Some(text) = n.attribute(cx, "background")
            && let Ok(u) = crate::node::encoding_parse_url(cx, n, &text)
            && crate::address::to_boundary(&u).is_some_and(|u| u == *url)
        {
            return Some(tag);
        }
        cur = crate::node::next_in_tree(cx, n, doc);
    }
    None
}

/// Обновление стиля документа окна `w` и загрузка изображений стилей (Blink
/// `Document::UpdateStyleAndLayoutTree` → `StyleResolverState::LoadPendingResources`): после
/// разбора документа ([`crate::content_loaded`]), прихода таблиц и в кадре. Пока грузятся
/// блокирующие отрисовку таблицы — не обновляется (Blink `FinishedParsing`:
/// `HaveRenderBlockingStylesheetsLoaded`, [`crate::render_blocking::sheets_pending`]). Запрос — `image`, без CORS (`mask-image`, `shape-outside` —
/// `anonymous`), реферер — адрес таблицы с `url()` ([`Store::source`]); у `<style>` и
/// атрибута `style` — документ с политикой платформы по умолчанию, а не документа (Blink
/// `CSSStyleSheet::InlineParserContext`: `ReferrerPolicy::kDefault`; снято в Chrome 157), политику
/// документа берёт только атрибут `background`. Изображение, которое окно уже запрашивало,
/// повторно не грузится.
pub(crate) fn update_style_resources<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    if w.profile().is_none() || crate::render_blocking::sheets_pending(cx, w) {
        return;
    }
    let doc = w.document(cx);
    let mut shown = Vec::new();
    for crate::style::StyleImage { url, cors, base } in crate::style::style_images(cx, doc, &mut shown) {
        let co = cors.then_some(subresources::CrossOrigin::Anonymous);
        if !claim(&w, &subresources::key(Subresource::Image, co, &url)) {
            continue;
        }
        let sheet = base.as_ref().and_then(|b| w.with_sheets(|s| s.source(b)));
        let hint = if base.is_none() { background_hint(cx, doc, &url) } else { None };
        let untimed = sheet.as_ref().is_some_and(|s| s.dirty);
        let (referrer, referrer_policy) = match sheet {
            Some(s) => (Some(s.url), Some(s.policy)),
            None if hint.is_some() && w.referrer_policy().is_some() => (None, None),
            None => (None, Some(subresources::DEFAULT_POLICY.to_owned())),
        };
        // Имя элемента передаёт только `body` (Blink `AddHTMLBackgroundImageToStyle`: у таблицы и её
        // частей — без имени).
        let initiator = hint.filter(|tag| *tag == "body").unwrap_or("css");
        let fetch = Fetch { url, cross_origin: co, referrer_policy, referrer, initiator, render_blocking: false, untimed };
        match subresources::host() {
            Some(host) => host.image(cx, w, fetch),
            None => subresources::subresource_done(cx, w, Subresource::Image, co, &fetch.url, None),
        }
    }
    crate::fonts::style_updated(cx, w, doc, shown);
}

/// Импорты таблицы `<style>` загружены со своими импортами (Blink `StyleSheetContents::IsLoading`
/// ложно: таблица элемента загружена, `StyleElement::SheetLoaded`).
pub(crate) fn imports_loaded(w: &Window, parsed: &Parsed) -> bool {
    parsed.imports.iter().flatten().all(|i| complete(w, &i.key).is_some())
}

/// Таблица `key` загружена со всеми импортами (Blink `StyleSheetContents::IsLoading` ложно у
/// корня): `Some(ok)`, где `ok` — без ошибки у самой таблицы и её прямых импортов (Blink
/// `StyleSheetContents::NotifyLoadedSheet` отмечает ошибку у родителя импорта); `None` — ещё
/// грузится. Таблица — экземпляр `link` ([`instance`] без предков). Обход по уровням; таблица с
/// лишними предками против уже пройденной ничего не добавляет ([`Store::enter`]).
pub(crate) fn complete(w: &Window, key: &str) -> Option<bool> {
    let mut ok = true;
    let mut seen: HashMap<String, Vec<Chain>> = HashMap::new();
    let mut todo = VecDeque::from([(key.to_owned(), Chain::new(), 0u8)]);
    while let Some((k, chain, depth)) = todo.pop_front() {
        let passed = seen.entry(k.clone()).or_default();
        if passed.iter().any(|c| c.is_subset(&chain)) {
            continue;
        }
        passed.push(chain.clone());
        let Some(Entry::Done(done)) = w.with_subresources(|m| m.get(&k).copied()) else { return None };
        if depth < 2 {
            ok &= done;
        }
        let parsed = w.with_sheets(|s| s.parsed(&k))?;
        ok &= depth > 0 || !parsed.bad_import;
        let imports = parsed.imports.iter().flatten();
        todo.extend(imports.filter_map(|i| Some((i.key.clone(), i.enter(&chain)?, depth.saturating_add(1)))));
    }
    Some(ok)
}

/// Blink `CSSStyleSheetResource::CanUseSheet` (ошибка ресурса проверена раньше): документ в
/// режиме причуд и ответ того же происхождения или CORS — любой тип (`MIMETypeCheck::kLax`);
/// иначе `Content-Type` пуст, `text/css` или `application/x-unknown-content-type`. Адресов
/// `file:` сюда не приходит (загрузки `file:` нет).
fn can_use(d: &Delivery, quirks: bool) -> bool {
    if quirks && d.cors_same_origin {
        return true;
    }
    let t = d.content_type.as_deref().map(subresources::content_type).unwrap_or_default();
    t.is_empty() || t.eq_ignore_ascii_case("text/css") || t.eq_ignore_ascii_case("application/x-unknown-content-type")
}

/// Параметр `charset` поля `Content-Type`.
fn http_charset(content_type: &str) -> Option<&str> {
    content_type.split(';').skip(1).find_map(|p| {
        let (name, value) = p.split_once('=')?;
        name.trim().eq_ignore_ascii_case("charset").then(|| value.trim().trim_matches('"'))
    })
}

/// Кодировка из правила `@charset "…";` в начале данных (Blink
/// `TextResourceDecoder::CheckForCSSCharset`): UTF-16 становится UTF-8 (CSS Syntax §3.2).
fn css_charset(body: &[u8]) -> Option<&'static Encoding> {
    let rest = body.strip_prefix(b"@charset \"")?;
    let end = rest.iter().position(|&b| b == b'"')?;
    if rest.get(end + 1) != Some(&b';') {
        return None;
    }
    let e = Encoding::for_label(&rest[..end])?;
    Some(if e == encoding_rs::UTF_16BE || e == encoding_rs::UTF_16LE { encoding_rs::UTF_8 } else { e })
}

/// Текст таблицы (Blink `TextResourceDecoder`, `kCSSContent`; CSS Syntax §3.2 «determine the
/// fallback encoding»): BOM, затем `charset` из `Content-Type`, затем `@charset`, затем кодировка
/// по умолчанию запроса. Возвращает текст и кодировку (по умолчанию для импортов).
fn decode(body: &[u8], content_type: Option<&str>, fallback: &'static Encoding) -> (String, &'static Encoding) {
    let (encoding, skip) = match Encoding::for_bom(body) {
        Some((e, n)) => (e, n),
        None => {
            let http = content_type.and_then(http_charset).and_then(|l| Encoding::for_label(l.as_bytes()));
            (http.or_else(|| css_charset(body)).unwrap_or(fallback), 0)
        }
    };
    let (text, _) = encoding.decode_without_bom_handling(&body[skip..]);
    (text.into_owned(), encoding)
}

/// Ключ таблицы `link`, загруженной со всеми импортами ([`complete`]); `None` — нет таблицы или
/// она грузится.
pub(crate) fn link_sheet<'s>(cx: &mut Scope<'s, '_>, link: Gc<'s, Node>, w: &Window) -> Option<String> {
    let key = link.rare(cx)?.image.with(cx, |s| s.sheet.clone())?;
    complete(w, &key)?;
    Some(key)
}

/// Таблица `<link>` или `<style>` с корнем `root` для каскада: импорты — из ресурсов окна по
/// ключам [`Parsed::imports`] (импорт адреса предка пуст — [`Import::enter`]) в порядке обхода `untra_style::StyleSheet::with_imports` (глубже —
/// сразу после своего правила; не загруженный импорт пуст, импорт адреса из цепочки — цикл,
/// обход в него не заходит). Атрибут `media` — условие всей таблицы (Blink
/// `CSSStyleSheet::SetMediaQueries`): таблица — единственный импорт внешней таблицы без адреса с
/// этим условием.
pub(crate) fn cascade_sheet(store: &Store, root: &Arc<Parsed>, media: css::MediaList) -> untra_style::StyleSheet {
    let outer = css::StyleSheet {
        rules: vec![css::Rule::Import(css::ImportRule {
            href: root.url.clone(),
            layer: None,
            supports: None,
            supported: true,
            media,
            modifiers: css::UrlModifiers::default(),
        })],
    };
    /// Таблица на пути обхода: адрес ответа, таблица, следующее правило и предки.
    struct Frame {
        url: String,
        sheet: Arc<Parsed>,
        next: usize,
        chain: Chain,
    }
    let bare = |u: &str| u.split_once('#').map_or(u, |(u, _)| u).to_owned();
    let mut stack: Vec<Frame> = Vec::new();
    let mut first = true;
    let mut load = |_: &str, _: &str| -> Option<untra_style::Imported> {
        let (p, chain) = if std::mem::take(&mut first) {
            (root.clone(), Chain::new())
        } else {
            while stack.last().is_some_and(|f| f.next >= f.sheet.imports.len()) {
                stack.pop();
            }
            let top = stack.last_mut()?;
            top.next += 1;
            let import = top.sheet.imports[top.next - 1].as_ref()?;
            (store.parsed(&import.key)?, import.enter(&top.chain)?)
        };
        let url = bare(&p.url);
        if !stack.iter().any(|f| f.url == url) {
            stack.push(Frame { url, sheet: p.clone(), next: 0, chain });
        }
        Some(untra_style::Imported { url: p.url.clone(), sheet: p.sheet.clone() })
    };
    untra_style::StyleSheet::with_imports(untra_style::Origin::Author, "", Arc::new(outer), &mut load)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoding_order() {
        let latin = encoding_rs::WINDOWS_1252;
        // BOM важнее всего.
        assert_eq!(decode(b"\xef\xbb\xbfa{}", Some("text/css; charset=koi8-r"), latin).1, encoding_rs::UTF_8);
        // `charset` ответа важнее `@charset`.
        assert_eq!(decode(b"@charset \"koi8-r\";", Some("text/css;charset=\"utf-8\""), latin).1, encoding_rs::UTF_8);
        assert_eq!(decode(b"@charset \"koi8-r\";", Some("text/css"), latin).1, encoding_rs::KOI8_R);
        // UTF-16 из `@charset` — UTF-8.
        assert_eq!(decode(b"@charset \"utf-16\";", None, latin).1, encoding_rs::UTF_8);
        // Без точки с запятой и с одинарными кавычками правило не действует.
        assert_eq!(decode(b"@charset \"koi8-r\" ;", None, latin).1, latin);
        assert_eq!(decode(b"@charset 'koi8-r';", None, latin).1, latin);
        assert_eq!(decode(b"\xe9", None, latin).0, "\u{e9}");
    }

    #[test]
    fn mime_check() {
        let d = |t: Option<&str>, cors| Delivery { status: 200, content_type: t.map(str::to_owned), cors_same_origin: cors, ..Delivery::default() };
        assert!(can_use(&d(None, false), false));
        assert!(can_use(&d(Some("Text/CSS; charset=utf-8"), false), false));
        assert!(can_use(&d(Some("application/x-unknown-content-type"), false), false));
        assert!(!can_use(&d(Some("text/plain"), true), false));
        // Причуды: любой тип у ответа того же происхождения или CORS, но не у непрозрачного.
        assert!(can_use(&d(Some("text/plain"), true), true));
        assert!(!can_use(&d(Some("text/plain"), false), true));
    }

    #[test]
    fn keyframes_text_check() {
        for t in ["@keyframes a{}", "x{}@KeyFrames a{}", "@-webkit-keyframes a{}", "@\\6b eyframes a{}", "@key\\66rames a{}", "@import 'a.css';"] {
            assert!(super::may_have_keyframes(t), "{t}");
        }
        for t in ["", "p{content:'\\e900'}", "@media all{p{color:red}}", "@font-face{}", ".keyframes{}"] {
            assert!(!super::may_have_keyframes(t), "{t}");
        }
    }
}
