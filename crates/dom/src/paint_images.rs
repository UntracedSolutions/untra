//! Пиксели изображений для отрисовки ([`crate::screenshot`]): тела загруженных изображений окна
//! (Blink `ImageResourceContent`) декодируются при первой отрисовке и хранятся декодированными.
//! Растр декодирует Skia, SVG разбирается здесь в дерево элементов и рисуется переносом SkSVG
//! (`untra_gfx::svg`, ADR 121); цвета SVG разбираются по правилам CSS.

use std::collections::{HashMap, HashSet};
use std::cell::RefCell;
use std::sync::{Arc, Mutex, PoisonError};

use untra_gfx::svg::{SvgColor, SvgDocument, SvgNode};
use untra_gfx::{self as gfx, Rgba};
use untra_js::{Gc, Scope};
use untra_layout::NaturalSize;

use crate::Window;
use crate::node::{self, Node};
use crate::subresources::{self, CrossOrigin, Subresource};
use crate::xml_parse::{self, Event};

const SVG_NS: &str = "http://www.w3.org/2000/svg";
const XLINK_NS: &str = "http://www.w3.org/1999/xlink";

/// Изображение окна по ключу ресурса: тело ещё не декодировано или результат декодирования.
/// `cors_same_origin` — признак ответа, давшего это тело (Blink `ResourceResponse::IsCorsSameOrigin`).
pub(crate) enum Stored {
    Body { content_type: Option<String>, body: Vec<u8>, cors_same_origin: bool },
    Decoded(Decoded),
}

/// Результат декодирования.
#[derive(Clone)]
pub(crate) struct Decoded {
    /// `None` — не декодируется.
    image: Option<gfx::Image>,
    /// Ответ не непрозрачный (Blink `ResourceResponse::IsCorsSameOrigin`).
    cors_same_origin: bool,
    /// Документ SVG ответа, который этого признака не лишён; у растра и чужого ответа — `None`.
    svg: Option<Arc<Mutex<SvgOrigin>>>,
    /// Исходные байты растра (Blink `Image::Data`): `createImageBitmap` декодирует их заново со своими
    /// опциями. У SVG и `data:` (байты — в адресе) — `None`.
    encoded: Option<Arc<Vec<u8>>>,
}

impl Decoded {
    /// Blink `ImageResourceContent::IsCorsSameOrigin`: признак ответа и одно происхождение у
    /// изображения (`Image::HasSingleSecurityOrigin`); `url` — адрес изображения.
    fn origin_clean(&self, url: &url::Url) -> bool {
        self.cors_same_origin
            && self.svg.as_ref().is_none_or(|s| s.lock().unwrap_or_else(PoisonError::into_inner).single(url))
    }
}

/// Одно ли происхождение у документа SVG: разбирается при первом чтении холстом, тело живёт до
/// этого чтения.
enum SvgOrigin {
    Body(Vec<u8>),
    /// Тело — в самом адресе `data:`.
    Data,
    Known(bool),
}

impl SvgOrigin {
    fn single(&mut self, url: &url::Url) -> bool {
        // Сорванный разбор оставляет отказ.
        let single = match std::mem::replace(self, SvgOrigin::Known(false)) {
            SvgOrigin::Known(single) => single,
            SvgOrigin::Body(body) => single_origin(body),
            SvgOrigin::Data => subresources::data_url(url).is_some_and(|(_, body)| single_origin(body)),
        };
        *self = SvgOrigin::Known(single);
        single
    }
}

/// Тело загруженного изображения `key` окна `w` (из [`subresources::subresource_done`]).
pub(crate) fn store(w: &Window, key: String, content_type: Option<String>, body: Vec<u8>, cors_same_origin: bool) {
    w.with_images(|m: &mut HashMap<String, Stored>| m.insert(key, Stored::Body { content_type, body, cors_same_origin }));
}

/// Для кого берётся изображение.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reader {
    /// Отрисовка страницы: `data:` проверяется CSP с отчётом и остаётся у окна.
    Page,
    /// Кадр зрителя ([`crate::screenshot::capture_frame`]): нарушения CSP молчат, а `data:`, которого
    /// у окна ещё нет, хранит сам зритель — иначе страница не проверила бы его сама.
    Viewer,
}

/// Сколько кадров подряд изображение зрителя живёт без показа.
const VIEWED_FRAMES: u64 = 8;

