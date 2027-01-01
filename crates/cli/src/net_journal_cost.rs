//! Цена журнала сессии ([`untra_page::NetJournal`]) на записанных сайтах: время до `DOMContentLoaded` без журнала,
//! ещё раз без журнала (разница первых двух — шум измерения), с журналом без тел и с телами. Сайты — архивы `./x sites record` в каталоге `UNTRA_COST_SITES`; сервер — прокси
//! с подменой сертификата на loopback. Измеритель, не ворота:
//! `UNTRA_COST_SITES=<каталог> cargo test --release -p untra-cli --lib net_journal_cost -- --ignored --nocapture`.

use crate::netloader::NetLoader;
use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio_rustls::rustls::{self, pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer}};
use untra_page::{BodyCapture, BodyLimits, Lifecycle, LoadOptions, NetJournal, Page, RunLimits};
use url::Url;

/// Готовые ответы архива: метод и URL — байты ответа.
type Site = HashMap<(String, String), Arc<Vec<u8>>>;

fn load(dir: &Path) -> (String, Site) {
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("archive.json")).unwrap()).unwrap();
    let mut site = Site::new();
    for e in v["entries"].as_array().unwrap() {
        let (Some(status), Some(n)) = (e["status"].as_u64(), e["body"].as_u64()) else { continue };
        let mut body = std::fs::read(dir.join("b").join(n.to_string())).unwrap_or_default();
        let mut head = format!("HTTP/1.1 {status} OK\r\n");
        for h in e["headers"].as_array().unwrap() {
            let (name, value) = (h[0].as_str().unwrap(), h[1].as_str().unwrap());
            match name.to_ascii_lowercase().as_str() {
                "content-length" | "transfer-encoding" | "connection" | "alt-svc" => continue,
                // Тела архива распакованы; сжатие возвращается, как было на проводе.
                "content-encoding" => {
                    body = match value {
                        "br" => super::net_journal_tests::brotli(&body),
                        "gzip" => super::net_journal_tests::gzip(&body),
                        "zstd" => zstd::encode_all(&body[..], 3).unwrap(),
                        _ => continue,
                    }
                }
                _ => {}
            }
            for line in value.split('\n') {
                head += &format!("{name}: {line}\r\n");
            }
        }
        head += &format!("content-length: {}\r\n\r\n", body.len());
        let mut raw = head.into_bytes();
        raw.extend(body);
        site.entry((e["method"].as_str().unwrap().into(), e["url"].as_str().unwrap().into())).or_insert(Arc::new(raw));
    }
    let main = v["main"].as_str().map(str::to_string).unwrap_or_else(|| v["entries"][0]["url"].as_str().unwrap().into());
    (main, site)
}

struct Proxy {
    site: Site,
    issuer: Mutex<Issuer<'static, KeyPair>>,
    certs: Mutex<HashMap<String, Arc<rustls::ServerConfig>>>,
}

impl Proxy {
    fn config(&self, host: &str) -> Arc<rustls::ServerConfig> {
        let mut certs = self.certs.lock().unwrap();
        certs
            .entry(host.to_string())
            .or_insert_with(|| {
                let key = KeyPair::generate().unwrap();
                let leaf = CertificateParams::new(vec![host.to_string()]).unwrap();
                let cert = leaf.signed_by(&key, &*self.issuer.lock().unwrap()).unwrap();
                let provider = Arc::new(rustls::crypto::ring::default_provider());
                let cfg = rustls::ServerConfig::builder_with_provider(provider).with_safe_default_protocol_versions().unwrap();
                let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key.serialize_der()));
                Arc::new(cfg.with_no_client_auth().with_single_cert(vec![cert.der().clone()], key).unwrap())
            })
            .clone()
    }

    fn conn(&self, s: TcpStream) -> Option<()> {
        s.set_nodelay(true).ok()?;
        let mut r = BufReader::new(s);
        let (method, target, _) = head(&mut r)?;
        if method != "CONNECT" {
            // `http:` через прокси — полный URL в строке запроса; одного ответа довольно.
            return self.answer(r.get_mut(), &method, &target);
        }
        r.get_mut().write_all(b"HTTP/1.1 200 OK\r\n\r\n").ok()?;
        let host = target.rsplit_once(':')?.0.to_string();
        let tls = rustls::ServerConnection::new(self.config(&host)).ok()?;
        let mut r = BufReader::new(rustls::StreamOwned::new(tls, r.into_inner()));
        loop {
            let (method, path, len) = head(&mut r)?;
            std::io::copy(&mut r.by_ref().take(len), &mut std::io::sink()).ok()?;
            self.answer(r.get_mut(), &method, &format!("https://{host}{path}"))?;
        }
    }

    fn answer(&self, w: &mut impl Write, method: &str, url: &str) -> Option<()> {
        const MISS: &[u8] = b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\n\r\n";
        let found = self.site.get(&(method.to_string(), url.to_string()));
        w.write_all(found.map_or(MISS, |r| r)).ok()?;
        w.flush().ok()
    }
}

fn head(r: &mut impl BufRead) -> Option<(String, String, u64)> {
    let mut line = String::new();
    r.read_line(&mut line).ok().filter(|n| *n > 0)?;
    let mut parts = line.split(' ');
    let (method, target) = (parts.next()?.to_string(), parts.next()?.to_string());
    let mut len = 0;
    loop {
        let mut line = String::new();
        r.read_line(&mut line).ok().filter(|n| *n > 0)?;
        let Some((n, v)) = line.trim_end().split_once(':') else { return Some((method, target, len)) };
        if n.eq_ignore_ascii_case("content-length") {
            len = v.trim().parse().ok()?;
        }
    }
}

const MODES: [&str; 4] = ["нет", "нет (контроль)", "без тел", "с телами"];

