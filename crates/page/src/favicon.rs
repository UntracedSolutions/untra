//! Иконка вкладки, которую браузер сам запрашивает после `load` главного кадра (ADR 102):
//! Blink `LocalFrame::UpdateFaviconURL` → `ContentFaviconDriver` → `FaviconHandler`
//! (`NON_TOUCH_16_DIP`, десктоп) → `ImageDownloaderImpl`. Страница в этом не участвует: список
//! кандидатов читается из DOM, запросы идут загрузчиком страницы в контексте документа
//! (`Destination::Favicon`).

use crate::fetcher::CancelOnDrop;
use crate::lifecycle::Lifecycles;
use crate::loader::{Cancel, Destination, LoadResult, ReferrerPolicy, Reply, ResourceLoader};
use crate::navtiming::Load;
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use untra_dom::{IconKind, Window};
use untra_js::event_loop::{self, TaskSource};
use untra_js::{Gc, Root, Scope};
use url::Url;

/// Желаемые размеры в пикселях: 16 DIP (`gfx::kFaviconSize`) на масштабах 1 и 2
/// (`favicon_base::GetFaviconScales`, `enable_hidpi` десктопа).
const DESIRED: [i32; 2] = [16, 32];
/// Предел стороны кадра загрузки (`FaviconHandler::GetMaximalIconSize`): наибольший желаемый.
const MAX_SIZE: i32 = 32;
/// Кадров изображения не больше (`WebImage::FramesFromData`, `kMaxFrameCount`).
const MAX_FRAMES: usize = 8;

type LastIcon = (Url, Vec<(i32, i32)>);

/// То, что Chrome помнит в профиле, а не в странице: адреса иконок с ответом 404
/// (`FaviconService::UnableToDownloadFavicon`, `favicon_handler.cc` `OnDidDownloadFavicon`) и
/// сохранённые в истории (`SetFavicon`; запрос `GetFaviconForIconUrl` находит их по адресу иконки
/// и загрузка не нужна). Общая для всех страниц сессии.
#[derive(Default)]
struct History {
    failed: Mutex<HashSet<Url>>,
    stored: Mutex<HashSet<Url>>,
}

/// Общая история иконок сессии: дёшево клонируется, клоны делят состояние.
#[derive(Clone, Default)]
pub struct FaviconHistory(Arc<History>);

/// Состояние `FaviconHandler` страницы.
struct Handler {
    window: Root<Window>,
    loader: Option<Arc<dyn ResourceLoader>>,
    /// Последний список кандидатов (`FaviconURL`): тот же — обработка не повторяется.
    last: Option<Vec<LastIcon>>,
    candidates: Vec<Candidate>,
    index: usize,
    /// Лучшая загруженная: адрес и фактическая оценка.
    best: Option<(Url, f32)>,
    /// Номер обработки: ответ прежней (кандидаты сменились) отбрасывается.
    run: u64,
    history: Arc<History>,
}

/// Кандидат с оценкой по `sizes` (`FaviconCandidate::FromFaviconURL`).
struct Candidate {
    url: Url,
    score: f32,
}

/// Подключение к странице: после каждого `load` главного кадра — задача обработки иконок.
pub(crate) fn watch<'s>(
    _cx: &mut Scope<'s, '_>,
    window: Gc<'s, Window>,
    loader: Option<Arc<dyn ResourceLoader>>,
    history: FaviconHistory,
    log: &Lifecycles,
) {
    let h = Rc::new(RefCell::new(Handler {
        window: Root::new(window),
        loader,
        last: None,
        candidates: Vec::new(),
        index: 0,
        best: None,
        run: 0,
        history: history.0,
    }));
    log.on_main_load(move |cx| update(cx, &h));
}

/// `ContentFaviconDriver::DidUpdateFaviconURL` → `FaviconHandler::OnUpdateCandidates`: кандидаты
/// favicon из `Document::IconURLs`, тот же список — ничего; иначе отбор с начала.
fn update(cx: &mut Scope<'_, '_>, h: &Rc<RefCell<Handler>>) {
    let w = h.borrow().window.get(cx);
    let icons: Vec<_> = untra_dom::icon_urls(cx, w)
        .into_iter()
        .filter(|i| i.kind == IconKind::Favicon)
        .map(|i| (i.url, i.sizes))
        .collect();
    {
        let mut s = h.borrow_mut();
        if s.last.as_ref() == Some(&icons) {
            return;
        }
        let mut candidates: Vec<Candidate> =
            icons.iter().map(|(url, sizes)| Candidate { url: url.clone(), score: declared_score(sizes) }).collect();
        // `std::stable_sort` по `CompareScore`: оценка по убыванию.
        candidates.sort_by(|a, b| b.score.total_cmp(&a.score));
        s.last = Some(icons);
        s.candidates = candidates;
        s.index = 0;
        s.best = None;
        s.run += 1;
        if s.candidates.is_empty() {
            return;
        }
    }
    current(cx, h);
}