/// Изображения `data:` кадров зрителя: по адресу и профилю, с номером последнего кадра.
#[derive(Default)]
struct Viewed {
    frame: u64,
    images: HashMap<String, (u64, Arc<untra_profile::Profile>, Decoded)>,
}

thread_local! {
    static VIEWED: RefCell<Viewed> = RefCell::default();
    #[cfg(debug_assertions)]
    static PANIC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Только для тестов (отладочная сборка): следующее декодирование тела для кадра зрителя на этом
/// потоке паникует.
#[cfg(debug_assertions)]
pub fn panic_in_viewed_image_for_testing() {
    PANIC.set(true);
}

/// Начат кадр зрителя: изображения, которых давно нет на кадрах, уходят.
pub(crate) fn next_view() {
    VIEWED.with_borrow_mut(|v| {
        v.frame += 1;
        let now = v.frame;
        v.images.retain(|_, (last, ..)| now - *last <= VIEWED_FRAMES);
    });
}

/// `data:` изображение кадра зрителя, которого нет у окна `w`; `csp` — проверить `img-src`.
fn viewed_data<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, url: &url::Url, key: String, csp: bool) -> Option<Decoded> {
    if csp && !crate::csp::data_image_allowed(cx, w, url) {
        return None;
    }
    let profile = w.profile()?;
    let known = VIEWED.with_borrow_mut(|v| {
        let now = v.frame;
        let (last, _, image) = v.images.get_mut(&key).filter(|(_, p, _)| Arc::ptr_eq(p, profile))?;
        *last = now;
        Some(image.clone())
    });
    if known.is_some() {
        return known;
    }
    let (mime, body) = subresources::data_url(url)?;
    let decoded = decode(&w, Some(&mime), body, true, true);
    VIEWED.with_borrow_mut(|v| v.images.insert(key, (v.frame, profile.clone(), decoded.clone())));
    Some(decoded)
}

/// Изображение `url()` стиля элемента `host` (`cors` — запрос с CORS `anonymous`, как у
/// `mask-image`) и его собственные размеры; `None` — не загружено или не декодируется.
pub(crate) fn style_image<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>, text: &str, cors: bool, reader: Reader) -> Option<(gfx::Image, NaturalSize)> {
    if text.starts_with('#') {
        return None;
    }
    let url = node::encoding_parse_url(cx, host, text).ok()?;
    let url = crate::address::to_boundary(&url)?;
    let image = image_at(cx, host, &url, cors.then_some(CrossOrigin::Anonymous), true, reader)?.image?;
    let n = image.natural();
    Some((image, NaturalSize { width: n.width, height: n.height, ratio: n.ratio }))
}

/// Изображение элемента `img` (Blink `ImageLoader::GetContent`) и его собственные размеры (с
/// плотностью кандидата, как у раскладки); `None` — не загружено или не декодируется.
pub(crate) fn element_image<'s>(cx: &mut Scope<'s, '_>, img: Gc<'s, Node>, reader: Reader) -> Option<(gfx::Image, NaturalSize)> {
    let (decoded, _) = element_decoded(cx, img, reader)?;
    Some((decoded.image?, crate::image_size::natural_of(cx, img)))
}

/// Изображение элемента `img` — источник холста и `createImageBitmap` (Blink `ImageElementBase`).
pub(crate) struct ElementSource {
    /// `None` — не декодируется (AVIF, долг `SPEC.md`).
    image: Option<gfx::Image>,
    /// `!ImageElementBase::WouldTaintOrigin()`.
    pub(crate) origin_clean: bool,
    /// Адрес изображения — `data:`.
    pub(crate) data: bool,
    url: url::Url,
    encoded: Option<Arc<Vec<u8>>>,
}

impl ElementSource {
    /// Изображение размера `natural`, растянутое на растр `w`×`h` (Blink `Image::Draw` со всего размера
    /// картинки): содержимое SVG масштабируется вместе с документом.
    pub(crate) fn scaled_pixels(&self, natural: (f32, f32), (w, h): (u32, u32)) -> Option<gfx::Pixels> {
        let dest = gfx::Rect { x: 0.0, y: 0.0, width: natural.0, height: natural.1 };
        let (sx, sy) = (f64::from(w) / f64::from(natural.0), f64::from(h) / f64::from(natural.1));
        let items = vec![
            gfx::Item::PushTransform(Box::new([sx, 0.0, 0.0, 0.0, sy, 0.0, 0.0, 0.0, 1.0]), (0.0, 0.0)),
            gfx::Item::Image { image: self.image.clone()?, dest, clip: None, sampling: gfx::Sampling::Smooth },
            gfx::Item::PopTransform,
        ];
        let rect = gfx::Rect { x: 0.0, y: 0.0, width: w as f32, height: h as f32 };
        gfx::rasterize(&gfx::DisplayList { items }, rect, 1.0, None).ok()
    }

