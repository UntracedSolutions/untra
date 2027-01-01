//! Веб-манифест, который браузер сам запрашивает после `load` главного кадра (ADR 107):
//! `AppBannerManager::DidFinishLoad` → `InstallableManager` → `ManifestManager::FetchManifest`
//! (Blink `ManifestFetcher`), затем проверка устанавливаемости (`InstallableEvaluator`,
//! `kValidManifestWithIcons`) и загрузка главного значка (`InstallableIconFetcher` →
//! `ManifestIconDownloader` → `ImageDownloaderImpl`). Страница в этом не участвует.

use crate::fetcher::CancelOnDrop;
use crate::lifecycle::Lifecycles;
use crate::loader::{Cancel, CredentialsMode, Destination, LoadResult, ReferrerPolicy, Reply, RequestMode, ResourceLoader};
use crate::navtiming::Load;
use std::rc::Rc;
use std::sync::Arc;
use untra_dom::Window;
use untra_js::event_loop::{self, TaskSource};
use untra_js::{Gc, Root, Scope};
use url::Url;

/// Идеальный и наименьший размер главного значка (`InstallableEvaluator::GetMinimumIconSizeInPx`,
/// `installable_icon_fetcher.cc` `GetIdealPrimaryIconSizeInPx`, десктоп).
const PRIMARY: i64 = 144;
/// Наибольшая сторона значка для проверки (`InstallableEvaluator::kMaximumIconSizeInPx`, десктоп).
const MAX_ICON: i64 = 1024;

/// Назначение значка (`ManifestImageResource::Purpose`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Purpose {
    Any,
    Monochrome,
    Maskable,
}

/// Значок манифеста (`ManifestParser::ParseImageResource`).
#[derive(Debug)]
struct Icon {
    src: Url,
    kind: String,
    /// `(0, 0)` — `any`.
    sizes: Vec<(i64, i64)>,
    purposes: Vec<Purpose>,
}

/// Из манифеста — ровно то, что нужно для решения о загрузке значка.
#[derive(Debug)]
struct Manifest {
    /// `has_valid_specified_start_url`.
    start_url: bool,
    /// Непустые `name` или `short_name`.
    named: bool,
    /// `IsInstallableDisplayMode` для `display_override[0]` или `display`.
    display: bool,
    icons: Vec<Icon>,
}

/// Подключение к странице: после каждого `load` главного кадра — задача запроса манифеста.
pub(crate) fn watch<'s>(
    _cx: &mut Scope<'s, '_>,
    window: Gc<'s, Window>,
    loader: Option<Arc<dyn ResourceLoader>>,
    log: &Lifecycles,
) {
    let window = Root::new(window);
    log.on_main_load(move |cx| {
        let w = window.get(cx);
        update(cx, w, &loader);
    });
}

/// `GetUrlType` (`http(s)`), `CheckEligibility` (защищённое происхождение: `https:` или
/// потенциально надёжное, `IsContentSecure`), `ManifestManager::FetchManifest`: первый
/// `<link rel=manifest>`, нет ссылки — нет запроса; `ManifestFetcher::Start`.
/// Referrer-политика документа и подсказки подресурса окна (ADR 120): `ManifestFetcher` и
/// `MultiResolutionImageResourceFetcher` грузят через `ThreadableLoader` кадра, то есть через
/// `FrameFetchContext::AddClientHintsIfNecessary`.
#[derive(Clone)]
struct Doc {
    /// Окно документа: его записи `resource`.
    window: Rc<Root<Window>>,
    policy: Option<ReferrerPolicy>,
    hints: Option<untra_dom::client_hints_delegate::HintsPolicy>,
}