/// `DownloadCurrentCandidateOrAskFaviconService`: сохранённая в истории — без загрузки и без
/// следующих; адрес с прежним 404 — пропуск (`ScheduleImageDownload`); `data:` — разбор на месте;
/// иначе запрос.
fn current(cx: &mut Scope<'_, '_>, h: &Rc<RefCell<Handler>>) {
    let (url, run) = {
        let s = h.borrow();
        (s.candidates[s.index].url.clone(), s.run)
    };
    let history = h.borrow().history.clone();
    if history.stored.lock().unwrap_or_else(|e| e.into_inner()).contains(&url) {
        return;
    }
    if history.failed.lock().unwrap_or_else(|e| e.into_inner()).contains(&url) {
        return downloaded(cx, h, 0, Vec::new());
    }
    if url.scheme() == "data" {
        let frames = data_url(url.as_str()).map(|(mime, body)| decode(&mime, &body)).unwrap_or_default();
        return downloaded(cx, h, 0, frames);
    }
    let w = h.borrow().window.get(cx);
    let doc_url = w.url(cx);
    // CSP документа (ADR 106): контекст FAVICON → `img-src` (`content_security_policy.cc:839`);
    // `MultiResolutionImageResourceFetcher` грузит через `ResourceFetcher` кадра, запрет — ошибка
    // загрузки (статус 0), раньше смешанного содержимого (`CanRequestInternal`). `data:` выше
    // разбирается без загрузки (`ImagesFromDataUrl`) и CSP не видит.
    let csp = untra_dom::csp_policies(cx, w);
    if !crate::csp::allow(cx, &csp, Destination::Favicon, &url, &crate::csp::Initiator::NONE) {
        Load::refused(cx, w, url, "other", false);
        return downloaded(cx, h, 0, Vec::new());
    }
    // Контекст запроса FAVICON — блокируемое смешанное содержимое
    // (`MixedContentChecker::ShouldBlockFetch`, `mixed_content.cc`): `http:` на странице
    // `https:` не запрашивается, для `FaviconHandler` это сетевая ошибка (статус 0).
    if doc_url.scheme() == "https" && url.scheme() == "http" && !untra_dom::is_potentially_trustworthy(&url) {
        return downloaded(cx, h, 0, Vec::new());
    }
    let policy = w.referrer_policy().and_then(ReferrerPolicy::parse);
    // `MultiResolutionImageResourceFetcher`: `no-cors`, учётные данные, назначение `image`,
    // реферер и инициатор — документа (`WebAssociatedURLLoader` в его контексте).
    let mut request = crate::resources::request(cx, w, url, Destination::Favicon, None, policy);
    request.client_hints = crate::resources::hints(cx, w);
    let loader = h.borrow().loader.clone().filter(|_| crate::resources::fetchable(&request.url));
    // Загрузчик без имени инициатора — `other`; без запроса в сеть записи нет.
    let load = if loader.is_some() { Load::new(cx, Some(w), &request, "other", false) } else { Load::none() };
    let me = h.clone();
    let cancel = Cancel::default();
    // Ожидание брошено циклом (страница закрыта) — загрузка отменяется: Blink
    // `ImageDownloaderImpl::ContextDestroyed` → `Dispose` загрузчика →
    // `~MultiResolutionImageResourceFetcher` (`loader_->Cancel()`,
    // `multi_resolution_image_resource_fetcher.cc:140-148`).
    let abandon = CancelOnDrop(cancel.clone());
    let reply = Reply::to_loop(event_loop::remote(cx, TaskSource::Networking, move |cx, r: Option<LoadResult>| {
        let _abandon = abandon;
        let r = crate::csp::checked(cx, &csp, Destination::Favicon, r, &crate::csp::Initiator::NONE);
        load.settle(cx, r.as_ref());
        if me.borrow().run != run {
            return Ok(());
        }
        // Ответ не 200 — без данных (`OnURLFetchComplete`), сетевая ошибка — статус 0.
        let (status, frames) = match r {
            Some(Ok(resp)) if resp.status == 200 => {
                let mime = resp.header("content-type").map(essence).unwrap_or_default();
                (200, decode(&mime, &resp.body))
            }
            Some(Ok(resp)) => (resp.status, Vec::new()),
            _ => (0, Vec::new()),
        };
        downloaded(cx, &me, status, frames);
        Ok(())
    }))
    .with_cancel(cancel);
    match loader {
        Some(loader) => loader.start(request, reply),
        None => reply.send(Err(crate::loader::LoadError("not http(s)".into()))),
    }
}

