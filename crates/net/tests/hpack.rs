//! HPACK запросов HTTP/2 как у Chrome (кодер quiche `HpackEncoder`,
//! Chromium 157 net/third_party/quiche/src/quiche/http2/hpack/
//! hpack_encoder.cc): свой сервер на 127.0.0.1 (TLS, ALPN h2) разбирает блок
//! HEADERS по байтам. `Cookie` режется на крошки по `;` (`CookieToCrumbs`),
//! обычные поля — литералы с индексацией 0x40 (`DefaultPolicy`, без «никогда
//! не индексировать»), повтор — индекс 0x80 из динамической таблицы,
//! Хаффман — только если короче (`EmitString`).

#[path = "it/common/mod.rs"]
mod common;

use std::{net::SocketAddr, sync::Arc};

use common::*;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpListener,
    sync::mpsc::{UnboundedReceiver, unbounded_channel},
};
use untra_net::{Client, FetchRequest, ResolveOverride};

const HEADERS: u8 = 1;
const SETTINGS: u8 = 4;
const CONTINUATION: u8 = 9;
/// Номер `cookie` в статической таблице (RFC 7541, приложение A).
const COOKIE: usize = 32;
const STATIC_TABLE_SIZE: usize = 61;

fn frame(kind: u8, flags: u8, stream: u32, payload: &[u8]) -> Vec<u8> {
    let len = u32::try_from(payload.len()).unwrap().to_be_bytes();
    let mut f = vec![len[1], len[2], len[3], kind, flags];
    f.extend_from_slice(&stream.to_be_bytes());
    f.extend_from_slice(payload);
    f
}

/// Сервер HTTP/2: пустой SETTINGS, ACK на SETTINGS клиента; блок HPACK
/// каждого запроса (HEADERS + CONTINUATION) — в канал, ответ `:status: 200`
/// (индекс 8) с END_STREAM.
fn serve_blocks<S>(io: S) -> UnboundedReceiver<Vec<u8>>
where
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    let (mut rd, mut wr) = tokio::io::split(io);
    let (tx, rx) = unbounded_channel();
    tokio::spawn(async move {
        if wr.write_all(&frame(SETTINGS, 0, 0, &[])).await.is_err() {
            return;
        }
        let mut preface = [0u8; 24];
        if rd.read_exact(&mut preface).await.is_err() {
            return;
        }
        assert_eq!(&preface, b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n");
        let mut block = Vec::new();
        loop {
            let mut head = [0u8; 9];
            if rd.read_exact(&mut head).await.is_err() {
                return;
            }
            let len = usize::from(head[0]) << 16 | usize::from(head[1]) << 8 | usize::from(head[2]);
            let (kind, flags) = (head[3], head[4]);
            let stream = u32::from_be_bytes([head[5], head[6], head[7], head[8]]) & 0x7fff_ffff;
            let mut payload = vec![0u8; len];
            if rd.read_exact(&mut payload).await.is_err() {
                return;
            }
            match kind {
                SETTINGS if flags & 0x1 == 0 => {
                    if wr.write_all(&frame(SETTINGS, 0x1, 0, &[])).await.is_err() {
                        return;
                    }
                }
                HEADERS | CONTINUATION => {
                    let mut p = &payload[..];
                    let mut pad = 0;
                    if kind == HEADERS {
                        if flags & 0x8 != 0 {
                            pad = usize::from(p[0]);
                            p = &p[1..];
                        }
                        if flags & 0x20 != 0 {
                            p = &p[5..];
                        }
                    }
                    block.extend_from_slice(&p[..p.len() - pad]);
                    // END_HEADERS
                    if flags & 0x4 != 0 {
                        let _ = tx.send(std::mem::take(&mut block));
                        if wr.write_all(&frame(HEADERS, 0x5, stream, &[0x88])).await.is_err() {
                            return;
                        }
                    }
                }
                _ => {}
            }
        }
    });
    rx
}

/// Строка HPACK как на проводе: бит H и байты (код Хаффмана не раскрывается).
#[derive(Clone, Debug, PartialEq)]
struct Str {
    huffman: bool,
    bytes: Vec<u8>,
}

/// Имя поля: номер в таблице на момент кодирования или строка.
#[derive(Clone, Debug, PartialEq)]
enum Name {
    Index(usize),
    Literal(Str),
}

