//! Подресурсы элементов: таблицы стилей `<link rel=stylesheet>` (Blink `LinkStyle`), предзагрузки
//! `<link rel=preload>`/`prefetch` (Blink `LinkLoader`, `PreloadHelper`) и изображения `<img>` с
//! `srcset`/`sizes` и `<picture>` (Blink `HTMLImageElement::SelectSourceURL`, `ImageLoader`), а
//! также выбор источника для сканера предзагрузки (`parser.rs`, Blink `HTMLSrcsetParser`,
//! `SizesAttributeParser`). Запрос уходит хозяину страницы
//! ([`ResourceHost`]); повторы одного ресурса окна отсекаются ([`claim_subresource`], аналог
//! кэша в памяти Blink) — и для загрузок сканера, и для элементов. Ответ применяют
//! `sheets.rs` (таблицы), `image_size.rs` и `paint_images.rs` (изображения), `fonts.rs` (шрифты).

use crate::microtask::{Ticket, Waiting};
use crate::node::{self, Node, Quirks, window_of};
use crate::window::Window;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use untra_bindings::Platform;
use untra_css::{self as css, Context, MediaEnv, MediaList, PropertyId, Unit, Value};
use crate::events::{self, Target};
use untra_js::event_loop::{TaskSource, post_task, queue_native_microtask};
use untra_js::{Error, Fallible, Gc, JsPromise, Root, Scope, Trace, TracedPromise};

/// HTML «CORS settings attribute» (Blink `CrossOriginAttributeValue`); нет атрибута — `None`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrossOrigin {
    Anonymous,
    UseCredentials,
}

/// Состояние атрибута `crossorigin` по значению: `use-credentials` (без учёта регистра ASCII) —
/// с учётными данными, любое другое — анонимно.
pub fn cross_origin(v: Option<&str>) -> Option<CrossOrigin> {
    v.map(|v| {
        if v.eq_ignore_ascii_case("use-credentials") {
            CrossOrigin::UseCredentials
        } else {
            CrossOrigin::Anonymous
        }
    })
}

/// Запрос подресурса элемента.
#[derive(Clone, Debug)]
pub struct Fetch {
    /// URL, разобранный относительно базового URL документа элемента.
    pub url: url::Url,
    pub cross_origin: Option<CrossOrigin>,
    /// Значение `referrerpolicy` как есть (у изображения допустимы устаревшие слова).
    pub referrer_policy: Option<String>,
    /// Адрес, от которого считается реферер: у `@import` и `url()` таблицы ресурса — адрес этой
    /// таблицы (Blink `StyleRuleImport::RequestStyleSheet`, `CSSImageValue::PrepareFetch`:
    /// реферер контекста разбора); `None` — документ.
    pub referrer: Option<url::Url>,
    /// Инициатор записи `resource` ([`crate::ResourceInfo::initiator`]).
    pub initiator: &'static str,
    /// Запрос блокирует отрисовку (Blink `RenderBlockingBehavior::kBlocking`) — для
    /// `renderBlockingStatus`.
    pub render_blocking: bool,
    /// Записи `resource` нет (Blink `ResourceFetcher::PopulateAndAddResourceTimingInfo`): запрос чужой
    /// таблицы — ответа без CORS другого источника (`FetchParameters::SetFromOriginDirtyStyleSheet`) —
    /// либо импорт или шрифт таблицы изолированного мира (`WorldForCsp`).
    pub untimed: bool,
}

/// Хозяин загрузок подресурсов (держит страница; на потоке — слабая ссылка). Каждый запрос
/// таблицы стилей и изображения завершается вызовом [`subresource_done`] (в том числе отказ без
/// запроса — ошибкой сети).
pub trait ResourceHost {
    /// Таблица стилей `link` документа окна `window`.
    fn stylesheet<'s>(&self, cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, fetch: Fetch);
    /// Изображение `img` документа окна `window`.
    fn image<'s>(&self, cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, fetch: Fetch);
    /// Ресурс медиа-элемента документа окна `window` (назначение `video` или `audio`), исход —
    /// [`crate::media_done`] с `load`. По умолчанию хозяин медиа не грузит: исхода нет, элемент
    /// остаётся в `NETWORK_LOADING` без `error`, задержка `load` окна снята (как медленная сеть).
    fn media<'s>(&self, cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, fetch: Fetch, video: bool, load: crate::MediaLoad) {
        let _ = (window, fetch, video);
        crate::media::stall(cx, load);
    }
    /// Ресурс `link` документа окна `window` вида `kind`, кроме таблицы стилей и изображения (их
    /// предзагрузка идёт через [`ResourceHost::stylesheet`] и [`ResourceHost::image`]): предзагрузка
    /// `rel=preload` (`Script`, `Font`, `Track`, `Fetch`) или `rel=prefetch` (`Prefetch`), исход —
    /// [`subresource_done`]. По умолчанию хозяин их не грузит: исхода нет, `link` остаётся без
    /// `load` и `error` (сразу ошибка без запроса отличала бы страницу от Chrome), `load` окна
    /// предзагрузка не задерживает (как медленная сеть, см. [`ResourceHost::media`]).
    fn link<'s>(&self, cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, fetch: Fetch, kind: Subresource) {
        let _ = (cx, window, fetch, kind);
    }
    /// Шрифт `@font-face` документа окна `window` (Blink `CSSFontFaceSrcValue::Fetch`): назначение
    /// `font`, режим по `fetch.cross_origin` (у грани всегда задан: без модификатора `crossorigin()`
    /// — `anonymous`), реферер — от `fetch.referrer` с политикой `fetch.referrer_policy` (адрес и
    /// политика таблицы; `None` — документа). Исход — [`subresource_done`] с
    /// [`Subresource::Font`]. По умолчанию хозяин шрифтов не грузит: ошибка сети (грань — `error`,
    /// `load` окна не ждёт вечно).
    fn font<'s>(&self, cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, fetch: Fetch) {
        subresource_done(cx, window, Subresource::Font, fetch.cross_origin, &fetch.url, None);
    }
    /// Файл дорожки `<track>` документа окна `window` (Blink `TextTrackLoader::Load`): назначение
    /// `track`, без `crossorigin` медиа-элемента — режим `same-origin`, с ним — `cors`; `load` окна
    /// не задерживает. Исход — [`crate::track_done`]. По умолчанию — ошибка сети.
    fn track<'s>(&self, cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, fetch: Fetch, load: crate::TrackLoad) {
        let _ = (window, fetch);
        crate::track_done(cx, load, None);
    }
}

/// Вид подресурса для отсечки повторов (Blink `ResourceType`); назначение запроса (Blink
/// `DetermineRequestDestination`) — в скобках.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Subresource {
    /// Таблица стилей (`style`).
    Style,
    /// Изображение (`image`).
    Image,
    /// Классический скрипт предзагрузки `as=script` (`script`).
    Script,
    /// Шрифт `as=font` (`font`).
    Font,
    /// Дорожка `as=track` (`track`).
    Track,
    /// Сырой ресурс `as=fetch` (`empty`).
    Fetch,
    /// `rel=prefetch` (`empty`, Blink `LinkPrefetchResource`).
    Prefetch,
}

thread_local! {
    static HOST: RefCell<Option<Weak<dyn ResourceHost>>> = const { RefCell::new(None) };
    /// На потоке создавался HTML-элемент из [`element_created_name`]: без него вставка и
    /// удаление их не ищут.
    static SEEN: Cell<bool> = const { Cell::new(false) };
    /// Элементы, ждущие исхода ресурсов окон ([`Waiter`]).
    static WAITERS: RefCell<Vec<Waiter>> = const { RefCell::new(Vec::new()) };
    /// `img` с поставленной микрозадачей обновления и окно, где её поставили (Blink
    /// `ImageLoader::delay_until_do_update_from_element_`): `load` документа элемента ждёт её.
    static UPDATES: RefCell<Vec<Update>> = const { RefCell::new(Vec::new()) };
    /// Запросы `HTMLImageElement.decode()` (Blink `ImageLoader::decode_requests_`).
    static DECODES: RefCell<Vec<DecodeRequest>> = const { RefCell::new(Vec::new()) };
}

/// Поставленное обновление `img`.
struct Update {
    window: Root<Window>,
    img: Root<Node>,
    waiting: Waiting,
}

/// Хозяин загрузок страницы потока. Новая страница сбрасывает флаг потока.
pub fn set_resource_host(host: Option<&Rc<dyn ResourceHost>>) {
    HOST.with_borrow_mut(|h| *h = host.map(Rc::downgrade));
    SEEN.set(false);
    release_subresources();
}

/// Страница потока закрывается, изолят ещё жив: ожидания загрузок, `decode()` и источники медиа
/// сняты без событий и исходов — их корни держали бы изолят ([`set_resource_host`] — то же перед
/// новой страницей).
pub fn release_subresources() {
    drop(WAITERS.take());
    drop(UPDATES.take());
    drop(DECODES.take());
    crate::sheets::reset();
    crate::media::reset();
}

/// Документ окна `w` уходит (кадр снят или сменил документ; контекст ещё жив): загрузки, начатые его документом, никто не
/// ждёт — без событий; `decode()` его `img` отклоняется (`EncodingError`), у перенесённого в другой
/// документ — остаётся без исхода (Chrome 157). Ожидания, которые перенесённый элемент завёл в живом
/// документе, — на его окне и не тронуты. [`UPDATES`] снимает своя микрозадача: запись общая для
/// старого и нового документа элемента.
pub(crate) fn context_destroyed<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    drop(take_waiters(cx, w, None));
    crate::sheets::context_destroyed(cx, w);
    crate::media::window_destroyed(cx, w);
    let (mine, rest): (Vec<DecodeRequest>, Vec<DecodeRequest>) = DECODES.take().into_iter().partition(|r| {
        let el = r.el.get(cx);
        r.window.as_ref().is_some_and(|x| Gc::ptr_eq(x.get(cx), w)) || active_window(cx, el).is_some_and(|(_, now)| Gc::ptr_eq(now, w))
    });
    DECODES.with_borrow_mut(|v| v.extend(rest));
    for r in mine {
        let el = r.el.get(cx);
        if active_window(cx, el).is_none_or(|(_, now)| Gc::ptr_eq(now, w)) {
            let _ = untra_js::with_main_world_of(cx, w, |cx| finish_decode(cx, r, true));
        }
    }
}

pub(crate) fn host() -> Option<Rc<dyn ResourceHost>> {
    HOST.with_borrow(|h| h.as_ref().and_then(Weak::upgrade))
}

/// Создан HTML-элемент или элемент SVG `style` с именем `local`.
pub(crate) fn element_created_name(local: &str) {
    if matches!(local, "img" | "source" | "link" | "audio" | "video" | "style" | "meta") {
        SEEN.set(true);
    }
}

/// Отсечка повторов (аналог кэша в памяти Blink): `true` — ресурс вида `kind` с режимом
/// `cross_origin` и URL `url` (без фрагмента) окно ещё не запрашивало; теперь — запросило.
pub fn claim_subresource(window: Gc<'_, Window>, kind: Subresource, cross_origin: Option<CrossOrigin>, url: &url::Url) -> bool {
    window.claim_subresource(key(kind, cross_origin, url))
}

/// Ключ ресурса окна: вид, режим и URL без фрагмента.
pub(crate) fn key(kind: Subresource, cross_origin: Option<CrossOrigin>, url: &url::Url) -> String {
    let mut bare = url.clone();
    bare.set_fragment(None);
    format!("{kind:?} {cross_origin:?} {bare}")
}

// --- исходы загрузок и события `load`/`error` элементов ---

/// Ответ подресурса, дошедший до документа (не ошибка сети): статус, `Content-Type` как есть,
/// `X-Content-Type-Options: nosniff`, тело, адрес ответа (после перенаправлений; `None` — адрес
/// запроса), признак ответа того же происхождения или прошедшего CORS (Blink
/// `ResourceResponse::IsCorsSameOrigin`: не непрозрачный) и политика реферера из заголовка
/// `Referrer-Policy` ответа (последнее известное значение списка, без устаревших слов; Blink
/// `CSSStyleSheetResource::GetReferrerPolicy`) — политика запросов из таблицы стилей.
#[derive(Clone, Debug, Default)]
pub struct Delivery {
    pub status: u16,
    pub content_type: Option<String>,
    pub nosniff: bool,
    pub body: Vec<u8>,
    pub url: Option<url::Url>,
    pub cors_same_origin: bool,
    pub referrer_policy: Option<String>,
}

/// Ресурс окна (аналог записи кэша в памяти Blink): грузится или исход известен
/// (`true` — `load`, `false` — `error`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Entry {
    Pending,
    Done(bool),
    /// Изображение загружено и декодируется (`load`): размер по заголовку (`None` — недоступен).
    Image(Option<crate::image_size::ImageSize>),
}

/// Элемент ждёт ресурс `key` окна `window` ([`WAITERS`]); `preload` — предзагрузка `link` (своё
/// ожидание, `load` окна не задерживает); `sheet` — таблица стилей `link`: ждёт и её `@import`.
struct Waiter {
    window: Root<Window>,
    key: String,
    el: Root<Node>,
    preload: bool,
    sheet: bool,
}

/// Ждущие элементы окон, без них (`window` — только состояние ресурсов).
fn take_waiters<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, key: Option<&str>) -> Vec<Waiter> {
    let all = WAITERS.take();
    let (mine, rest): (Vec<Waiter>, Vec<Waiter>) =
        all.into_iter().partition(|x| Gc::ptr_eq(x.window.get(cx), w) && key.is_none_or(|k| x.key == k));
    WAITERS.with_borrow_mut(|v| v.extend(rest));
    mine
}

