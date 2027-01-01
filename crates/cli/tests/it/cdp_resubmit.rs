//! `untra cdp`: место `content-type` у `POST`, повторённого из записи истории. `Page.reload` начинает браузер — тип тела
//! он ставит сам, после `user-agent` и `origin` (`navigation_request.cc:2117-2132`); у отправки формы, `location.reload()`
//! (и с жестом) и `history.go(0)` его ставит рендерер, раньше обоих. На 307/308 место сохраняется. Порядок — по съёмке
//! Chrome 157 linux (h1 и h2 одинаковы). Оба режима: поток и процесс-движок.

use std::convert::Infallible;
use std::net::{SocketAddr, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{Request, Response, body::Incoming, service::service_fn};
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto;
use serde_json::json;
use tokio_rustls::TlsAcceptor;

use crate::cdp::{Cdp, call, connect, eval, navigate_wait, open_page, start_args};
use crate::common;

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
const FORM: &str = "application/x-www-form-urlencoded";
/// Тип тела от рендерера и от браузера.
const RENDERER: [&str; 3] = ["content-type", "user-agent", "origin"];
const BROWSER: [&str; 3] = ["user-agent", "origin", "content-type"];

struct Seen {
    version: String,
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: String,
}

impl Seen {
    fn get(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    /// `content-type`, `user-agent` и `origin` в порядке прихода.
    fn order(&self) -> Vec<&str> {
        self.headers.iter().map(|(n, _)| n.as_str()).filter(|n| RENDERER.contains(n)).collect()
    }
}

type Log = Arc<Mutex<Vec<Seen>>>;

/// `/form?<адрес>` — форма с `POST` на адрес; `/once<код>?<адрес>` — первый раз документ, дальше редирект; прочее —
/// документ, щелчок по которому зовёт `location.reload()`. `title` документа — номер запроса в журнале, у формы — `form`.
async fn answer(req: Request<Incoming>, log: Log) -> Result<Response<Full<Bytes>>, Infallible> {
    let (parts, body) = req.into_parts();
    let path = parts.uri.path().to_string();
    let query = parts.uri.query().unwrap_or_default().to_string();
    if path == "/favicon.ico" {
        return Ok(Response::builder().status(404).body(Full::default()).unwrap());
    }
    let body = body.collect().await.unwrap().to_bytes();
    let headers = parts.headers.iter().map(|(n, v)| (n.to_string(), v.to_str().unwrap().to_string())).collect();
    let (n, again) = {
        let mut log = log.lock().unwrap();
        let again = log.iter().any(|s| s.path == path);
        log.push(Seen { version: format!("{:?}", parts.version), method: parts.method.to_string(), path: path.clone(), headers, body: String::from_utf8_lossy(&body).into_owned() });
        (log.len(), again)
    };
    if let Some(code) = path.strip_prefix("/once").filter(|_| again) {
        return Ok(Response::builder().status(code.parse::<u16>().unwrap()).header("location", query).body(Full::default()).unwrap());
    }
    let title = if path == "/form" { "form".to_string() } else { n.to_string() };
    let place = "style=\"position:fixed;left:0;top:0;width:100px;height:100px\"";
    let inner = if path == "/form" {
        format!("<form method=post action=\"{query}\"><input name=q value=1><button {place}>go</button></form>")
    } else {
        format!("<button {place} onclick=\"location.reload()\">reload</button>")
    };
    let html = format!("<!DOCTYPE html><title>{title}</title><body style=\"margin:0\">{inner}");
    Ok(Response::builder().header("content-type", "text/html").body(Full::new(html.into())).unwrap())
}

async fn serve(tls: Option<TlsAcceptor>, log: Log) -> SocketAddr {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = l.accept().await {
            let (tls, log) = (tls.clone(), log.clone());
            tokio::spawn(async move {
                let service = service_fn(move |r| answer(r, log.clone()));
                let http = auto::Builder::new(TokioExecutor::new());
                match tls {
                    Some(t) => {
                        let Ok(s) = t.accept(tcp).await else { return };
                        let _ = http.serve_connection(TokioIo::new(s), service).await;
                    }
                    None => {
                        let _ = http.serve_connection(TokioIo::new(tcp), service).await;
                    }
                }
            });
        }
    });
    addr
}

struct Tab<'a> {
    s: TcpStream,
    sid: String,
    id: i64,
    log: &'a Log,
}