    /// Кадр растра; у SVG и без изображения — `None`.
    pub(crate) fn raster(&self) -> Option<gfx::BitmapImage> {
        gfx::BitmapImage::from_image(self.image.as_ref()?)
    }

    /// Исходные байты растра, декодированные заново ([`gfx::BitmapImage::decode`]).
    pub(crate) fn decode(&self, premultiply: bool, color: bool) -> Option<gfx::BitmapImage> {
        match &self.encoded {
            Some(bytes) => gfx::BitmapImage::decode(bytes, premultiply, color),
            None if self.data => gfx::BitmapImage::decode(&subresources::data_url(&self.url)?.1, premultiply, color),
            None => None,
        }
    }

    /// Часть `src` изображения SVG размера `natural`, растянутая на растр `w`×`h`; `flip` — отражение
    /// сверху вниз (Blink `ImageBitmap::CreateAsync`, image_bitmap.cc:635).
    pub(crate) fn svg_part(&self, natural: (i32, i32), src: gfx::IntRect, (w, h): (i32, i32), flip: bool) -> Option<gfx::Pixels> {
        let (kx, ky) = (f64::from(w) / f64::from(src.w), f64::from(h) / f64::from(src.h));
        let (x, y) = (-f64::from(src.x) * kx, -f64::from(src.y) * ky);
        let (ky, y) = if flip { (-ky, f64::from(h) - y) } else { (ky, y) };
        let dest = gfx::Rect { x: 0.0, y: 0.0, width: natural.0 as f32, height: natural.1 as f32 };
        let items = vec![
            gfx::Item::PushTransform(Box::new([kx, 0.0, x, 0.0, ky, y, 0.0, 0.0, 1.0]), (0.0, 0.0)),
            gfx::Item::Image { image: self.image.clone()?, dest, clip: None, sampling: gfx::Sampling::Smooth },
            gfx::Item::PopTransform,
        ];
        let rect = gfx::Rect { x: 0.0, y: 0.0, width: w as f32, height: h as f32 };
        gfx::rasterize(&gfx::DisplayList { items }, rect, 1.0, None).ok()
    }

    /// Пиксели изображения, растянутого на `w`×`h` (SVG — документ с контейнером этого размера).
    pub(crate) fn pixels(&self, w: u32, h: u32) -> Option<gfx::Pixels> {
        let rect = gfx::Rect { x: 0.0, y: 0.0, width: w as f32, height: h as f32 };
        let item = gfx::Item::Image { image: self.image.clone()?, dest: rect, clip: None, sampling: gfx::Sampling::Smooth };
        gfx::rasterize(&gfx::DisplayList { items: vec![item] }, rect, 1.0, None).ok()
    }
}

/// [`ElementSource`] загруженного изображения `img`; `None` — изображения нет.
pub(crate) fn element_source<'s>(cx: &mut Scope<'s, '_>, img: Gc<'s, Node>) -> Option<ElementSource> {
    let (d, url) = element_decoded(cx, img, Reader::Page)?;
    Some(ElementSource { origin_clean: d.origin_clean(&url), image: d.image, data: url.scheme() == "data", encoded: d.encoded, url })
}

/// Декодированное изображение `img` и его адрес; `None` — не загружено.
fn element_decoded<'s>(cx: &mut Scope<'s, '_>, img: Gc<'s, Node>, reader: Reader) -> Option<(Decoded, url::Url)> {
    if !matches!(crate::image_size::content_of(cx, img), crate::image_size::Content::Loaded(_)) {
        return None;
    }
    let best = img.rare(cx)?.image.with(cx, |s| s.best.clone())?;
    let url = node::encoding_parse_url(cx, img, subresources::strip(&best)).ok()?;
    let url = crate::address::to_boundary(&url)?;
    let co = subresources::cross_origin(img.attribute(cx, "crossorigin").as_deref());
    // `data:` элемента уже проверен CSP при загрузке.
    let decoded = image_at(cx, img, &url, co, false, reader)?;
    Some((decoded, url))
}