/// Есть ли у окна `w` элемент `link`, чья текущая таблица (с импортами) ещё грузится
/// ([`crate::sheets`]) и для которого `f` истинно.
pub(crate) fn any_loading_sheet_link<'s>(
    cx: &mut Scope<'s, '_>,
    w: Gc<'s, Window>,
    mut f: impl FnMut(&mut Scope<'s, '_>, Gc<'s, Node>) -> bool,
) -> bool {
    let mine = take_waiters(cx, w, None);
    let mut found = false;
    for x in mine.iter().filter(|x| x.sheet) {
        let el = x.el.get(cx);
        if el.rare(cx).is_some_and(|r| r.image.with(cx, |s| s.sheet.as_deref() == Some(x.key.as_str()))) && f(cx, el) {
            found = true;
            break;
        }
    }
    WAITERS.with_borrow_mut(|v| v.extend(mine));
    found
}

/// Загрузка подресурса окна `window` завершена (`None` — ошибка сети, в том числе ответ,
/// заблокированный ORB): исход ресурса запоминается, ждущим элементам `load` или `error` —
/// отдельной задачей `DomManipulation`, до неё `load` окна задержан (Blink
/// `ImageLoader::ImageNotifyFinished` → `DispatchPendingEvent`, `HTMLLinkElement::ScheduleEvent`),
/// затем окно проверяет конец своей загрузки.
pub fn subresource_done<'s>(
    cx: &mut Scope<'s, '_>,
    window: Gc<'s, Window>,
    kind: Subresource,
    cross_origin: Option<CrossOrigin>,
    url: &url::Url,
    delivery: Option<Delivery>,
) {
    let ok = delivery.as_ref().is_some_and(|d| delivered(kind, d));
    let key = key(kind, cross_origin, url);
    let entry = match &delivery {
        Some(d) if ok && kind == Subresource::Image => match crate::image_size::sniff(d.content_type.as_deref(), &d.body) {
            Ok(size) => Entry::Image(size),
            // `ImageDecoder::SetSize` → `SetFailed`: ошибка загрузки.
            Err(_) => Entry::Done(false),
        },
        _ => Entry::Done(ok),
    };
    let ok = ok && !matches!(entry, Entry::Done(false));
    window.with_subresources(|m| m.insert(key.clone(), entry));
    if let (Entry::Image(_), Some(d)) = (entry, &delivery) {
        // Тело — для отрисовки (Blink `ImageResourceContent` хранит данные изображения).
        crate::paint_images::store(&window, key.clone(), d.content_type.clone(), d.body.clone(), d.cors_same_origin);
    }
    if kind == Subresource::Image {
        // Изображение `url()` стиля (`content`): размер для раскладки появился.
        crate::image_size::bump_epoch(cx, Some(window));
        let doc = window.document(cx);
        crate::rendering::image_arrived(cx, doc, &key);
    }
    let mut sheets = Vec::new();
    for x in take_waiters(cx, window, Some(&key)) {
        let el = x.el.get(cx);
        if x.sheet {
            sheet_title(cx, el, window);
            sheets.push(x);
        } else if x.preload {
            post_preload_event(cx, el, key.clone(), ok);
        } else {
            if kind == Subresource::Image {
                set_content(cx, el, content_of(entry));
            }
            post_event(cx, el, window, key.clone(), ok);
        }
    }
    WAITERS.with_borrow_mut(|v| v.extend(sheets));
    if kind == Subresource::Style {
        crate::sheets::finished(cx, window, &key, url, delivery.as_ref(), ok);
        release_sheets(cx, window);
        crate::sheets::release_styles(cx, window, &key);
        crate::sheets::sheet_arrived(cx, window);
    }
    if kind == Subresource::Font {
        crate::fonts::arrived(cx, window, &key, delivery.filter(|_| ok));
    }
    crate::frames::settle(cx, window);
}

/// Таблицы `link` окна `w`, загруженные со всеми `@import` (Blink `StyleSheetContents::CheckLoaded`
/// → `NotifyLoadedSheetAndAllCriticalSubresources`): событие `load` или `error`.
fn release_sheets<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let mut rest = Vec::new();
    for x in take_waiters(cx, w, None) {
        match x.sheet.then(|| crate::sheets::complete(&w, &x.key)).flatten() {
            Some(ok) => {
                let el = x.el.get(cx);
                post_event(cx, el, w, x.key, ok);
            }
            None => rest.push(x),
        }
    }
    WAITERS.with_borrow_mut(|v| v.extend(rest));
}

/// Ответ без ошибки ресурса (Blink `Resource::ErrorOccurred` ложно): у изображения — декодируется,
/// у таблицы стилей — [`stylesheet_usable`]; скрипт, шрифт и `prefetch` — статус ниже 400
/// (`ResourceLoader`: `ShouldIgnoreHTTPStatusCodeErrors` нет); сырой ресурс и дорожка (Blink
/// `RawResource`) статус не проверяют.
fn delivered(kind: Subresource, d: &Delivery) -> bool {
    match kind {
        Subresource::Image => image_decodes(d),
        Subresource::Style => stylesheet_usable(d),
        Subresource::Script | Subresource::Font | Subresource::Prefetch => d.status < 400,
        Subresource::Track | Subresource::Fetch => true,
    }
}

/// Изображение декодируется (Blink `ImageResourceContent`: статус HTTP не важен): тип
/// `image/svg+xml` — SVG (разбор документа — долг: непустое тело), иначе — растровый декодер по
/// сигнатуре тела (Blink `ImageDecoder::SniffMimeType`).
fn image_decodes(d: &Delivery) -> bool {
    let svg = d.content_type.as_deref().is_some_and(|t| content_type(t).eq_ignore_ascii_case("image/svg+xml"));
    if svg { !d.body.is_empty() } else { untra_web::orb::image_signature(&d.body) }
}

/// Таблица стилей годится для `load` (Blink `ResourceLoader`): статус ниже 400
/// (`ShouldIgnoreHTTPStatusCodeErrors` у стилей нет), при `nosniff` — тип `text/css`
/// (`CheckResponseNosniff`). Иной тип без `nosniff` — пустая таблица, но `load`.
fn stylesheet_usable(d: &Delivery) -> bool {
    d.status < 400
        && !(d.nosniff && !d.content_type.as_deref().is_some_and(|t| content_type(t).eq_ignore_ascii_case("text/css")))
}

/// Задерживают ли подресурсы элементов `load` окна `w` (Blink `IncrementLoadEventDelayCount`):
/// элемент ждёт незавершённый ресурс окна или его событие в очереди.
pub(crate) fn delaying<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> bool {
    if w.posted_subresource_events().get() > 0 || crate::media::delaying(cx, w) || crate::sheets::delaying(&w) {
        return true;
    }
    // Микрозадача обновления `img` (Blink `EnqueueImageLoadingMicroTask`): счёт — у текущего
    // документа элемента (`IncrementLoadEventDelayCount::DocumentChanged`).
    let (updating, lost) = UPDATES.with_borrow(|v| {
        let mine = |u: &&Update| {
            let img = u.img.get(cx);
            active_window(cx, img).is_some_and(|(_, iw)| Gc::ptr_eq(iw, w))
        };
        let mine: Vec<&Update> = v.iter().filter(mine).collect();
        let lost: Vec<_> = mine.iter().filter(|u| u.waiting.is_lost()).map(|u| (u.img.clone(), u.waiting.start())).collect();
        (!mine.is_empty(), lost)
    });
    for (img, ticket) in lost {
        update_lost(cx, w, img, ticket);
    }
    if updating {
        return true;
    }
    // Ждущие, которые уже ждут другое, снимаются; предзагрузки `load` окна не задерживают (Blink
    // `ResourceFetcher`: `IsLinkPreload` — неблокирующий загрузчик).
    let mut live = take_waiters(cx, w, None);
    live.retain(|x| {
        let el = x.el.get(cx);
        el.rare(cx).is_some_and(|rare| rare.image.with(cx, |s| s.slot(x.preload).as_deref() == Some(x.key.as_str())))
    });
    let delaying = live.iter().any(|x| !x.preload);
    WAITERS.with_borrow_mut(|v| v.extend(live));
    delaying
}

/// Элемент `el` ждёт ресурс `key` окна `w` (прежнее ожидание того же вида снято; `preload` —
/// предзагрузка `link`, `sheet` — таблица `link` с импортами); ресурс с известным исходом —
/// событие задачей. `true` — ресурс окно ещё не запрашивало: запрос — за вызывающим.
fn wait<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, w: Gc<'s, Window>, key: String, preload: bool, sheet: bool) -> bool {
    el.ensure_rare(cx).image.with(cx, |s| *s.slot(preload) = Some(key.clone()));
    let state = w.with_subresources(|m| {
        let old = m.get(&key).copied();
        m.entry(key.clone()).or_insert(Entry::Pending);
        old
    });
    let done = match state {
        Some(Entry::Done(_)) if sheet => crate::sheets::complete(&w, &key),
        Some(Entry::Done(ok)) => Some(ok),
        Some(Entry::Image(_)) => Some(true),
        _ => None,
    };
    match done {
        Some(ok) if preload => {
            post_preload_event(cx, el, key, ok);
            false
        }
        Some(ok) => {
            post_event(cx, el, w, key, ok);
            false
        }
        None => {
            let (window, el) = (Root::new(w), Root::new(el));
            WAITERS.with_borrow_mut(|v| v.push(Waiter { window, key, el, preload, sheet }));
            state.is_none()
        }
    }
}

/// Изображение элемента по записи ресурса окна.
fn content_of(entry: Entry) -> crate::image_size::Content {
    use crate::image_size::Content;
    match entry {
        Entry::Pending => Content::Pending,
        Entry::Done(false) => Content::Error,
        Entry::Done(true) => Content::Loaded(None),
        Entry::Image(size) => Content::Loaded(size),
    }
}

/// Изображение элемента `el` сменилось (Blink `ImageLoader::UpdateImageState`,
/// `ImageNotifyFinished` → `LayoutImage::ImageChanged`).
fn set_content<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, content: crate::image_size::Content) {
    el.ensure_rare(cx).image.with(cx, |s| s.content = content);
    // `ImageLoader::RejectPendingDecodes` при смене изображения; иначе — `DispatchDecodeRequestsIfComplete`.
    if content == crate::image_size::Content::Pending {
        settle_decodes(cx, el, true);
    } else {
        settle_decodes(cx, el, false);
    }
    // `LayoutImage::ImageChanged`: размеры и запасное содержимое меняются — раскладка устарела,
    // дерево и стили — нет (версия дерева не трогается).
    let w = window_of(cx, el);
    crate::image_size::bump_epoch(cx, w);
    if matches!(content, crate::image_size::Content::Loaded(_) | crate::image_size::Content::Error) {
        crate::rendering::image_changed(cx, el);
    }
}

/// Blink `HTMLImageElement::currentSrc` (html_image_element.cc:782): нет изображения или оно ещё не
/// получено — пусто; иначе разрешённый URL (при обычной ошибке загрузки или декодирования тоже:
/// сырая строка — только при `HadError()`, т. е. нарушении CSP/межсайтового запроса, image_loader.cc:383;
/// этот случай не различаем — долг в SPEC).
pub(crate) fn current_src<'s>(cx: &mut Scope<'s, '_>, img: Gc<'s, Node>) -> String {
    let Some(rare) = img.rare(cx) else { return String::new() };
    let (content, best) = rare.image.with(cx, |s| (s.content, s.best.clone().unwrap_or_default()));
    match content {
        crate::image_size::Content::Error | crate::image_size::Content::Loaded(_) => {
            node::encoding_parse_url(cx, img, strip(&best)).map_or(best, |u| u.to_string())
        }
        crate::image_size::Content::Empty | crate::image_size::Content::Pending => String::new(),
    }
}

/// Обещание запроса `decode()`.
#[derive(Trace)]
struct DecodePromise {
    promise: TracedPromise,
}

/// Blink `ImageLoader::DecodeRequest`: `loaded` — микрозадача постановки прошла (`kPendingLoad`),
/// иначе `kPendingMicrotask`.
struct DecodeRequest {
    id: u64,
    /// Окно документа элемента при вызове.
    window: Option<Root<Window>>,
    el: Root<crate::node::Node>,
    promise: Root<DecodePromise>,
    loaded: bool,
}

/// Blink `ImageLoader::Decode` (`HTMLImageElement.decode()`): промис; запрос встаёт в очередь
/// микрозадачей и исполняется, когда изображение загружено (`DispatchDecodeRequestsIfComplete`).
/// Пиксели не декодируются (долг `SPEC.md`): загруженное изображение считается декодируемым.
pub(crate) fn decode<'s>(cx: &mut Scope<'s, '_>, img: Gc<'s, Node>) -> Fallible<JsPromise<'s>> {
    thread_local! { static NEXT: Cell<u64> = const { Cell::new(0) }; }
    let promise = JsPromise::new(cx).ok_or(Error::Thrown)?;
    let holder = Gc::new(cx, DecodePromise { promise: TracedPromise::empty() });
    holder.promise.set(cx, Some(promise));
    let id = NEXT.get();
    NEXT.set(id + 1);
    let window = active_window(cx, img).map(|(_, w)| Root::new(w));
    DECODES.with_borrow_mut(|v| v.push(DecodeRequest { id, window, el: Root::new(img), promise: Root::new(holder), loaded: false }));
    let root = Root::new(img);
    queue_native_microtask(cx, move |cx| {
        let img = root.get(cx);
        DECODES.with_borrow_mut(|v| v.iter_mut().filter(|r| r.id == id).for_each(|r| r.loaded = true));
        settle_decodes(cx, img, false);
        Ok(())
    });
    Ok(promise)
}

