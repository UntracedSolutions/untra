//! `--show` с `UNTRA_SHOW_DUMP` сквозной: картинки окна есть, страница на них видна, курсор — в точке клика.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use serde_json::json;

use crate::cdp::{call, connect, eval, navigate_wait, open_page, start_args};
use crate::mcp_pages::{Mcp, PROFILE};
use crate::show_unseen::profile_60hz;

pub(crate) const DUMP: &str = "UNTRA_SHOW_DUMP";
/// Цвет страницы: в курсоре его нет.
const PAGE: [u8; 3] = [0x30, 0x60, 0xc0];
/// Страница одного цвета (кнопка невидима) и точки кликов, которые она получила.
const HTML: &str = "<!DOCTYPE html><title>Show</title><style>html{background:#3060c0}button{position:absolute;left:25%;top:25%;width:40px;height:20px;border:0;outline:0;background:none;color:#3060c0}</style>\
    <button>Go</button><script>at = null; addEventListener('click', e => at = [e.clientX / innerWidth, e.clientY / innerHeight])</script>";

/// Сервер на 127.0.0.1: `answer` по пути даёт тип и тело; пути запросов — в канал по порядку.
pub(crate) fn serve(answer: impl Fn(&str) -> Option<(&'static str, &'static [u8])> + Send + 'static) -> (u16, Receiver<String>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            // Соединение без запроса (предварительное) сервер не держит.
            let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
            let (mut head, mut b) = (Vec::new(), [0u8; 1024]);
            while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                match s.read(&mut b) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => head.extend_from_slice(&b[..n]),
                }
            }
            let head = String::from_utf8_lossy(&head).into_owned();
            let Some(path) = head.split(' ').nth(1) else { continue };
            let _ = tx.send(path.to_string());
            let (status, (kind, body)) = answer(path).map_or(("404 Not Found", ("text/plain", &b""[..])), |a| ("200 OK", a));
            let _ = write!(s, "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = s.write_all(body);
        }
    });
    (port, rx)
}

pub(crate) struct Picture {
    pub width: usize,
    pub height: usize,
    /// RGB.
    pub data: Vec<[u8; 3]>,
}

/// PNG по 8 бит на канал, RGB или RGBA.
pub(crate) fn png(b: &[u8]) -> Picture {
    assert_eq!(&b[..8], b"\x89PNG\r\n\x1a\n");
    let word = |i: usize| u32::from_be_bytes(b[i..i + 4].try_into().unwrap()) as usize;
    let (width, height) = (word(16), word(20));
    let bpp = match (b[24], b[25], b[28]) {
        (8, 2, 0) => 3,
        (8, 6, 0) => 4,
        k => panic!("вид PNG {k:?}"),
    };
    let (mut idat, mut i) = (Vec::new(), 8);
    while i + 8 <= b.len() {
        if &b[i + 4..i + 8] == b"IDAT" {
            idat.extend_from_slice(&b[i + 8..i + 8 + word(i)]);
        }
        i += 12 + word(i);
    }
    let mut raw = Vec::new();
    flate2::read::ZlibDecoder::new(&idat[..]).read_to_end(&mut raw).unwrap();
    let row = width * bpp;
    let mut before = vec![0u8; row];
    let mut data = Vec::with_capacity(width * height);
    for line in raw.chunks_exact(row + 1) {
        let mut cur = line[1..].to_vec();
        for x in 0..row {
            let (a, up, c) = if x < bpp { (0, before[x], 0) } else { (cur[x - bpp], before[x], before[x - bpp]) };
            let add = match line[0] {
                0 => 0,
                1 => a,
                2 => up,
                3 => ((u16::from(a) + u16::from(up)) / 2) as u8,
                _ => {
                    let p = i32::from(a) + i32::from(up) - i32::from(c);
                    let (pa, pb, pc) = ((p - i32::from(a)).abs(), (p - i32::from(up)).abs(), (p - i32::from(c)).abs());
                    if pa <= pb && pa <= pc { a } else if pb <= pc { up } else { c }
                }
            };
            cur[x] = cur[x].wrapping_add(add);
        }
        data.extend(cur.chunks_exact(bpp).map(|p| [p[0], p[1], p[2]]));
        before = cur;
    }
    Picture { width, height, data }
}