/// Предел элементов, взятых из документа по ссылкам `#id` вне встроенного `<svg>`.
const MAX_REFERENCED: usize = 4096;

/// Содержимое внешнего `<svg>` HTML-документа (Blink `LayoutSVGRoot`, рисует поддерево элемента
/// в поле содержимого): дерево элементов SVG из DOM; цели ссылок `#id` (`use`, `url(#…)`),
/// лежащие в документе вне этого `<svg>`, добавляются в конец корня в `defs` (Blink ищет цель
/// по `TreeScope` ссылки). `inherited` — наследуемое корнем от элемента
/// ([`untra_layout::ImageContent::inherited`]). Размеры — `NONE`: документ заполняет поле содержимого
/// (`object-fit` к `<svg>` у Blink не применяется). Не `<svg>` верхнего уровня — `None`.
pub(crate) fn inline_svg<'s>(cx: &mut Scope<'s, '_>, svg: Gc<'s, Node>, inherited: &[(String, String)]) -> Option<(gfx::Image, NaturalSize)> {
    let q = svg.qual_name()?;
    if q.ns != html5ever::ns!(svg) || &*q.local != "svg" {
        return None;
    }
    let (_, w) = subresources::active_window(cx, svg)?;
    let profile = w.profile()?;
    let platform = crate::style::platform_of(profile);
    let words = system_words(profile, platform);
    let links = Node::owner_document(svg, cx).map(|d| crate::link_colors::of(cx, d)).unwrap_or_default();
    let mut refs = Vec::new();
    let mut root = dom_tree(cx, svg, &mut refs)?;
    let mut ids = HashSet::new();
    collect_ids(&root, &mut ids);
    let scope = node::root_of(cx, svg);
    let mut defs = Vec::new();
    while let Some(id) = refs.pop() {
        if defs.len() >= MAX_REFERENCED || !ids.insert(id.clone()) {
            continue;
        }
        let Some(target) = crate::document::element_by_id(cx, scope, &id) else { continue };
        if let Some(t) = dom_tree(cx, target, &mut refs) {
            collect_ids(&t, &mut ids);
            defs.push(t);
        }
    }
    if !defs.is_empty() {
        root.children.push(SvgNode { name: "defs".to_owned(), attrs: Vec::new(), children: defs });
    }
    let color = move |text: &str| svg_color(text, platform, links, words);
    let doc = SvgDocument::inline(&root, &color, inherited)?;
    Some((gfx::Image::from_svg(doc), NaturalSize::NONE))
}

/// Поддерево элемента `el` пространства SVG (дети других пространств — с именем `{ns}local`,
/// не рисуются; их поддеревья не обходятся); в `refs` — ссылки `#id` атрибутов (`href`,
/// `xlink:href`, `url(#id)`). Обход без рекурсии: глубина DOM из скрипта не ограничена.
fn dom_tree<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, refs: &mut Vec<String>) -> Option<SvgNode> {
    let (node, descend) = dom_node(cx, el, refs)?;
    if !descend {
        return Some(node);
    }
    // Открытые элементы и следующий необойдённый ребёнок каждого.
    let mut stack = vec![(node, el.first_child(cx))];
    loop {
        let (_, next) = stack.last_mut()?;
        match *next {
            Some(n) => {
                *next = n.next_sibling(cx);
                if !n.is_element() {
                    continue;
                }
                match dom_node(cx, n, refs) {
                    Some((t, true)) => {
                        let first = n.first_child(cx);
                        stack.push((t, first));
                    }
                    Some((t, false)) => stack.last_mut()?.0.children.push(t),
                    None => {}
                }
            }
            None => {
                let (done, _) = stack.pop()?;
                match stack.last_mut() {
                    Some((parent, _)) => parent.children.push(done),
                    None => return Some(done),
                }
            }
        }
    }
}