/// Blink `DispatchDecodeRequestsIfComplete` / `RejectPendingDecodes`: запросы `img`, прошедшие
/// микрозадачу, отклоняются (`EncodingError`) при смене изображения (`changed`), неактивном
/// документе, отсутствии изображения или ошибке и исполняются, когда оно загружено.
fn settle_decodes<'s>(cx: &mut Scope<'s, '_>, img: Gc<'s, Node>, changed: bool) {
    if DECODES.with_borrow(Vec::is_empty) {
        return;
    }
    let complete = crate::image_size::image_complete(cx, img);
    if !changed && !complete {
        return;
    }
    let content = crate::image_size::content_of(cx, img);
    let reject = changed || active_window(cx, img).is_none() || matches!(content, crate::image_size::Content::Empty | crate::image_size::Content::Error);
    let mine: Vec<DecodeRequest> = DECODES.with_borrow_mut(|v| {
        let all = std::mem::take(v);
        let (mine, rest): (Vec<_>, Vec<_>) = all.into_iter().partition(|r| r.loaded && Gc::ptr_eq(r.el.get(cx), img));
        *v = rest;
        mine
    });
    for r in mine {
        finish_decode(cx, r, reject);
    }
}

/// Blink `DecodeRequest::Resolve`/`Reject`.
fn finish_decode(cx: &mut Scope<'_, '_>, r: DecodeRequest, reject: bool) {
    let Some(p) = r.promise.get(cx).promise.get(cx) else { return };
    if reject {
        let e = Error::Dom { name: "EncodingError", message: "The source image cannot be decoded.".into() };
        if let Some(v) = e.into_value(cx) {
            let _ = p.reject(cx, v);
        }
    } else {
        let u = untra_js::JsValue::undefined(cx);
        let _ = p.resolve(cx, u);
    }
}

/// Событие `load` (`ok`) или `error` элемента `el` задачей `DomManipulation` (Blink
/// `DispatchPendingLoadEvent`/`DispatchPendingErrorEvent`); до неё `load` окна `w` задержан.
fn post_event<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, w: Gc<'s, Window>, key: String, ok: bool) {
    el.ensure_rare(cx).image.with(cx, |s| s.pending = Some(key.clone()));
    let counter = w.posted_subresource_events();
    counter.set(counter.get() + 1);
    let (el, w) = (Root::new(el), Root::new(w));
    post_task(cx, TaskSource::DomManipulation, move |cx| {
        let (el, w) = (el.get(cx), w.get(cx));
        let counter = w.posted_subresource_events();
        counter.set(counter.get().saturating_sub(1));
        notify(cx, el, &key, ok, false);
        crate::frames::settle(cx, w);
        Ok(())
    });
}

/// Событие `load` (`ok`) или `error` предзагрузки `link` `el` задачей `Networking` (Blink
/// `PendingLinkPreload::FinishObserver` на очереди загрузки → `LinkLoader::NotifyFinished`); `load`
/// окна не задерживает.
fn post_preload_event<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, key: String, ok: bool) {
    el.ensure_rare(cx).image.with(cx, |s| s.preload = Some(key.clone()));
    let el = Root::new(el);
    post_task(cx, TaskSource::Networking, move |cx| {
        let el = el.get(cx);
        notify(cx, el, &key, ok, true);
        Ok(())
    });
}

/// Исход ресурса `key` для элемента `el`, если элемент всё ещё ждёт именно его (`preload` —
/// ожидание предзагрузки `link`): `load` или `error` (не всплывает); `link` вне документа события
/// не получает (Blink `LinkStyle::NotifyFinished`; предзагрузку снятие отменяет — `LinkLoader::Abort`).
fn notify<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, key: &str, ok: bool, preload: bool) {
    let Some(rare) = el.rare(cx) else { return };
    let current = rare.image.with(cx, |s| {
        let slot = s.slot(preload);
        let current = slot.as_deref() == Some(key);
        if current {
            *slot = None;
        }
        current
    });
    // Blink `PendingLinkPreload::NotifyFinished` → `UnblockRendering`: предзагрузка шрифта.
    if current && preload {
        crate::render_blocking::changed_at(cx, el);
    }
    if !current || (el.is_html_element("link") && !crate::shadow::is_connected(cx, el)) {
        return;
    }
    events::fire(cx, Target::Node(el), if ok { "load" } else { "error" }, false);
}

/// Прежнее ожидание элемента `el` снято (новый выбор источника без загрузки).
fn stop_waiting<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    if let Some(rare) = el.rare(cx) {
        rare.image.with(cx, |s| s.pending = None);
    }
}

/// Тело `data:` URL (Fetch «data: URL processor»): тип и байты; без запятой — ошибка.
pub fn data_url(url: &url::Url) -> Option<(String, Vec<u8>)> {
    let rest = &url.as_str()[5..];
    let rest = rest.split_once('#').map_or(rest, |(r, _)| r);
    let (mime, body) = rest.split_once(',')?;
    let bytes = percent_decode(body);
    let mime = mime.trim_matches(|c: char| c.is_ascii_whitespace());
    let base64 = mime.len() >= 7 && {
        let tail = mime[mime.len() - 7..].to_ascii_lowercase();
        let head = mime[..mime.len() - 7].trim_end_matches(' ');
        tail == ";base64" || (head.ends_with(';') && tail.trim_start() == "base64")
    };
    if base64 {
        let text: String = bytes.iter().map(|&b| b as char).collect();
        let decoded = crate::global::atob(&text).ok()?;
        let mime = mime[..mime.len() - 7].trim_end_matches([' ', ';']).to_string();
        return Some((mime, decoded.chars().map(|c| c as u8).collect()));
    }
    Some((mime.to_string(), bytes))
}

fn percent_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        if b[i] == b'%'
            && let (Some(h), Some(l)) = (b.get(i + 1).and_then(|&c| hex(c)), b.get(i + 2).and_then(|&c| hex(c)))
        {
            out.push((h * 16 + l) as u8);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

// --- среда выбора: медиа-запросы, `sizes`, плотность ---

/// Медиа-среда выбора источника (Blink `MediaValues`) из профиля окна. Без профиля медиа-запросы
/// не совпадают, ширины окна нет (`sizes` по умолчанию — 0), плотность 1.
pub(crate) struct Env {
    media: Option<(MediaEnv, Platform)>,
    pub(crate) dpr: f32,
    width: f32,
}

impl Env {
    pub(crate) fn of<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, quirks: bool) -> Env {
        let vp = Window::style_viewport(window, cx);
        match (window.profile(), vp) {
            (Some(p), Some(vp)) => {
                let screen = crate::emulation::screen(p);
                let scheme = crate::color_scheme::preferred(cx, window);
                Env {
                    media: Some((crate::style::media_env_of(p, quirks, vp, scheme), crate::style::platform_of(p))),
                    dpr: screen.device_pixel_ratio as f32,
                    width: vp.0 as f32,
                }
            }
            _ => Env { media: None, dpr: 1.0, width: 0.0 },
        }
    }

    /// Среда предзагрузки (Blink `MediaValuesCached`, media_values_cached.cc:55-68): сканер,
    /// `rel=preload` и `modulepreload` метрик шрифта не запрашивают — `ex`/`ch` по `0.5em`,
    /// `ic`/`lh` по `1em`, `cap` — 16px независимо от настроек.
    pub(crate) fn cached<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, quirks: bool) -> Env {
        let mut env = Env::of(cx, window, quirks);
        if let (Some((media, _)), Some(p)) = (&mut env.media, window.profile()) {
            let em = f64::from(p.fonts.default_sizes.standard);
            media.font = css::FontSizes {
                em,
                rem: em,
                ex: em / 2.0,
                rex: em / 2.0,
                ch: em / 2.0,
                rch: em / 2.0,
                ic: em,
                ric: em,
                cap: 16.0,
                rcap: 16.0,
                lh: em,
                rlh: em,
            };
        }
        env
    }

    /// Ширина окна известна (Blink `MediaValues::Width` задана).
    pub(crate) fn has_width(&self) -> bool {
        self.media.is_some()
    }

    /// Совпадает ли разобранный список медиа-запросов (нет среды — только пустой).
    pub(crate) fn media_list_matches(&self, list: &MediaList) -> bool {
        match &self.media {
            Some((env, _)) => list.matches(env),
            None => list.queries().is_empty(),
        }
    }

    /// Совпадает ли список медиа-запросов атрибута `media` (пустой — да).
    pub(crate) fn media_matches(&self, text: &str) -> bool {
        if text.trim_matches(is_html_space).is_empty() {
            return true;
        }
        let Some((env, platform)) = &self.media else { return false };
        let platform = *platform;
        let enabled = move |name: &str| untra_bindings::runtime_enabled(name, platform);
        let ctx = Context { enabled: &enabled, ua_sheet: false, quirks: false };
        MediaList::parse(text, &ctx).matches(env)
    }

    /// Blink `SizesAttributeParser(...).Size()`: размер источника по `sizes`; нет атрибута или
    /// он недопустим — ширина окна (`100vw`). `auto` без отрисовки — запасное значение после
    /// него или ширина окна.
    pub(crate) fn source_size(&self, sizes: Option<&str>) -> f32 {
        sizes
            .and_then(|s| parse_sizes(s, &|c| self.condition_matches(c), &|l| self.length(l)))
            .unwrap_or(self.width)
    }

    /// Медиа-условие `sizes` (Blink `MediaQueryParser::ParseMediaCondition`: без типа носителя).
    fn condition_matches(&self, cond: &str) -> bool {
        let negated = cond
            .get(..3)
            .filter(|h| h.eq_ignore_ascii_case("not"))
            .map(|_| &cond[3..])
            .is_some_and(|r| r.starts_with(is_html_space) && r.trim_start_matches(is_html_space).starts_with('('));
        (cond.starts_with('(') || negated) && self.media_matches(cond)
    }

    /// Blink `SizesAttributeParser::CalculateLengthInPixels`: неотрицательная длина, `0` без
    /// единиц или математическая функция (`calc`, `min`, `max`, `clamp`; отрицательное — 0).
    fn length(&self, text: &str) -> Option<f32> {
        let (env, platform) = self.media.as_ref()?;
        let platform = *platform;
        let enabled = move |name: &str| untra_bindings::runtime_enabled(name, platform);
        let ctx = Context { enabled: &enabled, ua_sheet: false, quirks: false };
        let lower = text.to_ascii_lowercase();
        let math = ["calc(", "min(", "max(", "clamp("].iter().any(|f| lower.starts_with(f));
        let parsed = css::parse_value(PropertyId::Width, text, &ctx)?;
        let [(_, v)] = parsed.as_slice() else { return None };
        let px = |n: f64, u: &str| unit_px(n, u, env);
        let v = match v {
            Value::Math(m) if math => m.evaluate(&px, None)?.max(0.0),
            Value::Numeric(n, Unit::Length(u)) if !math => unit_px(*n, u, env)?,
            Value::Numeric(n, Unit::Number | Unit::Integer) if !math && *n == 0.0 => 0.0,
            _ => return None,
        };
        (v >= 0.0).then_some(v as f32)
    }
}

/// Длина в px в медиа-среде (как `length_px` медиа-запросов `untra-css`).
fn unit_px(n: f64, unit: &str, env: &MediaEnv) -> Option<f64> {
    let f = &env.font;
    let viewport = |s: css::Size, axis: &str| -> Option<f64> {
        let (i, b) = if env.vertical_writing { (s.height, s.width) } else { (s.width, s.height) };
        Some(match axis {
            "w" => s.width,
            "h" => s.height,
            "i" => i,
            "b" => b,
            "min" => s.width.min(s.height),
            "max" => s.width.max(s.height),
            _ => return None,
        })
    };
    let px = match unit {
        "px" => 1.0,
        "cm" => 96.0 / 2.54,
        "mm" => 96.0 / 25.4,
        "q" => 96.0 / 101.6,
        "in" => 96.0,
        "pt" => 96.0 / 72.0,
        "pc" => 16.0,
        "em" => f.em,
        "rem" => f.rem,
        "ex" => f.ex,
        "rex" => f.rex,
        "ch" => f.ch,
        "rch" => f.rch,
        "ic" => f.ic,
        "ric" => f.ric,
        "cap" => f.cap,
        "rcap" => f.rcap,
        "lh" => f.lh,
        "rlh" => f.rlh,
        _ => {
            let (size, axis) = if let Some(a) = unit.strip_prefix("sv") {
                (env.small_viewport, a)
            } else if let Some(a) = unit.strip_prefix("lv") {
                (env.large_viewport, a)
            } else if let Some(a) = unit.strip_prefix("dv") {
                (env.dynamic_viewport, a)
            } else if let Some(a) = unit.strip_prefix("cq") {
                (env.small_viewport, a)
            } else {
                (env.viewport, unit.strip_prefix('v')?)
            };
            return Some(n * viewport(size, axis)? / 100.0);
        }
    };
    Some(n * px)
}

/// Пробел HTML (ASCII whitespace).
pub(crate) fn is_html_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\x0C' | '\r')
}