/// Представление поля в блоке.
#[derive(Debug, PartialEq)]
enum Rep {
    /// 0x80 | номер.
    Indexed(usize),
    /// 0x40: литерал с добавлением в таблицу.
    Incremental(Name, Str),
    /// 0x00: литерал без индексации.
    WithoutIndexing(Name, Str),
    /// 0x10: литерал «никогда не индексировать».
    NeverIndexed(Name, Str),
    /// 0x20: обновление размера таблицы.
    SizeUpdate(usize),
}

fn int(b: &[u8], pos: &mut usize, prefix: u32) -> usize {
    let max = (1usize << prefix) - 1;
    let mut v = usize::from(b[*pos]) & max;
    *pos += 1;
    if v < max {
        return v;
    }
    let mut shift = 0;
    loop {
        let c = b[*pos];
        *pos += 1;
        v += usize::from(c & 0x7f) << shift;
        shift += 7;
        if c & 0x80 == 0 {
            return v;
        }
    }
}

fn string(b: &[u8], pos: &mut usize) -> Str {
    let huffman = b[*pos] & 0x80 != 0;
    let n = int(b, pos, 7);
    let bytes = b[*pos..*pos + n].to_vec();
    *pos += n;
    Str { huffman, bytes }
}

fn literal(b: &[u8], pos: &mut usize, prefix: u32) -> (Name, Str) {
    let idx = int(b, pos, prefix);
    let name = if idx == 0 { Name::Literal(string(b, pos)) } else { Name::Index(idx) };
    (name, string(b, pos))
}

/// Разбор блока HPACK на представления (без раскрытия Хаффмана).
fn parse(b: &[u8]) -> Vec<Rep> {
    let mut pos = 0;
    let mut out = Vec::new();
    while pos < b.len() {
        let c = b[pos];
        let rep = if c & 0x80 != 0 {
            Rep::Indexed(int(b, &mut pos, 7))
        } else if c & 0x40 != 0 {
            let (n, v) = literal(b, &mut pos, 6);
            Rep::Incremental(n, v)
        } else if c & 0x20 != 0 {
            Rep::SizeUpdate(int(b, &mut pos, 5))
        } else if c & 0x10 != 0 {
            let (n, v) = literal(b, &mut pos, 4);
            Rep::NeverIndexed(n, v)
        } else {
            let (n, v) = literal(b, &mut pos, 4);
            Rep::WithoutIndexing(n, v)
        };
        out.push(rep);
    }
    out
}

/// Динамическая таблица декодера по представлениям: записи (имя, значение)
/// в виде строк провода. Вытеснение не моделируется — вызывающий проверяет
/// верхнюю оценку размера (`bound`).
#[derive(Default)]
struct Table {
    /// От новой к старой.
    entries: Vec<(Name, Str)>,
    /// Верхняя оценка размера: код Хаффмана не короче 5 бит на октет.
    bound: usize,
}

impl Table {
    fn plain_bound(s: &Str) -> usize {
        if s.huffman { s.bytes.len() * 8 / 5 } else { s.bytes.len() }
    }

    fn name_bound(&self, n: &Name) -> usize {
        match n {
            // Самое длинное имя статической таблицы — 27 октетов.
            Name::Index(i) if *i <= STATIC_TABLE_SIZE => 27,
            Name::Index(i) => self.name_bound(&self.entry(*i).0),
            Name::Literal(s) => Self::plain_bound(s),
        }
    }

    fn entry(&self, idx: usize) -> &(Name, Str) {
        &self.entries[idx - STATIC_TABLE_SIZE - 1]
    }

    /// Имя записи, сведённое к статическому номеру или строке.
    fn resolve_name(&self, n: &Name) -> Name {
        match n {
            Name::Index(i) if *i > STATIC_TABLE_SIZE => self.entry(*i).0.clone(),
            other => other.clone(),
        }
    }

    /// Поле, на которое указывает представление (кроме обновления размера).
    fn field(&self, rep: &Rep) -> Option<(Name, Str)> {
        match rep {
            Rep::Indexed(i) if *i > STATIC_TABLE_SIZE => Some(self.entry(*i).clone()),
            Rep::Indexed(_) | Rep::SizeUpdate(_) => None,
            Rep::Incremental(n, v) | Rep::WithoutIndexing(n, v) | Rep::NeverIndexed(n, v) => {
                Some((self.resolve_name(n), v.clone()))
            }
        }
    }