/// Элемент `el` без детей; `true` — его дети обходятся (пространство SVG).
fn dom_node<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, refs: &mut Vec<String>) -> Option<(SvgNode, bool)> {
    let q = el.qual_name()?.clone();
    if q.ns != html5ever::ns!(svg) {
        return Some((SvgNode { name: format!("{{{}}}{}", &*q.ns, &*q.local), attrs: Vec::new(), children: Vec::new() }, false));
    }
    let attrs: Vec<(String, String)> = el.with_attrs(cx, |a| {
        a.iter()
            .filter_map(|a| match &*a.name.ns {
                "" => Some((a.name.local.to_string(), a.value.clone())),
                XLINK_NS => Some((format!("xlink:{}", &*a.name.local), a.value.clone())),
                _ => None,
            })
            .collect()
    });
    for (name, value) in &attrs {
        if (name == "href" || name == "xlink:href")
            && let Some(id) = value.trim().strip_prefix('#')
        {
            refs.push(id.to_owned());
        }
        let mut rest = value.as_str();
        while let Some(at) = rest.find("url(") {
            rest = &rest[at + 4..];
            let inner = rest[..rest.find(')').unwrap_or(rest.len())].trim().trim_matches(|c| c == '"' || c == '\'');
            if let Some(id) = inner.strip_prefix('#') {
                refs.push(id.to_owned());
            }
        }
    }
    Some((SvgNode { name: q.local.to_string(), attrs, children: Vec::new() }, true))
}

fn collect_ids(root: &SvgNode, ids: &mut HashSet<String>) {
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if let Some((_, id)) = n.attrs.iter().find(|(k, _)| k == "id") {
            ids.insert(id.clone());
        }
        stack.extend(&n.children);
    }
}

/// Декодированное изображение ресурса `url` окна узла `host`: `data:` — из адреса (`csp` —
/// проверить `img-src`), прочее — тело, сохранённое при загрузке.
fn image_at<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>, url: &url::Url, co: Option<CrossOrigin>, csp: bool, reader: Reader) -> Option<Decoded> {
    let (_, w) = subresources::active_window(cx, host)?;
    let data = url.scheme() == "data";
    let key = if data { url.to_string() } else { subresources::key(Subresource::Image, co, url) };
    let found = w.with_images(|m: &mut HashMap<String, Stored>| match m.get(&key)? {
        Stored::Decoded(d) => Some(Stored::Decoded(d.clone())),
        // Паника декодирования в кадре зрителя запись страницы не теряет.
        Stored::Body { content_type, body, cors_same_origin } if reader == Reader::Viewer => {
            Some(Stored::Body { content_type: content_type.clone(), body: body.clone(), cors_same_origin: *cors_same_origin })
        }
        Stored::Body { .. } => m.remove(&key),
    });
    let decoded = match found {
        Some(Stored::Decoded(d)) => d,
        Some(Stored::Body { content_type, body, cors_same_origin }) => {
            #[cfg(debug_assertions)]
            assert!(reader == Reader::Page || !PANIC.take(), "паника по просьбе теста");
            decode(&w, content_type.as_deref(), body, cors_same_origin, data)
        }
        None if data && reader == Reader::Viewer => return viewed_data(cx, w, url, key, csp),
        None if data => {
            if csp && !crate::csp::allow_data(cx, w, Subresource::Image, url) {
                return None;
            }
            let (mime, body) = subresources::data_url(url)?;
            decode(&w, Some(&mime), body, true, data)
        }
        None => return None,
    };
    w.with_images(|m: &mut HashMap<String, Stored>| m.insert(key, Stored::Decoded(decoded.clone())));
    Some(decoded)
}

/// Blink `ImageResourceContent`: тип `image/svg+xml` — документ SVG, иначе растровый декодер по
/// сигнатуре. `data` — тело взято из адреса `data:`.
fn decode(w: &Window, content_type: Option<&str>, body: Vec<u8>, cors_same_origin: bool, data: bool) -> Decoded {
    if !is_svg(content_type) {
        let image = gfx::Image::decode(&body);
        let encoded = (!data && image.is_some()).then(|| Arc::new(body));
        return Decoded { image, cors_same_origin, svg: None, encoded };
    }
    let Some(root) = svg_tree(&String::from_utf8_lossy(&body)) else { return Decoded { image: None, cors_same_origin, svg: None, encoded: None } };
    let image = w.profile().and_then(|p| {
        let platform = crate::style::platform_of(p);
        // Карты цветов страницы достаются и документу изображения (`Page::CreateNonOrdinary`).
        let words = system_words(p, platform);
        let color = move |text: &str| svg_color(text, platform, Default::default(), words);
        SvgDocument::new(&root, &color).map(gfx::Image::from_svg)
    });
    let svg = cors_same_origin.then(|| Arc::new(Mutex::new(if data { SvgOrigin::Data } else { SvgOrigin::Body(body) })));
    Decoded { image, cors_same_origin, svg, encoded: None }
}