/// `FaviconHandler::OnDidDownloadFavicon`: кадры после `FilterAndResizeImagesForMaximalSize`;
/// пусто и 404 — в неудачи сессии; лучшая — по фактической оценке; следующий кандидат — пока
/// лучшей нет или его заявленная оценка выше (`ShouldDownloadNextCandidate`).
fn downloaded(cx: &mut Scope<'_, '_>, h: &Rc<RefCell<Handler>>, status: u16, frames: Vec<(i32, i32)>) {
    let next = {
        let mut s = h.borrow_mut();
        let url = s.candidates[s.index].url.clone();
        let frames = fit(&frames);
        if frames.is_empty() {
            if status == 404 {
                s.history.failed.lock().unwrap_or_else(|e| e.into_inner()).insert(url);
            }
        } else {
            let score = actual_score(&frames);
            if s.best.as_ref().is_none_or(|(_, b)| score > *b) {
                s.best = Some((url, score));
            }
        }
        let more = s.index + 1 < s.candidates.len()
            && s.best.as_ref().is_none_or(|(_, b)| s.candidates[s.index + 1].score > *b);
        if more {
            s.index += 1;
        } else if let Some((url, _)) = s.best.take() {
            // `SetFavicon`: лучшая — в историю.
            s.history.stored.lock().unwrap_or_else(|e| e.into_inner()).insert(url);
        }
        more
    };
    if next {
        current(cx, h);
    }
}

/// Оценка по `sizes` ссылки: есть `any` (0×0) — 1; есть размеры — `SelectFaviconFrameIndices`;
/// нет — 1 (десктоп: без размеров перебираются до идеального).
fn declared_score(sizes: &[(i32, i32)]) -> f32 {
    if sizes.iter().any(|&(w, h)| w == 0 && h == 0) || sizes.is_empty() {
        return 1.0;
    }
    actual_score(sizes)
}

/// `GetCandidateIndicesWithBestScores`: средняя по желаемым размерам лучшая оценка кадра.
fn actual_score(sizes: &[(i32, i32)]) -> f32 {
    if sizes.is_empty() {
        return 0.0;
    }
    let total: f32 = DESIRED.iter().map(|&d| best_for(sizes, d)).sum();
    total / DESIRED.len() as f32
}

/// `GetCandidateIndexWithBestScore`: точное совпадение — 1; огромные (сторона ≥ 8d) — почти 0;
/// уменьшаемые лучше увеличиваемых; ближе к желаемому — лучше.
fn best_for(sizes: &[(i32, i32)], d: i32) -> f32 {
    if sizes.iter().any(|&(w, h)| w == d && h == d) {
        return 1.0;
    }
    let huge = d * 8;
    let df = d as f32;
    let mut best: Option<f32> = None;
    for &(w, h) in sizes {
        let avg = (w + h) as f32 / 2.0;
        let score = if w >= huge || h >= huge {
            (df / avg).min(1.0) * 0.01
        } else if w >= d && h >= d {
            df / avg * 0.01 + 0.15
        } else {
            (avg / df).min(1.0) * 0.01 + 0.1
        };
        if best.is_none_or(|b| score > b) {
            best = Some(score);
        }
    }
    best.unwrap_or(0.0)
}

/// `FilterAndResizeImagesForMaximalSize` (предел [`MAX_SIZE`]): кадры не больше предела; нет
/// таких — наименьший по большей стороне (уменьшается, исходный размер сохраняется).
fn fit(frames: &[(i32, i32)]) -> Vec<(i32, i32)> {
    let small: Vec<_> = frames.iter().copied().filter(|&(w, h)| w <= MAX_SIZE && h <= MAX_SIZE).collect();
    if !small.is_empty() {
        return small;
    }
    let mut min: Option<(i32, i32)> = None;
    for &f in frames {
        if min.is_none_or(|m| f.0.max(f.1) < m.0.max(m.1)) {
            min = Some(f);
        }
    }
    // Уменьшение до нуля по меньшей стороне — пустой кадр (`drawsNothing`).
    min.into_iter().filter(|&(w, h)| (w.min(h) as i64) * MAX_SIZE as i64 / w.max(h) as i64 > 0).collect()
}