fn update<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, loader: &Option<Arc<dyn ResourceLoader>>) {
    let doc_url = w.url(cx);
    if !crate::resources::fetchable(&doc_url) || !untra_dom::is_potentially_trustworthy(&doc_url) {
        return;
    }
    let Some((url, credentials)) = untra_dom::link_manifest(cx, w) else { return };
    let window = Rc::new(Root::new(w));
    let policy = Doc { window, policy: w.referrer_policy().and_then(ReferrerPolicy::parse), hints: crate::resources::hints(cx, w) };
    // CSP документа (ADR 106): контекст MANIFEST → `manifest-src`, иначе `default-src`
    // (`content_security_policy.cc:858`); запрет — нет ни запроса, ни значка. `data:` тоже:
    // `ManifestFetcher` грузит его через `ResourceFetcher` окна (`base_fetch_context.cc:185`).
    let csp = untra_dom::csp_policies(cx, w);
    if !crate::csp::allow(cx, &csp, Destination::Manifest, &url, &crate::csp::Initiator::NONE) {
        Load::refused(cx, w, url, "link", false);
        return;
    }
    // `data:` — тело из адреса, без сети (`ManifestFetcher` читает его загрузчиком Chrome).
    if url.scheme() == "data" {
        if let Some(body) = crate::favicon::data_payload(url.as_str()) {
            on_manifest(cx, loader, &doc_url, &policy, &csp, &String::from_utf8_lossy(&body), &url);
        }
        return;
    }
    if !crate::resources::fetchable(&url) {
        return;
    }
    // Контекст MANIFEST — блокируемое смешанное содержимое (`mixed_content.cc`).
    if doc_url.scheme() == "https" && url.scheme() == "http" && !untra_dom::is_potentially_trustworthy(&url) {
        return;
    }
    let mut request = crate::resources::request(cx, w, url, Destination::Manifest, None, policy.policy);
    request.client_hints = policy.hints.clone();
    // `ManifestFetcher::Start`: `cors`; `include` при `use-credentials`, иначе `omit`.
    request.mode = RequestMode::Cors;
    request.credentials = if credentials { CredentialsMode::Include } else { CredentialsMode::Omit };
    let (loader2, doc2) = (loader.clone(), doc_url);
    // `ManifestFetcher::Start`: `initiator_info.name` — `link`.
    let load = Load::new(cx, Some(w), &request, "link", false);
    fetch(cx, loader, request, move |cx, r| {
        // Ответ 2xx–3xx (`OnManifestFetchComplete`); сетевая ошибка и прочие коды — манифест по
        // умолчанию, значка нет. Шаги перенаправлений — по CSP постфактум (ADR 106).
        let r = crate::csp::checked(cx, &csp, Destination::Manifest, r, &crate::csp::Initiator::NONE);
        load.settle(cx, r.as_ref());
        let Some(Ok(resp)) = r else { return };
        if !(200..400).contains(&resp.status) {
            return;
        }
        on_manifest(cx, &loader2, &doc2, &policy, &csp, &decode(&resp), &resp.url);
    });
}

/// Манифест получен: разбор, проверка устанавливаемости, запрос главного значка.
fn on_manifest(
    cx: &mut Scope<'_, '_>,
    loader: &Option<Arc<dyn ResourceLoader>>,
    doc_url: &Url,
    policy: &Doc,
    csp: &untra_dom::CspList,
    text: &str,
    manifest_url: &Url,
) {
    let Some(manifest) = parse(text, manifest_url, doc_url) else { return };
    if !installable(&manifest) {
        return;
    }
    let Some(icon) = select(&manifest.icons, &Params { ideal: PRIMARY, min: PRIMARY, ..Params::default() }) else {
        return;
    };
    icon_request(cx, loader, doc_url, policy, csp, icon);
}

/// Запрос с отменой, когда цикл бросил ожидание ответа (страница закрыта): как у значка вкладки.
fn fetch(
    cx: &mut Scope<'_, '_>,
    loader: &Option<Arc<dyn ResourceLoader>>,
    request: crate::loader::Request,
    done: impl FnOnce(&mut Scope<'_, '_>, Option<LoadResult>) + 'static,
) {
    let cancel = Cancel::default();
    let abandon = CancelOnDrop(cancel.clone());
    let reply = Reply::to_loop(event_loop::remote(cx, TaskSource::Networking, move |cx, r: Option<LoadResult>| {
        let _abandon = abandon;
        done(cx, r);
        Ok(())
    }))
    .with_cancel(cancel);
    match loader {
        Some(loader) => loader.start(request, reply),
        None => reply.send(Err(crate::loader::LoadError("no loader".into()))),
    }
}

/// `ManifestIconDownloader::Download` (`manifest_icon_downloader.cc:63`, `is_favicon=false`) →
/// `ImageDownloaderImpl` → `MultiResolutionImageResourceFetcher`: `no-cors`, учётные данные, обычное
/// изображение (назначение `image`: контекст смешанного содержимого IMAGE, не FAVICON), реферер документа. `data:` — без сети; `http:` на `https:` —
/// автоповышение до `https:` (`MixedContentChecker::ShouldAutoupgrade`, контекст IMAGE), кроме
/// адреса-IP (не повышается) и надёжного (не смешанное). CSP документа — `img-src` (контекст
/// IMAGE, ADR 106): `MultiResolutionImageResourceFetcher` грузит через `ResourceFetcher` кадра.
fn icon_request(
    cx: &mut Scope<'_, '_>,
    loader: &Option<Arc<dyn ResourceLoader>>,
    doc_url: &Url,
    policy: &Doc,
    csp: &untra_dom::CspList,
    mut url: Url,
) {
    if doc_url.scheme() == "https" && url.scheme() == "http" && !untra_dom::is_potentially_trustworthy(&url) {
        let ip = matches!(url.host(), Some(url::Host::Ipv4(_) | url::Host::Ipv6(_)));
        if ip || url.set_scheme("https").is_err() {
            return;
        }
    }
    if !crate::resources::fetchable(&url) {
        return;
    }
    let w = policy.window.get(cx);
    if !crate::csp::allow(cx, csp, Destination::Image, &url, &crate::csp::Initiator::NONE) {
        Load::refused(cx, w, url, "other", false);
        return;
    }
    let mut request = crate::resources::request(cx, w, url, Destination::Image, None, policy.policy);
    request.client_hints = policy.hints.clone();
    let csp = csp.clone();
    // Загрузчик значка имени инициатора не задаёт — `other`.
    let load = Load::new(cx, Some(w), &request, "other", false);
    fetch(cx, loader, request, move |cx, r| {
        let r = crate::csp::checked(cx, &csp, Destination::Image, r, &crate::csp::Initiator::NONE);
        load.settle(cx, r.as_ref());
    });
}

