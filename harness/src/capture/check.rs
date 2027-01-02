//! Сверка ворот `capture`: запись сервера против того, что отдал выход продукта. Истина — запись сервера, а сама она в
//! том, что послала страница, сверяется с константами сценария (`TEXTS`, `BIN`, `page_frame`).

use serde_json::Value;

use crate::collect::sha_hex;
use crate::show_score::Picture;

use super::truth::{CLOSE, End, Frame, Headers, Truth, path_of, reason};

/// Значение, которое выход мог и не дать; тогда — почему.
pub type Got<T> = Result<T, String>;
/// Размер как в записи: `-1` не отбрасывается, `None` — поля нет.
pub type Size = Got<Option<i64>>;

/// Запрос глазами выхода.
#[derive(Clone, Debug)]
pub struct Seen {
    pub id: Option<u64>,
    pub method: String,
    pub url: String,
    pub headers: Got<Headers>,
    pub body: Got<Vec<u8>>,
    pub status: Option<u16>,
    pub resp_headers: Got<Headers>,
    pub resp_body: Got<Vec<u8>>,
    pub frames: Got<Vec<Frame>>,
    /// Текст ошибки у незавершённого запроса.
    pub error: Option<String>,
    /// Размер ответа на проводе и после распаковки — у форматов, где он есть.
    pub encoded: Option<Size>,
    pub decoded: Option<Size>,
    /// Номер записи, перенаправившей сюда, — у форматов, где он есть.
    pub from: Option<Got<Option<u64>>>,
    /// Те же сведения из других мест того же выхода.
    pub also: Vec<Source>,
    /// Несовпадения, видные уже при разборе выхода.
    pub odd: Vec<Miss>,
}

/// Часть записи, которую выход отдаёт ещё раз — другим событием, списком или файлом. Каждая сверяется сама по
/// себе: верное значение в одном месте не прикрывает неверное в другом. `None` — здесь такого поля не бывает.
#[derive(Clone, Debug, Default)]
pub struct Source {
    pub name: &'static str,
    /// Метод и адрес.
    pub who: Option<Got<(String, String)>>,
    /// Предварительные заголовки CDP: чего в них ещё нет — `Rules::late`.
    pub headers: Option<Got<Headers>>,
    pub body: Option<Got<Vec<u8>>>,
    pub status: Option<Option<u16>>,
    pub resp_headers: Option<Got<Headers>>,
    pub resp_body: Option<Got<Vec<u8>>>,
    pub failed: Option<Option<String>>,
}

impl Seen {
    pub fn new(method: &str, url: &str, why: &str) -> Seen {
        let no = || why.to_string();
        Seen {
            id: None,
            method: method.into(),
            url: url.into(),
            headers: Err(no()),
            body: Err(no()),
            status: None,
            resp_headers: Err(no()),
            resp_body: Err(no()),
            frames: Err(no()),
            error: None,
            encoded: None,
            decoded: None,
            from: None,
            also: Vec::new(),
            odd: Vec::new(),
        }
    }
}

/// Что формат выхода способен передать. Только свойства формата, а не недоделки продукта.
#[derive(Clone, Copy)]
pub struct Rules {
    /// Заголовки — список: сверяются порядок, регистр и повторы. Иначе это объект JSON (CDP): порядка в нём нет,
    /// повторы Chrome склеивает переводом строки.
    pub listed: bool,
    /// Размер на проводе включает строку статуса и заголовки (`encodedDataLength` у CDP).
    pub head_in_size: bool,
    /// Запросы, у которых Chrome при `head_in_size` считает одну голову ответа, без тела.
    pub head_only: &'static [(&'static str, &'static str)],
    /// Чем формат, кроме нуля, вправе ответить о размере, когда тела не было (сокет, прерванный запрос).
    pub no_size: &'static [Option<i64>],
    /// Запросы, которых Chrome в этом выходе не показывает: сервер их обязан получить, в N они не входят.
    pub hidden: &'static [(&'static str, &'static str)],
    /// Путь и имя (строчными): заголовок есть на проводе, но в предварительных его у Chrome нет.
    pub late: fn(&str, &str) -> bool,
    /// Формат вправе записать кадр закрытия веб-сокета (opcode 8).
    pub closing: bool,
}