fn is_svg(content_type: Option<&str>) -> bool {
    content_type.is_some_and(|t| subresources::content_type(t).eq_ignore_ascii_case("image/svg+xml"))
}

/// Blink `SVGImage::HasSingleSecurityOrigin`: в документе нет `foreignObject`, а изображения
/// `image` и `feImage` сами с одним происхождением. Внешние ресурсы документ изображения не
/// грузит — такие изображения пусты и не мешают, остаются `data:`; документ с ошибкой разбора
/// изображения не даёт. Вложенный документ короче адреса, в котором записан, — обход конечен.
fn single_origin(body: Vec<u8>) -> bool {
    let mut docs = vec![body];
    while let Some(body) = docs.pop() {
        let Some(root) = svg_tree(&String::from_utf8_lossy(&body)) else { continue };
        let mut stack = vec![&root];
        while let Some(n) = stack.pop() {
            let href = match n.name.as_str() {
                "foreignObject" => return false,
                "image" | "feImage" => ["href", "xlink:href"].iter().find_map(|k| n.attrs.iter().find(|(name, _)| name == k)),
                _ => None,
            };
            let nested = href
                .and_then(|(_, href)| url::Url::parse(href.trim()).ok())
                .filter(|u| u.scheme() == "data")
                .and_then(|u| subresources::data_url(&u));
            if let Some((mime, body)) = nested
                && is_svg(Some(&mime))
            {
                docs.push(body);
            }
            stack.extend(&n.children);
        }
    }
    true
}

/// Дерево документа SVG: элементы пространства SVG с атрибутами (`xlink:href` — с префиксом
/// `xlink`); прочие элементы — с именем `{ns}local` (не рисуются). Ошибка разбора — `None`
/// (Blink `SVGImage::DataChanged`: документ с ошибкой не рисуется), в том числе вложенность
/// глубже `kMaxXMLTreeDepth` (Blink `XMLDocumentParser::PushCurrentNode`).
fn svg_tree(text: &str) -> Option<SvgNode> {
    let mut stack: Vec<SvgNode> = Vec::new();
    let mut root = None;
    xml_parse::parse(text, &mut |e| {
        match e {
            Event::Start { .. } if stack.len() >= xml_parse::MAX_XML_DEPTH => return Err("Excessive node nesting.".into()),
            Event::Start { local, ns, attrs, .. } => {
                let name = if ns.as_deref() == Some(SVG_NS) { local } else { format!("{{{}}}{local}", ns.unwrap_or_default()) };
                let attrs = attrs
                    .into_iter()
                    .filter_map(|a| match a.ns.as_deref() {
                        None => Some((a.local, a.value)),
                        Some(XLINK_NS) => Some((format!("xlink:{}", a.local), a.value)),
                        Some(_) => None,
                    })
                    .collect();
                stack.push(SvgNode { name, attrs, children: Vec::new() });
            }
            Event::End => {
                if let Some(n) = stack.pop() {
                    match stack.last_mut() {
                        Some(parent) => parent.children.push(n),
                        None => root = Some(n),
                    }
                }
            }
            _ => {}
        }
        Ok(())
    })
    .ok()?;
    root.filter(|r| r.name == "svg")
}

/// Цвета, которые браузер присылает странице, в светлой схеме: выделение и тема ОС.
pub(crate) type SystemWords = (Option<untra_style::SelectionColors>, Option<untra_style::ThemeColors>);

pub(crate) fn system_words(p: &untra_profile::Profile, platform: untra_bindings::Platform) -> SystemWords {
    let selection = crate::style::selection_colors(p, platform).map(|(light, _)| light);
    (selection, crate::style::theme_colors(p).map(|(light, _)| light))
}