    fn apply(&mut self, reps: &[Rep]) {
        for r in reps {
            if let Rep::Incremental(n, v) = r {
                let n = self.resolve_name(n);
                self.bound += self.name_bound(&n) + Self::plain_bound(v) + 32;
                self.entries.insert(0, (n, v.clone()));
            }
        }
        assert!(self.bound <= 4096, "оценка размера таблицы {} — возможно вытеснение", self.bound);
    }
}

/// Два запроса документа с `Cookie: a=1; b=@@@@` по одному соединению.
#[tokio::test]
async fn cookie_crumbs_indexing_and_huffman_like_chrome() {
    let tls = tls();
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = l.local_addr().unwrap();
    let acceptor = tls.acceptor.clone();
    let (conn_tx, mut conn_rx) = unbounded_channel();
    tokio::spawn(async move {
        let (tcp, _) = l.accept().await.unwrap();
        let tls = acceptor.accept(tcp).await.unwrap();
        let _ = conn_tx.send(serve_blocks(tls));
    });
    let resolve: ResolveOverride = format!("a.test:{}:{}", addr.port(), addr.ip()).parse().unwrap();
    let client = Arc::new(
        Client::builder(profile())
            .ca_pem(tls.ca_pem.into_bytes())
            .allow_private(true)
            .resolve(resolve)
            .build()
            .unwrap(),
    );
    let doc = format!("https://a.test:{}/", addr.port());
    let url = url::Url::parse(&doc).unwrap();
    client.set_document_cookie(&url, "a=1").unwrap();
    // `@` — 13 бит Хаффмана: код длиннее строки.
    client.set_document_cookie(&url, "b=@@@@").unwrap();
    assert_eq!(client.document_cookies(&url), "a=1; b=@@@@");

    let res = client.fetch(FetchRequest::navigate(&doc)).await.unwrap();
    assert_eq!(res.status, 200);
    let mut blocks = conn_rx.recv().await.unwrap();
    let first = parse(&blocks.recv().await.unwrap());
    let res = client.fetch(FetchRequest::navigate(&doc)).await.unwrap();
    assert_eq!(res.status, 200);
    let second = parse(&blocks.recv().await.unwrap());

    // "a=1" Хаффманом (RFC 7541, приложение B): a 00011, = 100000, 1 00001.
    let a = Str { huffman: true, bytes: vec![0x1c, 0x01] };
    let b = Str { huffman: false, bytes: b"b=@@@@".to_vec() };

    // Первый запрос: псевдозаголовки — :method GET, :authority литералом с
    // индексацией, :scheme https, :path / (статическая таблица); обычные
    // поля — только 0x40; cookie — две крошки 0x40 | 32.
    assert_eq!(first[0], Rep::Indexed(2), "{first:?}");
    assert!(matches!(first[1], Rep::Incremental(Name::Index(1), _)), "{first:?}");
    assert_eq!(first[2..4], [Rep::Indexed(7), Rep::Indexed(4)], "{first:?}");
    for r in &first[4..] {
        assert!(matches!(r, Rep::Incremental(..) | Rep::Indexed(_)), "{r:?}");
    }
    let cookies: Vec<&Rep> = first
        .iter()
        .filter(|r| matches!(r, Rep::Incremental(Name::Index(COOKIE), _)))
        .collect();
    assert_eq!(
        cookies,
        [
            &Rep::Incremental(Name::Index(COOKIE), a.clone()),
            &Rep::Incremental(Name::Index(COOKIE), b.clone()),
        ],
    );

    // Второй запрос: обе крошки — индексами динамической таблицы.
    let mut table = Table::default();
    table.apply(&first);
    let cookie_reps: Vec<&Rep> = second
        .iter()
        .filter(|r| table.field(r).is_some_and(|(n, _)| n == Name::Index(COOKIE)))
        .collect();
    assert_eq!(cookie_reps.len(), 2, "{second:?}");
    for r in &cookie_reps {
        assert!(matches!(r, Rep::Indexed(i) if *i > STATIC_TABLE_SIZE), "{r:?}");
    }
    let values: Vec<Str> = cookie_reps.iter().map(|r| table.field(r).unwrap().1).collect();
    assert_eq!(values, [a, b]);
    // Ни одного «никогда не индексировать» и литерала без индексации, кроме
    // псевдозаголовков вне `:authority`.
    for r in first.iter().chain(&second) {
        assert!(!matches!(r, Rep::NeverIndexed(..)), "{r:?}");
        if let Rep::WithoutIndexing(n, _) = r {
            assert!(matches!(n, Name::Index(2..=7)), "{r:?}");
        }
    }
}