impl Picture {
    fn is_page(&self, x: usize, y: usize) -> bool {
        self.data[y * self.width + x].iter().zip(PAGE).all(|(a, b)| a.abs_diff(b) <= 3)
    }

    /// Прямоугольник страницы: x, y, ширина, высота.
    pub fn page(&self) -> Option<(usize, usize, usize, usize)> {
        let (mut l, mut t, mut r, mut b) = (self.width, self.height, 0, 0);
        for y in 0..self.height {
            for x in (0..self.width).filter(|&x| self.is_page(x, y)) {
                (l, t, r, b) = (l.min(x), t.min(y), r.max(x), b.max(y));
            }
        }
        (r > l && b > t).then(|| (l, t, r - l + 1, b - t + 1))
    }

    /// Чужих точек страницы не дальше 12 от точки в долях страницы.
    fn marks(&self, at: (f64, f64)) -> usize {
        let Some((l, t, w, h)) = self.page() else { return 0 };
        let (x0, y0) = (l + (at.0 * w as f64) as usize, t + (at.1 * h as f64) as usize);
        let near = |c: usize, from: usize, len: usize| c.saturating_sub(12).max(from)..(c + 13).min(from + len);
        near(y0, t, h).map(|y| near(x0, l, w).filter(|&x| !self.is_page(x, y)).count()).sum()
    }
}

pub(crate) fn pictures(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut all: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|x| x == "png")).collect();
    all.sort();
    all
}

/// Последняя картинка, на которой у точки `at` есть курсор, а в стороне и по краям — только страница.
fn cursor_comes_to(dir: &Path, at: (f64, f64)) {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        let last = pictures(dir).pop().map(|p| png(&std::fs::read(p).unwrap()));
        let found = last.as_ref().map(|p| (p.page(), p.marks(at), p.marks((0.75, 0.75))));
        if let Some((Some(page), near, far)) = found
            && last.is_some_and(|p| page == (0, 0, p.width, p.height)) && near > 10 && far == 0
        {
            return;
        }
        assert!(Instant::now() < end, "курсор не в {at:?}: {found:?}, картинок {}", pictures(dir).len());
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn page_server() -> String {
    let (port, _) = serve(|path| (path == "/").then_some(("text/html", HTML.as_bytes())));
    format!("http://127.0.0.1:{port}/")
}

#[test]
fn a_cdp_click_is_drawn_where_it_landed() {
    let dir = tempfile::tempdir().unwrap();
    let cdp = start_args(PROFILE, "thread", &["--show"], &[(DUMP, dir.path().to_str().unwrap())]);
    let mut s = connect(&cdp);
    let (_, sid) = open_page(&mut s, 1);
    navigate_wait(&mut s, 10, &sid, &page_server());
    let size = eval(&mut s, 11, &sid, "[innerWidth, innerHeight].join()");
    let size = size.as_str().unwrap().split(',').map(|v| v.parse().unwrap()).collect::<Vec<f64>>();
    let (x, y) = ((size[0] * 0.5).round(), (size[1] * 0.4).round());
    for (id, kind) in [(12, "mousePressed"), (13, "mouseReleased")] {
        let (_, r) = call(&mut s, id, Some(&sid), "Input.dispatchMouseEvent", json!({"type": kind, "x": x, "y": y, "button": "left", "clickCount": 1}));
        assert!(r["error"].is_null(), "{r}");
    }
    // Команд больше нет: картинку спящей вкладки окно получает само.
    cursor_comes_to(dir.path(), (x / size[0], y / size[1]));
}

#[test]
fn an_mcp_click_is_drawn_where_it_landed() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = Mcp::start_env("thread", PROFILE, &["--allow-private", "--show"], &[(DUMP, dir.path().to_str().unwrap())]);
    let (failed, text, _) = m.call("navigate", json!({"url": page_server()}));
    assert!(!failed, "{text}");
    let (_, tree, _) = m.call("snapshot", json!({}));
    let id: u32 = tree.split("ref=").nth(1).and_then(|t| t.split(']').next()).and_then(|t| t.trim_start_matches('e').parse().ok()).unwrap_or_else(|| panic!("{tree}"));
    let (failed, text, _) = m.call("click", json!({"ref": id}));
    assert!(!failed, "{text}");
    let (_, at, _) = m.call("evaluate", json!({"expression": "at.join()"}));
    let at: Vec<f64> = at.trim_matches(|c| c == '"').split(',').map(|v| v.parse().unwrap_or_else(|_| panic!("{at}"))).collect();
    cursor_comes_to(dir.path(), (at[0], at[1]));
}