/// Тело ответа в строку: кодировка по `charset` ответа, иначе UTF-8 (`ManifestFetcher::
/// DidReceiveData`, `TextResourceDecoder` с `kPlainTextContent`; метка порядка байтов главнее).
fn decode(resp: &crate::loader::Response) -> String {
    let enc = crate::encoding::extract_mime(resp).and_then(|m| m.charset()).unwrap_or(encoding_rs::UTF_8);
    enc.decode(&resp.body).0.into_owned()
}

/// `InstallableEvaluator::CheckInstallability` при `kValidManifestWithIcons` (без шага `eligibility`):
/// заданный годный `start_url`, имя, устанавливаемый `display`, значок для установки.
fn installable(m: &Manifest) -> bool {
    let params = Params { min: PRIMARY, max: MAX_ICON, limited: true, ..Params::default() };
    m.start_url && m.named && m.display && select(&m.icons, &params).is_some()
}

// ---- Разбор (`ManifestParser`), только нужные поля ----

/// `ManifestParser::Parse`: JSON с комментариями (`ParseJSONWithCommentsDeprecated`), корень —
/// объект; иначе манифест по умолчанию (`None`).
fn parse(text: &str, manifest_url: &Url, doc_url: &Url) -> Option<Manifest> {
    let Value::Object(root) = json(text)? else { return None };
    // `ParseURL`: у `data:`-манифеста база — документ.
    let base = if manifest_url.scheme() == "data" { doc_url } else { manifest_url };
    let resolve = |s: &str| base.join(s).ok();
    let start_url = string(&root, "start_url")
        .and_then(resolve)
        .is_some_and(|u| u.origin() == doc_url.origin());
    let named = ["name", "short_name"].iter().any(|k| {
        string(&root, k).is_some_and(|s| {
            !trim(s).chars().filter(|c| !matches!(c, '\r' | '\n' | '\t')).collect::<String>().is_empty()
        })
    });
    let icons = match root.get("icons") {
        Some(Value::Array(list)) => list.iter().filter_map(|v| icon(v, &resolve, doc_url)).collect(),
        _ => Vec::new(),
    };
    Some(Manifest { start_url, named, display: display(&root), icons })
}

/// `Trim(true)`: `String::StripWhiteSpace` (ASCII-пробелы).
fn trim(s: &str) -> &str {
    s.trim_matches(|c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c' | '\x0b'))
}

/// Строка-член объекта (`ParseString`): другой тип — отсутствует.
fn string<'a>(o: &'a Map, key: &str) -> Option<&'a str> {
    match o.get(key)? {
        Value::String(s) => Some(s),
        _ => None,
    }
}

/// `ParseImageResource`.
fn icon(v: &Value, resolve: &dyn Fn(&str) -> Option<Url>, doc_url: &Url) -> Option<Icon> {
    let Value::Object(o) = v else { return None };
    let src = resolve(string(o, "src")?)?;
    if !matches!(src.scheme(), "http" | "https" | "data") && src.scheme() != doc_url.scheme() {
        return None;
    }
    let kind = string(o, "type").map(|s| trim(s).to_owned()).unwrap_or_default();
    let sizes = string(o, "sizes").map(icon_sizes).unwrap_or_default();
    Some(Icon { src, kind, sizes, purposes: purposes(string(o, "purpose"))? })
}

/// `ParseIconPurpose`: нет — `any`; слова через пробел; ни одного известного — значок отброшен.
fn purposes(s: Option<&str>) -> Option<Vec<Purpose>> {
    let Some(s) = s else { return Some(vec![Purpose::Any]) };
    let words: Vec<&str> = s.split(' ').filter(|w| !w.is_empty()).collect();
    if words.is_empty() {
        return Some(vec![Purpose::Any]);
    }
    let found: Vec<Purpose> = words
        .iter()
        .filter_map(|w| match trim(w).to_ascii_lowercase().as_str() {
            "any" => Some(Purpose::Any),
            "monochrome" => Some(Purpose::Monochrome),
            "maskable" => Some(Purpose::Maskable),
            _ => None,
        })
        .collect();
    (!found.is_empty()).then_some(found)
}