/// Blink `StripLeadingAndTrailingHtmlSpaces`.
pub(crate) fn strip(s: &str) -> &str {
    s.trim_matches(is_html_space)
}

/// URL с «висячей разметкой» (Chromium `potentially_dangling_markup`: при разборе удалены
/// табуляция или перевод строки, и есть `<`) — запрос блокируется.
pub(crate) fn dangling(url: &str) -> bool {
    url.contains(['\t', '\n', '\r']) && url.contains('<')
}

/// Blink `ContentType::GetType`: тип до `;` без пробелов по краям.
pub(crate) fn content_type(t: &str) -> &str {
    let t = t.trim_matches(|c: char| c.is_ascii_whitespace() || c == '\x0B');
    match t.split_once(';') {
        Some((head, _)) => head.trim_matches(|c: char| c.is_ascii_whitespace() || c == '\x0B'),
        None => t,
    }
}

/// Blink `HTMLImageElement::SupportedImageType`: пустой тип допустим; иначе — тип изображения,
/// который Chrome декодирует (`IsSupportedImagePrefixedMIMEType`: `kSupportedImageTypes` и
/// `image/svg+xml`; JPEG XL — как в `Accept` изображений Chrome 157).
pub(crate) fn supported_image_type(t: &str) -> bool {
    let t = content_type(t);
    t.is_empty() || IMAGE_TYPES.iter().any(|s| t.eq_ignore_ascii_case(s))
}

/// Типы изображений Chrome 157 (Blink `IsSupportedImagePrefixedMIMEType`), в нижнем регистре.
const IMAGE_TYPES: [&str; 15] = [
    "image/jpeg",
    "image/pjpeg",
    "image/jpg",
    "image/jxl",
    "image/webp",
    "image/png",
    "image/apng",
    "image/gif",
    "image/bmp",
    "image/vnd.microsoft.icon",
    "image/x-icon",
    "image/x-xbitmap",
    "image/x-png",
    "image/avif",
    "image/svg+xml",
];

/// Blink `GetLoadingAttributeValue` = `lazy`.
pub(crate) fn is_lazy(v: Option<&str>) -> bool {
    v.is_some_and(|v| v.eq_ignore_ascii_case("lazy"))
}

// --- `sizes` (Blink `SizesAttributeParser::Parse`) ---

/// Части `text` между запятыми верхнего уровня (вне скобок).
fn split_commas(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut start) = (0usize, 0);
    for (i, c) in text.char_indices() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                out.push(&text[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&text[start..]);
    out
}

/// Последний компонент записи `sizes` (длина) и всё до него (медиа-условие).
fn split_last(entry: &str) -> (&str, &str) {
    let b = entry.as_bytes();
    let start = if entry.ends_with(')') {
        let mut depth = 0usize;
        let mut open = 0;
        for i in (0..b.len()).rev() {
            match b[i] {
                b')' => depth += 1,
                b'(' => {
                    depth -= 1;
                    if depth == 0 {
                        open = i;
                        break;
                    }
                }
                _ => {}
            }
        }
        let mut s = open;
        while s > 0 && (b[s - 1].is_ascii_alphanumeric() || matches!(b[s - 1], b'-' | b'_') || b[s - 1] >= 0x80) {
            s -= 1;
        }
        s
    } else {
        entry.rfind(|c: char| is_html_space(c) || c == ')').map_or(0, |i| i + 1)
    };
    (entry[..start].trim_matches(is_html_space), &entry[start..])
}

/// Разбор `sizes`: `Some(размер)` — первая подходящая запись; `None` — атрибут недопустим или
/// задан только `auto` (размер по умолчанию).
fn parse_sizes(text: &str, matches: &dyn Fn(&str) -> bool, length: &dyn Fn(&str) -> Option<f32>) -> Option<f32> {
    for entry in split_commas(text) {
        let e = strip(entry);
        if let Some(rest) = e.get(..4).filter(|h| h.eq_ignore_ascii_case("auto")).map(|_| &e[4..])
            && !rest.starts_with(|c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '(' | '\\') || !c.is_ascii())
        {
            if strip(rest).is_empty() {
                continue;
            }
            return None;
        }
        if e.is_empty() {
            continue;
        }
        let (cond, len) = split_last(e);
        if !cond.is_empty() && !matches(cond) {
            continue;
        }
        if let Some(v) = length(len) {
            return Some(v);
        }
    }
    None
}

// --- `srcset` (Blink `HTMLSrcsetParser`) ---

/// Кандидат изображения (Blink `ImageCandidate`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Candidate {
    pub(crate) url: String,
    /// Плотность `x`; нет — `None` (Blink −1).
    density: Option<f32>,
    width: Option<i32>,
    /// Из `src`, а не из `srcset`.
    src: bool,
}

/// Описатели кандидата (Blink `TokenizeDescriptors`): по пробелам, скобки — внутри токена.
fn tokenize_descriptors(s: &[char], pos: &mut usize) -> Vec<String> {
    #[derive(PartialEq)]
    enum St {
        Start,
        Paren,
        After,
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut st = St::Start;
    loop {
        let c = s.get(*pos).copied();
        match st {
            St::Start => match c {
                None => {
                    out.push(std::mem::take(&mut cur));
                    return out;
                }
                Some(',') => {
                    out.push(std::mem::take(&mut cur));
                    *pos += 1;
                    return out;
                }
                Some(c) if is_html_space(c) => {
                    out.push(std::mem::take(&mut cur));
                    st = St::After;
                }
                Some(c) => {
                    cur.push(c);
                    if c == '(' {
                        st = St::Paren;
                    }
                }
            },
            St::Paren => match c {
                None => {
                    out.push(std::mem::take(&mut cur));
                    return out;
                }
                Some(c) => {
                    cur.push(c);
                    if c == ')' {
                        st = St::Start;
                    }
                }
            },
            St::After => match c {
                None => return out,
                Some(c) if !is_html_space(c) => {
                    st = St::Start;
                    continue;
                }
                Some(_) => {}
            },
        }
        *pos += 1;
    }
}

/// Целое описателя `w`/`h`: только цифры, без переполнения.
fn descriptor_int(d: &str) -> Option<i32> {
    if d.is_empty() || !d.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    d.parse().ok()
}

/// Blink `ParseToDecimalForNumberType` для описателя `x`.
fn descriptor_float(d: &str) -> Option<f32> {
    let first = d.chars().next()?;
    if !(first == '-' || first == '.' || first.is_ascii_digit()) || d.ends_with('.') {
        return None;
    }
    let b = d.as_bytes();
    let mut i = usize::from(b[0] == b'-');
    let int_start = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    let mut digits = i > int_start;
    if i < b.len() && b[i] == b'.' {
        i += 1;
        let frac = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        digits |= i > frac;
    }
    if !digits {
        return None;
    }
    if i < b.len() && matches!(b[i], b'e' | b'E') {
        i += 1;
        if i < b.len() && matches!(b[i], b'+' | b'-') {
            i += 1;
        }
        let exp = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == exp {
            return None;
        }
    }
    if i != b.len() {
        return None;
    }
    let v: f64 = d.parse().ok()?;
    v.is_finite().then_some(if v == 0.0 { 0.0 } else { v as f32 })
}

/// Blink `ParseDescriptors`: `None` — кандидат недопустим.
fn parse_descriptors(ds: &[String]) -> Option<(Option<f32>, Option<i32>)> {
    let (mut density, mut width, mut height) = (None, None, None::<i32>);
    for d in ds {
        let Some(last) = d.chars().last() else { continue };
        let body = &d[..d.len() - last.len_utf8()];
        match last {
            'w' => {
                if density.is_some() || width.is_some() {
                    return None;
                }
                width = Some(descriptor_int(body).filter(|&w| w > 0)?);
            }
            'h' => {
                if density.is_some() || height.is_some() {
                    return None;
                }
                height = Some(descriptor_int(body).filter(|&h| h > 0)?);
            }
            'x' => {
                if density.is_some() || height.is_some() || width.is_some() {
                    return None;
                }
                if body.starts_with('+') {
                    return None;
                }
                density = Some(descriptor_float(body).filter(|&x| x >= 0.0)?);
            }
            _ => return None,
        }
    }
    (height.is_none() || width.is_some()).then_some((density, width))
}

/// Blink `ParseImageCandidatesFromSrcsetAttribute`.
fn parse_srcset(attr: &str) -> Vec<Candidate> {
    let s: Vec<char> = attr.chars().collect();
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < s.len() {
        while pos < s.len() && (is_html_space(s[pos]) || s[pos] == ',') {
            pos += 1;
        }
        if pos == s.len() {
            break;
        }
        let start = pos;
        while pos < s.len() && !is_html_space(s[pos]) {
            pos += 1;
        }
        let mut end = pos;
        let (density, width) = if s[pos - 1] == ',' {
            while end > start && s[end - 1] == ',' {
                end -= 1;
            }
            if start == end {
                continue;
            }
            (None, None)
        } else {
            while pos < s.len() && is_html_space(s[pos]) {
                pos += 1;
            }
            let ds = tokenize_descriptors(&s, &mut pos);
            let Some(r) = parse_descriptors(&ds) else { continue };
            r
        };
        out.push(Candidate { url: s[start..end].iter().collect(), density, width, src: false });
    }
    out
}

/// Blink `PickBestImageCandidate` (`SrcsetSelectionMatchesImageSet` — stable): первый кандидат
/// плотности не ниже `dpr`. `prefer_data` — у элемента (`AvoidDownloadIfHigherDensityResourceIsInCache`):
/// кандидат выше выбранного с URL `data:` берётся вместо него.
fn pick(dpr: f32, size: f32, mut c: Vec<Candidate>, prefer_data: bool) -> Option<Candidate> {
    if c.is_empty() {
        return None;
    }
    let mut ignore_src = false;
    let dens: Vec<f32> = c
        .iter()
        .map(|x| match x.width {
            Some(w) if w > 0 => {
                ignore_src = true;
                w as f32 / size
            }
            _ => x.density.filter(|d| *d >= 0.0).unwrap_or(1.0),
        })
        .collect();
    for (x, d) in c.iter_mut().zip(dens) {
        x.density = Some(d);
    }
    let den = |x: &Candidate| x.density.unwrap_or(1.0);
    c.sort_by(|a, b| den(a).partial_cmp(&den(b)).unwrap_or(std::cmp::Ordering::Equal));
    let mut dedup: Vec<&Candidate> = Vec::new();
    let mut prev = -1.0f32;
    for x in &c {
        if den(x) != prev && (!ignore_src || !x.src) {
            dedup.push(x);
        }
        prev = den(x);
    }
    if dedup.is_empty() {
        return None;
    }
    let mut winner = dedup.iter().position(|x| den(x) >= dpr).filter(|&i| i < dedup.len() - 1).unwrap_or(dedup.len() - 1);
    if prefer_data
        && let Some(i) = (winner + 1..dedup.len()).rev().find(|&i| starts_with_ci(strip(&dedup[i].url), "data:"))
    {
        winner = i;
    }
    let d = den(dedup[winner]);
    while winner > 0 && den(dedup[winner - 1]) == d {
        winner -= 1;
    }
    Some(dedup[winner].clone())
}

pub(crate) fn starts_with_ci(s: &str, prefix: &str) -> bool {
    s.get(..prefix.len()).is_some_and(|h| h.eq_ignore_ascii_case(prefix))
}

/// Blink `BestFitSourceForSrcsetAttribute`: `None` — допустимых кандидатов нет.
pub(crate) fn best_fit_srcset(dpr: f32, size: f32, srcset: &str, element: bool) -> Option<Candidate> {
    pick(dpr, size, parse_srcset(srcset), element)
}

/// Blink `BestFitSourceForImageAttributes`: без `srcset` — `src` (может быть пустым); `element` —
/// у элемента (с документом: предпочтение `data:`, [`pick`]).
fn best_fit_attrs(dpr: f32, size: f32, src: Option<&str>, srcset: Option<&str>, element: bool) -> Option<String> {
    best_fit_candidate(dpr, size, src, srcset, element).map(|c| c.url)
}

/// [`best_fit_attrs`] с плотностью кандидата (`src` без `srcset` — без плотности).
fn best_fit_candidate(dpr: f32, size: f32, src: Option<&str>, srcset: Option<&str>, element: bool) -> Option<Candidate> {
    let Some(srcset) = srcset else {
        return src.map(|s| Candidate { url: s.into(), density: None, width: None, src: true });
    };
    let mut c = parse_srcset(srcset);
    if let Some(s) = src.filter(|s| !s.is_empty()) {
        c.push(Candidate { url: s.into(), density: None, width: None, src: true });
    }
    pick(dpr, size, c, element)
}

/// Blink `BestFitSourceForImageAttributes` сканера: кандидат `srcset` против `src`.
pub(crate) fn best_fit_scan(dpr: f32, size: f32, src: &str, candidate: Option<Candidate>) -> String {
    let Some(candidate) = candidate.filter(|c| !c.url.is_empty()) else { return src.into() };
    let mut c = vec![candidate];
    if !src.is_empty() {
        c.push(Candidate { url: src.into(), density: None, width: None, src: true });
    }
    pick(dpr, size, c, false).map(|c| c.url).unwrap_or_default()
}

// --- изображение (Blink `HTMLImageElement`, `ImageLoader`) ---

/// Отложенная загрузка `loading=lazy` (Blink `LazyImageLoadState`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Lazy {
    #[default]
    None,
    Deferred,
    Full,
}