/// `DecodeImageData`: `image/svg+xml` — один кадр желаемого размера (32×32), если SVG
/// разбирается (разбор документа — долг: непустое тело, как у `<img>` в `untra-dom`); иначе —
/// кадры растрового декодера по сигнатуре в обратном порядке.
fn decode(mime: &str, body: &[u8]) -> Vec<(i32, i32)> {
    if mime == "image/svg+xml" {
        return if body.is_empty() { Vec::new() } else { vec![(MAX_SIZE, MAX_SIZE)] };
    }
    let mut frames = frames(body);
    frames.reverse();
    frames
}

/// `WebImage::FramesFromData`: размеры кадров (до [`MAX_FRAMES`], подряд одинаковые — один) по
/// заголовкам форматов, которые декодирует Chrome; кадр, чьи данные вне тела, пропускается.
/// Полного декодера нет: повреждённые данные пикселей — долг ADR 102.
pub(crate) fn frames(b: &[u8]) -> Vec<(i32, i32)> {
    let sizes = if b.starts_with(b"\x00\x00\x01\x00") || b.starts_with(b"\x00\x00\x02\x00") {
        ico(b)
    } else {
        single(b).into_iter().collect()
    };
    let mut out: Vec<(i32, i32)> = Vec::new();
    for s in sizes.into_iter().take(MAX_FRAMES) {
        if out.last() != Some(&s) {
            out.push(s);
        }
    }
    out
}

fn u16le(b: &[u8], i: usize) -> Option<u32> {
    Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?) as u32)
}
fn u32le(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}
fn u16be(b: &[u8], i: usize) -> Option<u32> {
    Some(u16::from_be_bytes(b.get(i..i + 2)?.try_into().ok()?) as u32)
}
fn u32be(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(i..i + 4)?.try_into().ok()?))
}

/// Размер однокадрового формата (`ImageDecoder::Create` по сигнатуре; кадры анимации одного
/// размера дают один кадр).
fn single(b: &[u8]) -> Option<(i32, i32)> {
    let (w, h) = if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        (b.get(12..16) == Some(b"IHDR")).then_some(())?;
        (u32be(b, 16)?, u32be(b, 20)?)
    } else if b.starts_with(b"\xff\xd8\xff") {
        jpeg(b)?
    } else if b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP") {
        webp(b)?
    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        (u16le(b, 6)?, u16le(b, 8)?)
    } else if b.starts_with(b"BM") {
        bmp(b)?
    } else if b.get(4..8) == Some(b"ftyp") && matches!(b.get(8..12), Some(b"avif" | b"avis")) {
        avif(b)?
    } else {
        return None;
    };
    let (w, h) = (i32::try_from(w).ok()?, i32::try_from(h).ok()?);
    (w > 0 && h > 0).then_some((w, h))
}

/// JPEG: первый маркер SOF (кроме DHT `C4`, JPG `C8`, DAC `CC`): высота, ширина.
fn jpeg(b: &[u8]) -> Option<(u32, u32)> {
    let mut i = 2;
    loop {
        while *b.get(i)? != 0xff {
            i += 1;
        }
        while *b.get(i)? == 0xff {
            i += 1;
        }
        let m = *b.get(i)?;
        i += 1;
        if matches!(m, 0xd0..=0xd9 | 0x01) {
            continue;
        }
        let len = u16be(b, i)? as usize;
        if (0xc0..=0xcf).contains(&m) && !matches!(m, 0xc4 | 0xc8 | 0xcc) {
            return Some((u16be(b, i + 5)?, u16be(b, i + 3)?));
        }
        i += len;
    }
}

/// WebP: `VP8 ` (14 бит ширины и высоты), `VP8L` (14 бит минус 1), `VP8X` (24 бита минус 1).
fn webp(b: &[u8]) -> Option<(u32, u32)> {
    match b.get(12..16)? {
        b"VP8 " => Some((u16le(b, 26)? & 0x3fff, u16le(b, 28)? & 0x3fff)),
        b"VP8L" => {
            let v = u32le(b, 21)?;
            Some(((v & 0x3fff) + 1, ((v >> 14) & 0x3fff) + 1))
        }
        b"VP8X" => {
            let w = u32le(b, 24)? & 0xff_ffff;
            let h = u32le(b, 27)? & 0xff_ffff;
            Some((w + 1, h + 1))
        }
        _ => None,
    }
}

/// BMP: заголовок OS/2 (12 байт) — 16-битные размеры, иначе 32-битные (высота со знаком).
fn bmp(b: &[u8]) -> Option<(u32, u32)> {
    if u32le(b, 14)? == 12 {
        Some((u16le(b, 18)?, u16le(b, 20)?))
    } else {
        let w = u32le(b, 18)? as i32;
        let h = u32le(b, 22)? as i32;
        Some((w.unsigned_abs(), h.unsigned_abs()))
    }
}