/// `WebIconSizesParser::ParseIconSizes`: `any` — `(0, 0)`, `WxH` — целые без ведущего нуля.
fn icon_sizes(s: &str) -> Vec<(i64, i64)> {
    let c: Vec<char> = s.chars().collect();
    let ws = |ch: char| matches!(ch, ' ' | '\t' | '\n' | '\x0c' | '\r');
    let end_of_word = |from: usize| c[from.min(c.len())..].iter().position(|&ch| ws(ch)).map_or(c.len(), |p| from + p);
    let num = |a: usize, b: usize| c[a..b].iter().collect::<String>().parse::<i32>().map_or(0, i64::from);
    let mut out = Vec::new();
    let mut i = 0;
    while i < c.len() {
        while i < c.len() && ws(c[i]) {
            i += 1;
        }
        if i >= c.len() {
            break;
        }
        let word: String = c[i..(i + 3).min(c.len())].iter().collect();
        if word.eq_ignore_ascii_case("any") && c.get(i + 3).is_none_or(|&ch| ws(ch)) {
            out.push((0, 0));
            i += 3;
            continue;
        }
        if !matches!(c[i], '1'..='9') {
            i = end_of_word(i);
            continue;
        }
        let w0 = i;
        while i < c.len() && c[i].is_ascii_digit() {
            i += 1;
        }
        if i >= c.len() || !matches!(c[i], 'x' | 'X') {
            i = end_of_word(i);
            continue;
        }
        let w1 = i;
        i += 1;
        if i >= c.len() || !matches!(c[i], '1'..='9') {
            i = end_of_word(i);
            continue;
        }
        let h0 = i;
        while i < c.len() && c[i].is_ascii_digit() {
            i += 1;
        }
        if i < c.len() && !ws(c[i]) {
            i = end_of_word(i);
            continue;
        }
        out.push((num(w0, w1), num(h0, i)));
    }
    out
}

/// Устанавливаемость режима показа: `display_override[0]`, если есть (`standalone`, `fullscreen`,
/// `minimal-ui`, `window-controls-overlay`), иначе `display` (только основные режимы). `tabbed` и
/// `unframed` за флагами Chrome (выключены) — не распознаются; запись с `url_patterns` отбрасывается.
fn display(root: &Map) -> bool {
    let mode = |s: &str| match trim(s).to_ascii_lowercase().as_str() {
        m @ ("standalone" | "fullscreen" | "minimal-ui" | "window-controls-overlay" | "browser" | "picture-in-picture") => {
            Some(m.to_owned())
        }
        _ => None,
    };
    let installable = |m: &str| m != "browser" && m != "picture-in-picture";
    if let Some(Value::Array(list)) = root.get("display_override") {
        let first = list.iter().find_map(|v| match v {
            Value::String(s) => mode(s),
            Value::Object(o) => {
                // `ParseDisplayOverride`: запись с разобранным `url_patterns` отбрасывается (кроме
                // `unframed`); шаблон — объект (разбор `liburlpattern` не воспроизводится).
                if matches!(o.get("url_patterns"), Some(Value::Array(p)) if p.iter().any(|v| matches!(v, Value::Object(_)))) {
                    return None;
                }
                mode(string(o, "display").unwrap_or(""))
            }
            _ => None,
        });
        if let Some(m) = first {
            return installable(&m);
        }
    }
    // Основные режимы: `browser`, `minimal-ui`, `standalone`, `fullscreen`.
    string(root, "display")
        .and_then(mode)
        .is_some_and(|m| matches!(m.as_str(), "standalone" | "fullscreen" | "minimal-ui"))
}

/// Значение JSON (числа и логические не нужны манифесту дальше типа).
enum Value {
    Other,
    String(String),
    Array(Vec<Value>),
    Object(Map),
}

/// Объект JSON: при повторе ключа побеждает последний.
struct Map(Vec<(String, Value)>);

impl Map {
    fn get(&self, key: &str) -> Option<&Value> {
        self.0.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v)
    }
}

/// Предел вложенности (`kMaxStackLimit` Blink `json_parser.cc:21`): значение на глубине 1000 — ошибка.
const DEPTH: usize = 1000;

/// JSON с комментариями `//` и `/* */` (Blink `ParseJSONWithCommentsDeprecated`, `platform/json/json_parser.cc`): после значения — только
/// пробелы и комментарии; ошибка — `None`.
fn json(text: &str) -> Option<Value> {
    let mut p = Json { c: text.chars().collect(), i: 0 };
    let v = p.value(0)?;
    p.skip()?;
    (p.i == p.c.len()).then_some(v)
}

/// Ключи и строки JSON `text` со всех уровней; ошибка разбора — пусто.
pub(crate) fn json_strings(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut left: Vec<Value> = json(text).into_iter().collect();
    while let Some(v) = left.pop() {
        match v {
            Value::Other => {}
            Value::String(s) => out.push(s),
            Value::Array(a) => left.extend(a),
            Value::Object(Map(m)) => {
                for (k, v) in m {
                    out.push(k);
                    left.push(v);
                }
            }
        }
    }
    out
}