/// Состояние загрузчика изображения элемента (`NodeRare::image`).
#[derive(Clone, Debug, Default)]
pub(crate) struct ImageState {
    /// Выбранный источник (Blink `best_fit_image_url_`).
    pub(crate) best: Option<String>,
    /// Blink `image_device_pixel_ratio_`: 1 / плотность выбранного кандидата; `None` — 1.
    pub(crate) device_pixel_ratio: Option<f32>,
    /// Изображение элемента (Blink `ImageLoader::image_content_`) — для раскладки.
    pub(crate) content: crate::image_size::Content,
    /// Номер последней микрозадачи обновления: прежние отменены.
    task: u32,
    /// Микрозадача обновления поставлена и не выполнена (Blink `pending_task_`,
    /// `ImageLoader::image_still_loading`): основное содержимое, не запасное.
    pub(crate) updating: bool,
    lazy: Lazy,
    /// Ключ ресурса окна, исхода которого элемент ждёт (`img` и `link`); `None` — не ждёт.
    pending: Option<String>,
    /// Ключ предзагрузки `link`, исхода которой элемент ждёт (Blink `PendingLinkPreload`).
    pub(crate) preload: Option<String>,
    /// Предзагрузка `link` есть и `media` совпал (Blink `PendingLinkPreload::MatchesMedia`).
    preload_media: bool,
    /// Предзагрузка `link` начала загрузку (Blink `PendingLinkPreload::HasResource`).
    preload_resource: bool,
    /// Ключ ресурса таблицы стилей `link` (Blink `LinkStyle::sheet_` и загрузка за ним): в каскаде,
    /// когда таблица со всеми `@import` загружена ([`crate::sheets`]).
    pub(crate) sheet: Option<String>,
    /// Атрибут `disabled` снят (Blink `LinkStyle::kEnabledViaScript`).
    pub(crate) enabled_via_script: bool,
    /// HTML-элемент `style` создан разборщиком и ещё открыт (Blink `StyleElement`: нет
    /// `has_finished_parsing_children_`) — таблица создаётся при закрытии ([`crate::sheets`]).
    pub(crate) style_parsing: bool,
    /// HTML-элемент `style` создан разборщиком (Blink `StyleElement::created_by_parser_`,
    /// постоянный) — его таблица блокирует отрисовку ([`crate::render_blocking`]).
    pub(crate) style_by_parser: bool,
    /// Номер последней обработки HTML-элемента `style` (Blink `StyleElement::Process`): ожидание
    /// импортов прежней снято ([`crate::sheets`]).
    pub(crate) style_run: u32,
    /// Подключённый `style` вставлен или изменён, когда у документа уже не было контекста
    /// исполнения: таблицы нет ([`crate::cssom_sheets`]).
    pub(crate) style_denied: bool,
    /// Политики создателя документа без окна и `nonce` на момент последней вставки или правки
    /// подключённого `style`: решают, есть ли таблица ([`crate::cssom_sheets`]).
    pub(crate) style_csp: Option<Box<crate::csp::InlineStyle>>,
    /// Базовый адрес таблицы HTML-элемента `style` ([`crate::cssom_sheets::note_base`]).
    pub(crate) style_base: Option<std::sync::Arc<str>>,
    /// HTML-элемент `meta` создан разборщиком документа не из `document.write` и ещё не вставлен
    /// им (Blink `HTMLMetaElement::is_sync_parser_`: снимается `FinishParsingChildren`) —
    /// `delegate-ch` в силе ([`crate::client_hints_delegate`]).
    pub(crate) meta_sync_parser: bool,
}

impl ImageState {
    /// Ожидание исхода: предзагрузки `link` (`preload`) или основного ресурса.
    fn slot(&mut self, preload: bool) -> &mut Option<String> {
        if preload { &mut self.preload } else { &mut self.pending }
    }
}

/// Окно активного документа узла (Blink `Document::IsActive`).
pub(crate) fn active_window<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<(Gc<'s, Node>, Gc<'s, Window>)> {
    let doc = node::doc_of(cx, n)?;
    window_of(cx, doc).map(|w| (doc, w))
}

/// Родитель-`picture` узла.
fn picture_parent<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    n.parent(cx).filter(|p| p.is_html_element("picture"))
}

/// Blink `FindBestFitImageFromPictureParent`: первый подходящий `source` перед `img`.
fn from_picture<'s>(cx: &mut Scope<'s, '_>, img: Gc<'s, Node>, env: &Env) -> Option<Candidate> {
    let picture = picture_parent(cx, img)?;
    let mut child = picture.first_child(cx);
    while let Some(c) = child {
        if Gc::ptr_eq(c, img) {
            return None;
        }
        child = c.next_sibling(cx);
        if !c.is_html_element("source") {
            continue;
        }
        let Some(srcset) = c.attribute(cx, "srcset").filter(|s| !s.is_empty()) else { continue };
        if !c.attribute(cx, "type").is_none_or(|t| supported_image_type(&t)) {
            continue;
        }
        if !c.attribute(cx, "media").is_none_or(|m| env.media_matches(&m)) {
            continue;
        }
        let size = env.source_size(c.attribute(cx, "sizes").as_deref());
        if let Some(cand) = best_fit_srcset(env.dpr, size, &srcset, true) {
            return Some(cand);
        }
    }
    None
}

/// Blink `HTMLImageElement::SelectSourceURL`: источник из `picture` или своих атрибутов, затем
/// обновление загрузчика.
fn select_source<'s>(cx: &mut Scope<'s, '_>, img: Gc<'s, Node>) {
    if choose_source(cx, img) {
        update(cx, img);
    }
}

/// Выбор источника без обновления загрузчика; `false` — документ `img` без окна.
fn choose_source<'s>(cx: &mut Scope<'s, '_>, img: Gc<'s, Node>) -> bool {
    let Some((doc, w)) = active_window(cx, img) else { return false };
    let env = {
        let quirks = doc.quirks(cx) == Quirks::Full;
        Env::of(cx, w, quirks)
    };
    let best = match from_picture(cx, img, &env) {
        Some(b) => Some(b),
        None => {
            let size = env.source_size(img.attribute(cx, "sizes").as_deref());
            let (src, srcset) = (img.attribute(cx, "src"), img.attribute(cx, "srcset"));
            best_fit_candidate(env.dpr, size, src.as_deref(), srcset.as_deref(), true)
        }
    };
    // Blink `SetBestFitURLAndDPRFromImageCandidate`: плотность ≥ 0 задаёт `1 / плотность`,
    // кандидат без плотности прежнее значение не меняет.
    img.ensure_rare(cx).image.with(cx, |s| {
        if let Some(d) = best.as_ref().and_then(|c| c.density).filter(|d| *d >= 0.0) {
            s.device_pixel_ratio = Some(1.0 / d);
        }
        s.best = best.map(|c| c.url);
    });
    true
}

/// Сменился размер вида кадра документа `doc` (Blink `HTMLImageElement::NotifyViewportChanged` →
/// `SelectSourceURL(kUpdateSizeChanged)`): изображения с `srcset` или в `picture` выбирают источник
/// заново и обновляются, только если он другой.
pub(crate) fn viewport_changed<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) {
    let mut cur = doc.first_child(cx);
    while let Some(n) = cur {
        if n.is_html_element("img")
            && (n.attribute(cx, "srcset").is_some() || n.parent(cx).is_some_and(|p| p.is_html_element("picture")))
        {
            let old = n.ensure_rare(cx).image.with(cx, |s| s.best.clone());
            if choose_source(cx, n) && n.ensure_rare(cx).image.with(cx, |s| s.best != old) {
                update(cx, n);
            }
        }
        cur = crate::node::next_in_tree(cx, n, doc);
    }
}

/// Blink `ImageLoader::UpdateFromElement`: прежнее обновление отменяется, новое — микрозадачей.
fn update<'s>(cx: &mut Scope<'s, '_>, img: Gc<'s, Node>) {
    let Some((_, w)) = active_window(cx, img) else { return };
    // Blink `EnqueueImageLoadingMicroTask` (image_loader.cc:396): `load` документа ждёт микрозадачу;
    // перепостановка прежний счётчик сбрасывает (`UpdateFromElement`, :651) — запись одна.
    let ticket = UPDATES.with_borrow_mut(|v| {
        if let Some(u) = v.iter().find(|u| Gc::ptr_eq(u.img.get(cx), img)) {
            return u.waiting.start();
        }
        let waiting = Waiting::default();
        let ticket = waiting.start();
        v.push(Update { window: Root::new(w), img: Root::new(img), waiting });
        ticket
    });
    let task = img.ensure_rare(cx).image.with(cx, |s| {
        s.task = s.task.wrapping_add(1);
        let monitored = s.lazy != Lazy::None;
        if s.best.as_deref().is_none_or(str::is_empty) {
            s.lazy = Lazy::None;
        }
        s.updating = true;
        (s.task, monitored && s.lazy == Lazy::None)
    });
    crate::image_size::bump_epoch(cx, Some(w));
    let (task, stop) = task;
    if stop {
        crate::lazy_load::stop_monitoring(cx, img);
    }
    let root = Root::new(img);
    queue_native_microtask(cx, move |cx| {
        let _ticket = ticket;
        let img = root.get(cx);
        do_update(cx, img, task);
        Ok(())
    });
}

/// Микрозадачу обновления `img` отбросил сторож, а `load` окна `w` ждёт её: обновление — задачей.
fn update_lost<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, img: Root<Node>, ticket: Ticket) {
    let global = untra_js::to_js(cx, w);
    untra_js::with_context_of(cx, global, |cx| {
        post_task(cx, TaskSource::DomManipulation, move |cx| {
            let _ticket = ticket;
            let img = img.get(cx);
            if let Some(task) = img.rare(cx).map(|r| r.image.with(cx, |s| s.task)) {
                do_update(cx, img, task);
            }
            Ok(())
        });
    });
}

/// Blink `ImageLoader::DoUpdateFromElement`: запрос выбранного источника; `loading=lazy` —
/// отложен до пересечения с окном ([`crate::lazy_load`]). Источник есть, но URL пуст или не разбирается —
/// `error` задачей; `data:` разбирается без запроса.
fn do_update<'s>(cx: &mut Scope<'s, '_>, img: Gc<'s, Node>, task: u32) {
    let Some(rare) = img.rare(cx) else { return };
    let st = rare.image.get(cx);
    if st.task != task {
        return;
    }
    rare.image.with(cx, |s| s.updating = false);
    let w = window_of(cx, img);
    crate::image_size::bump_epoch(cx, w);
    // Blink `DoUpdateFromElement` (:440-441): задержка `load` снимается при любом выходе — после
    // постановки загрузки, которая держит свою (`delay_until_image_notify_finished_`).
    let queued = UPDATES.with_borrow_mut(|v| {
        let i = v.iter().position(|u| Gc::ptr_eq(u.img.get(cx), img))?;
        Some(v.swap_remove(i).window)
    });
    let current = active_window(cx, img).map(|(_, w)| w);
    if let Some(w) = current {
        stop_waiting(cx, img);
        match st.best {
            Some(best) => start_image(cx, img, w, &best),
            None => set_content(cx, img, crate::image_size::Content::Empty),
        }
        crate::frames::settle(cx, w);
    }
    // Окно, где микрозадачу поставили, если элемент с тех пор сменил документ.
    if let Some(old) = queued.map(|r| r.get(cx)).filter(|old| current.is_none_or(|w| !Gc::ptr_eq(w, *old))) {
        crate::frames::settle(cx, old);
    }
}

fn start_image<'s>(cx: &mut Scope<'s, '_>, img: Gc<'s, Node>, w: Gc<'s, Window>, best: &str) {
    let best = strip(best);
    let parsed = if best.is_empty() || dangling(best) { None } else { node::encoding_parse_url(cx, img, best).ok() };
    let Some(url) = parsed.as_ref().and_then(crate::address::to_boundary) else {
        // `ImageLoader::DoUpdateFromElement`: URL не разобран — `error` и `NoImageResourceToLoad`.
        set_content(cx, img, crate::image_size::Content::Empty);
        post_event(cx, img, w, String::new(), false);
        return;
    };
    set_content(cx, img, crate::image_size::Content::Pending);
    if img.rare(cx).is_some_and(|r| r.image.get(cx).lazy != Lazy::Full) && crate::lazy_load::should_defer(cx, img) {
        if let Some(rare) = img.rare(cx) {
            rare.image.with(cx, |s| s.lazy = Lazy::Deferred);
        }
        crate::lazy_load::start_monitoring(cx, img);
        return;
    }
    if url.scheme() == "data" {
        let allowed = crate::csp::allow_data(cx, w, Subresource::Image, &url);
        let size = data_url(&url).filter(|_| allowed).and_then(|(mime, body)| {
            let d = Delivery { status: 200, content_type: Some(mime.clone()), body, cors_same_origin: true, ..Delivery::default() };
            image_decodes(&d).then(|| crate::image_size::sniff_data(&mime, &d.body)).and_then(Result::ok)
        });
        let ok = size.is_some();
        set_content(cx, img, content_of(size.map_or(Entry::Done(false), Entry::Image)));
        post_event(cx, img, w, url.to_string(), ok);
        return;
    }
    let co = cross_origin(img.attribute(cx, "crossorigin").as_deref());
    let referrer_policy = img.attribute(cx, "referrerpolicy");
    let k = key(Subresource::Image, co, &url);
    let known = w.with_subresources(|m| m.get(&k).copied());
    if let Some(entry) = known {
        set_content(cx, img, content_of(entry));
    }
    if wait(cx, img, w, k, false, false) {
        match host() {
            Some(host) => {
                let fetch = Fetch { url, cross_origin: co, referrer_policy, referrer: None, initiator: "img", render_blocking: false, untimed: false };
                host.image(cx, w, fetch);
            }
            None => subresource_done(cx, w, Subresource::Image, co, &url, None),
        }
    }
}