impl Tab<'_> {
    fn call(&mut self, method: &str, params: serde_json::Value) {
        self.id += 1;
        let (_, r) = call(&mut self.s, self.id, Some(&self.sid), method, params);
        assert!(r["error"].is_null() && r["result"]["errorText"].is_null(), "{method}: {r}");
    }

    /// Новая форма с отправкой на `action`; журнал — с её отправки.
    fn form(&mut self, a: &str, action: &str) {
        self.log.lock().unwrap().clear();
        self.id += 1;
        navigate_wait(&mut self.s, self.id, &self.sid, &format!("{a}/form?{action}"));
        self.title("form");
        self.log.lock().unwrap().clear();
        self.click();
        self.loaded(1);
    }

    fn click(&mut self) {
        for (kind, buttons) in [("mousePressed", 1), ("mouseReleased", 0)] {
            self.call("Input.dispatchMouseEvent", json!({"type": kind, "x": 10, "y": 10, "button": "left", "buttons": buttons, "clickCount": 1}));
        }
    }

    fn reload(&mut self) {
        self.call("Page.reload", json!({}));
    }

    fn js(&mut self, expression: &str, gesture: bool) {
        self.call("Runtime.evaluate", json!({"expression": expression, "userGesture": gesture}));
    }

    /// Документ вкладки — ответ на `n`-й запрос журнала, и он последний.
    fn loaded(&mut self, n: usize) {
        self.title(&n.to_string());
        assert_eq!(self.log.lock().unwrap().len(), n);
    }

    fn title(&mut self, want: &str) {
        let end = Instant::now() + Duration::from_secs(30);
        loop {
            self.id += 1;
            let title = eval(&mut self.s, self.id, &self.sid, "document.title");
            if title == want {
                break;
            }
            assert!(Instant::now() < end, "нет документа {want}: {title}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Последние `n` запросов — `POST` формы с порядком `want`; `Origin` каждого — в ответе.
    fn posts(&self, what: &str, n: usize, want: [&str; 3]) -> Vec<String> {
        let log = self.log.lock().unwrap();
        log[log.len() - n..]
            .iter()
            .map(|r| {
                assert_eq!((r.method.as_str(), r.body.as_str(), r.get("content-type")), ("POST", "q=1", Some(FORM)), "{what} {}", r.path);
                assert_eq!(r.order(), want, "{what} {}: {:?}", r.path, r.headers);
                r.get("origin").unwrap().to_string()
            })
            .collect()
    }
}

fn resubmit(engine: &str, h2: bool) {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let ca = dir.path().join("ca.pem");
    let tls = common::tls();
    std::fs::write(&ca, &tls.ca_pem).unwrap();
    let log: Log = Arc::default();
    let base = |addr: SocketAddr| format!("{}://{addr}", if h2 { "https" } else { "http" });
    let acceptor = h2.then_some(tls.acceptor);
    let a = base(rt.block_on(serve(acceptor.clone(), log.clone())));
    let b = base(rt.block_on(serve(acceptor, log.clone())));
    let cdp: Cdp = start_args(PROFILE, engine, &["--ca-file", ca.to_str().unwrap()], &[]);
    let mut s = connect(&cdp);
    let (_, sid) = open_page(&mut s, 1);
    let mut t = Tab { s, sid, id: 10, log: &log };

    t.form(&a, "/post");
    t.posts("отправка формы", 1, RENDERER);
    assert_eq!(log.lock().unwrap()[0].version, if h2 { "HTTP/2.0" } else { "HTTP/1.1" });
    t.reload();
    t.loaded(2);
    t.posts("Page.reload", 1, BROWSER);
    t.js("location.reload()", false);
    t.loaded(3);
    t.posts("location.reload()", 1, RENDERER);
    t.js("location.reload()", true);
    t.loaded(4);
    t.posts("location.reload() с userGesture", 1, RENDERER);
    // Щелчок по кнопке документа: активация есть, как у `Page.reload`, а тип тела — от рендерера.
    t.click();
    t.loaded(5);
    t.posts("location.reload() щелчком", 1, RENDERER);
    {
        let log = log.lock().unwrap();
        assert_eq!((log[1].get("sec-fetch-user"), log[4].get("sec-fetch-user")), (Some("?1"), Some("?1")));
    }
    t.js("history.go(0)", false);
    t.loaded(6);
    t.posts("history.go(0)", 1, RENDERER);
    t.reload();
    t.loaded(7);
    t.posts("Page.reload после history.go(0)", 1, BROWSER);

    for code in [307, 308] {
        for (to, origin) in [(&a, a.as_str()), (&b, "null")] {
            let once = format!("/once{code}?{to}/landed");
            t.form(&a, &once);
            t.reload();
            t.loaded(3);
            assert_eq!(t.posts(&format!("Page.reload через {code}"), 2, BROWSER), [a.as_str(), origin]);
            t.reload();
            t.loaded(4);
            assert_eq!(t.posts(&format!("Page.reload после {code}"), 1, BROWSER), [a.as_str()]);
        }
        t.form(&a, &format!("/once{code}?{a}/landed"));
        t.js("location.reload()", false);
        t.loaded(3);
        t.posts(&format!("location.reload() через {code}"), 2, RENDERER);
    }
}

#[test]
fn resubmit_content_type_place_h1_thread() {
    resubmit("thread", false);
}

#[test]
fn resubmit_content_type_place_h1_process() {
    resubmit("process", false);
}

#[test]
fn resubmit_content_type_place_h2_thread() {
    resubmit("thread", true);
}

#[test]
fn resubmit_content_type_place_h2_process() {
    resubmit("process", true);
}