/// Какие из `hidden` в выходе всё-таки есть.
pub fn shown(seen: &[Seen], hidden: &[(&str, &str)]) -> Vec<String> {
    hidden
        .iter()
        .filter(|h| {
            seen.iter()
                .any(|s| s.method == h.0 && path_of(&s.url) == h.1)
        })
        .map(|h| format!("{} {}", h.0, h.1))
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Miss {
    pub field: String,
    pub want: String,
    pub got: String,
}

pub fn miss(field: &str, want: impl Into<String>, got: impl Into<String>) -> Miss {
    Miss {
        field: field.into(),
        want: want.into(),
        got: got.into(),
    }
}

/// Одна проверка выхода: запрос, запись консоли или прочее. Совпала — `misses` пуст.
#[derive(Clone, Debug)]
pub struct Item {
    pub group: &'static str,
    pub what: String,
    pub misses: Vec<Miss>,
}

impl Item {
    pub fn new(group: &'static str, what: impl Into<String>, misses: Vec<Miss>) -> Item {
        Item {
            group,
            what: what.into(),
            misses,
        }
    }
    pub fn ok(&self) -> bool {
        self.misses.is_empty()
    }
    /// Проверка одним сравнением.
    pub fn eq(group: &'static str, what: &str, want: &str, got: Got<String>) -> Item {
        let m = match got {
            Ok(g) if g == want => vec![],
            Ok(g) => vec![miss("значение", short(want), short(&g))],
            Err(e) => vec![miss("значение", short(want), e)],
        };
        Item::new(group, what, m)
    }
}

pub const NET: &str = "запросы";
pub const CONSOLE: &str = "консоль";
pub const OTHER: &str = "прочее";

pub fn short(s: &str) -> String {
    let t: String = s.chars().take(100).collect();
    if t.len() < s.len() {
        format!("{t}…")
    } else {
        t
    }
}

fn hash(b: &[u8]) -> String {
    if b.is_empty() {
        "пусто".into()
    } else {
        format!("{} Б sha256 {}", b.len(), &sha_hex(b)[..12])
    }
}

fn bytes(field: &str, want: &[u8], got: &Got<Vec<u8>>) -> Option<Miss> {
    match got {
        Ok(g) if g == want => None,
        Ok(g) => Some(miss(field, hash(want), hash(g))),
        // тела не было — и отдавать нечего
        Err(_) if want.is_empty() => None,
        Err(e) => Some(miss(field, hash(want), e.clone())),
    }
}

/// Объект JSON вместо списка: имена без регистра, повторы через `by`.
fn folded(h: &Headers, by: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for (n, v) in h {
        let n = n.to_ascii_lowercase();
        match out.iter_mut().find(|x| x.0 == n) {
            Some(x) => {
                x.1.push_str(by);
                x.1.push_str(v);
            }
            None => out.push((n, v.clone())),
        }
    }
    out.sort();
    out
}

fn headers(field: &str, want: &Headers, got: &Got<Headers>, listed: bool) -> Vec<Miss> {
    let got = match got {
        Ok(g) => g,
        Err(e) => return vec![miss(field, format!("{} шт.", want.len()), e.clone())],
    };
    let (w, g) = if listed {
        (want.clone(), got.clone())
    } else {
        (folded(want, "\n"), folded(got, "\n"))
    };
    if w == g {
        return Vec::new();
    }
    let line = |h: &(String, String)| short(&format!("{}: {}", h.0, h.1));
    let mut left = g.clone();
    let mut out = Vec::new();
    for h in &w {
        if let Some(i) = left.iter().position(|x| x == h) {
            left.remove(i);
        } else if let Some(i) = left.iter().position(|x| x.0 == h.0) {
            out.push(miss(field, line(h), line(&left.remove(i))));
        } else {
            out.push(miss(field, line(h), "нет заголовка"));
        }
    }
    out.extend(left.iter().map(|h| miss(field, "нет заголовка", line(h))));
    if out.is_empty() {
        let names = |v: &Headers| {
            v.iter()
                .map(|h| h.0.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        out.push(miss(&format!("{field}: порядок"), names(&w), names(&g)));
    }
    out
}

/// Кадры, которых ждём от выхода. Кадр закрытия в журнале не обязателен, но записанный — после сообщений, сперва от
/// страницы, потом ответ сервера (он возвращает те же данные), и с теми же данными, что видел сервер.
fn expected_frames(t: &Truth, got: usize, r: Rules) -> Vec<Frame> {
    let mut want = t.frames.clone();
    if let Some(data) = t.close.as_ref().filter(|_| r.closing) {
        let extra = got.saturating_sub(want.len()).min(2);
        want.extend([true, false].into_iter().take(extra).map(|sent| Frame {
            sent,
            kind: CLOSE.into(),
            data: data.clone(),
        }));
    }
    want
}

fn frames(want: &[Frame], got: &Got<Vec<Frame>>) -> Vec<Miss> {
    let got = match got {
        Ok(g) => g,
        Err(e) => return vec![miss("кадры", format!("{} шт.", want.len()), e.clone())],
    };
    let show = |f: Option<&Frame>| {
        f.map_or("нет кадра".into(), |f| {
            format!(
                "{} {} {}",
                if f.sent { "→" } else { "←" },
                f.kind,
                hash(&f.data)
            )
        })
    };
    (0..want.len().max(got.len()))
        .filter(|&i| want.get(i) != got.get(i))
        .map(|i| {
            miss(
                &format!("кадр {}", i + 1),
                show(want.get(i)),
                show(got.get(i)),
            )
        })
        .collect()
}

fn status(want: Option<u16>, got: Option<u16>) -> Option<Miss> {
    let show = |x: Option<u16>| x.map_or("нет".to_string(), |x| x.to_string());
    (want != got).then(|| miss("статус", show(want), show(got)))
}

/// Ошибка: у прерванного страницей — `net::ERR_ABORTED`, у остальных её нет.
fn failure(t: &Truth, got: Option<&str>) -> Option<Miss> {
    let want = t.end == End::Aborted || t.gone;
    let ok = got.map_or(!want, |e| want && e.contains("ERR_ABORTED"));
    let show = if want { "net::ERR_ABORTED" } else { "нет" };
    (!ok).then(|| miss("ошибка", show, got.map_or("нет".into(), short)))
}

fn source(t: &Truth, s: &Source, r: Rules) -> Vec<Miss> {
    let mut m = Vec::new();
    match &s.who {
        Some(Ok(w)) if w.0 == t.method && w.1 == t.url => {}
        Some(w) => m.push(miss(
            "метод и адрес",
            format!("{} {}", t.method, short(&t.url)),
            w.as_ref()
                .map_or_else(Clone::clone, |w| format!("{} {}", w.0, short(&w.1))),
        )),
        None => {}
    }
    if let Some(h) = &s.headers {
        let mut want = t.headers.clone();
        want.retain(|h| !(r.late)(t.path(), &h.0.to_ascii_lowercase()));
        m.extend(headers("заголовки запроса", &want, h, false));
    }
    if let Some(b) = &s.body {
        m.extend(bytes("тело запроса", &t.body, b));
    }
    if let Some(got) = s.status {
        m.extend(status(t.status, got));
    }
    if let Some(h) = s.resp_headers.as_ref().filter(|_| t.status.is_some()) {
        // в этих событиях Chrome склеивает повторы запятой и не показывает Set-Cookie
        let mut want = folded(&t.resp_headers, ", ");
        want.retain(|h| h.0 != "set-cookie");
        m.extend(headers("заголовки ответа", &want, h, false));
    }
    if let Some(b) = s.resp_body.as_ref().filter(|_| t.end == End::Done) {
        m.extend(bytes("тело ответа", &t.plain, b));
    }
    if let Some(e) = &s.failed {
        // `failed: true` без текста — тоже ответ: договор текста не требует
        let e = e
            .as_deref()
            .map(|e| if e == "true" { "ERR_ABORTED" } else { e });
        m.extend(failure(t, e));
    }
    for x in &mut m {
        x.field = format!("{}: {}", s.name, x.field);
    }
    m
}

fn one(t: &Truth, s: &Seen, r: Rules) -> Vec<Miss> {
    let mut m = headers("заголовки запроса", &t.headers, &s.headers, r.listed);
    m.extend(bytes("тело запроса", &t.body, &s.body));
    m.extend(status(t.status, s.status));
    m.extend(failure(t, s.error.as_deref()));
    if t.status.is_some() {
        m.extend(headers(
            "заголовки ответа",
            &t.resp_headers,
            &s.resp_headers,
            r.listed,
        ));
    }
    if t.end == End::Done {
        m.extend(bytes("тело ответа", &t.plain, &s.resp_body));
    }
    if t.end != End::Open {
        let nothing = t.end != End::Done && t.wire.is_empty();
        let head = if r.head_in_size { t.head_len } else { 0 };
        let body = if r.head_only.contains(&(t.method.as_str(), t.path())) {
            0
        } else {
            t.wire.len()
        };
        for (field, want, got) in [
            ("размер на проводе", (head + body) as i64, &s.encoded),
            ("размер тела", t.plain.len() as i64, &s.decoded),
        ] {
            let got = match got {
                None => continue,
                Some(Ok(n)) if *n == Some(want) || nothing && r.no_size.contains(n) => continue,
                Some(Ok(n)) => n.map_or("нет поля".into(), |n| n.to_string()),
                Some(Err(e)) => e.clone(),
            };
            m.push(miss(field, want.to_string(), got));
        }
    }
    match t.end {
        End::Frames => {
            let n = s.frames.as_ref().map_or(0, Vec::len);
            m.extend(frames(&expected_frames(t, n, r), &s.frames));
        }
        End::Open => m.push(miss("сервер", "обмен закончен", "обмен не закончен")),
        End::Done | End::Aborted => {
            if let Some(f) = s.frames.as_ref().ok().filter(|f| !f.is_empty()) {
                m.push(miss(
                    "кадры",
                    "нет: обычный запрос",
                    format!("{} шт.", f.len()),
                ));
            }
        }
    }
    for x in &s.also {
        m.extend(source(t, x, r));
    }
    m.extend(s.odd.iter().cloned());
    m
}

/// Кадров веб-сокета в каждую сторону и сообщений потока событий.
const SOCKET: usize = 10;
const EVENTS: usize = 4;

/// Тела, которые обязана послать страница: шаг, путь, тело. Те же строки в `harness/pages/capture` сверяет тест
/// `constants_are_what_the_page_sends`.
const TEXTS: &[(&str, &str, &str)] = &[
    ("frame", "/frame-data", "from-frame"),
    ("echo", "/echo", r#"{"q":"тело","n":42}"#),
    ("r302", "/r302", "body-302"),
    ("r307", "/r307", "body-307"),
    ("r307", "/after307", "body-307"),
    ("worker", "/worker-data", "from-worker"),
    ("beacon", "/beacon-now", "now-beacon"),
    ("keepalive", "/keepalive-now", "now-keepalive"),
    ("beacon при уходе", "/beacon", "bye-beacon"),
    ("keepalive при уходе", "/keepalive", "bye-keepalive"),
];
/// Шаг `bin`: столько байт, байт k — `k & 255`.
const BIN: usize = 1024;

/// Кадр сокета номер `i` (с нуля), который обязана послать страница.
fn page_frame(i: usize) -> Frame {
    let (kind, data) = match i {
        8 => ("text", "д".repeat(35000).into_bytes()),
        _ if i.is_multiple_of(2) => ("text", format!("page-text-{i} ✓").into_bytes()),
        _ => {
            let n = if i == 9 { 300 } else { 16 };
            let data = (0..n).map(|k| 255 - ((k * 7 + i) & 255) as u8).collect();
            ("binary", data)
        }
    };
    Frame {
        sent: true,
        kind: kind.into(),
        data,
    }
}

/// Дошло ли до сервера то, что страница послала. Без этого потеря до отправки не видна: и сервер, и выход
/// согласно показали бы пустое тело. Не дошедший запрос краснит `requests`.
fn sent(truth: &[Truth]) -> Vec<Miss> {
    let mut m = Vec::new();
    for t in truth {
        let (step, want) = match TEXTS.iter().find(|x| x.1 == t.path()) {
            Some(x) => (x.0, x.2.as_bytes().to_vec()),
            None if t.path() == "/bin" => ("bin", (0..BIN).map(|k| k as u8).collect()),
            // остальное — без тела, в том числе GET после 302
            None => (t.path(), Vec::new()),
        };
        m.extend(bytes(
            &format!("шаг {step}: тело {} у сервера", t.path()),
            &want,
            &Ok(t.body.clone()),
        ));
        if t.path() == "/ws" {
            let want: Vec<Frame> = (0..SOCKET).map(page_frame).collect();
            let got = t.frames.iter().filter(|f| f.sent).cloned().collect();
            m.extend(frames(&want, &Ok(got)).into_iter().map(|x| Miss {
                field: format!("шаг ws: {} от страницы у сервера", x.field),
                ..x
            }));
        }
    }
    m
}

/// Всё ли сценарий послал и проделал с сокетом и потоком событий: по записи сервера, до сверки с выходом.
pub fn streams(truth: &[Truth]) -> Item {
    let mut m = sent(truth);
    let find = |p: &str| truth.iter().find(|t| t.path() == p);
    match find("/ws") {
        None => m.push(miss("сокет", "запрос у сервера", "до сервера не дошёл")),
        Some(t) => {
            let n = t.frames.iter().filter(|f| !f.sent).count();
            if n != SOCKET {
                m.push(miss("кадров от сервера", SOCKET.to_string(), n.to_string()));
            }
            let code = t.close.as_ref().and_then(|c| c.first_chunk::<2>()).map(|c| u16::from_be_bytes(*c));
            if code != Some(1000) {
                m.push(miss("код закрытия", "1000", format!("{code:?}")));
            }
        }
    }
    match find("/sse") {
        None => m.push(miss(
            "поток событий",
            "запрос у сервера",
            "до сервера не дошёл",
        )),
        Some(t) => {
            if t.frames.len() != EVENTS {
                m.push(miss(
                    "событий потока",
                    EVENTS.to_string(),
                    t.frames.len().to_string(),
                ));
            }
            if !t.gone {
                m.push(miss("поток событий", "закрыт страницей", "не закрыт"));
            }
        }
    }
    Item::new(OTHER, STREAMS, m)
}

pub const STREAMS: &str = "страница послала всё: тела, сокет, поток событий";

/// Что обязаны вернуть шаги сценария: размеры и статусы ответов — из записи сервера.
fn step_values(truth: &[Truth]) -> Vec<(&'static str, String)> {
    let find = |p: &str| truth.iter().find(|t| t.path() == p);
    let status = |p: &str| find(p).and_then(|t| t.status).unwrap_or(0);
    let chars = |p: &str| {
        find(p).map_or(0, |t| {
            String::from_utf8_lossy(&t.plain).encode_utf16().count()
        })
    };
    let text = |p: &str| format!("{}:{}", status(p), chars(p));
    let bytes = |p: &str| format!("{}:{}", status(p), find(p).map_or(0, |t| t.plain.len()));
    vec![
        ("xhr", text("/xhr")),
        ("echo", text("/echo")),
        ("missing", text("/missing")),
        ("unread", status("/unread").to_string()),
        ("bin", bytes("/bin")),
        ("gzip", text("/gzip")),
        ("br", text("/br")),
        ("zstd", text("/zstd")),
        ("r302", text("/after302")),
        ("r307", text("/after307")),
        ("worker", format!("w:{}", chars("/worker-data"))),
        ("ws", format!("{SOCKET}:1000")),
        ("sse", EVENTS.to_string()),
        ("abort", "AbortError".into()),
        ("beacon", "true".into()),
        ("keepalive", status("/keepalive-now").to_string()),
        ("big", bytes("/big")),
    ]
}

/// Шаги сценария глазами страницы: `done` — значение `window.__done`, строка JSON.
pub fn steps(truth: &[Truth], done: Got<Value>) -> Item {
    let m = match done.and_then(|v| {
        let v = v.as_str().map_or(v.clone(), |s| {
            serde_json::from_str(s).unwrap_or(Value::Null)
        });
        v.as_object()
            .cloned()
            .ok_or("страница не вернула шаги".into())
    }) {
        Err(e) => vec![miss("шаги", "все", e)],
        Ok(mut got) => {
            let mut m = Vec::new();
            for (name, want) in step_values(truth) {
                let g = match got.remove(name) {
                    None => "шага нет".into(),
                    Some(Value::String(s)) => s,
                    Some(v) => v.to_string(),
                };
                if g != want {
                    m.push(miss(&format!("шаг {name}"), want, short(&g)));
                }
            }
            m.extend(
                got.iter()
                    .map(|(k, v)| miss(&format!("шаг {k}"), "нет", short(&v.to_string()))),
            );
            m
        }
    };
    Item::new(OTHER, "сценарий страницы дошёл до конца", m)
}

/// Высота `world.html` в пикселях CSS и цвет полосы, которой страница кончается.
pub const WORLD_HEIGHT: usize = 3333;
const MARK: [u8; 3] = [0x0a, 0x7d, 0x3c];
const MARK_HEIGHT: f64 = 33.0;
pub const SHOT: &str = "полный снимок: высота и низ страницы";

/// Полный снимок `world.html`: `size` — «scrollHeight,devicePixelRatio» от страницы. Высота сверяется с известной,
/// а не с той, что назвал продукт; внизу — полоса цвета `MARK`, над ней его нет: пустой или залитый снимок не пройдёт.
pub fn shot(size: Got<String>, png: Got<Vec<u8>>) -> Item {
    let mut m = Vec::new();
    let mut ratio = None;
    match &size {
        Err(e) => m.push(miss("scrollHeight", WORLD_HEIGHT.to_string(), e.clone())),
        Ok(s) => {
            let (h, d) = s
                .trim()
                .trim_matches('"')
                .split_once(',')
                .unwrap_or((s, ""));
            if h != WORLD_HEIGHT.to_string() {
                m.push(miss("scrollHeight", WORLD_HEIGHT.to_string(), short(h)));
            }
            ratio = d.parse::<f64>().ok().filter(|d| *d > 0.0);
            if ratio.is_none() {
                m.push(miss("devicePixelRatio", "число", short(d)));
            }
        }
    }
    match (png.and_then(|b| Picture::decode(&b)), ratio) {
        (Err(e), _) => m.push(miss("снимок", "PNG", e)),
        (Ok(p), Some(d)) => {
            let want = (WORLD_HEIGHT as f64 * d).round() as usize;
            if p.h != want {
                m.push(miss("высота снимка", want.to_string(), p.h.to_string()));
            }
            let row = |y: usize| p.rgb.get(y * p.w..(y + 1) * p.w).unwrap_or_default();
            let show = |r: &[[u8; 3]]| {
                r.iter()
                    .find(|c| **c != MARK)
                    .map_or("цвет метки".into(), |c| format!("{c:?}"))
            };
            let last = row(p.h.saturating_sub(1));
            if last.is_empty() || last.iter().any(|c| *c != MARK) {
                m.push(miss("низ снимка", format!("{MARK:?}"), show(last)));
            }
            let above = row(p.h.saturating_sub((MARK_HEIGHT * d).ceil() as usize + 2));
            if above.contains(&MARK) {
                m.push(miss("снимок над меткой", "фон страницы", "цвет метки"));
            }
        }
        (Ok(_), None) => {}
    }
    Item::new(OTHER, SHOT, m)
}

/// Запросы: каждая запись сервера ищется у выхода по методу и адресу, лишние записи выхода и не случившиеся
/// случаи сценария (`cases` — метод и путь) — тоже несовпадения. Каждый случай — ровно один запрос.
pub fn requests(truth: &[Truth], seen: &[Seen], cases: &[(&str, &str)], r: Rules) -> Vec<Item> {
    let mut left: Vec<&Seen> = seen.iter().collect();
    let mut pairs: Vec<Option<&Seen>> = Vec::new();
    let mut out = Vec::new();
    for (i, t) in truth.iter().enumerate() {
        let me = (t.method.as_str(), t.path());
        let again = truth[..i]
            .iter()
            .any(|p| (p.method.as_str(), p.path()) == me);
        let odd = if !cases.contains(&me) {
            Some(miss(
                "сценарий",
                "нет: страница такого не просила",
                "запрос у сервера",
            ))
        } else {
            again.then(|| miss("сценарий", "один запрос", "ещё один у сервера"))
        };
        let what = format!(
            "{} {}",
            t.method,
            t.url
                .split_once("://")
                .and_then(|x| x.1.split_once('/'))
                .map_or(String::new(), |x| format!("/{}", x.1))
        );
        let at = left
            .iter()
            .position(|s| s.method == t.method && s.url == t.url);
        let s = at.map(|i| left.remove(i));
        if r.hidden.contains(&me) {
            pairs.push(s);
            out.extend(odd.map(|m| Item::new(NET, what, vec![m])));
            continue;
        }
        let mut m = s.map_or_else(
            || vec![miss("запрос", "есть", "нет в выходе")],
            |s| one(t, s, r),
        );
        m.extend(odd);
        // откуда перенаправлен: последняя прошлая запись, чей Location ведёт сюда
        if let Some(from) = s.and_then(|s| s.from.as_ref()) {
            let src = truth.iter().take(pairs.len()).rposition(|p| {
                matches!(p.status, Some(300..=399))
                    && p.resp_headers
                        .iter()
                        .any(|h| h.0 == "Location" && t.url.ends_with(&h.1))
            });
            let want = src.and_then(|i| pairs[i]).and_then(|s| s.id);
            match from {
                Ok(got) if *got == want => {}
                Ok(got) => m.push(miss(
                    "redirectFrom",
                    format!("{want:?}"),
                    format!("{got:?}"),
                )),
                Err(e) => m.push(miss("redirectFrom", format!("{want:?}"), e.clone())),
            }
        }
        pairs.push(s);
        out.push(Item::new(NET, what, m));
    }
    for (method, path) in cases {
        if !truth
            .iter()
            .any(|t| t.method == *method && t.path() == *path)
        {
            out.push(Item::new(
                NET,
                format!("{method} {path}"),
                vec![miss("сценарий", "запрос у сервера", "до сервера не дошёл")],
            ));
        }
    }
    for s in left {
        // у data:, blob: и about: сервера нет
        if !["data:", "blob:", "about:"]
            .iter()
            .any(|p| s.url.starts_with(p))
        {
            out.push(Item::new(
                NET,
                format!("{} {}", s.method, short(&s.url)),
                vec![miss(
                    "запрос",
                    "нет: сервер его не получал",
                    "лишний в выходе",
                )],
            ));
        }
    }
    out
}

/// Вызов консоли или исключение, каким он обязан быть: берётся из текста самой страницы.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    pub kind: String,
    /// Текст целиком, как у Chrome; `#` — число, которое каждый раз своё (`console.time`).
    pub text: String,
    /// С единицы.
    pub line: u64,
    pub column: u64,
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub kind: String,
    pub text: String,
    pub url: Got<String>,
    pub line: Got<u64>,
    pub column: Option<Got<u64>>,
    /// Кадры стека: адрес, строка, столбец.
    pub stack: Got<Vec<(String, u64, u64)>>,
}

impl Call {
    /// Исключение или отклонённый промис.
    pub fn thrown(&self) -> bool {
        self.kind == "exception" || self.kind == "unhandledrejection"
    }
}

/// Ожидания из пометок `//@ вид текст` в исходнике.
pub fn expected(source: &str) -> Vec<Call> {
    source
        .lines()
        .enumerate()
        .filter_map(|(i, l)| {
            let (code, mark) = l.split_once(" //@ ")?;
            let (kind, text) = mark.split_once(' ').unwrap_or((mark, ""));
            // место вызова — имя метода после точки, место исключения — создание ошибки
            let column = code
                .find("console.")
                .map(|c| c + 9)
                .or(code.find("new Error").map(|c| c + 1))?;
            Some(Call {
                kind: kind.into(),
                text: text.into(),
                line: i as u64 + 1,
                column: column as u64,
            })
        })
        .collect()
}

/// Текст на равенство; `#` в ожидании — одно число.
fn text_ok(want: &str, got: &str) -> bool {
    match want.split_once('#') {
        None => want == got,
        Some((a, b)) => got
            .strip_prefix(a)
            .and_then(|g| g.strip_suffix(b))
            .is_some_and(|n| {
                n.starts_with(|c: char| c.is_ascii_digit()) && n.parse::<f64>().is_ok()
            }),
    }
}

/// Подходит ли вид записи. `exact` — CDP, где у каждого метода своё имя; в остальных выходах договор задаёт
/// только «level», поэтому годится и имя метода, и важность, с которой его показывает Chrome.
fn kind_ok(want: &str, got: &str, exact: bool) -> bool {
    let also: &[&str] = match want {
        _ if exact => &[],
        "warning" => &["warn"],
        "assert" => &["error"],
        "debug" => &["verbose"],
        "startGroup" => &["group", "log", "info"],
        "startGroupCollapsed" => &["groupCollapsed", "log", "info"],
        "endGroup" => &["groupEnd", "log", "info"],
        "trace" | "dir" | "table" | "count" | "timeEnd" => &["log", "info"],
        _ => &[],
    };
    want == got || also.contains(&got)
}

/// Запись, которую Chrome сам добавляет в консоль на ответ с ошибкой (`Log.entryAdded`): текст и адрес.
pub fn failed_loads(log: &[Truth]) -> Vec<(String, String)> {
    log.iter()
        .filter_map(|t| Some((t.status.filter(|s| *s >= 400)?, t)))
        .map(|(s, t)| failed_load(s, &t.url))
        .collect()
}

fn failed_load(status: u16, url: &str) -> (String, String) {
    let text = format!(
        "Failed to load resource: the server responded with a status of {status} ({})",
        reason(status)
    );
    (text, url.into())
}

/// То же, но запись о `missing` обязательна и тогда, когда запрос до сервера не дошёл: N от этого не зависит.
pub fn failed_loads_with(log: &[Truth], missing: &str) -> Vec<(String, String)> {
    let mut v = failed_loads(log);
    if !v.iter().any(|f| f.1 == missing) {
        v.push(failed_load(404, missing));
    }
    v
}

/// Консоль: каждый ожидаемый вызов есть, на своём месте и в своём порядке; на каждую неудачную загрузку — одна
/// запись; лишних записей нет.
pub fn console(want: &[Call], failed: &[(String, String)], got: &[Entry], url: &str, exact: bool) -> Vec<Item> {
    let mut used = vec![false; got.len()];
    let mut order = Vec::new();
    let mut out = Vec::new();
    for w in want {
        let place = (url.to_string(), w.line, w.column);
        // в CDP стек исключения — часть описания, по договору — отдельное поле
        let text = if exact && w.thrown() {
            format!("{}\n    at {url}:{}:{}", w.text, w.line, w.column)
        } else {
            w.text.clone()
        };
        let same = |i: usize| text_ok(&text, &got[i].text);
        let here = |i: usize| got[i].line == Ok(w.line);
        let at = (0..got.len())
            .filter(|&i| !used[i] && kind_ok(&w.kind, &got[i].kind, exact) && (same(i) || here(i)))
            .min_by_key(|&i| (!same(i), !here(i), i));
        let mut m = Vec::new();
        match at {
            None => m.push(miss("запись", "есть", "нет в выходе")),
            Some(i) => {
                used[i] = true;
                let g = &got[i];
                if !w.thrown() {
                    order.push(i);
                }
                if !same(i) {
                    m.push(miss("текст", short(&text), short(&g.text)));
                }
                if w.thrown() || w.kind == "error" {
                    match &g.stack {
                        Ok(s) if *s == [place.clone()] => {}
                        Ok(s) => {
                            m.push(miss("стек", format!("{place:?}"), short(&format!("{s:?}"))))
                        }
                        Err(e) => m.push(miss("стек", format!("{place:?}"), e.clone())),
                    }
                }
                match &g.line {
                    Ok(l) if *l == w.line => {}
                    Ok(l) => m.push(miss("строка", w.line.to_string(), l.to_string())),
                    Err(e) => m.push(miss("строка", w.line.to_string(), e.clone())),
                }
                match &g.column {
                    Some(Ok(c)) if *c != w.column => {
                        m.push(miss("столбец", w.column.to_string(), c.to_string()))
                    }
                    Some(Err(e)) => m.push(miss("столбец", w.column.to_string(), e.clone())),
                    _ => {}
                }
                match &g.url {
                    Ok(u) if u == url => {}
                    Ok(u) => m.push(miss("адрес", url, short(u))),
                    Err(e) => m.push(miss("адрес", url, e.clone())),
                }
            }
        }
        out.push(Item::new(
            CONSOLE,
            format!("{} {}:{}", w.kind, short(&w.text), w.line),
            m,
        ));
    }
    let sorted = order.windows(2).all(|p| p[0] < p[1]);
    let m = if sorted && !order.is_empty() {
        vec![]
    } else {
        vec![miss(
            "порядок",
            "как в исходнике",
            if order.is_empty() {
                "записей нет"
            } else {
                "другой"
            },
        )]
    };
    out.push(Item::new(CONSOLE, "порядок вызовов", m));
    for (text, from) in failed {
        let at = (0..got.len())
            .filter(|&i| !used[i] && got[i].text == *text)
            .min_by_key(|&i| got[i].url.as_ref() != Ok(from));
        let mut m = Vec::new();
        match at {
            None => m.push(miss("запись", "есть", "нет в выходе")),
            Some(i) => {
                used[i] = true;
                if got[i].kind != "error" {
                    m.push(miss("вид", "error", got[i].kind.clone()));
                }
                match &got[i].url {
                    Ok(u) if u == from => {}
                    Ok(u) => m.push(miss("адрес", from.clone(), short(u))),
                    Err(e) => m.push(miss("адрес", from.clone(), e.clone())),
                }
            }
        }
        out.push(Item::new(CONSOLE, format!("error {}", short(text)), m));
    }
    for (g, _) in got.iter().zip(&used).filter(|x| !x.1) {
        out.push(Item::new(
            CONSOLE,
            format!("{} {}", g.kind, short(&g.text)),
            vec![miss(
                "запись",
                "нет: страница такого не вызывала",
                "лишняя в выходе",
            )],
        ));
    }
    out
}

/// Проба незаметности: ключ → что увидела страница. `base` снят дважды: неустойчивый ключ — не доказательство.
pub fn stealth(base: [&[(String, String)]; 2], with: &[(String, String)]) -> Vec<Miss> {
    fn get<'a>(p: &'a [(String, String)], k: &str) -> Option<&'a str> {
        p.iter().find(|x| x.0 == k).map(|x| x.1.as_str())
    }
    if base[0].is_empty() {
        return vec![miss(
            "проба",
            "результат страницы",
            "без сбора страница его не прислала",
        )];
    }
    let mut keys: Vec<&str> = base[0].iter().chain(with).map(|x| x.0.as_str()).collect();
    keys.sort_unstable();
    keys.dedup();
    let mut out = Vec::new();
    for k in keys {
        let (a, b, c) = (get(base[0], k), get(base[1], k), get(with, k));
        if a != b {
            out.push(miss(
                k,
                "одинаково в двух прогонах без сбора",
                differ(a, b).1,
            ));
        } else if a != c {
            let d = differ(a, c);
            out.push(miss(k, d.0, d.1));
        }
    }
    out
}

/// Место первого расхождения, а не начало длинной строки.
fn differ(a: Option<&str>, b: Option<&str>) -> (String, String) {
    let (Some(a), Some(b)) = (a, b) else {
        return (a.map_or("нет".into(), short), b.map_or("нет".into(), short));
    };
    let same = a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count();
    let cut = |s: &str| short(&s.chars().skip(same.saturating_sub(20)).collect::<String>());
    (cut(a), cut(b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::truth::CON_JS;

    const LIST: Rules = Rules {
        listed: true,
        head_in_size: false,
        head_only: &[],
        no_size: &[],
        hidden: &[],
        late: |_, n| n == "host",
        closing: false,
    };
    const OBJ: Rules = Rules {
        listed: false,
        head_in_size: true,
        head_only: &[],
        no_size: &[],
        hidden: &[],
        late: |_, n| n == "host",
        closing: false,
    };
    const CASES: &[(&str, &str)] = &[
        ("GET", "/"),
        ("POST", "/r307"),
        ("POST", "/after307"),
        ("GET", "/hang"),
        ("GET", "/ws"),
    ];

    fn h(v: &[(&str, &str)]) -> Headers {
        v.iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    }

    fn truth() -> Vec<Truth> {
        let t = |method: &str,
                 path: &str,
                 body: &[u8],
                 status: Option<u16>,
                 resp: &[(&str, &str)],
                 plain: &[u8],
                 end| Truth {
            method: method.into(),
            url: format!("http://127.0.0.1:1{path}"),
            headers: h(&[("Host", "127.0.0.1:1"), ("Accept", "*/*"), ("X-Case", path)]),
            body: body.to_vec(),
            status,
            resp_headers: h(resp),
            head_len: 50,
            wire: plain.to_vec(),
            plain: plain.to_vec(),
            frames: vec![],
            gone: false,
            close: None,
            end,
        };
        let mut v = vec![
            t(
                "GET",
                "/",
                b"",
                Some(200),
                &[("Set-Cookie", "a=1"), ("Set-Cookie", "b=2"), ("X-Z", "1")],
                b"<p>\xff",
                End::Done,
            ),
            t(
                "POST",
                "/r307",
                b"q",
                Some(307),
                &[("Location", "/after307")],
                b"",
                End::Done,
            ),
            t("POST", "/after307", b"q", Some(200), &[], b"ok", End::Done),
            t("GET", "/hang", b"", None, &[], b"", End::Aborted),
            t(
                "GET",
                "/ws",
                b"",
                Some(101),
                &[("Upgrade", "websocket")],
                b"",
                End::Frames,
            ),
        ];
        v[4].frames = vec![
            Frame {
                sent: true,
                kind: "text".into(),
                data: b"hi".to_vec(),
            },
            Frame {
                sent: false,
                kind: "binary".into(),
                data: vec![0, 1],
            },
        ];
        v
    }

    fn seen(r: Rules) -> Vec<Seen> {
        let mut v: Vec<Seen> = truth()
            .into_iter()
            .zip(1..)
            .map(|(t, id)| Seen {
                id: Some(id),
                error: (t.end == End::Aborted).then(|| "net::ERR_ABORTED".into()),
                encoded: (t.end == End::Done).then_some(Ok(Some(
                    (t.wire.len() + if r.head_in_size { t.head_len } else { 0 }) as i64,
                ))),
                decoded: (t.end == End::Done).then_some(Ok(Some(t.plain.len() as i64))),
                from: Some(Ok((id == 3).then_some(2))),
                method: t.method,
                url: t.url,
                headers: Ok(t.headers),
                body: Ok(t.body),
                status: t.status,
                resp_headers: Ok(t.resp_headers),
                resp_body: Ok(t.plain),
                frames: Ok(t.frames),
                also: vec![],
                odd: vec![],
            })
            .collect();
        v[0].body = Err("нет postData".into());
        v
    }

    /// Поля несовпадений после порчи одного выхода.
    fn after(r: Rules, spoil: impl FnOnce(&mut Vec<Seen>)) -> Vec<String> {
        let mut s = seen(r);
        spoil(&mut s);
        requests(&truth(), &s, CASES, r)
            .into_iter()
            .flat_map(|i| i.misses)
            .map(|m| m.field)
            .collect()
    }

    #[test]
    fn faithful_output_is_green() {
        for r in [LIST, OBJ] {
            assert_eq!(after(r, |_| {}), Vec::<String>::new());
        }
        assert_eq!(
            requests(&truth(), &seen(LIST), CASES, LIST).len(),
            5,
            "N — все записи сервера"
        );
    }

    #[test]
    fn spoiled_bodies_are_red() {
        assert_eq!(
            after(LIST, |s| s[0].resp_body.as_mut().unwrap()[3] ^= 1),
            ["тело ответа"]
        );
        assert_eq!(
            after(LIST, |s| s[1].body.as_mut().unwrap()[0] ^= 1),
            ["тело запроса"]
        );
        assert_eq!(
            after(LIST, |s| s[1].body = Err("нет".into())),
            ["тело запроса"]
        );
        assert_eq!(
            after(LIST, |s| s[2].resp_body = Err("усечено".into())),
            ["тело ответа"]
        );
        assert_eq!(
            after(LIST, |s| s[3].resp_body = Ok(b"x".to_vec())),
            Vec::<String>::new(),
            "у отменённого сервер тела не отдавал"
        );
        assert_eq!(
            after(OBJ, |s| s[2].encoded = Some(Ok(Some(2)))),
            ["размер на проводе"]
        );
        assert_eq!(
            after(LIST, |s| s[2].decoded = Some(Ok(Some(3)))),
            ["размер тела"]
        );
        assert_eq!(
            after(LIST, |s| s[4].frames.as_mut().unwrap()[1].data[0] = 9),
            ["кадр 2"]
        );
        assert_eq!(
            after(LIST, |s| s[4].frames.as_mut().unwrap()[0].sent = false),
            ["кадр 1"]
        );
        assert_eq!(
            after(LIST, |s| drop(s[4].frames.as_mut().unwrap().pop())),
            ["кадр 2"]
        );
    }

    #[test]
    fn spoiled_headers_are_red() {
        for r in [LIST, OBJ] {
            assert_eq!(
                after(r, |s| drop(s[0].headers.as_mut().unwrap().remove(1))),
                ["заголовки запроса"],
                "пропал"
            );
            assert_eq!(
                after(r, |s| drop(s[0].resp_headers.as_mut().unwrap().remove(1))),
                ["заголовки ответа"],
                "пропал повтор"
            );
            assert_eq!(
                after(r, |s| s[0]
                    .headers
                    .as_mut()
                    .unwrap()
                    .push(("X".into(), "1".into()))),
                ["заголовки запроса"],
                "лишний"
            );
            assert_eq!(
                after(r, |s| s[0].resp_headers.as_mut().unwrap()[2].1 = "2".into()),
                ["заголовки ответа"],
                "значение"
            );
        }
        let swap = |s: &mut Vec<Seen>| s[0].headers.as_mut().unwrap().swap(0, 1);
        assert_eq!(after(LIST, swap), ["заголовки запроса: порядок"]);
        assert_eq!(
            after(OBJ, swap),
            Vec::<String>::new(),
            "у объекта JSON порядка нет"
        );
        assert!(
            !after(LIST, |s| s[0].headers.as_mut().unwrap()[1].0 =
                "accept".into())
            .is_empty(),
            "регистр провода"
        );
    }

    #[test]
    fn missing_and_extra_requests_are_red() {
        assert_eq!(after(LIST, |s| drop(s.remove(0))), ["запрос"]);
        let twice = |s: &mut Vec<Seen>| s.push(s[0].clone());
        assert_eq!(after(LIST, twice), ["запрос"], "тот же запрос второй раз");
        assert_eq!(
            after(LIST, |s| s.push(Seen::new(
                "GET",
                "http://127.0.0.1:1/other",
                ""
            ))),
            ["запрос"]
        );
        assert_eq!(
            after(LIST, |s| s.push(Seen::new("GET", "data:,", ""))),
            Vec::<String>::new()
        );
        assert_eq!(
            after(LIST, |s| s[0].url.push_str("?x")),
            ["запрос", "запрос"],
            "чужой адрес — нет своего и лишний"
        );
        // случай, который до сервера не дошёл, — красное, а не меньшее N
        let items = requests(&truth()[1..], &seen(LIST)[1..], CASES, LIST);
        assert_eq!(
            (items.len(), items.iter().filter(|i| !i.ok()).count()),
            (5, 1)
        );
    }

    #[test]
    fn spoiled_outcome_is_red() {
        assert_eq!(after(LIST, |s| s[0].status = Some(304)), ["статус"]);
        assert_eq!(after(LIST, |s| s[3].error = None), ["ошибка"]);
        assert_eq!(
            after(LIST, |s| s[0].error = Some("net::ERR_FAILED".into())),
            ["ошибка"]
        );
        assert_eq!(
            after(LIST, |s| s[2].from = Some(Ok(None))),
            ["redirectFrom"]
        );
        assert_eq!(
            after(LIST, |s| s[0].from = Some(Ok(Some(9)))),
            ["redirectFrom"]
        );
    }

    fn entries(want: &[Call]) -> Vec<Entry> {
        want.iter()
            .map(|c| Entry {
                kind: c.kind.clone(),
                text: c.text.replace('#', "0.25"),
                url: Ok("u".into()),
                line: Ok(c.line),
                column: Some(Ok(c.column)),
                stack: Ok(vec![("u".into(), c.line, c.column)]),
            })
            .collect()
    }

    fn console_after(exact: bool, spoil: impl FnOnce(&mut Vec<Entry>)) -> Vec<String> {
        let want = expected(CON_JS);
        let mut got = entries(&want);
        for (g, w) in got.iter_mut().zip(&want).filter(|x| exact && x.1.thrown()) {
            g.text
                .push_str(&format!("\n    at u:{}:{}", w.line, w.column));
        }
        spoil(&mut got);
        console(&want, &[], &got, "u", exact)
            .into_iter()
            .flat_map(|i| i.misses)
            .map(|m| m.field)
            .collect()
    }

    #[test]
    fn console_expectations_come_from_the_source() {
        let want = expected(CON_JS);
        assert_eq!(
            want.iter()
                .filter(|c| c.kind == "exception" || c.kind == "unhandledrejection")
                .count(),
            2
        );
        assert!(
            want.iter().all(|c| !c.kind.is_empty()
                && (c.column == 9 || c.kind == "exception" || c.kind == "unhandledrejection")),
            "{want:?}"
        );
        assert_eq!(
            want[0],
            Call {
                kind: "log".into(),
                text: "c-log 1 true".into(),
                line: 2,
                column: 9
            }
        );
        // каждый вызов консоли в файле помечен, кроме console.time: он ничего не пишет
        let calls = CON_JS.lines().filter(|l| l.starts_with("console.")).count();
        assert_eq!(calls, want.len() - 2 + 1);
    }

    #[test]
    fn spoiled_console_is_red() {
        assert_eq!(console_after(true, |_| {}), Vec::<String>::new());
        assert_eq!(
            console_after(true, |g| g[4].line = Ok(7)),
            ["строка"],
            "сдвиг строки"
        );
        assert_eq!(
            console_after(true, |g| g.last_mut().unwrap().line = Ok(1)),
            ["строка"],
            "и у исключения"
        );
        assert_eq!(
            console_after(true, |g| g[4].column = Some(Ok(1))),
            ["столбец"]
        );
        assert_eq!(
            console_after(true, |g| g[4].url = Ok("other".into())),
            ["адрес"]
        );
        assert_eq!(console_after(true, |g| drop(g.remove(4))), ["запись"]);
        assert_eq!(
            console_after(true, |g| g.push(g[4].clone())),
            ["запись"],
            "лишняя"
        );
        assert_eq!(console_after(true, |g| g.swap(0, 1)), ["порядок"]);
        assert!(!console_after(true, |g| g.clear()).is_empty());
        let warn = |g: &mut Vec<Entry>| g[3].kind = "warn".into();
        assert_eq!(console_after(false, warn), Vec::<String>::new());
        assert_eq!(
            console_after(true, warn),
            ["запись", "запись"],
            "в CDP имя одно"
        );
        assert_eq!(
            console_after(false, |g| g[4].kind = "log".into()),
            ["запись", "запись"],
            "ошибка не выдаётся за log"
        );
    }

    #[test]
    fn console_text_is_compared_whole() {
        // подстроки «c-log» и прочих в испорченных текстах остаются
        for (i, bad) in [
            (0, "c-log"),
            (0, "c-log 1 true лишнее"),
            (7, "c-count: 2"),
            (8, "Array(1)"),
        ] {
            assert_eq!(
                console_after(true, |g| g[i].text = bad.into()),
                ["текст"],
                "{bad}"
            );
        }
        let time = |t: &str| {
            let t = t.to_string();
            console_after(true, |g| {
                let i = g.iter().position(|e| e.kind == "timeEnd").unwrap();
                g[i].text = t;
            })
        };
        assert_eq!(time("c-time: 12 ms"), Vec::<String>::new());
        for bad in ["c-time:  ms", "c-time: x ms", "c-time: 1", "c-time: NaN ms"] {
            assert_eq!(time(bad), ["текст"], "{bad}");
        }
        let last = |g: &mut Vec<Entry>| g.last_mut().unwrap().text = "Error: c-unhandled".into();
        assert_eq!(console_after(true, last), ["текст"]);
        assert_eq!(console_after(false, last), ["текст"]);
        assert_eq!(
            console_after(true, |g| g[4].stack = Err("нет".into())),
            ["стек"]
        );
        assert_eq!(
            console_after(false, |g| g.last_mut().unwrap().stack = Ok(vec![])),
            ["стек"]
        );
    }

    #[test]
    fn every_source_of_a_field_is_checked() {
        // основная запись верна: раньше она прикрывала любую порчу в остальных местах
        let with = |x: Source| after(OBJ, |s| s[1].also = vec![x]);
        let good = || Source {
            name: "и",
            who: Some(Ok(("POST".into(), "http://127.0.0.1:1/r307".into()))),
            headers: Some(Ok(h(&[("accept", "*/*"), ("x-case", "/r307")]))),
            body: Some(Ok(b"q".to_vec())),
            status: Some(Some(307)),
            resp_headers: Some(Ok(h(&[("location", "/after307")]))),
            resp_body: Some(Ok(vec![])),
            failed: Some(None),
        };
        assert_eq!(with(good()), Vec::<String>::new());
        type Spoil = fn(&mut Source);
        let bad: [(Spoil, &str); 8] = [
            (
                |s| s.who = Some(Ok(("GET".into(), "u".into()))),
                "метод и адрес",
            ),
            (|s| s.headers = Some(Err("нет".into())), "заголовки запроса"),
            (
                |s| {
                    let host = ("Host".to_string(), "127.0.0.1:1".to_string());
                    s.headers.as_mut().unwrap().as_mut().unwrap().push(host);
                },
                "заголовки запроса",
            ),
            (|s| s.body = Some(Err("нет".into())), "тело запроса"),
            (|s| s.status = Some(None), "статус"),
            (|s| s.resp_headers = Some(Ok(vec![])), "заголовки ответа"),
            (|s| s.resp_body = Some(Ok(vec![1])), "тело ответа"),
            (|s| s.failed = Some(Some("true".into())), "ошибка"),
        ];
        for (spoil, field) in bad {
            let mut x = good();
            spoil(&mut x);
            assert_eq!(with(x), [format!("и: {field}")]);
        }
        let hang = |f: Option<&str>| {
            let failed = Some(f.map(String::from));
            let x = Source {
                name: "и",
                failed,
                ..Source::default()
            };
            after(OBJ, |s| s[3].also = vec![x])
        };
        assert_eq!(hang(Some("true")), Vec::<String>::new());
        assert_eq!(hang(None), ["и: ошибка"]);
    }

    #[test]
    fn answer_event_joins_repeats_and_hides_cookies() {
        let with = |v: &[(&str, &str)]| {
            let x = Source {
                name: "и",
                resp_headers: Some(Ok(h(v))),
                ..Source::default()
            };
            let mut t = truth();
            t[0].resp_headers.push(("X-Z".into(), "2".into()));
            let mut s = seen(OBJ);
            s[0].resp_headers = Ok(t[0].resp_headers.clone());
            s[0].also = vec![x];
            requests(&t, &s, CASES, OBJ)
                .iter()
                .filter(|i| !i.ok())
                .count()
        };
        assert_eq!(with(&[("x-z", "1, 2")]), 0);
        assert_eq!(with(&[("x-z", "1\n2")]), 1);
        assert_eq!(with(&[("x-z", "1, 2"), ("set-cookie", "a=1")]), 1);
    }

    #[test]
    fn second_request_of_a_case_is_red_even_when_the_exit_shows_it() {
        let (mut t, mut s) = (truth(), seen(LIST));
        t.push(t[0].clone());
        s.push(s[0].clone());
        let fields = |t: &[Truth], s: &[Seen], r| -> Vec<String> {
            requests(t, s, CASES, r)
                .into_iter()
                .flat_map(|i| i.misses)
                .map(|m| m.field)
                .collect()
        };
        assert_eq!(fields(&t, &s, LIST), ["сценарий"]);
        // и запрос не из сценария, и второй скрытый
        t[5].url.push_str("favicon.ico");
        s[5].url.push_str("favicon.ico");
        assert_eq!(fields(&t, &s, LIST), ["сценарий"]);
        let r = Rules {
            hidden: &[("GET", "/hang")],
            ..LIST
        };
        t[5] = t[3].clone();
        s.pop();
        assert_eq!(fields(&t, &s, r), ["сценарий"]);
    }

    #[test]
    fn closing_frame_is_what_the_server_saw() {
        let close = |sent, data: &[u8]| Frame {
            sent,
            kind: CLOSE.into(),
            data: data.to_vec(),
        };
        let with = |r: Rules, saw: Option<&[u8]>, add: Vec<Frame>| {
            let mut t = truth();
            t[4].close = saw.map(<[u8]>::to_vec);
            let mut s = seen(r);
            s[4].frames.as_mut().unwrap().extend(add);
            requests(&t, &s, CASES, r)
                .into_iter()
                .flat_map(|i| i.misses)
                .map(|m| m.field)
                .collect::<Vec<_>>()
        };
        let journal = Rules {
            closing: true,
            ..LIST
        };
        let ok: &[u8] = &[3, 232];
        let (page, server) = (close(true, ok), close(false, ok));
        let green = |add| assert!(with(journal, Some(ok), add).is_empty());
        green(vec![]);
        green(vec![page.clone()]);
        green(vec![page.clone(), server.clone()]);
        assert!(with(journal, Some(&[]), vec![close(true, &[])]).is_empty());
        let mut ping = page.clone();
        ping.kind = "служебный кадр".into();
        let text = truth()[4].frames[0].clone();
        for (add, red) in [
            (vec![close(true, &[3, 233])], vec!["кадр 3"]),
            (vec![close(true, &[3, 232, 1])], vec!["кадр 3"]),
            (vec![close(true, &[])], vec!["кадр 3"]),
            (vec![server.clone()], vec!["кадр 3"]),
            (vec![server.clone(), page.clone()], vec!["кадр 3", "кадр 4"]),
            (vec![page.clone(), page.clone()], vec!["кадр 4"]),
            (vec![page.clone(), server.clone(), server.clone()], vec!["кадр 5"]),
            (vec![page.clone(), text], vec!["кадр 4"]),
            (vec![ping], vec!["кадр 3"]),
        ] {
            assert_eq!(with(journal, Some(ok), add), red);
        }
        // обрыв без закрытия и выход, где управляющих кадров не бывает
        assert_eq!(with(journal, None, vec![close(true, &[])]), ["кадр 3"]);
        assert_eq!(with(LIST, Some(ok), vec![page]), ["кадр 3"]);
    }

    #[test]
    fn failed_load_is_expected_once_with_its_address() {
        let mut t = truth();
        t[0].status = Some(404);
        let fails = failed_loads(&t);
        assert_eq!(fails.len(), 1);
        assert_eq!(failed_loads_with(&t, &t[0].url), fails);
        assert_eq!(failed_loads_with(&[], &t[0].url), fails, "запрос не дошёл");
        let want = expected(CON_JS);
        let entry = Entry {
            kind: "error".into(),
            text: "Failed to load resource: the server responded with a status of 404 (Not Found)".into(),
            url: Ok(t[0].url.clone()),
            line: Err("нет".into()),
            column: None,
            stack: Err("нет".into()),
        };
        let red = |add: Vec<Entry>| {
            let mut got = entries(&want);
            got.extend(add);
            console(&want, &fails, &got, "u", false)
                .into_iter()
                .flat_map(|i| i.misses)
                .map(|m| m.field)
                .collect::<Vec<_>>()
        };
        assert!(red(vec![entry.clone()]).is_empty());
        assert_eq!(red(vec![]), ["запись"]);
        assert_eq!(red(vec![entry.clone(), entry.clone()]), ["запись"]);
        let spoil = |f: fn(&mut Entry)| {
            let mut e = entry.clone();
            f(&mut e);
            red(vec![e])
        };
        assert_eq!(spoil(|e| e.url = Ok("http://127.0.0.1:1/other".into())), ["адрес"]);
        assert_eq!(spoil(|e| e.kind = "log".into()), ["вид"]);
        assert_eq!(spoil(|e| e.text = e.text.replace("404", "500")), ["запись", "запись"]);
    }

    #[test]
    fn frames_and_sizes_outside_their_place_are_red() {
        let f = truth()[4].frames.clone();
        assert_eq!(after(LIST, |s| s[0].frames = Ok(f)), ["кадры"]);
        assert_eq!(
            after(LIST, |s| s[4].error = Some("net::ERR_FAILED".into())),
            ["ошибка"]
        );
        assert_eq!(
            after(LIST, |s| s[4].encoded = Some(Ok(Some(5)))),
            ["размер на проводе"]
        );
        assert_eq!(
            after(LIST, |s| s[4].decoded = Some(Err("нет".into()))),
            ["размер тела"]
        );
    }

    #[test]
    fn unknown_size_is_allowed_only_without_a_body() {
        const HAR: Rules = Rules {
            no_size: &[Some(-1)],
            ..LIST
        };
        const RECORD: Rules = Rules {
            no_size: &[None],
            ..LIST
        };
        // 2 — тело было, 3 — прерванный, 4 — сокет
        let red = |r: Rules, i: usize, v: Option<i64>| {
            let a = after(r, |s| s[i].encoded = Some(Ok(v)));
            let b = after(r, |s| s[i].decoded = Some(Ok(v)));
            assert_eq!(a.is_empty(), b.is_empty(), "{i} {v:?}");
            !a.is_empty()
        };
        for i in [3, 4] {
            for (r, ok, bad) in [(HAR, Some(-1), None), (RECORD, None, Some(-1))] {
                assert!(!red(r, i, Some(0)));
                assert!(!red(r, i, ok));
                assert!(red(r, i, bad), "{i}: чужая форма {bad:?}");
                assert!(red(r, i, Some(5)));
                assert!(red(r, i, Some(-2)));
            }
        }
        for r in [HAR, RECORD] {
            assert!(!red(r, 2, Some(2)));
            assert!(red(r, 2, Some(-1)), "тело было");
            assert!(red(r, 2, Some(0)));
            assert!(red(r, 2, None));
        }
        // поток событий — не сокет: байты по проводу шли
        let (mut t, mut s) = (truth(), seen(HAR));
        (t[4].wire, t[4].plain) = (b"data: 1".to_vec(), b"data: 1".to_vec());
        let mut fields = |n| {
            s[4].encoded = Some(Ok(Some(n)));
            requests(&t, &s, CASES, HAR)
                .into_iter()
                .flat_map(|i| i.misses)
                .count()
        };
        assert_eq!((fields(7), fields(-1), fields(0)), (0, 1, 1));
    }

    /// Запись сервера со всем сценарием сокета и потока событий.
    fn streamed() -> Vec<Truth> {
        let mut t = truth();
        for (i, path) in [(1, "body-307"), (2, "body-307")] {
            t[i].body = path.into();
        }
        let f = t[4].frames[1].clone();
        t[4].frames = (0..10).flat_map(|i| [page_frame(i), f.clone()]).collect();
        t[4].close = Some(vec![3, 232]);
        let mut e = t[4].clone();
        (e.url, e.gone) = ("http://127.0.0.1:1/sse".into(), true);
        e.frames.truncate(4);
        t.push(e);
        t
    }

    #[test]
    fn short_socket_or_wrong_close_is_red() {
        let fields = |spoil: fn(&mut Vec<Truth>)| -> Vec<String> {
            let mut t = streamed();
            spoil(&mut t);
            streams(&t).misses.into_iter().map(|m| m.field).collect()
        };
        assert_eq!(fields(|_| {}), Vec::<String>::new());
        assert_eq!(
            fields(|t| t[4].frames.truncate(18)),
            ["шаг ws: кадр 10 от страницы у сервера", "кадров от сервера"]
        );
        assert_eq!(fields(|t| t[4].close = Some(vec![3, 237])), ["код закрытия"]);
        assert_eq!(fields(|t| t[4].close = None), ["код закрытия"]);
        assert_eq!(fields(|t| t[5].gone = false), ["поток событий"]);
        assert_eq!(fields(|t| t[5].frames.truncate(3)), ["событий потока"]);
        assert_eq!(fields(|t| t.clear()).len(), 2);
    }

    #[test]
    fn body_lost_before_the_server_is_red() {
        let post = |path: &str, body: &[u8]| {
            let mut t = truth()[2].clone();
            (t.url, t.body) = (format!("http://127.0.0.1:1{path}"), body.to_vec());
            t
        };
        let red = |t: Truth| -> Vec<String> { sent(&[t]).into_iter().map(|m| m.field).collect() };
        for (step, path, body) in [
            ("frame", "/frame-data", "from-frame"),
            ("echo", "/echo", "{\"q\":\"тело\",\"n\":42}"),
            ("r302", "/r302", "body-302"),
            ("r307", "/r307", "body-307"),
            ("r307", "/after307", "body-307"),
            ("worker", "/worker-data", "from-worker"),
            ("beacon", "/beacon-now", "now-beacon"),
            ("keepalive", "/keepalive-now", "now-keepalive"),
            ("beacon при уходе", "/beacon", "bye-beacon"),
            ("keepalive при уходе", "/keepalive", "bye-keepalive"),
        ] {
            let body = body.as_bytes();
            let name = [format!("шаг {step}: тело {path} у сервера")];
            assert_eq!(red(post(path, body)), Vec::<String>::new());
            assert_eq!(red(post(path, b"")), name, "пустое");
            assert_eq!(red(post(path, &body[..body.len() - 1])), name, "урезано");
        }
        let bin: Vec<u8> = (0..4).flat_map(|_| 0..=255u8).collect();
        assert_eq!(red(post("/bin", &bin)), Vec::<String>::new());
        for b in [&bin[..0], &bin[..1023]] {
            assert_eq!(red(post("/bin", b)), ["шаг bin: тело /bin у сервера"]);
        }
        assert_eq!(red(post("/after302", b"")), Vec::<String>::new());
        assert_eq!(
            red(post("/after302", b"body-302")),
            ["шаг /after302: тело /after302 у сервера"]
        );
        // порча видна и через проверку выхода
        let mut t = streamed();
        t[1].body.clear();
        assert_eq!(
            streams(&t).misses[0].field,
            "шаг r307: тело /r307 у сервера"
        );
    }

    #[test]
    fn frame_spoiled_before_the_server_is_red() {
        let red = |spoil: fn(&mut Frame)| -> Vec<String> {
            let mut t = streamed();
            spoil(&mut t[4].frames[6]);
            sent(&t).into_iter().map(|m| m.field).collect()
        };
        assert_eq!(red(|_| {}), Vec::<String>::new());
        let name = ["шаг ws: кадр 4 от страницы у сервера"];
        assert_eq!(red(|f| f.data.clear()), name);
        assert_eq!(red(|f| f.data.truncate(15)), name);
        assert_eq!(red(|f| f.data[3] ^= 1), name);
        assert_eq!(red(|f| f.kind = "text".into()), name);
    }

    /// Константы сценария — те же, что в страницах: тело стоит в той же строке, что и адрес.
    #[test]
    fn constants_are_what_the_page_sends() {
        let src = [
            include_str!("../../pages/capture/run.js"),
            include_str!("../../pages/capture/worker.js"),
            include_str!("../../pages/capture/frame.html"),
        ]
        .concat();
        let line = |path: &str| {
            src.lines()
                .find(|l| l.contains(&format!("('{path}', ")))
                .unwrap_or_else(|| panic!("страница не шлёт {path}"))
        };
        for (step, path, body) in TEXTS {
            let js = match *step {
                "echo" => "JSON.stringify({ q: 'тело', n: 42 })".to_string(),
                _ => format!("'{body}'"),
            };
            // сюда шлёт не страница, а перенаправление 307
            let from = if *path == "/after307" { "/r307" } else { path };
            assert!(line(from).contains(&js), "{path}: {js}");
        }
        assert!(line("/bin").contains("body: new Uint8Array(1024).map((_, k) => k & 255) }"));
        assert_eq!(BIN, 1024);
        for js in [
            "if (i % 2 === 0) w.send(i === 8 ? 'д'.repeat(35000) : 'page-text-' + i + ' ✓');",
            "else w.send(new Uint8Array(i === 9 ? 300 : 16).map((_, k) => 255 - ((k * 7 + i) & 255)));",
            "if (n < 10) send(n);",
        ] {
            assert!(src.contains(js), "{js}");
        }
        let f = |i| page_frame(i).data;
        assert_eq!(f(0), "page-text-0 ✓".as_bytes());
        assert_eq!(f(1)[..3], [254, 247, 240]);
        assert_eq!((f(7).len(), f(8).len(), f(9).len()), (16, 70000, 300));
    }

    #[test]
    fn step_values_are_compared() {
        let t: Vec<Truth> = [
            ("/xhr", 200, "да"),
            ("/echo", 201, "a\u{1F600}"),
            ("/missing", 404, "none"),
            ("/unread", 206, "x"),
            ("/bin", 200, "дд"),
            ("/gzip", 200, "gzip!"),
            ("/br", 200, "brotli"),
            ("/zstd", 200, "zstdddd"),
            ("/r302", 302, ""),
            ("/after302", 200, "after302"),
            ("/r307", 307, ""),
            ("/after307", 200, "after 307"),
            ("/worker-data", 200, "0123456789"),
            ("/keepalive-now", 204, ""),
            ("/big", 200, "ддд"),
        ]
        .into_iter()
        .map(|(path, status, plain)| {
            let mut t = truth()[2].clone();
            t.url = format!("http://127.0.0.1:1{path}");
            (t.status, t.plain) = (Some(status), plain.into());
            t
        })
        .collect();
        let all = serde_json::json!({
            "xhr": "200:2", "echo": "201:3", "missing": "404:4", "unread": 206, "bin": "200:4",
            "gzip": "200:5", "br": "200:6", "zstd": "200:7", "r302": "200:8", "r307": "200:9",
            "worker": "w:10", "ws": "10:1000", "sse": 4, "abort": "AbortError", "beacon": true,
            "keepalive": 204, "big": "200:6"
        });
        let all = all.as_object().unwrap().clone();
        let bad = |spoil: fn(&mut serde_json::Map<String, Value>)| -> Vec<String> {
            let mut m = all.clone();
            spoil(&mut m);
            let done = Ok(Value::String(Value::Object(m).to_string()));
            steps(&t, done)
                .misses
                .into_iter()
                .map(|m| m.field)
                .collect()
        };
        assert_eq!(bad(|_| {}), Vec::<String>::new());
        // не «err: …», а просто другое значение: раньше проходило
        assert_eq!(bad(|m| m["ws"] = "9:1005".into()), ["шаг ws"]);
        assert_eq!(bad(|m| m["beacon"] = false.into()), ["шаг beacon"]);
        assert_eq!(bad(|m| drop(m.remove("big"))), ["шаг big"]);
        assert_eq!(bad(|m| drop(m.insert("new".into(), 1.into()))), ["шаг new"]);
        assert_eq!(steps(&t, Ok(Value::Null)).misses.len(), 1);
    }

    /// PNG RGB шириной 2: `rows` — цвета строк.
    fn png(rows: &[[u8; 3]]) -> Vec<u8> {
        use std::io::Write;
        let raw: Vec<u8> = rows
            .iter()
            .flat_map(|c| [&[0u8][..], c, c].concat())
            .collect();
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        z.write_all(&raw).unwrap();
        let mut size = vec![0, 0, 0, 2];
        size.extend((rows.len() as u32).to_be_bytes());
        size.extend([8, 2, 0, 0, 0]);
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        for (kind, data) in [(b"IHDR", size), (b"IDAT", z.finish().unwrap())] {
            out.extend((data.len() as u32).to_be_bytes());
            out.extend(kind);
            out.extend(data);
            out.extend([0; 4]);
        }
        out
    }

    #[test]
    fn screenshot_is_checked_against_the_known_page() {
        let page = |h: usize, mark: usize| -> Vec<[u8; 3]> {
            (0..h)
                .map(|y| if y + mark >= h { MARK } else { [250, 240, 240] })
                .collect()
        };
        let bad = |size: &str, rows: &[[u8; 3]]| -> Vec<String> {
            shot(Ok(size.into()), Ok(png(rows)))
                .misses
                .into_iter()
                .map(|m| m.field)
                .collect()
        };
        assert_eq!(bad("3333,1", &page(3333, 33)), Vec::<String>::new());
        assert_eq!(bad("\"3333,2\"\n", &page(6666, 66)), Vec::<String>::new());
        assert_eq!(
            bad("900,1", &page(900, 33)),
            ["scrollHeight", "высота снимка"],
            "продукт согласен сам с собой, но не со страницей"
        );
        assert_eq!(bad("3333,1", &page(3333, 0)), ["низ снимка"], "пустой");
        assert_eq!(
            bad("3333,1", &page(3333, 3333)),
            ["снимок над меткой"],
            "залит цветом метки"
        );
        assert_eq!(bad("3333", &page(3333, 33)), ["devicePixelRatio"]);
        assert_eq!(shot(Err("x".into()), Ok(b"GIF".to_vec())).misses.len(), 2);
    }

    #[test]
    fn stealth_probe_catches_a_difference_and_its_own_noise() {
        let p = |v: &[(&str, &str)]| h(v);
        let (a, b) = (
            p(&[("k", "1 2 3"), ("m", "x")]),
            p(&[("k", "1 2 4"), ("m", "x")]),
        );
        assert!(stealth([&a, &a], &a).is_empty());
        assert_eq!(stealth([&a, &a], &b), [miss("k", "1 2 3", "1 2 4")]);
        assert_eq!(stealth([&a, &a], &a[..1])[0].field, "m", "ключ пропал");
        assert_eq!(
            stealth([&a, &b], &a)[0].want,
            "одинаково в двух прогонах без сбора"
        );
        assert_eq!(stealth([&[], &[]], &[]).len(), 1, "пустая проба — не успех");
    }

    #[test]
    fn hidden_request_leaves_the_count_but_must_reach_the_server() {
        let r = Rules {
            hidden: &[("GET", "/hang")],
            ..OBJ
        };
        let all = seen(r);
        let n = requests(&truth(), &all, CASES, OBJ).len();
        assert_eq!(
            shown(&all, r.hidden),
            ["GET /hang"],
            "список устарел — это видно"
        );
        let less: Vec<Seen> = seen(r)
            .into_iter()
            .filter(|s| path_of(&s.url) != "/hang")
            .collect();
        assert!(shown(&less, r.hidden).is_empty());
        for s in [&all, &less] {
            let v = requests(&truth(), s, CASES, r);
            assert_eq!((v.len(), v.iter().filter(|i| !i.ok()).count()), (n - 1, 0));
        }
        let lost: Vec<Truth> = truth()
            .into_iter()
            .filter(|t| t.path() != "/hang")
            .collect();
        assert!(
            requests(&lost, &less, CASES, r)
                .iter()
                .any(|i| i.what == "GET /hang" && !i.ok())
        );
    }

    #[test]
    fn head_only_size_is_exact_too() {
        let r = Rules {
            head_only: &[("GET", "/")],
            ..OBJ
        };
        let sizes = |s: &[Seen]| {
            requests(&truth(), s, CASES, r)
                .iter()
                .flat_map(|i| &i.misses)
                .filter(|m| m.field == "размер на проводе")
                .count()
        };
        let mut s = seen(OBJ);
        assert_eq!(sizes(&s), 1, "с телом — уже не как у Chrome");
        s[0].encoded = Some(Ok(Some(truth()[0].head_len as i64)));
        assert_eq!(sizes(&s), 0);
    }
}