/// Blink `ImageLoader::LoadDeferredImage`.
pub(crate) fn load_deferred<'s>(cx: &mut Scope<'s, '_>, img: Gc<'s, Node>) {
    let Some(rare) = img.rare(cx) else { return };
    let deferred = rare.image.with(cx, |s| {
        let d = s.lazy == Lazy::Deferred;
        if d {
            s.lazy = Lazy::Full;
        }
        d
    });
    if deferred {
        update(cx, img);
    }
}

/// Политика реферера по умолчанию (Blink `ReferrerUtils::MojoReferrerPolicyResolveDefault`).
pub(crate) const DEFAULT_POLICY: &str = "strict-origin-when-cross-origin";

/// Политика реферера изображения, ссылки или `meta` с устаревшими словами (Blink `ReferrerPolicyFromString` с
/// `kSupportReferrerPolicyLegacyKeywords`): каноническое имя; нет или недопустима — `None`.
pub(crate) fn policy_of(v: Option<&str>) -> Option<&'static str> {
    let v = v?.to_ascii_lowercase();
    Some(match v.as_str() {
        "never" | "none" | "no-referrer" => "no-referrer",
        "always" | "unsafe-url" => "unsafe-url",
        "default" | "strict-origin-when-cross-origin" => "strict-origin-when-cross-origin",
        "origin-when-crossorigin" | "origin-when-cross-origin" => "origin-when-cross-origin",
        "no-referrer-when-downgrade" => "no-referrer-when-downgrade",
        "same-origin" => "same-origin",
        "origin" => "origin",
        "strict-origin" => "strict-origin",
        _ => return None,
    })
}

/// `picture`: каждый дочерний `img` выбирает источник заново (Blink `SourceChanged`).
fn picture_changed<'s>(cx: &mut Scope<'s, '_>, picture: Gc<'s, Node>) {
    let mut child = picture.first_child(cx);
    while let Some(c) = child {
        child = c.next_sibling(cx);
        if c.is_html_element("img") {
            select_source(cx, c);
        }
    }
}

// --- `link`: таблица стилей и предзагрузки (Blink `HTMLLinkElement`, `LinkStyle`, `LinkLoader`) ---

/// Blink `HTMLLinkElement::Process` → `LinkStyle::Process`: подключённый `link` активного документа
/// без `expect` и с `href` без висячей разметки (`ShouldLoadLink`) — `LinkLoader::LoadLink`
/// (предзагрузка, `prefetch`), затем таблица стилей. `media_change` — смена `media` (Blink
/// `LinkLoadParameters::Reason::kMediaChange`).
fn process_link<'s>(cx: &mut Scope<'s, '_>, link: Gc<'s, Node>, media_change: bool) {
    let doc = crate::shadow::including_root(cx, link);
    if !doc.is_document() {
        return;
    }
    let Some(w) = window_of(cx, doc) else { return };
    // Blink `LinkStyle::Process`: смена `media` при готовой таблице меняет только её условие
    // (каскад читает атрибут), без новой загрузки и события.
    if media_change && has_sheet(cx, link, w) {
        return;
    }
    let rel = link.attribute(cx, "rel").unwrap_or_default();
    let has = |t: &str| rel.split(is_html_space).any(|x| x.eq_ignore_ascii_case(t));
    if has("expect") {
        return;
    }
    let href = link.attribute(cx, "href").unwrap_or_default();
    let href = strip(&href);
    if dangling(href) {
        return;
    }
    load_link(cx, link, doc, w, &has, href, media_change);
    // Blink `LoadStylesheetIfNeeded` → `kNotNeeded` при таблице: таблица снята.
    if !(has("stylesheet") && load_stylesheet(cx, link, w, href, has("alternate"))) {
        set_sheet(cx, link, None);
    }
}

/// Blink `LinkStyle::SetSheetTitle` (ответ таблицы получен, смена `title`): `link` таблицы стилей
/// в дереве документа, без `alternate`, без `disabled` и не включённый скриптом, с непустыми
/// `title` и `href` задаёт предпочитаемый набор, если он не задан.
fn sheet_title<'s>(cx: &mut Scope<'s, '_>, link: Gc<'s, Node>, w: Gc<'s, Window>) {
    if !node::root_of(cx, link).is_document() {
        return;
    }
    let rel = link.attribute(cx, "rel").unwrap_or_default();
    let has = |t: &str| rel.split(is_html_space).any(|x| x.eq_ignore_ascii_case(t));
    let title = link.attribute(cx, "title").unwrap_or_default();
    let via_script = link.rare(cx).is_some_and(|r| r.image.with(cx, |s| s.enabled_via_script));
    if !has("stylesheet") || has("alternate") || title.is_empty() || via_script || link.attribute(cx, "disabled").is_some() {
        return;
    }
    let href = link.attribute(cx, "href").unwrap_or_default();
    if strip(&href).is_empty() || node::encoding_parse_url(cx, link, strip(&href)).is_err() {
        return;
    }
    set_preferred(cx, w, &title);
}

/// Набор таблиц с именем `title` становится предпочитаемым, если имени ещё нет (Blink
/// `StyleEngine::SetPreferredStylesheetSetNameIfNotSet` → `MarkDocumentDirty`).
fn set_preferred<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, title: &str) {
    if let Some(edit) = w.with_sheets(|s| s.set_preferred_if_not_set(title)) {
        let doc = w.document(cx);
        crate::rendering::set_changed(cx, doc, edit);
    }
}

/// Таблица `link` (Blink `LinkStyle::sheet_`): ресурс получен (импорты могут грузиться).
fn has_sheet<'s>(cx: &mut Scope<'s, '_>, link: Gc<'s, Node>, w: Gc<'s, Window>) -> bool {
    let Some(key) = link.rare(cx).and_then(|r| r.image.with(cx, |s| s.sheet.clone())) else { return false };
    matches!(w.with_subresources(|m| m.get(&key).copied()), Some(Entry::Done(_)))
}

/// Ключ таблицы `link` (`None` — таблица снята, Blink `LinkStyle::ClearSheet`).
fn set_sheet<'s>(cx: &mut Scope<'s, '_>, link: Gc<'s, Node>, key: Option<String>) {
    if key.is_none() && link.rare(cx).is_none() {
        return;
    }
    link.ensure_rare(cx).image.with(cx, |s| s.sheet = key);
}

/// Blink `LinkStyle::LoadStylesheetIfNeeded`: без `disabled`, с типом `text/css` или пустым и
/// непустым разобранным `href` — запрос (`false` — не нужен, Blink `kNotNeeded`). Имя набора
/// `title` без `alternate` у `link`, не включённого скриптом, становится предпочитаемым, если оно
/// не задано. Кодировка по умолчанию — `charset` или документа (Blink `LinkResource::GetCharset`).
/// Несовпадающий `media` и `alternate` тоже грузятся (приоритет — долг).
fn load_stylesheet<'s>(cx: &mut Scope<'s, '_>, link: Gc<'s, Node>, w: Gc<'s, Window>, href: &str, alternate: bool) -> bool {
    if link.attribute(cx, "disabled").is_some() {
        return false;
    }
    if !link.attribute(cx, "type").is_none_or(|t| {
        let t = content_type(&t);
        t.is_empty() || t.eq_ignore_ascii_case("text/css")
    }) {
        return false;
    }
    if href.is_empty() {
        return false;
    }
    let Ok(url) = node::encoding_parse_url(cx, link, href) else { return false };
    let Some(url) = crate::address::to_boundary(&url) else { return false };
    let via_script = link.rare(cx).is_some_and(|r| r.image.with(cx, |s| s.enabled_via_script));
    let title = link.attribute(cx, "title").unwrap_or_default();
    if !alternate && !via_script {
        set_preferred(cx, w, &title);
    }
    let co = cross_origin(link.attribute(cx, "crossorigin").as_deref());
    let referrer_policy = link.attribute(cx, "referrerpolicy");
    let key = key(Subresource::Style, co, &url);
    set_sheet(cx, link, Some(key.clone()));
    let render_blocking = crate::render_blocking::link_blocks(cx, w, link, alternate);
    if render_blocking {
        // И у таблицы, уже запрошенной предзагрузкой.
        w.with_sheets(|s| s.block(&key));
    }
    crate::sheets::instance(cx, w, &key, crate::sheets::Chain::new());
    if wait(cx, link, w, key.clone(), false, true) {
        let encoding = link
            .attribute(cx, "charset")
            .and_then(|c| encoding_rs::Encoding::for_label(c.trim().as_bytes()))
            .unwrap_or_else(|| w.encoding());
        let fetch = Fetch { url, cross_origin: co, referrer_policy, referrer: None, initiator: "link", render_blocking, untimed: false };
        // `nonce` — для CSP (`style-src-elem`), и у `data:`: её проверяет `sheets::request`.
        crate::csp::with_link(cx, link, |cx| crate::sheets::request(cx, w, &key, fetch, encoding));
    }
    crate::render_blocking::link_sheet(cx, w, link, &key, alternate);
    // Уже полученная таблица; после `wait` — событие `load` стоит раньше кадра.
    crate::sheets::source_attr_changed(cx, link);
    true
}

/// Blink `LinkLoader::LoadLink`: прежняя предзагрузка отменяется (кроме смены `media`, когда
/// прежний `media` совпадал), затем `PreloadIfNeeded`; если загрузка не начата — `PrefetchIfNeeded`.
/// `modulepreload` — в `modulepreload.rs`.
fn load_link<'s>(
    cx: &mut Scope<'s, '_>,
    link: Gc<'s, Node>,
    doc: Gc<'s, Node>,
    w: Gc<'s, Window>,
    rel: &dyn Fn(&str) -> bool,
    href: &str,
    media_change: bool,
) {
    if let Some(rare) = link.rare(cx) {
        rare.image.with(cx, |s| {
            if !(media_change && s.preload_media) {
                s.preload = None;
                s.preload_media = false;
                s.preload_resource = false;
            }
        });
    }
    if rel("preload") {
        preload_if_needed(cx, link, doc, w, href, media_change);
    }
    if rel("prefetch") && !link.rare(cx).is_some_and(|r| r.image.with(cx, |s| s.preload_resource)) {
        prefetch_if_needed(cx, link, w, href);
    }
}

/// Blink `PreloadHelper::GetResourceTypeFromAsAttribute` (`as` в нижнем регистре): `audio`,
/// `video`, `document`, `worker` и прочие — без запроса.
fn preload_kind(as_: &str) -> Option<Subresource> {
    Some(match as_ {
        "image" => Subresource::Image,
        "script" => Subresource::Script,
        "style" => Subresource::Style,
        "track" => Subresource::Track,
        "font" => Subresource::Font,
        "fetch" => Subresource::Fetch,
        _ => return None,
    })
}

/// Blink `IsSupportedType` предзагрузки: атрибут `type` как есть (без разбора параметров); пустой —
/// допустим.
fn preload_type_supported(kind: Subresource, t: &str) -> bool {
    if t.is_empty() {
        return true;
    }
    let lower = t.to_ascii_lowercase();
    match kind {
        Subresource::Image => IMAGE_TYPES.contains(&lower.as_str()),
        Subresource::Script => crate::is_javascript_mime(&lower),
        Subresource::Style => lower == "text/css",
        Subresource::Font => {
            lower.strip_prefix("font/").is_some_and(|s| matches!(s, "woff" | "woff2" | "otf" | "ttf" | "sfnt"))
        }
        Subresource::Track => lower == "text/vtt",
        Subresource::Fetch | Subresource::Prefetch => true,
    }
}

/// Политика реферера `link` для запроса изображения: устаревшие слова `link` не принимает
/// (Blink `kDoNotSupportReferrerPolicyLegacyKeywords`) — как без атрибута.
fn link_image_policy(v: Option<String>) -> Option<String> {
    v.filter(|v| policy_of(Some(v.as_str())) == Some(v.to_ascii_lowercase().as_str()))
}