/// Цвет SVG (`fill`, `stop-color`…) по правилам CSS `<color>` (Blink `CSSParser::ParseColor`).
fn svg_color(text: &str, platform: untra_bindings::Platform, links: untra_style::LinkColors, (selection, theme): SystemWords) -> Option<SvgColor> {
    use untra_css as css;
    let enabled = move |name: &str| untra_bindings::runtime_enabled(name, platform);
    let ctx = css::Context { enabled: &enabled, ua_sheet: false, quirks: false };
    let parsed = css::parse_value_fast(css::PropertyId::Color, text.trim_matches(|c: char| c.is_ascii_whitespace()), &ctx)?;
    let (_, v) = parsed.into_iter().next()?;
    if v == css::Value::Ident(css::ValueId::Currentcolor) {
        return Some(SvgColor::CurrentColor);
    }
    let c = untra_style::paint_color(&v, None, links, selection, theme)?;
    let ch = |v: f64| v.clamp(0.0, 255.0).round() as u8;
    Some(SvgColor::Rgba(Rgba::new(ch(c.r), ch(c.g), ch(c.b), ch(c.a * 255.0))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn svg_tree_keeps_svg_elements_and_xlink() {
        let t = svg_tree(
            r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 4 4"><x:y xmlns:x="urn:x"/><use xlink:href="#a"/></svg>"##,
        )
        .unwrap();
        assert_eq!(t.attrs, vec![("viewBox".to_owned(), "0 0 4 4".to_owned())]);
        assert_eq!(t.children[0].name, "{urn:x}y");
        assert_eq!(t.children[1].attrs, vec![("xlink:href".to_owned(), "#a".to_owned())]);
        assert!(svg_tree("<svg xmlns='http://www.w3.org/2000/svg'><g></svg>").is_none());
    }

    /// Blink `SVGImage::HasSingleSecurityOrigin`: `foreignObject` найден на любой глубине вложенных
    /// `data:`; чистая вложенность, документ с ошибкой и чужой тип содержимого не мешают.
    #[test]
    fn nested_svg_origin() {
        let doc = |inner: &str| format!("<svg xmlns='http://www.w3.org/2000/svg'><g>{inner}</g></svg>");
        let wrap = |body: &str, mime: &str| {
            let body: String =
                body.chars().map(|c| if "%<>'#&".contains(c) { format!("%{:02x}", u32::from(c)) } else { c.to_string() }).collect();
            doc(&format!("<image href='data:{mime},{body}'/>"))
        };
        for (inner, single) in [("<foreignObject/>", false), ("<rect/>", true)] {
            let mut body = doc(inner);
            for level in 0..12 {
                assert_eq!(single_origin(body.clone().into()), single, "уровень {level}");
                body = wrap(&body, "image/svg+xml");
            }
        }
        assert!(single_origin(wrap("<svg><foreignObject>", "image/svg+xml").into()));
        assert!(single_origin(wrap(&doc("<foreignObject/>"), "text/plain").into()));
    }

    /// Тело отпускается первым ответом, ответ не меняется; у `data:` тело берётся из адреса.
    #[test]
    fn svg_origin_drops_body() {
        let svg = |inner: &str| format!("<svg xmlns='http://www.w3.org/2000/svg'>{inner}</svg>");
        for (inner, single) in [("<foreignObject/>", false), ("<rect/>", true)] {
            let file = url::Url::parse("https://a.test/i.svg").unwrap();
            let data = url::Url::parse(&format!("data:image/svg+xml,{}", svg(inner))).unwrap();
            for (mut origin, url) in [(SvgOrigin::Body(svg(inner).into()), file), (SvgOrigin::Data, data)] {
                assert_eq!(origin.single(&url), single, "{url}");
                assert!(matches!(origin, SvgOrigin::Known(s) if s == single));
                assert_eq!(origin.single(&url), single, "повтор, {url}");
            }
        }
    }

    /// Blink `kMaxXMLTreeDepth`: 5000 уровней — документ (сборка и освобождение без рекурсии),
    /// 5001 — фатальная ошибка разбора, картинка не рисуется.
    #[test]
    fn svg_tree_depth_limit() {
        let deep = |levels: usize| {
            format!("<svg xmlns='http://www.w3.org/2000/svg'>{}{}</svg>", "<g>".repeat(levels - 1), "</g>".repeat(levels - 1))
        };
        let t = svg_tree(&deep(xml_parse::MAX_XML_DEPTH)).expect("5000 уровней");
        let doc = SvgDocument::new(&t, &|_: &str| None);
        assert!(doc.is_some());
        drop(t);
        assert!(svg_tree(&deep(xml_parse::MAX_XML_DEPTH + 1)).is_none());
    }
}