struct Json {
    c: Vec<char>,
    i: usize,
}

impl Json {
    fn peek(&self) -> Option<char> {
        self.c.get(self.i).copied()
    }

    /// Пробелы и комментарии; незакрытый `/*` — ошибка.
    fn skip(&mut self) -> Option<()> {
        loop {
            match self.peek() {
                Some(' ' | '\t' | '\n' | '\r') => self.i += 1,
                Some('/') if self.c.get(self.i + 1) == Some(&'/') => {
                    while self.peek().is_some_and(|c| c != '\n') {
                        self.i += 1;
                    }
                }
                Some('/') if self.c.get(self.i + 1) == Some(&'*') => {
                    self.i += 2;
                    while !(self.peek()? == '*' && self.c.get(self.i + 1) == Some(&'/')) {
                        self.i += 1;
                    }
                    self.i += 2;
                }
                _ => return Some(()),
            }
        }
    }

    fn word(&mut self, w: &str) -> Option<Value> {
        let end = self.i + w.chars().count();
        (self.c.get(self.i..end)?.iter().copied().eq(w.chars())).then(|| {
            self.i = end;
            Value::Other
        })
    }

    #[inline(never)]
    fn object(&mut self, depth: usize) -> Option<Value> {
        self.i += 1;
        let mut m = Vec::new();
        self.skip()?;
        if self.peek()? == '}' {
            self.i += 1;
            return Some(Value::Object(Map(m)));
        }
        loop {
            self.skip()?;
            let k = self.string()?;
            self.skip()?;
            if self.peek()? != ':' {
                return None;
            }
            self.i += 1;
            m.push((k, self.value(depth + 1)?));
            self.skip()?;
            match self.peek()? {
                ',' => self.i += 1,
                '}' => {
                    self.i += 1;
                    return Some(Value::Object(Map(m)));
                }
                _ => return None,
            }
        }
    }

    #[inline(never)]
    fn array(&mut self, depth: usize) -> Option<Value> {
        self.i += 1;
        let mut a = Vec::new();
        self.skip()?;
        if self.peek()? == ']' {
            self.i += 1;
            return Some(Value::Array(a));
        }
        loop {
            a.push(self.value(depth + 1)?);
            self.skip()?;
            match self.peek()? {
                ',' => self.i += 1,
                ']' => {
                    self.i += 1;
                    return Some(Value::Array(a));
                }
                _ => return None,
            }
        }
    }

    fn value(&mut self, depth: usize) -> Option<Value> {
        if depth >= DEPTH {
            return None;
        }
        self.skip()?;
        match self.peek()? {
            '{' => self.object(depth),
            '[' => self.array(depth),
            '"' => self.string().map(Value::String),
            't' => self.word("true"),
            'f' => self.word("false"),
            'n' => self.word("null"),
            '-' | '0'..='9' => self.number(),
            _ => None,
        }
    }

    /// Цифры; без ведущих нулей, если `leading` ложно (`ReadInt`).
    fn int(&mut self, leading: bool) -> Option<()> {
        let start = self.i;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.i += 1;
        }
        let n = self.i - start;
        (n > 0 && (leading || n == 1 || self.c[start] != '0')).then_some(())
    }

    /// `ParseNumberToken`: `-?int(.int)?([eE][+-]?int)?`; бесконечность — ошибка (`isinf`).
    fn number(&mut self) -> Option<Value> {
        let start = self.i;
        if self.peek() == Some('-') {
            self.i += 1;
        }
        self.int(false)?;
        if self.peek() == Some('.') {
            self.i += 1;
            self.int(true)?;
        }
        if matches!(self.peek(), Some('e' | 'E')) {
            self.i += 1;
            if matches!(self.peek(), Some('+' | '-')) {
                self.i += 1;
            }
            self.int(true)?;
        }
        let t: String = self.c[start..self.i].iter().collect();
        t.parse::<f64>().ok().filter(|v| v.is_finite()).map(|_| Value::Other)
    }

    fn string(&mut self) -> Option<String> {
        if self.peek()? != '"' {
            return None;
        }
        self.i += 1;
        let mut out = String::new();
        loop {
            let ch = self.peek()?;
            self.i += 1;
            match ch {
                '"' => return Some(out),
                '\\' => {
                    let e = self.peek()?;
                    self.i += 1;
                    match e {
                        '"' | '\\' | '/' => out.push(e),
                        'b' => out.push('\u{8}'),
                        'f' => out.push('\u{c}'),
                        'v' => out.push('\u{b}'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'u' => out.push(self.unit()?),
                        _ => return None,
                    }
                }
                c if (c as u32) < 0x20 => return None,
                c => out.push(c),
            }
        }
    }

    /// `\uXXXX`; пара суррогатов — один знак, одиночный суррогат — ошибка (строгий UTF-8,
    /// `kUnsupportedEncoding`).
    fn unit(&mut self) -> Option<char> {
        let hi = self.hex4()?;
        match hi {
            0xD800..=0xDBFF => {
                if self.peek() != Some('\\') || self.c.get(self.i + 1) != Some(&'u') {
                    return None;
                }
                self.i += 2;
                let lo = self.hex4()?;
                if !(0xDC00..=0xDFFF).contains(&lo) {
                    return None;
                }
                char::from_u32(0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00))
            }
            0xDC00..=0xDFFF => None,
            _ => char::from_u32(hi),
        }
    }

    /// Ровно четыре шестнадцатеричные цифры (`ReadHexDigits`).
    fn hex4(&mut self) -> Option<u32> {
        let mut v = 0;
        for k in 0..4 {
            v = (v << 4) | self.c.get(self.i + k)?.to_digit(16)?;
        }
        self.i += 4;
        Some(v)
    }
}