/// Blink `PreloadHelper::PreloadIfNeeded` для `link` с `rel=preload`: URL — `href` (у `as=image` с
/// непустым `imagesrcset` — лучший кандидат `imagesrcset`/`imagesizes`/`href`); пустой или
/// неразборный — без запроса. Несовпавший `media`, неизвестный или пустой `as`, неподдержанный
/// `type` — без запроса. Запрос (режим по `crossorigin`) — таблица стилей и изображение через
/// [`ResourceHost::stylesheet`]/[`ResourceHost::image`], прочее — [`ResourceHost::link`].
fn preload_if_needed<'s>(
    cx: &mut Scope<'s, '_>,
    link: Gc<'s, Node>,
    doc: Gc<'s, Node>,
    w: Gc<'s, Window>,
    href: &str,
    media_change: bool,
) {
    let kind = preload_kind(&link.attribute(cx, "as").unwrap_or_default().to_ascii_lowercase());
    let env = {
        let quirks = doc.quirks(cx) == Quirks::Full;
        Env::cached(cx, w, quirks)
    };
    let srcset = link.attribute(cx, "imagesrcset").filter(|s| !s.is_empty());
    let chosen = match srcset {
        Some(srcset) if kind == Some(Subresource::Image) => {
            let size = env.source_size(link.attribute(cx, "imagesizes").as_deref());
            best_fit_attrs(env.dpr, size, Some(href), Some(&srcset), false).unwrap_or_default()
        }
        _ => href.to_string(),
    };
    let chosen = strip(&chosen);
    if chosen.is_empty() {
        return;
    }
    let Ok(url) = node::encoding_parse_url(cx, link, chosen) else { return };
    let Some(url) = crate::address::to_boundary(&url) else { return };
    let media = link.attribute(cx, "media").unwrap_or_default().to_ascii_lowercase();
    let matches = env.media_matches(&media);
    let fresh = link.ensure_rare(cx).image.with(cx, |s| {
        if media_change {
            if !matches {
                s.preload = None;
                s.preload_resource = false;
            } else if s.preload_media {
                return false;
            }
        }
        s.preload_media = matches;
        true
    });
    if !fresh || !matches {
        return;
    }
    let Some(kind) = kind else { return };
    if !preload_type_supported(kind, &link.attribute(cx, "type").unwrap_or_default()) {
        return;
    }
    let co = cross_origin(link.attribute(cx, "crossorigin").as_deref());
    let policy = link.attribute(cx, "referrerpolicy");
    let fetch = link_fetch(url, co, policy);
    start_link(cx, link, w, kind, fetch);
    if kind == Subresource::Font {
        crate::render_blocking::font_preload(cx, w, link);
    }
}

/// Blink `PreloadHelper::PrefetchIfNeeded`: разобранный непустой `href` — запрос
/// `LinkPrefetchResource` (режим по `crossorigin`; `media` и `as` не проверяются, пометка
/// `as=document` для навигации — долг хозяина).
fn prefetch_if_needed<'s>(cx: &mut Scope<'s, '_>, link: Gc<'s, Node>, w: Gc<'s, Window>, href: &str) {
    if href.is_empty() {
        return;
    }
    let Ok(url) = node::encoding_parse_url(cx, link, href) else { return };
    let Some(url) = crate::address::to_boundary(&url) else { return };
    let co = cross_origin(link.attribute(cx, "crossorigin").as_deref());
    let policy = link.attribute(cx, "referrerpolicy");
    start_link(cx, link, w, Subresource::Prefetch, link_fetch(url, co, policy));
}

/// Запрос предзагрузки или предвыборки `link`: отрисовку не блокирует.
fn link_fetch(url: url::Url, cross_origin: Option<CrossOrigin>, referrer_policy: Option<String>) -> Fetch {
    Fetch { url, cross_origin, referrer_policy, referrer: None, initiator: "link", render_blocking: false, untimed: false }
}

/// Загрузка `link` вида `kind` (Blink `PendingLinkPreload::AddResource`): `data:` — разбор без
/// запроса, иначе ожидание ресурса окна и запрос хозяину, если окно его ещё не запрашивало.
fn start_link<'s>(cx: &mut Scope<'s, '_>, link: Gc<'s, Node>, w: Gc<'s, Window>, kind: Subresource, fetch: Fetch) {
    link.ensure_rare(cx).image.with(cx, |s| s.preload_resource = true);
    let co = fetch.cross_origin;
    if fetch.url.scheme() == "data" {
        // CSP — до разбора `data:` (`base_fetch_context.cc:280`), со сведениями `link`.
        let a = crate::csp::link_attrs(cx, link);
        let d = crate::csp::subresource_directive(kind);
        let c = crate::csp::Check {
            nonce: &a.nonce,
            integrity: &a.integrity,
            parser_inserted: a.parser_inserted,
            ..crate::csp::Check::url(d.unwrap_or(crate::csp::Directive::DefaultSrc), &fetch.url)
        };
        let allowed = crate::csp::allow_request(cx, w, &c, d.is_none());
        let ok = allowed && data_url(&fetch.url).is_some_and(|(mime, body)| {
            delivered(kind, &Delivery { status: 200, content_type: Some(mime), body, cors_same_origin: true, ..Delivery::default() })
        });
        post_preload_event(cx, link, fetch.url.to_string(), ok);
        return;
    }
    if !wait(cx, link, w, key(kind, co, &fetch.url), true, false) {
        return;
    }
    let Some(host) = host() else {
        subresource_done(cx, w, kind, co, &fetch.url, None);
        return;
    };
    // `nonce` и `integrity` — для CSP (Blink `PreloadHelper::PreloadIfNeeded`).
    crate::csp::with_link(cx, link, |cx| match kind {
        Subresource::Style => host.stylesheet(cx, w, fetch),
        Subresource::Image => {
            let referrer_policy = link_image_policy(fetch.referrer_policy);
            host.image(cx, w, Fetch { referrer_policy, ..fetch });
        }
        _ => host.link(cx, w, fetch, kind),
    });
}

/// Blink `HTMLVideoElement::ParseAttribute(poster)` → `HTMLImageLoader::UpdateFromElement`: постер
/// грузится как изображение элемента, независимо от раскладки (бокс не нужен); адрес — без
/// пробелов по краям, пустой не грузится. Событий `load`/`error` у `video` постер не даёт, но
/// задерживает `load` окна (запрос окна без элемента). Долг: отсрочка `loading=lazy`.
fn update_poster<'s>(cx: &mut Scope<'s, '_>, video: Gc<'s, Node>) {
    let Some((_, w)) = active_window(cx, video) else { return };
    let Some(poster) = video.attribute(cx, "poster") else { return };
    let poster = strip(&poster);
    if poster.is_empty() || dangling(poster) {
        return;
    }
    let Some(url) = node::encoding_parse_url(cx, video, poster).ok().as_ref().and_then(crate::address::to_boundary) else {
        return;
    };
    if url.scheme() == "data" {
        return;
    }
    let co = cross_origin(video.attribute(cx, "crossorigin").as_deref());
    if !crate::sheets::claim(&w, &key(Subresource::Image, co, &url)) {
        return;
    }
    match host() {
        Some(host) => {
            let fetch = Fetch { url, cross_origin: co, referrer_policy: None, referrer: None, initiator: "video", render_blocking: false, untimed: false };
            host.image(cx, w, fetch);
        }
        None => subresource_done(cx, w, Subresource::Image, co, &url, None),
    }
}

// --- хуки дерева ---

/// Нужен ли хуку атрибут `local` элемента `el` (прежнее значение — для сравнения).
pub(crate) fn watched(el: &Node, name: &html5ever::QualName) -> bool {
    name.ns == html5ever::ns!()
        && (el.is_html_element("img")
            || el.is_html_element("source")
            || el.is_html_element("link")
            || el.is_html_element("meta")
            || crate::media::is_media(el)
            || (&*name.local == "blocking" && (el.is_html_element("script") || el.is_html_element("style"))))
}

/// «Attribute change steps» `img`, `source`, `link`, `meta` (Blink `ParseAttribute`): `old` — прежнее
/// значение, новое — у элемента.
pub(crate) fn attr_changed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, local: &str, old: Option<&str>) {
    // Blink `ParseAttribute(blocking)`: без `render` динамический блокировщик снимается.
    if local == "blocking" {
        crate::render_blocking::changed_at(cx, el);
    }
    if el.is_html_element("img") {
        match local {
            "src" | "srcset" | "sizes" => select_source(cx, el),
            "referrerpolicy" => {
                let new = el.attribute(cx, local);
                if policy_of(new.as_deref()) != policy_of(old) {
                    update(cx, el);
                }
            }
            "crossorigin" => {
                let new = el.attribute(cx, local);
                if cross_origin(new.as_deref()) != cross_origin(old) {
                    update(cx, el);
                }
            }
            "loading" if !is_lazy(el.attribute(cx, local).as_deref()) => load_deferred(cx, el),
            _ => {}
        }
    } else if el.is_html_element("source") {
        if matches!(local, "srcset" | "sizes" | "media" | "type")
            && let Some(p) = picture_parent(cx, el)
        {
            picture_changed(cx, p);
        }
    } else if el.is_html_element("meta") {
        if matches!(local, "name" | "content" | "media" | "http-equiv") {
            process_meta(cx, el);
        }
        if matches!(local, "content" | "http-equiv") {
            process_http_equiv(cx, el);
        }
    } else if crate::media::is_media(&el) {
        if local == "poster" && el.is_html_element("video") {
            update_poster(cx, el);
        }
        crate::media::attr_changed(cx, el, local);
    } else if el.is_html_element("link") {
        let new = el.attribute(cx, local);
        let changed = new.as_deref() != old;
        let process = match local {
            "rel" | "href" | "type" | "media" | "as" => changed,
            "sizes" => true,
            "disabled" => disabled_changed(cx, el, new.is_some(), old.is_some()),
            "title" => {
                if let Some(w) = node::doc_of(cx, el).and_then(|d| window_of(cx, d)) {
                    sheet_title(cx, el, w);
                }
                false
            }
            _ => false,
        };
        if process {
            process_link(cx, el, local == "media");
        }
    }
}

impl Window {
    /// Политика реферера документа окна (Blink `ExecutionContext::GetReferrerPolicy`): последняя из
    /// заданной при фиксации документа ([`Self::set_referrer_policy`]) и допустимых
    /// `<meta name=referrer>`; `None` — по умолчанию.
    pub fn referrer_policy(&self) -> Option<&'static str> {
        self.with_sheets(|s| s.referrer_policy)
    }

    /// Политика нового документа окна: заголовок `Referrer-Policy` ответа (Blink
    /// `DocumentLoader::InitializeWindow`) либо копия политики создателя или инициатора у документа
    /// без ответа (`about:`); недопустимое имя — `None`. Зовётся до разбора документа.
    pub fn set_referrer_policy(&self, policy: Option<&str>) {
        self.with_sheets(|s| s.referrer_policy = policy_of(policy));
    }

    /// `load` документа окна разослан до конца (Blink `Document::LoadEventFinished`);
    /// `document.open` вне рассылки начинает ход заново.
    pub fn load_dispatched(&self, cx: &mut Scope<'_, '_>) -> bool {
        self.completely_loaded(cx)
    }

    /// `load` документа окна ещё не рассылался (Blink `Document::LoadEventStillNeeded`).
    pub fn load_needed(&self, cx: &mut Scope<'_, '_>) -> bool {
        self.load_progress(cx) == crate::window::LOAD_NOT_RUN
    }
}

/// Blink `HTMLMetaElement::ProcessContent`, `name=referrer`: `meta` в дереве активного документа
/// задаёт политику реферера; недопустимое значение её не меняет, удаление `meta` — тоже.
fn process_meta<'s>(cx: &mut Scope<'s, '_>, meta: Gc<'s, Node>) {
    crate::csp::process_meta(cx, meta);
    if !meta.attribute(cx, "name").is_some_and(|n| n.eq_ignore_ascii_case("referrer")) || !node::root_of(cx, meta).is_document() {
        return;
    }
    let Some(policy) = policy_of(meta.attribute(cx, "content").as_deref()) else { return };
    if let Some((_, w)) = active_window(cx, meta) {
        w.with_sheets(|s| s.referrer_policy = Some(policy));
    }
}

/// Blink `HTMLMetaElement::ProcessHttpEquiv`: `meta` в дереве документа с `content` и
/// непустым `http-equiv`; здесь — клиентские подсказки (`accept-ch`, `delegate-ch`) и `refresh`.
fn process_http_equiv<'s>(cx: &mut Scope<'s, '_>, meta: Gc<'s, Node>) {
    if !node::root_of(cx, meta).is_document() {
        return;
    }
    let (Some(content), Some(equiv)) = (meta.attribute(cx, "content"), meta.attribute(cx, "http-equiv")) else { return };
    if equiv.is_empty() {
        return;
    }
    if let Some((_, w)) = active_window(cx, meta) {
        let sync_parser = meta.rare(cx).is_some_and(|r| r.image.with(cx, |s| s.meta_sync_parser));
        crate::client_hints_delegate::http_equiv(cx, w, &equiv, &content, sync_parser);
        crate::refresh::http_equiv(cx, w, &equiv, &content);
    }
}

/// `meta` создан разборщиком документа не из `document.write` (`on`, Blink
/// `HTMLMetaElement` с `CreateElementFlags::ByParser` вне `IsInDocumentWrite`) или вставлен
/// им (снятие: Blink `HTMLMetaElement::FinishParsingChildren` пустого элемента).
pub(crate) fn meta_sync_parser<'s>(cx: &mut Scope<'s, '_>, meta: Gc<'s, Node>, on: bool) {
    if on {
        meta.ensure_rare(cx).image.with(cx, |s| s.meta_sync_parser = true);
    } else if let Some(r) = meta.rare(cx) {
        r.image.with(cx, |s| s.meta_sync_parser = false);
    }
}

/// Blink `LinkStyle::SetDisabledState` (`was` — атрибут был): снятие `disabled` включает `link`
/// скриптом и обрабатывает его заново (`true`); установка при загруженной таблице снимает её (во
/// время загрузки таблица остаётся — придёт как обычно).
fn disabled_changed<'s>(cx: &mut Scope<'s, '_>, link: Gc<'s, Node>, disabled: bool, was: bool) -> bool {
    if disabled == was {
        return false;
    }
    link.ensure_rare(cx).image.with(cx, |s| s.enabled_via_script = !disabled);
    if !disabled {
        return true;
    }
    let loaded = match node::doc_of(cx, link).and_then(|d| window_of(cx, d)) {
        Some(w) => crate::sheets::link_sheet(cx, link, &w).is_some(),
        None => false,
    };
    if loaded {
        set_sheet(cx, link, None);
    }
    false
}