/// Картинка — вся страница без полей, и после эмуляции другого экрана тоже: её раскладку считает кадр страницы (ADR 142).
#[test]
fn the_picture_is_the_whole_page_in_its_shape() {
    let dir = tempfile::tempdir().unwrap();
    let cdp = start_args(&profile_60hz(), "thread", &["--show"], &[(DUMP, dir.path().to_str().unwrap())]);
    let mut s = connect(&cdp);
    let (_, sid) = open_page(&mut s, 1);
    navigate_wait(&mut s, 10, &sid, &page_server());
    let size = eval(&mut s, 11, &sid, "[innerWidth, innerHeight].join()");
    let (w, h) = size.as_str().unwrap().split_once(',').map(|(w, h)| (w.parse::<usize>().unwrap(), h.parse::<usize>().unwrap())).unwrap();
    let full = |size: (usize, usize)| {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let last = pictures(dir.path()).pop().map(|p| png(&std::fs::read(p).unwrap())).map(|p| ((p.width, p.height), p.page()));
            if last == Some((size, Some((0, 0, size.0, size.1)))) {
                return;
            }
            assert!(Instant::now() < end, "нужно {size:?}, есть {last:?}");
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    full((w, h));
    let metrics = json!({"width": 400, "height": 700, "deviceScaleFactor": 1, "mobile": false});
    let (_, r) = call(&mut s, 12, Some(&sid), "Emulation.setDeviceMetricsOverride", metrics);
    assert!(r["error"].is_null(), "{r}");
    full((w, (w as f64 * 1.75).round() as usize));
}

/// Страница меняет себя каждые 50 мс, цветом и текстом: окно идёт за ней, а не стоит на первом кадре.
#[test]
fn a_page_changed_by_a_timer_keeps_moving() {
    const FONT: &[u8] = include_bytes!("../../../gfx/tests/data/webfont/Inter-VF.subset.ttf");
    const COLOR: &str = "<!DOCTYPE html><title>Color</title><script>n = 0; setInterval(() => { n++; document.documentElement.style.background = `rgb(${n >> 5}, ${n * 8 % 256}, 200)` }, 50)</script>";
    // Картинка каждой смены своя: с повтором ровный съём раз в четыре смены давал пять разных на сотню.
    // Буквы — из набора шрифта: в нём только e, t и x.
    const TEXT: &str = "<!DOCTYPE html><title>Text</title><style>@font-face { font-family: W; src: url(/font.ttf) } p { font: 60px W; margin: 0 }</style><p id=t>e</p>\
        <script>n = 0; setInterval(() => { n++; t.textContent = n.toString(3).replace(/./g, d => 'etx'[d]) }, 50)</script>";
    let mut moved = Vec::new();
    for (name, html) in [("цвет", COLOR), ("текст", TEXT)] {
        let dir = tempfile::tempdir().unwrap();
        let (port, _) = serve(move |path| match path {
            "/" => Some(("text/html", html.as_bytes())),
            "/font.ttf" => Some(("font/ttf", FONT)),
            _ => None,
        });
        let cdp = start_args(&profile_60hz(), "thread", &["--show"], &[(DUMP, dir.path().to_str().unwrap())]);
        let mut s = connect(&cdp);
        let (_, sid) = open_page(&mut s, 1);
        navigate_wait(&mut s, 10, &sid, &format!("http://127.0.0.1:{port}/"));
        std::thread::sleep(Duration::from_secs(5));
        // Без кадра картинка ровная тёмная.
        let page = |d: &Vec<[u8; 3]>| d.iter().any(|c| *c != [0x15, 0x16, 0x18]);
        let all: Vec<_> = pictures(dir.path()).iter().map(|p| png(&std::fs::read(p).unwrap()).data).collect();
        let stayed = all.last().is_some_and(page);
        let pages: std::collections::HashSet<_> = all.into_iter().filter(page).collect();
        moved.push((name, pages.len(), stayed, eval(&mut s, 20, &sid, "n >= 20") == json!(true)));
    }
    assert!(moved.iter().all(|m| m.1 >= 5 && m.2 && m.3), "разных картинок страницы за 5 с, кадр остался, таймер шёл: {moved:?}");
}