fn median(v: &mut [f64]) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

#[test]
#[ignore = "измеритель: нужны архивы сайтов"]
fn cost() {
    let dir = std::env::var("UNTRA_COST_SITES").expect("UNTRA_COST_SITES — каталог архивов");
    let rounds = std::env::var("UNTRA_COST_ROUNDS").map_or(15, |v| v.parse().unwrap());
    let profile = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
    let profile = untra_profile::load(&std::fs::read_to_string(profile).unwrap()).unwrap();
    let mut dirs: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.join("archive.json").exists()).collect();
    dirs.sort();
    println!("DOMContentLoaded, мс, медиана {rounds} загрузок: журнала нет | нет (контроль) | без тел | с телами");
    let mut sums = [0.0; 4];
    for dir in dirs {
        let key = KeyPair::generate().unwrap();
        let mut ca = CertificateParams::new(Vec::<String>::new()).unwrap();
        ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        ca.distinguished_name.push(rcgen::DnType::CommonName, "untra test CA");
        let pem = ca.self_signed(&key).unwrap().pem();
        let (main, site) = load(&dir);
        let proxy = Arc::new(Proxy { site, issuer: Mutex::new(Issuer::new(ca, key)), certs: Mutex::default() });
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let proxy = proxy.clone();
                std::thread::spawn(move || proxy.conn(s));
            }
        });
        let mut times: [Vec<f64>; 4] = Default::default();
        let mut seen = 0;
        // Нулевой круг — прогрев; порядок режимов в круге сдвигается.
        'site: for round in 0..=rounds {
            for i in 0..4 {
                let mode = (round + i) % 4;
                let client = untra_net::Client::builder(profile.clone()).proxy(format!("http://127.0.0.1:{port}")).ca_pem(pem.clone().into_bytes());
                let loader = Arc::new(NetLoader::start(client).unwrap());
                let journal = match mode {
                    0 | 1 => None,
                    2 => Some(NetJournal::new(BodyCapture::Off)),
                    _ => Some(NetJournal::new(BodyCapture::On(BodyLimits::default()))),
                };
                let opts = LoadOptions { loader: Some(loader), net_journal: journal.clone(), profile: Some(Arc::new(profile.clone())), ..LoadOptions::DEFAULT };
                let start = Instant::now();
                let mut page = Page::load_url(Url::parse(&main).unwrap(), opts).unwrap();
                page.run_until_idle(RunLimits { max_time: Duration::from_secs(2), ..RunLimits::default() });
                let dcl = page.take_lifecycle_events().into_iter().find(|e| e.kind == Lifecycle::DomContentLoaded);
                let Some(dcl) = dcl else {
                    println!("{}: нет DOMContentLoaded, пропущен", dir.display());
                    break 'site;
                };
                if round > 0 {
                    times[mode].push((dcl.at - start).as_secs_f64() * 1e3);
                }
                if let Some(j) = journal {
                    seen = j.changes_since(0).1.len();
                }
            }
        }
        if times.iter().any(|t| t.len() < rounds) {
            continue;
        }
        let t = times.each_mut().map(|t| median(t));
        t.iter().zip(&mut sums).for_each(|(v, s)| *s += v);
        let pct = |v: f64| (v / t[0] - 1.0) * 100.0;
        let name = dir.file_name().unwrap().to_string_lossy();
        println!("{name}: {:.1} | {:+.1} % | {:+.1} % | {:+.1} %; записей {seen}", t[0], pct(t[1]), pct(t[2]), pct(t[3]));
    }
    for (name, s) in MODES.iter().zip(sums) {
        println!("сумма, {name}: {s:.1} ({:+.2} %)", (s / sums[0] - 1.0) * 100.0);
    }
}

/// Одна загрузка до `DOMContentLoaded` для внешнего счётчика инструкций: он вешается на процесс, поэтому режим журнала
/// (`off`, `nobody`, `body`) — из `UNTRA_COST_MODE`, а сервер — готовый прокси записи (`UNTRA_COST_PROXY`, `UNTRA_COST_CA`).
#[test]
#[ignore = "измеритель: нужны прокси записи и счётчик снаружи"]
fn one() {
    let env = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("нужна {name}"));
    let profile = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
    let profile = untra_profile::load(&std::fs::read_to_string(profile).unwrap()).unwrap();
    let ca = std::fs::read(env("UNTRA_COST_CA")).unwrap();
    let client = untra_net::Client::builder(profile.clone()).proxy(env("UNTRA_COST_PROXY")).ca_pem(ca);
    let journal = match env("UNTRA_COST_MODE").as_str() {
        "off" => None,
        "nobody" => Some(NetJournal::new(BodyCapture::Off)),
        "body" => Some(NetJournal::new(BodyCapture::On(BodyLimits::default()))),
        m => panic!("режим {m}"),
    };
    let loader = Arc::new(NetLoader::start(client).unwrap());
    let opts = LoadOptions { loader: Some(loader), net_journal: journal.clone(), profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    let start = Instant::now();
    let mut page = Page::load_url(Url::parse(&env("UNTRA_COST_URL")).unwrap(), opts).unwrap();
    // Короткими шагами: работа после события в счёт не идёт.
    while start.elapsed() < Duration::from_secs(60) {
        page.run_until_idle(RunLimits { max_time: Duration::from_millis(2), ..RunLimits::default() });
        if let Some(e) = page.take_lifecycle_events().into_iter().find(|e| e.kind == Lifecycle::DomContentLoaded) {
            let seen = journal.map_or(0, |j| j.changes_since(0).1.len());
            println!("DCL {:.1} мс, записей {seen}", (e.at - start).as_secs_f64() * 1e3);
            std::process::exit(0);
        }
    }
    panic!("нет DOMContentLoaded");
}