/// AVIF: первое свойство `ispe` (ширина и высота основного изображения).
fn avif(b: &[u8]) -> Option<(u32, u32)> {
    let at = b.windows(4).position(|w| w == b"ispe")?;
    Some((u32be(b, at + 8)?, u32be(b, at + 12)?))
}

/// ICO/CUR (Blink `ICOImageDecoder`): тип 1 или 2, записей не 0, каталог целиком, данные записи
/// не раньше конца каталога; размер 0 — 256; порядок — площадь, затем глубина по убыванию.
fn ico(b: &[u8]) -> Vec<(i32, i32)> {
    let Some(count) = u16le(b, 4).map(|c| c as usize) else { return Vec::new() };
    let dir_end = 6 + count * 16;
    if count == 0 || b.len() < dir_end {
        return Vec::new();
    }
    let cursor = u16le(b, 2) == Some(2);
    let mut entries = Vec::with_capacity(count);
    for e in 0..count {
        let at = 6 + e * 16;
        let side = |v: u8| if v == 0 { 256 } else { v as i32 };
        let (w, h) = (side(b[at]), side(b[at + 1]));
        let bits = if cursor { 0 } else { u16le(b, at + 6).unwrap_or(0) };
        let offset = u32le(b, at + 12).unwrap_or(0) as usize;
        if offset < dir_end {
            return Vec::new();
        }
        entries.push((w, h, bits, offset));
    }
    entries.sort_by(|a, b| (b.0 * b.1).cmp(&(a.0 * a.1)).then(b.2.cmp(&a.2)));
    entries.into_iter().filter(|e| e.3 < b.len()).map(|e| (e.0, e.1)).collect()
}

/// Тип без параметров в нижнем регистре (`WebURLResponse::MimeType`).
fn essence(content_type: &str) -> String {
    content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase()
}

/// `net::DataURL::Parse` и проверка типа `IsDataURLMimeTypeSupported`: тип до `;` (пусто —
/// `text/plain`), `;base64` — тело Base64 без пробелов, иначе — с раскрытием `%XX`; пустое
/// тело — без изображения.
fn data_url(url: &str) -> Option<(String, Vec<u8>)> {
    let rest = url.strip_prefix("data:")?;
    let rest = rest.split('#').next().unwrap_or(rest);
    let (meta, _) = rest.split_once(',')?;
    let mime = meta.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    let mime = if mime.is_empty() { "text/plain".to_owned() } else { mime };
    let data = data_payload(url)?;
    (!data.is_empty() && supported_mime(&mime)).then_some((mime, data))
}

/// Тело `data:` URL без проверки типа: `;base64` — Base64 без пробелов, иначе — с раскрытием `%XX`.
pub(crate) fn data_payload(url: &str) -> Option<Vec<u8>> {
    let rest = url.strip_prefix("data:")?;
    let rest = rest.split('#').next().unwrap_or(rest);
    let (meta, body) = rest.split_once(',')?;
    let base64 = meta.split(';').skip(1).any(|p| p.trim().eq_ignore_ascii_case("base64"));
    let raw = percent_decode(body);
    if base64 { base64_decode(&raw) } else { Some(raw) }
}

/// Blink `IsSupportedMimeType` (`mime_util.cc`): изображения из списка и не-изображения (XML, JSON,
/// скрипты, `text/*` кроме неподдерживаемых). Типы медиа (`media::IsSupportedMediaMimeType`) не
/// различаются: тело медиа изображением не декодируется, итог тот же — нет кадров.
fn supported_mime(m: &str) -> bool {
    const IMAGE: &[&str] = &[
        "image/jpeg", "image/pjpeg", "image/jpg", "image/webp", "image/png", "image/apng", "image/gif", "image/bmp",
        "image/vnd.microsoft.icon", "image/x-icon", "image/x-xbitmap", "image/x-png", "image/avif",
    ];
    const NON_IMAGE: &[&str] = &[
        "image/svg+xml", "application/xml", "application/atom+xml", "application/rss+xml", "application/xhtml+xml",
        "application/json", "message/rfc822", "multipart/related", "multipart/x-mixed-replace",
        "application/ecmascript", "application/javascript", "application/x-ecmascript", "application/x-javascript",
    ];
    const UNSUPPORTED_TEXT: &[&str] = &[
        "text/calendar", "text/x-calendar", "text/x-vcalendar", "text/vcalendar", "text/vcard", "text/x-vcard",
        "text/directory", "text/ldif", "text/qif", "text/x-qif", "text/x-csv", "text/x-vcf", "text/rtf",
        "text/comma-separated-values", "text/csv", "text/tab-separated-values", "text/tsv", "text/ofx",
        "text/vnd.sun.j2me.app-descriptor", "text/x-ms-iqy", "text/x-ms-odc", "text/x-ms-rqy", "text/x-ms-contact",
    ];
    IMAGE.contains(&m)
        || NON_IMAGE.contains(&m)
        || (m.starts_with("text/") && !UNSUPPORTED_TEXT.contains(&m))
        || (m.starts_with("application/") && m.ends_with("+json"))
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
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    out
}