// ---- Выбор значка (`ManifestIconSelector::FindBestMatchingIcon`) ----

struct Params {
    ideal: i64,
    min: i64,
    max: i64,
    /// Только png, svg, webp (`limited_image_types_for_installable_icon`).
    limited: bool,
}

impl Default for Params {
    fn default() -> Self {
        Params { ideal: 0, min: 0, max: i64::MAX, limited: false }
    }
}

/// `GetWellKnownMimeTypeFromFile` по расширению имени файла в пути (`ExtractFileName` — до `;`).
fn mime_by_extension(url: &Url) -> Option<&'static str> {
    let name = file_name(url);
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match ext.as_str() {
        "avif" => "image/avif",
        "gif" => "image/gif",
        "jpeg" | "jpg" | "jpe" | "jfif" | "pjpeg" | "pjp" => "image/jpeg",
        "png" => "image/png",
        "apng" => "image/apng",
        "svg" | "svgz" => "image/svg+xml",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "bmp" => "image/bmp",
        "xbm" => "image/x-xbitmap",
        "jxl" => "image/jxl",
        "tif" | "tiff" => "image/tiff",
        _ => return None,
    })
}

/// `GURL::ExtractFileName`: последний сегмент пути без параметров после `;`.
fn file_name(url: &Url) -> &str {
    let seg = url.path().rsplit('/').next().unwrap_or("");
    seg.split(';').next().unwrap_or("")
}

/// `IsIconTypeSupported`.
fn type_supported(icon: &Icon, limited: bool) -> bool {
    let mime = if icon.kind.is_empty() {
        match mime_by_extension(&icon.src) {
            Some(m) => m.to_owned(),
            // Тип неизвестен: значок не годится (`allow_icons_with_unknown_type` ложно).
            None => return false,
        }
    } else {
        icon.kind.clone()
    };
    if limited {
        return matches!(mime.as_str(), "image/png" | "image/svg+xml" | "image/webp");
    }
    // `IsSupportedImageMimeType` (без регистра) или не-растровый `image/*` (`image/svg+xml`).
    let m = mime.to_ascii_lowercase();
    matches!(
        m.as_str(),
        "image/jpeg"
            | "image/pjpeg"
            | "image/jpg"
            | "image/webp"
            | "image/png"
            | "image/apng"
            | "image/gif"
            | "image/bmp"
            | "image/vnd.microsoft.icon"
            | "image/x-icon"
            | "image/x-xbitmap"
            | "image/x-png"
            | "image/avif"
    ) || mime == "image/svg+xml"
}

fn is_svg(icon: &Icon) -> bool {
    icon.kind == "image/svg+xml" || (icon.kind.is_empty() && file_name(&icon.src).to_ascii_lowercase().ends_with(".svg"))
}