/// Все атрибуты нового элемента (разборщик, клон) — как [`attr_changed`] без прежних значений.
pub(crate) fn element_created<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    if !(el.is_html_element("img") || el.is_html_element("source") || el.is_html_element("link") || crate::media::is_media(&el)) {
        return;
    }
    if crate::media::is_media(&el) {
        crate::media::created(cx, el);
    }
    let names: Vec<String> =
        el.with_attrs(cx, |a| a.iter().filter(|x| x.name.ns == html5ever::ns!()).map(|x| x.name.local.to_string()).collect());
    for n in &names {
        attr_changed(cx, el, n, None);
    }
}

/// Вставлены узлы от `first` до `until` (не включая): `img` и `source` прямо в `picture` —
/// выбор источника (Blink `InsertedInto` с `insertion_point` = родитель); подключённые `link`
/// поддеревьев по порядку дерева — обработка (Blink `DidNotifySubtreeInsertionsToDocument`),
/// `audio`/`video` — `media::inserted` (Blink `HTMLMediaElement::InsertedInto`); у `style` —
/// таблица заново (вставка в `style` — Blink `StyleElement::ChildrenChanged`); `meta` —
/// [`process_meta`].
pub(crate) fn inserted<'s>(cx: &mut Scope<'s, '_>, first: Option<Gc<'s, Node>>, until: Option<Gc<'s, Node>>) {
    if !SEEN.get() {
        return;
    }
    let Some(first) = first else { return };
    let parent = first.parent(cx);
    let connected = crate::shadow::is_connected(cx, first);
    let mut root = Some(first);
    while let Some(r) = root.filter(|r| !until.is_some_and(|u| Gc::ptr_eq(*r, u))) {
        root = r.next_sibling(cx);
        if let Some(p) = picture_parent(cx, r) {
            if r.is_html_element("img") {
                select_source(cx, r);
            } else if r.is_html_element("source") {
                picture_changed(cx, p);
            }
        }
        if connected {
            let mut cur = Some(r);
            while let Some(n) = cur {
                if n.is_html_element("link") {
                    process_link(cx, n, false);
                } else if crate::media::is_media(&n) {
                    crate::media::inserted(cx, n);
                } else if crate::cssom_sheets::owns_sheet(&n) {
                    crate::sheets::style_changed(cx, n);
                } else if n.is_html_element("meta") {
                    process_meta(cx, n);
                    process_http_equiv(cx, n);
                }
                cur = crate::shadow::next_including(cx, n, r);
            }
        }
    }
    // Blink `ChildrenChanged` — на каждый вставленный узел, после обработки поддеревьев.
    if let Some(p) = parent.filter(crate::cssom_sheets::is_style) {
        let mut cur = Some(first);
        while let Some(n) = cur.filter(|n| !until.is_some_and(|u| Gc::ptr_eq(*n, u))) {
            crate::sheets::style_changed(cx, p);
            cur = n.next_sibling(cx);
        }
    }
}

/// Документ `doc` — копия (`cloneNode(true)`, узлы вставлены мимо [`inserted`]): таблицы его `style`.
pub(crate) fn document_cloned<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) {
    let mut cur = SEEN.get().then_some(doc);
    while let Some(n) = cur {
        if n.is_html_element("style") {
            crate::sheets::style_changed(cx, n);
        }
        cur = crate::shadow::next_including(cx, n, doc);
    }
}

/// Узел `child` снят с `parent`: `img` и `source` прямо из `picture` — выбор источника заново
/// (Blink `RemovedFrom`); у `style` — таблица заново (Blink `StyleElement::ChildrenChanged`).
pub(crate) fn removed<'s>(cx: &mut Scope<'s, '_>, parent: Gc<'s, Node>, child: Gc<'s, Node>) {
    // Blink `RemovedFrom`: снятый `link`, `style` или `script` больше не блокирует отрисовку.
    crate::render_blocking::changed_at(cx, parent);
    if SEEN.get() {
        crate::sheets::style_changed(cx, parent);
    }
    if !SEEN.get() || !parent.is_html_element("picture") {
        return;
    }
    if child.is_html_element("img") {
        select_source(cx, child);
    } else if child.is_html_element("source") {
        picture_changed(cx, parent);
    }
}

/// `img` перешёл в другой документ (Blink `DidMoveToNewDocument`).
pub(crate) fn adopted<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) {
    if n.is_html_element("img") {
        select_source(cx, n);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn urls(s: &str) -> Vec<(String, Option<f32>, Option<i32>)> {
        parse_srcset(s).into_iter().map(|c| (c.url, c.density, c.width)).collect()
    }

    #[test]
    fn srcset_parse() {
        assert_eq!(urls("a.png 1x, b.png 2x"), [("a.png".into(), Some(1.0), None), ("b.png".into(), Some(2.0), None)]);
        assert_eq!(urls("a.png,b.png"), [("a.png,b.png".into(), None, None)]);
        assert_eq!(urls("a.png, b.png,,"), [("a.png".into(), None, None), ("b.png".into(), None, None)]);
        assert_eq!(urls("a.png 100w 50h"), [("a.png".into(), None, Some(100))]);
        // Недопустимые описатели: кандидат отброшен.
        assert!(urls("a.png 50h").is_empty());
        assert!(urls("a.png 1x 2x").is_empty());
        assert!(urls("a.png 1x 100w").is_empty());
        assert!(urls("a.png +1x").is_empty());
        assert!(urls("a.png 1.x").is_empty());
        assert!(urls("a.png -1x").is_empty());
        assert!(urls("a.png 0w").is_empty());
        assert!(urls("a.png 1q").is_empty());
        assert_eq!(urls("a.png .5x"), [("a.png".into(), Some(0.5), None)]);
        assert_eq!(urls("a.png 1e1x"), [("a.png".into(), Some(10.0), None)]);
        // Скобки — внутри одного описателя.
        assert!(urls("a.png (1x 2x)").is_empty());
    }

    #[test]
    fn srcset_pick() {
        let best = |dpr, size, s: &str| best_fit_srcset(dpr, size, s, false).map(|c| c.url);
        assert_eq!(best(1.0, 1000.0, "a 1x, b 2x").as_deref(), Some("a"));
        assert_eq!(best(2.0, 1000.0, "a 1x, b 2x").as_deref(), Some("b"));
        assert_eq!(best(1.5, 1000.0, "a 1x, b 2x").as_deref(), Some("b"));
        assert_eq!(best(3.0, 1000.0, "a 1x, b 2x").as_deref(), Some("b"));
        assert_eq!(best(1.0, 500.0, "s 400w, m 800w, l 1600w").as_deref(), Some("m"));
        assert_eq!(best(2.0, 500.0, "s 400w, m 800w, l 1600w").as_deref(), Some("l"));
        // Равные плотности — первый по порядку.
        assert_eq!(best(1.0, 1000.0, "a, b 1x").as_deref(), Some("a"));
        // `src` против кандидата `w` не участвует.
        assert_eq!(best_fit_attrs(1.0, 100.0, Some("s"), Some("w 200w"), true).as_deref(), Some("w"));
        assert_eq!(best_fit_attrs(1.0, 100.0, Some("s"), Some("x 2x"), true).as_deref(), Some("s"));
        assert_eq!(best_fit_attrs(1.0, 100.0, Some("s"), None, true).as_deref(), Some("s"));
        assert_eq!(best_fit_attrs(1.0, 100.0, None, Some(""), true), None);
        // Элемент берёт `data:` выше выбранного.
        assert_eq!(best_fit_srcset(1.0, 1.0, "a 1x, data:x 2x", true).map(|c| c.url).as_deref(), Some("data:x"));
        assert_eq!(best_fit_scan(1.0, 100.0, "s", best_fit_srcset(1.0, 100.0, "x 2x", false)), "s");
        assert_eq!(best_fit_scan(1.0, 100.0, "s", None), "s");
    }

    #[test]
    fn sizes_parse() {
        let yes = |_: &str| true;
        let no = |_: &str| false;
        let len = |l: &str| l.strip_suffix("px").and_then(|v| v.parse().ok());
        assert_eq!(parse_sizes("100px", &yes, &len), Some(100.0));
        assert_eq!(parse_sizes("(min-width: 1px) 100px, 50px", &no, &len), Some(50.0));
        assert_eq!(parse_sizes("(min-width: 1px) 100px, 50px", &yes, &len), Some(100.0));
        assert_eq!(parse_sizes("auto", &yes, &len), None);
        assert_eq!(parse_sizes("auto, 30px", &yes, &len), Some(30.0));
        assert_eq!(parse_sizes("auto 30px", &yes, &len), None);
        assert_eq!(parse_sizes("autox, 30px", &yes, &len), Some(30.0));
        assert_eq!(parse_sizes("bad, 30px", &yes, &len), Some(30.0));
        assert_eq!(split_last("(a) calc(1px + 2px)"), ("(a)", "calc(1px + 2px)"));
        assert_eq!(split_last("not (a) 10vw"), ("not (a)", "10vw"));
        assert_eq!(split_last("min(1px, 2px)"), ("", "min(1px, 2px)"));
        assert_eq!(split_commas("min(1px, 2px), 3px"), ["min(1px, 2px)", " 3px"]);
    }

    #[test]
    fn misc() {
        assert!(dangling("a\n<b"));
        assert!(!dangling("a<b"));
        assert!(supported_image_type(" image/PNG ; q=1"));
        assert!(supported_image_type(""));
        assert!(!supported_image_type("image/foo"));
        assert_eq!(policy_of(Some("Never")), Some("no-referrer"));
        assert_eq!(policy_of(Some("bogus")), None);
        assert_eq!(cross_origin(Some("USE-credentials")), Some(CrossOrigin::UseCredentials));
        assert_eq!(cross_origin(Some("")), Some(CrossOrigin::Anonymous));
    }

    #[test]
    fn preload_as_and_type() {
        // Blink `GetResourceTypeFromAsAttribute`: только шесть значений; `audio`, `video`,
        // `document`, пустое — без запроса.
        assert_eq!(preload_kind("fetch"), Some(Subresource::Fetch));
        assert_eq!(preload_kind("font"), Some(Subresource::Font));
        assert_eq!(preload_kind("image"), Some(Subresource::Image));
        assert_eq!(preload_kind("script"), Some(Subresource::Script));
        assert_eq!(preload_kind("style"), Some(Subresource::Style));
        assert_eq!(preload_kind("track"), Some(Subresource::Track));
        for no in ["", "audio", "video", "document", "worker", "json", " script"] {
            assert_eq!(preload_kind(no), None, "{no}");
        }
        // `IsSupportedType`: тип как есть, без параметров.
        assert!(preload_type_supported(Subresource::Image, ""));
        assert!(preload_type_supported(Subresource::Image, "IMAGE/PNG"));
        assert!(preload_type_supported(Subresource::Image, "image/svg+xml"));
        assert!(!preload_type_supported(Subresource::Image, "image/png; q=1"));
        assert!(!preload_type_supported(Subresource::Image, "image/foo"));
        assert!(preload_type_supported(Subresource::Script, "text/javascript"));
        assert!(!preload_type_supported(Subresource::Script, "module"));
        assert!(preload_type_supported(Subresource::Style, "Text/CSS"));
        assert!(!preload_type_supported(Subresource::Style, "text/plain"));
        assert!(preload_type_supported(Subresource::Font, "font/WOFF2"));
        assert!(!preload_type_supported(Subresource::Font, "application/font-woff"));
        assert!(preload_type_supported(Subresource::Track, "text/vtt"));
        assert!(!preload_type_supported(Subresource::Track, "text/plain"));
        assert!(preload_type_supported(Subresource::Fetch, "anything/at-all"));
    }

    #[test]
    fn preload_outcome() {
        let d = |status, ty: &str, nosniff| Delivery { status, content_type: Some(ty.into()), nosniff, body: b"x".to_vec(), ..Default::default() };
        // Статус ≥ 400 — ошибка у скрипта, шрифта и `prefetch`; сырой ресурс и дорожка его не смотрят.
        assert!(!delivered(Subresource::Script, &d(404, "text/javascript", false)));
        assert!(delivered(Subresource::Script, &d(200, "text/plain", true)));
        assert!(!delivered(Subresource::Font, &d(500, "font/woff2", false)));
        assert!(delivered(Subresource::Font, &d(200, "text/html", false)));
        assert!(!delivered(Subresource::Prefetch, &d(404, "text/html", false)));
        assert!(delivered(Subresource::Fetch, &d(404, "text/html", false)));
        assert!(delivered(Subresource::Track, &d(500, "text/html", false)));
        assert!(!delivered(Subresource::Style, &d(200, "text/plain", true)));
        assert!(!delivered(Subresource::Image, &d(200, "image/png", false)));
        // Устаревшие слова политики `link` не принимает.
        assert_eq!(link_image_policy(Some("never".into())), None);
        assert_eq!(link_image_policy(Some("default".into())), None);
        assert_eq!(link_image_policy(Some("No-Referrer".into())).as_deref(), Some("No-Referrer"));
        assert_eq!(link_image_policy(Some("bogus".into())), None);
        // `imagesrcset` без документа: `data:` выше выбранного не предпочитается.
        assert_eq!(best_fit_attrs(1.0, 1.0, Some("h"), Some("a 1x, data:x 2x"), false).as_deref(), Some("a"));
        assert_eq!(best_fit_attrs(2.0, 1.0, Some("h"), Some("a 2x"), false).as_deref(), Some("a"));
    }
}