/// Base64 с пропуском ASCII-пробелов и необязательным `=` в конце; иной символ — ошибка.
fn base64_decode(input: &[u8]) -> Option<Vec<u8>> {
    let mut bits = 0u32;
    let mut n = 0;
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut pad = 0;
    for &c in input {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => {
                pad += 1;
                continue;
            }
            b' ' | b'\t' | b'\n' | b'\x0C' | b'\r' => continue,
            _ => return None,
        };
        if pad > 0 {
            return None;
        }
        bits = bits << 6 | v as u32;
        n += 6;
        if n >= 8 {
            n -= 8;
            out.push((bits >> n) as u8);
        }
    }
    (pad <= 2 && n < 6).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scores() {
        let near = |a: f32, b: f32| (a - b).abs() < 1e-5;
        assert!(near(declared_score(&[(32, 32)]), 0.5775));
        assert!(near(declared_score(&[(16, 16)]), 0.5525));
        assert!(near(declared_score(&[(16, 16), (32, 32)]), 1.0));
        assert!(near(declared_score(&[(0, 0)]), 1.0));
        assert!(near(declared_score(&[]), 1.0));
        // 192: ≥ 8×16 — почти ноль; для 32 — уменьшаемый.
        assert!(near(declared_score(&[(192, 192)]), (16.0 / 192.0 * 0.01 + 32.0 / 192.0 * 0.01 + 0.15) / 2.0));
        assert!(near(declared_score(&[(8, 8)]), (0.5 * 0.01 + 0.1 + 0.25 * 0.01 + 0.1) / 2.0));
    }

    #[test]
    fn fit_frames() {
        assert_eq!(fit(&[(16, 16), (48, 48)]), vec![(16, 16)]);
        assert_eq!(fit(&[(64, 64), (48, 48)]), vec![(48, 48)]);
        assert_eq!(fit(&[]), Vec::<(i32, i32)>::new());
    }

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut b = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR".to_vec();
        b.extend(w.to_be_bytes());
        b.extend(h.to_be_bytes());
        b.extend([8, 6, 0, 0, 0]);
        b
    }

    #[test]
    fn image_sizes() {
        assert_eq!(frames(&png(48, 32)), vec![(48, 32)]);
        assert_eq!(frames(b"GIF89a\x10\x00\x20\x00"), vec![(16, 32)]);
        let mut bmp = b"BM".to_vec();
        bmp.extend([0; 12]);
        bmp.extend(40u32.to_le_bytes());
        bmp.extend(16i32.to_le_bytes());
        bmp.extend((-16i32).to_le_bytes());
        assert_eq!(frames(&bmp), vec![(16, 16)]);
        let jpeg = [0xff, 0xd8, 0xff, 0xe0, 0, 4, 0, 0, 0xff, 0xc0, 0, 11, 8, 0, 24, 0, 40, 3];
        assert_eq!(frames(&jpeg), vec![(40, 24)]);
        assert_eq!(frames(b"not an image"), Vec::<(i32, i32)>::new());
        // ICO: 16×16 (32 бит), 0 = 256, 32×32 — по площади по убыванию.
        let mut ico = vec![0, 0, 1, 0, 3, 0];
        for (w, bits) in [(16u8, 32u16), (0, 32), (32, 32)] {
            ico.extend([w, w, 0, 0, 1, 0]);
            ico.extend(bits.to_le_bytes());
            ico.extend(4u32.to_le_bytes());
            ico.extend(54u32.to_le_bytes());
        }
        ico.extend([0; 8]);
        assert_eq!(frames(&ico), vec![(256, 256), (32, 32), (16, 16)]);
        assert_eq!(decode("image/x-icon", &ico), vec![(16, 16), (32, 32), (256, 256)]);
        assert_eq!(decode("image/svg+xml", b"<svg/>"), vec![(32, 32)]);
        assert_eq!(decode("image/svg+xml", b""), Vec::<(i32, i32)>::new());
    }

    /// Загрузчик теста: `/s16.png`, `/s32.png`, `/s64.png` — PNG своего размера, `/favicon.ico`,
    /// `/i.ico` — ICO 16×16 и 32×32, `/x.svg` — SVG; прочее — 404.
    #[derive(Default)]
    struct Fake(std::sync::Mutex<Vec<crate::loader::Request>>);

    impl ResourceLoader for Fake {
        fn start(&self, request: crate::loader::Request, reply: Reply) {
            self.0.lock().unwrap().push(request.clone());
            let (status, mime, body) = match request.url.path() {
                "/s16.png" => (200, "image/png", png(16, 16)),
                "/s32.png" => (200, "image/png", png(32, 32)),
                "/s64.png" => (200, "image/png", png(64, 64)),
                "/x.svg" => (200, "image/svg+xml", b"<svg xmlns='http://www.w3.org/2000/svg'/>".to_vec()),
                "/favicon.ico" | "/i.ico" => (200, "image/x-icon", ico(&[16, 32])),
                "/s.css" => (200, "text/css", b"p { margin: 1px }".to_vec()),
                _ => (404, "text/html", b"no".to_vec()),
            };
            reply.send(Ok(crate::loader::Response {
                nav: None,
                status,
                status_text: String::new(),
                headers: vec![("content-type".into(), mime.into())],
                body,
                url: request.url,
                redirects: vec![],
                tainting: Default::default(),
            }));
        }
    }

    fn ico(sides: &[u8]) -> Vec<u8> {
        let mut b = vec![0, 0, 1, 0, sides.len() as u8, 0];
        for &w in sides {
            b.extend([w, w, 0, 0, 1, 0, 32, 0]);
            b.extend(4u32.to_le_bytes());
            b.extend((6 + 16 * sides.len() as u32).to_le_bytes());
        }
        b.extend([0; 4]);
        b
    }

    /// Запросы браузера после `load` страницы `url` с `<head>` из `head`: пути и назначения.
    fn requests(url: &str, head: &str) -> Vec<(String, Destination)> {
        requests_with(&Arc::new(Fake::default()), &FaviconHistory::default(), url, head)
    }

    /// То же на заданном загрузчике: страницы одной сессии (общий `Arc`) делят историю.
    fn requests_with(fake: &Arc<Fake>, history: &FaviconHistory, url: &str, head: &str) -> Vec<(String, Destination)> {
        let opts = crate::LoadOptions {
            virtual_time: true,
            url: Some(Url::parse(url).unwrap()),
            loader: Some(fake.clone()),
            favicons: Some(history.clone()),
            ..crate::LoadOptions::DEFAULT
        };
        let html = format!("<!DOCTYPE html><html><head>{head}</head><body></body></html>");
        let mut p = crate::Page::load_with(html.as_bytes(), opts).unwrap();
        let lim = crate::RunLimits { max_tasks: 10_000, max_time: std::time::Duration::from_secs(10) };
        assert_eq!(p.run_until_idle(lim), crate::RunOutcome::Idle);
        let log = std::mem::take(&mut *fake.0.lock().unwrap());
        log.into_iter().map(|r| (r.url.path().to_owned(), r.destination)).collect()
    }

    fn paths(url: &str, head: &str) -> Vec<String> {
        requests(url, head).into_iter().map(|(p, _)| p).collect()
    }

    /// Без `<link rel=icon>` — `/favicon.ico` от корня (`Destination::Favicon`); у не-`http(s)` —
    /// ничего.
    #[test]
    fn default_icon() {
        assert_eq!(requests("https://a.test/dir/page", ""), vec![("/favicon.ico".into(), Destination::Favicon)]);
        assert_eq!(paths("https://a.test/", "<link rel=apple-touch-icon href=/t.png>"), vec!["/favicon.ico"]);
        assert_eq!(paths("file:///tmp/a.html", ""), Vec::<String>::new());
    }

    /// `load`, отложенный таблицей стилей, наступает внутри цикла: значок запрашивается в том же
    /// `run_until_idle`, после таблицы (Blink `DispatchDidHandleOnloadEvents` в момент рассылки).
    #[test]
    fn after_deferred_load() {
        assert_eq!(
            requests("https://a.test/", "<link rel=stylesheet href=/s.css>"),
            vec![("/s.css".into(), Destination::Style), ("/favicon.ico".into(), Destination::Favicon)]
        );
    }

    /// Последний `rel=icon` — первый кандидат; после годной — следующий, только если его заявленная
    /// оценка выше; `/favicon.ico` при ссылке не запрашивается.
    #[test]
    fn last_link_first() {
        // SVG — 32×32 (оценка 0.5775), следующий без `sizes` заявлен 1.0 — тоже загружается.
        assert_eq!(
            paths("https://a.test/", "<link rel=icon href=/s32.png><link rel=icon href=/x.svg>"),
            vec!["/x.svg", "/s32.png"]
        );
        // ICO 16 и 32 — идеальная (1.0): следующие не загружаются.
        assert_eq!(paths("https://a.test/", "<link rel=icon href=/s32.png><link rel=icon href=/i.ico>"), vec!["/i.ico"]);
        // 404 — следующий кандидат (прочие ссылки — в обратном порядке документа).
        assert_eq!(
            paths("https://a.test/", "<link rel=icon href=/s16.png><link rel=icon href=/s64.png><link rel=icon href=/no.png>"),
            vec!["/no.png", "/s64.png", "/s16.png"]
        );
    }

    /// Заявленные `sizes`: сортировка по оценке; следующий — пока его заявленная оценка выше
    /// фактической лучшей.
    #[test]
    fn sizes_order() {
        // 16 (0.5525) и 32 (0.5775): сначала 32; фактическая 0.5775 ≥ 0.5525 — стоп.
        assert_eq!(
            paths("https://a.test/", "<link rel=icon sizes=32x32 href=/s32.png><link rel=icon sizes=16x16 href=/s16.png>"),
            vec!["/s32.png"]
        );
        // Без `sizes` (1.0) раньше; фактическая 64×64 → наименьший, ниже 0.5775 — следующий.
        assert_eq!(
            paths("https://a.test/", "<link rel=icon sizes=32x32 href=/s32.png><link rel=icon href=/s64.png>"),
            vec!["/s64.png", "/s32.png"]
        );
        // Несовпавший `media` — не кандидат.
        assert_eq!(paths("https://a.test/", "<link rel=icon media=print href=/s32.png>"), vec!["/favicon.ico"]);
    }

    /// Манифест запрашивается раньше значка (`manifest.rs`, ADR 107); `data:` — без сети.
    #[test]
    fn manifest_and_data() {
        assert_eq!(paths("https://a.test/", "<link rel=manifest href=/m.json>"), vec!["/m.json", "/favicon.ico"]);
        let svg = "data:image/svg+xml,%3Csvg/%3E";
        assert_eq!(paths("https://a.test/", &format!("<link rel=icon href=\"{svg}\">")), Vec::<String>::new());
    }

    /// История и неудачи — на сессию (`favicon_handler.cc`: `GetFaviconForIconUrl`,
    /// `UnableToDownloadFavicon`): вторая навигация того же источника иконку не запрашивает.
    #[test]
    fn history_per_session() {
        let (fake, h) = (Arc::new(Fake::default()), FaviconHistory::default());
        assert_eq!(requests_with(&fake, &h, "https://h.test/a", "").len(), 1);
        assert!(requests_with(&fake, &h, "https://h.test/b", "").is_empty());
        // 404: повторно не запрашивается.
        let (fake, h) = (Arc::new(Fake::default()), FaviconHistory::default());
        let head = "<link rel=icon href=/no.png>";
        assert_eq!(requests_with(&fake, &h, "https://h.test/a", head).len(), 1);
        assert!(requests_with(&fake, &h, "https://h.test/b", head).is_empty());
        // Другая сессия (своя история) — запрос уходит.
        assert_eq!(requests_with(&fake, &FaviconHistory::default(), "https://h.test/b", head).len(), 1);
    }

    /// Контекст FAVICON — блокируемое смешанное содержимое: `http:` на `https:` — без запроса;
    /// на `http:`-странице и к потенциально доверенному адресу (`localhost`, `127.0.0.1`) — разрешён.
    #[test]
    fn mixed_content() {
        let head = "<link rel=icon href=http://m.test/s32.png>";
        assert_eq!(paths("https://m.test/", head), Vec::<String>::new());
        assert_eq!(paths("http://m.test/", head), vec!["/s32.png"]);
        let local = "<link rel=icon href=http://localhost/s32.png>";
        assert_eq!(paths("https://m.test/", local), vec!["/s32.png"]);
    }

    #[test]
    fn data_urls() {
        assert_eq!(data_url("data:,"), None);
        assert_eq!(data_url("data:image/png;base64,iVBO Rw=="), Some(("image/png".into(), b"\x89PNG".to_vec())));
        assert_eq!(data_url("data:image/svg+xml,%3Csvg/%3E"), Some(("image/svg+xml".into(), b"<svg/>".to_vec())));
        assert_eq!(data_url("data:;base64,!!"), None);
        assert_eq!(data_url("data:text/csv,a"), None);
        assert_eq!(data_url("data:,a"), Some(("text/plain".into(), b"a".to_vec())));
    }
}