/// Выбранный адрес значка; назначение — `any` (предпочтение `maskable` Chrome не включает);
/// SVG `any` — вторым приоритетом после точного растра.
fn select(icons: &[Icon], p: &Params) -> Option<Url> {
    let mut best_raster: Option<&Icon> = None;
    let mut best_svg: Option<&Icon> = None;
    let mut fallback: Option<&Icon> = None;
    let mut best_delta = i64::MIN;
    for icon in icons {
        if !icon.purposes.contains(&Purpose::Any) || !type_supported(icon, p.limited) {
            continue;
        }
        for &(w, h) in &icon.sizes {
            if w == 0 && h == 0 {
                if is_svg(icon) {
                    best_svg = Some(icon);
                } else {
                    fallback = Some(icon);
                }
                continue;
            }
            if w == 0 || h == 0 || h < p.min || w > p.max || h > p.max {
                continue;
            }
            // Только квадратные (`max_width_to_height_ratio` = 1).
            if w != h {
                continue;
            }
            let delta = h - p.ideal;
            if delta < 0 && best_delta > 0 {
                continue;
            }
            if best_delta == i64::MIN || (delta > 0 && best_delta < 0) || delta.abs() <= best_delta.abs() {
                best_delta = delta;
                best_raster = Some(icon);
            }
        }
    }
    if best_raster.is_some() && best_delta == 0 {
        return best_raster.map(|i| i.src.clone());
    }
    best_svg.or(fallback).or(best_raster).map(|i| i.src.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_at(text: &str) -> Option<Manifest> {
        parse(text, &Url::parse("https://a.test/m/manifest.json").unwrap(), &Url::parse("https://a.test/").unwrap())
    }

    fn choose(m: &str, p: &Params) -> Option<String> {
        select(&parse_at(m)?.icons, p).map(|u| u.to_string())
    }

    #[test]
    fn sizes() {
        assert_eq!(icon_sizes("192x192 512X512 any 0x5 3x 16x16x ab 48x48"), vec![(192, 192), (512, 512), (0, 0), (48, 48)]);
        assert_eq!(icon_sizes("ANY"), vec![(0, 0)]);
        assert_eq!(icon_sizes("anyx 32x32"), vec![(32, 32)]);
        assert!(icon_sizes("").is_empty());
    }

    fn ok(t: &str) -> bool {
        json(t).is_some()
    }

    #[test]
    fn comments() {
        assert!(ok("{\"a\":\"//x\"} // z\n/* y */"));
        assert!(!ok("/* open"));
        assert!(!ok("{\"a\":1,}"));
        assert!(ok("\"\\u0041\\ud83d\\ude00\""));
    }

    /// Blink `DecodeString`: одиночный суррогат — отказ (строгий UTF-8), без переполнения.
    #[test]
    fn surrogates() {
        for bad in [r#""\ud83dA""#, r#""\ud83d""#, r#""\ude00""#, r#""\ud83d\u0041""#, r#""\ud83d\ud83d""#, r#""\udbff\u0000""#] {
            assert!(!ok(bad), "{bad}");
        }
        assert!(ok(r#""\ud83d\ude00""#) && ok(r#""\udbff\udfff""#));
    }

    #[test]
    fn escapes() {
        assert!(ok(r#""\v\b\f\/\"\\""#));
        assert!(!ok(r#""\x41""#) && !ok(r#""\q""#));
        // Ровно четыре шестнадцатеричные цифры: ни знака, ни пробела, ни короткой записи.
        for bad in [r#""\u+123""#, r#""\u-123""#, r#""\u 123""#, r#""\u12""#, r#""\u12G4""#, r#""\u""#] {
            assert!(!ok(bad), "{bad}");
        }
        assert!(ok(r#""\u00e9\uABCD""#));
    }

    #[test]
    fn numbers() {
        for good in ["0", "-0", "10", "1.5", "1e5", "1E+5", "-1.5e-3", "0.0", "1.0e00"] {
            assert!(ok(good), "{good}");
        }
        for bad in ["01", "-01", "1.", ".5", "1e", "1e+", "-", "1e400", "-1e400", "+1", "1.e2", "0x10", "1 2"] {
            assert!(!ok(bad), "{bad}");
        }
    }

    /// `kMaxStackLimit` = 1000: значение на 1000-м уровне — ошибка; разбор на пределе стек не рушит.
    #[test]
    fn nesting() {
        let nest = |n: usize| format!("{}1{}", "[".repeat(n), "]".repeat(n));
        assert!(ok(&nest(999)));
        assert!(!ok(&nest(1000)));
        assert!(!ok(&nest(100_000)));
        let obj = |n: usize| format!("{}1{}", "{\"a\":".repeat(n), "}".repeat(n));
        assert!(ok(&obj(999)) && !ok(&obj(1000)));
        // На узком стеке потока (как у вспомогательных потоков) предел тоже не падает.
        std::thread::Builder::new().stack_size(1024 * 1024).spawn(move || assert!(!ok(&nest(5000)))).unwrap().join().unwrap();
    }

    #[test]
    fn broken_inputs_do_not_panic() {
        for t in [
            "", " ", "{", "}", "[", "]", "\"", "\"\\", "\"\\u", "\"\\ud800", "\"\\ud800\\", "\"\\ud800\\u", "\"\\ud800\\udc0",
            "{\"a\"", "{\"a\":", "{\"a\":1", "{1:2}", "[1,,2]", "[,]", "tru", "nul", "-", "1e", "/", "/*", "/**", "//", "{\"a\":/*}",
            "\u{feff}{}", "{\"a\":\"\u{0}\"}", "\\", "[\"\\ud83d\\ud83d\\ude00\"]",
        ] {
            let _ = json(t);
            let _ = parse(t, &Url::parse("https://a.test/m.json").unwrap(), &Url::parse("https://a.test/").unwrap());
        }
    }

    #[test]
    fn display_override_patterns() {
        let m = |d: &str| {
            let t = format!(r#"{{"name":"A","start_url":"/","display_override":{d},"icons":[{{"src":"i.png","sizes":"192x192"}}]}}"#);
            parse_at(&t).is_some_and(|m| installable(&m))
        };
        assert!(m(r#"["standalone"]"#));
        assert!(!m(r#"["browser","standalone"]"#));
        // Запись с шаблоном отброшена — решает следующая; без объектов-шаблонов — запись цела.
        assert!(!m(r#"[{"display":"standalone","url_patterns":[{"pathname":"/x"}]}]"#));
        assert!(m(r#"[{"display":"standalone","url_patterns":[]}]"#));
        assert!(m(r#"[{"display":"standalone","url_patterns":["/x"]}]"#));
        assert!(m(r#"[{"display":"browser","url_patterns":[{"pathname":"/x"}]},"standalone"]"#));
    }

    #[test]
    fn installability() {
        let ok = r#"{"name":"A","start_url":"/","display":"standalone","icons":[{"src":"i.png","sizes":"192x192"}]}"#;
        assert!(installable(&parse_at(ok).unwrap()));
        // Без `start_url`, имени, режима показа, значка ≥ 144 — не установляемый.
        for bad in [
            r#"{"name":"A","display":"standalone","icons":[{"src":"i.png","sizes":"192x192"}]}"#,
            r#"{"start_url":"/","display":"standalone","icons":[{"src":"i.png","sizes":"192x192"}]}"#,
            r#"{"name":"A","start_url":"/","icons":[{"src":"i.png","sizes":"192x192"}]}"#,
            r#"{"name":"A","start_url":"/","display":"browser","icons":[{"src":"i.png","sizes":"192x192"}]}"#,
            r#"{"name":"A","start_url":"/","display":"standalone","icons":[{"src":"i.png","sizes":"96x96"}]}"#,
            r#"{"name":"A","start_url":"https://b.test/","display":"standalone","icons":[{"src":"i.png","sizes":"192x192"}]}"#,
            r#"{"name":"  ","start_url":"/","display":"standalone","icons":[{"src":"i.png","sizes":"192x192"}]}"#,
            "[]",
            "{",
        ] {
            assert!(parse_at(bad).is_none_or(|m| !installable(&m)), "{bad}");
        }
        // `display_override` главнее `display`; комментарии допустимы; короткое имя годится.
        let o = r#"{/*c*/"short_name":"A","start_url":".","display":"browser","display_override":["fullscreen"],
            "icons":[{"src":"i.webp","sizes":"144x144"}]}"#;
        assert!(installable(&parse_at(o).unwrap()));
    }

    #[test]
    fn selection() {
        let p = Params { ideal: 144, min: 144, ..Params::default() };
        let icons = r#"{"icons":[{"src":"/a.png","sizes":"192x192 512x512"},{"src":"/b.png","sizes":"144x144"}]}"#;
        assert_eq!(choose(icons, &p).as_deref(), Some("https://a.test/b.png"));
        // Идеального нет: ближайший больший; база адресов — адрес манифеста.
        let rel = r#"{"icons":[{"src":"x/a.png","sizes":"512x512"},{"src":"y.png","sizes":"192x192"},{"src":"z.png","sizes":"100x100"}]}"#;
        assert_eq!(choose(rel, &p).as_deref(), Some("https://a.test/m/y.png"));
        // Тип по расширению; неизвестный тип без `type` — нет; `purpose` без `any` — нет; не квадрат — нет.
        let no = r#"{"icons":[{"src":"/a.xyz","sizes":"192x192"},{"src":"/b.png","sizes":"192x192","purpose":"maskable"},
            {"src":"/c.png","sizes":"192x144"},{"src":"/d.png","sizes":"192x192","type":"text/plain"}]}"#;
        assert_eq!(choose(no, &p), None);
        // `any`: SVG — вторым приоритетом, после точного растра.
        let any = r#"{"icons":[{"src":"/s.svg","sizes":"any"},{"src":"/r.png","sizes":"192x192"}]}"#;
        assert_eq!(choose(any, &p).as_deref(), Some("https://a.test/s.svg"));
        let exact = r#"{"icons":[{"src":"/s.svg","sizes":"any"},{"src":"/r.png","sizes":"144x144"}]}"#;
        assert_eq!(choose(exact, &p).as_deref(), Some("https://a.test/r.png"));
        // Неизвестные слова `purpose` — значок отброшен; пустой `src` — адрес манифеста.
        let junk = r#"{"icons":[{"src":"/a.png","sizes":"192x192","purpose":"zzz"},{"src":"","sizes":"192x192","type":"image/png"}]}"#;
        assert_eq!(choose(junk, &p).as_deref(), Some("https://a.test/m/manifest.json"));
    }
}
