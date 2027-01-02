//! Пределы журнала запросов ([`crate::NetJournal`]): что где хранится, что вытеснено и что об этом
//! узнаёт читатель.

use crate::loader::{Reply, Request, ResourceLoader, Response, Tainting};
use crate::netlog_journal::{Track, event_name};
use crate::netlog_origin::NetOrigin;
use crate::{Body, BodyCapture, BodyLimits, Direction, Initiator, LoadOptions, NET_JOURNAL_HEADS, NET_JOURNAL_RECORDS, NetHop, NetJournal, NetReply, NetSource, NetState, Page, Unread};
use std::sync::Arc;
use untra_dom::{WebSocketCommand, WebSocketRequest};
use url::Url;

fn journal(limits: BodyLimits) -> NetJournal {
    NetJournal::new(BodyCapture::On(limits))
}

fn begin(j: &NetJournal, path: &str, body: Option<&[u8]>) -> Track {
    let mut r = Request::navigation(Url::parse(&format!("http://a.test{path}")).unwrap());
    r.body = body.map(<[u8]>::to_vec);
    j.begin(&r, 1, NetOrigin::default(), false)
}

/// Запрос с ответом `chunks`, доведённый до конца; номер записи.
fn load(j: &NetJournal, path: &str, chunks: &[&[u8]]) -> u64 {
    let mut t = begin(j, path, None);
    let id = t.id();
    for c in chunks {
        t.data(c);
    }
    t.end(None, false);
    id
}

fn body(j: &NetJournal, id: u64) -> Body {
    j.entry(id).unwrap().response_body.clone()
}

fn mem(b: &[u8]) -> Body {
    Body::Mem(Arc::new(b.to_vec()))
}

/// Свой пустой каталог случая; удаляется с концом случая.
struct Dir(std::path::PathBuf);

impl Dir {
    fn new() -> Dir {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("untra-netlog-{}-{n}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        Dir(dir)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn files(dir: &std::path::Path) -> usize {
    std::fs::read_dir(dir).map_or(0, Iterator::count)
}

/// Ровно предел — в памяти, байтом больше — в файле целиком, какими бы кусками тело ни пришло.
#[test]
fn max_body_is_inclusive() {
    let dir = Dir::new();
    let j = journal(BodyLimits { max_body: 4, spill_dir: Some(dir.0.clone()), ..BodyLimits::default() });
    assert_eq!(body(&j, load(&j, "/", &[b"ab", b"cd"])), mem(b"abcd"));
    assert_eq!(files(&dir.0), 0);
    let Body::File { path, len } = body(&j, load(&j, "/", &[b"ab", b"cde", b"f", b"gh"])) else { panic!() };
    assert_eq!((std::fs::read(path).unwrap().as_slice(), len), (&b"abcdefgh"[..], 8));
    let j = journal(BodyLimits { max_body: 4, ..BodyLimits::default() });
    let id = load(&j, "/", &[b"ab", b"cde", b"f"]);
    assert_eq!((body(&j, id), j.entry(id).unwrap().decoded_size), (Body::Truncated { kept: Arc::new(b"abcd".to_vec()), total: 6 }, 6));
    // У усечённого нет запаса памяти сверх счёта.
    let j = journal(BodyLimits { max_body: 1025, ..BodyLimits::default() });
    let Body::Truncated { kept, .. } = body(&j, load(&j, "/", &[&[0; 1024], &[0; 1024]])) else { panic!() };
    assert_eq!((kept.len(), kept.capacity()), (1025, 1025));
}

/// Каталог недоступен — причина в записи, а не молчаливая потеря.
#[test]
fn failed_spill_is_reported() {
    let dir = Dir::new();
    let file = dir.0.join("taken");
    std::fs::write(&file, b"").unwrap();
    let j = journal(BodyLimits { max_body: 1, spill_dir: Some(file), ..BodyLimits::default() });
    let id = load(&j, "/", &[b"abc", b"de"]);
    assert!(matches!(body(&j, id), Body::Unread(Unread::Spill(e)) if e.contains("taken")));
    assert_eq!(j.entry(id).unwrap().decoded_size, 5);
}

/// Одно тело больше всей сессии: остаётся начало, файла нет.
#[test]
fn body_larger_than_the_session() {
    let dir = Dir::new();
    let j = journal(BodyLimits { max_body: 2, max_session: 6, spill_dir: Some(dir.0.clone()) });
    let id = load(&j, "/", &[b"abc", b"def", b"g", b"h"]);
    assert_eq!(body(&j, id), Body::Truncated { kept: Arc::new(b"ab".to_vec()), total: 8 });
    assert_eq!((files(&dir.0), j.dropped().bodies), (0, 0));
}

/// Сверх сессии вытесняются старейшие тела — вместе с файлами; записи остаются и попадают в изменения.
#[test]
fn oldest_bodies_go_first() {
    let dir = Dir::new();
    let j = journal(BodyLimits { max_body: 2, max_session: 8, spill_dir: Some(dir.0.clone()) });
    let (a, b) = (load(&j, "/a", &[b"aaaa"]), load(&j, "/b", &[b"bbbb"]));
    assert_eq!((files(&dir.0), j.dropped().bodies), (2, 0));
    let seen = j.revision();
    let c = load(&j, "/c", &[b"c"]);
    assert_eq!((body(&j, a), body(&j, c)), (Body::Unread(Unread::Evicted), mem(b"c")));
    assert!(matches!(body(&j, b), Body::File { len: 4, .. }));
    assert_eq!((files(&dir.0), j.dropped().bodies), (1, 1));
    assert_eq!(j.changes_since(seen).1.iter().map(|r| r.id).collect::<Vec<_>>(), [a, c]);
}

/// Отданный читателю файл вытеснение не удаляет — ни предел тел, ни уход записи; опоздавшему отдавать нечего.
#[test]
fn a_kept_file_outlives_its_record() {
    let dir = Dir::new();
    let j = journal(BodyLimits { max_body: 2, max_session: 8, spill_dir: Some(dir.0.clone()) });
    let file = |id| match body(&j, id) {
        Body::File { path, .. } => path,
        b => panic!("{b:?}"),
    };
    let (a, late) = (load(&j, "/a", &[b"aaaa"]), load(&j, "/late", &[b"bbbb"]));
    let (a, late) = (file(a), file(late));
    assert!(j.keep_file(&a));
    let c = file(load(&j, "/c", &[b"cccc"]));
    load(&j, "/d", &[b"dddd"]);
    assert_eq!((std::fs::read(&a).unwrap(), late.exists(), j.dropped().bodies), (b"aaaa".to_vec(), false, 2));
    assert!(!j.keep_file(&late));
    assert!(j.keep_file(&c));
    for _ in 0..=NET_JOURNAL_RECORDS {
        load(&j, "/", &[]);
    }
    assert!(a.exists() && c.exists() && j.entry(3).is_none());
}

/// Тело запроса, повторённое звеном 307, хранится один раз и вытесняется у обоих.
#[test]
fn request_body_is_shared_by_the_chain() {
    let dir = Dir::new();
    let j = journal(BodyLimits { max_body: 2, max_session: 5, spill_dir: Some(dir.0.clone()) });
    let t = begin(&j, "/307", Some(b"post"));
    t.probe().received(NetHop { reply: NetReply { status: 307, ..NetReply::default() }, ..NetHop::default() });
    t.probe().hop("GET", "http://a.test/end", true);
    t.end(None, false);
    let bodies = || j.chain(1).iter().map(|r| r.request_body.clone()).collect::<Vec<_>>();
    assert!(matches!(&bodies()[..], [Body::File { len: 4, .. }, Body::File { len: 4, .. }]) && files(&dir.0) == 1);
    load(&j, "/", &[b"xy"]);
    assert_eq!(bodies(), [Body::Unread(Unread::Evicted), Body::Unread(Unread::Evicted)]);
    assert_eq!((files(&dir.0), j.dropped().bodies), (0, 1));
}

/// Кадры соединения считаются в тот же предел: старейшие уходят, номера остальных не сдвигаются.
#[test]
fn oldest_frames_go_first() {
    let j = journal(BodyLimits { max_session: 400, ..BodyLimits::default() });
    let r = WebSocketRequest { url: "ws://a.test/".into(), origin: "http://a.test".into(), top_frame: None, protocols: Vec::new(), agent: None };
    let s = j.socket(&r, 1, NetSource::Page, Initiator::default());
    for t in ["one", "two", "three", "four", "five"] {
        s.sent(&WebSocketCommand::Text(t.into()));
    }
    let left = j.frames(1, 0);
    let gone = j.dropped().frames;
    assert!(gone >= 1 && left.len() as u64 == 5 - gone, "{gone}");
    assert_eq!((left[0].0, left.last().unwrap().0, j.entry(1).unwrap().frames), (gone, 4, 5));
    assert_eq!((left.last().unwrap().1.direction, &left.last().unwrap().1.data), (Direction::Send, &mem(b"five")));
    assert_eq!(j.frames(1, 4).len(), 1);
}

/// Записей не больше [`NET_JOURNAL_RECORDS`]: завершившаяся раньше всех уходит с файлом и освобождает место в сессии,
/// идущая остаётся и принимает исход.
#[test]
fn oldest_records_go_first() {
    let dir = Dir::new();
    let j = journal(BodyLimits { max_body: 1, max_session: 4, spill_dir: Some(dir.0.clone()) });
    load(&j, "/first", &[b"abc"]);
    let late = begin(&j, "/late", None);
    assert_eq!(files(&dir.0), 1);
    for _ in 0..NET_JOURNAL_RECORDS {
        load(&j, "/", &[]);
    }
    late.end(None, false);
    assert_eq!((j.dropped().records, files(&dir.0)), (2, 0));
    assert!(j.entry(1).is_none() && j.entry(3).is_none());
    assert_eq!(j.entry(2).unwrap().state, NetState::Finished);
    let all = j.changes_since(0).1;
    assert_eq!((all.len(), all[0].id, all[1].id), (NET_JOURNAL_RECORDS, 2, 4));
    let id = load(&j, "/", &[b"def"]);
    assert!(matches!(body(&j, id), Body::File { len: 3, .. }) && j.dropped().bodies == 0, "{:?}", j.dropped());
}

/// Полный журнал: звено после 307 держит тело в файле, хотя прошлое звено тут же ушло, — и когда завершённых, кроме
/// него, нет, и когда есть ушедшие раньше.
#[test]
fn a_redirect_in_a_full_journal_keeps_the_body() {
    for running in [true, false] {
        let dir = Dir::new();
        let j = journal(BodyLimits { max_body: 1, spill_dir: Some(dir.0.clone()), ..BodyLimits::default() });
        let t = begin(&j, "/307", Some(b"post"));
        let rest: Vec<_> = (1..NET_JOURNAL_RECORDS).map(|_| begin(&j, "/", None)).collect();
        let _rest = if running {
            rest
        } else {
            rest.into_iter().for_each(|t| t.end(None, false));
            Vec::new()
        };
        assert_eq!((j.dropped().records, j.held().0), (0, 4));
        t.probe().received(NetHop { reply: NetReply { status: 307, ..NetReply::default() }, ..NetHop::default() });
        t.probe().hop("POST", "http://a.test/end", true);
        let next = t.id();
        t.end(None, false);
        let Body::File { path, len: 4 } = j.entry(next).unwrap().request_body.clone() else { panic!("{:?}", j.entry(next)) };
        assert_eq!(std::fs::read(path).unwrap(), b"post");
        assert_eq!((j.dropped().records, j.entry(1).is_none(), j.held().0), (1, running, 4));
    }
}

/// Долгое соединение кончилось при полном журнале: исход виден и после следующих запросов — первыми уходят
/// завершившиеся раньше него.
#[test]
fn a_late_outcome_is_seen() {
    let j = journal(BodyLimits::default());
    let r = WebSocketRequest { url: "ws://a.test/".into(), origin: "http://a.test".into(), top_frame: None, protocols: Vec::new(), agent: None };
    let socket = j.socket(&r, 1, NetSource::Page, Initiator::default());
    let events = stream(&j);
    for _ in 0..NET_JOURNAL_RECORDS {
        load(&j, "/", &[]);
    }
    let seen = j.revision();
    drop(socket);
    events.end(None, false);
    for _ in 0..10 {
        load(&j, "/", &[]);
    }
    let new: Vec<_> = j.changes_since(seen).1.iter().map(|r| (r.id, r.state.clone())).take(2).collect();
    assert_eq!(new, [(1, NetState::Cancelled), (2, NetState::Finished)]);
    // Их очередь приходит после всех, кто завершился раньше.
    for _ in 0..NET_JOURNAL_RECORDS - 12 {
        load(&j, "/", &[]);
    }
    assert!(j.entry(1).is_some() && j.entry(2).is_some());
    load(&j, "/", &[]);
    assert!(j.entry(1).is_none() && j.entry(2).is_some());
}

/// Поток `EventSource`: запись и её ручка.
fn stream(j: &NetJournal) -> Track {
    let r = Request::navigation(Url::parse("http://a.test/events").unwrap());
    j.begin(&r, 1, NetOrigin { event_source: true, ..NetOrigin::default() }, false)
}

/// Имя события `EventSource` — в пределе сессии, и когда тела не собираются.
#[test]
fn event_names_are_counted() {
    let name = "n".repeat(1000);
    let event = format!("event: {name}\ndata: x\n\n");
    for (capture, data) in [(BodyCapture::Off, 0), (BodyCapture::On(BodyLimits::default()), 1)] {
        let j = NetJournal::new(capture);
        let mut t = stream(&j);
        let before = j.held().0;
        t.data(event.as_bytes());
        assert_eq!(j.frames(1, 0)[0].1.event.as_deref(), Some(name.as_str()));
        assert!(j.held().0 - before >= 1000 + data, "{:?}", j.held());
    }
    // Без сбора тел предел — по умолчанию.
    let j = NetJournal::new(BodyCapture::Off);
    let mut t = stream(&j);
    let long = format!("event: {}\ndata: x\n\n", "n".repeat(64 * 1024));
    let fit = BodyLimits::default().max_session as usize / (64 * 1024);
    for _ in 0..fit + 10 {
        t.data(long.as_bytes());
    }
    assert!(j.dropped().frames >= 10 && j.held().0 <= BodyLimits::default().max_session, "{:?}", j.dropped());
    drop((t, j));
    let j = journal(BodyLimits { max_session: 3000, ..BodyLimits::default() });
    let mut t = stream(&j);
    for _ in 0..5 {
        t.data(event.as_bytes());
    }
    assert_eq!((j.frames(1, 0).len(), j.dropped().frames), (2, 3));
}

/// Неоконченное событие `EventSource` держит в памяти не больше предела тела и имени, сколько бы ни пришло
/// без конца строки или без пустой строки; законченное сохраняет полную длину данных.
#[test]
fn an_unfinished_event_is_bounded() {
    const MB: usize = 1024 * 1024;
    let chunk = vec![b'x'; MB];
    let lines = b"data: 0123456789\n".repeat(MB / 17);
    for capture in [BodyCapture::Off, BodyCapture::On(BodyLimits { max_body: 1000, ..BodyLimits::default() })] {
        for (head, more) in [("data: ", &chunk), ("event: ", &chunk), ("id: ", &chunk), ("", &chunk), (":", &chunk), ("", &lines)] {
            let j = NetJournal::new(capture.clone());
            let mut t = stream(&j);
            t.data(head.as_bytes());
            for _ in 0..4 {
                t.data(more);
            }
            assert!(t.unfinished() <= 70_000, "{capture:?} {head:?}: {}", t.unfinished());
        }
    }
    let j = journal(BodyLimits { max_body: 4, ..BodyLimits::default() });
    let mut t = stream(&j);
    t.data(b"data: ab");
    t.data(b"cdef\ndata: gh\n\n");
    assert_eq!(j.frames(1, 0)[0].1.data, Body::Truncated { kept: Arc::new(b"abcd".to_vec()), total: 9 });
}

/// Как бы поток ни резали на куски, события те же.
#[test]
fn event_stream_chunks_do_not_matter() {
    const STREAM: &[u8] = b"\xEF\xBB\xBFdata: one\n\n: note\nevent: e\rdata:  two\r\ndata:three\r\n\r\nevent\ndata\n\ndata\ndata\n\ndatax: no\n\nevent: lost\n\n\xEF\xBB\xBFdata: no\ndata: a:b\n\ndata: cut";
    let events = |size: usize| {
        let j = journal(BodyLimits::default());
        let mut t = stream(&j);
        STREAM.chunks(size).for_each(|c| t.data(c));
        j.frames(1, 0).into_iter().map(|(_, f)| (f.event.unwrap(), f.data)).collect::<Vec<_>>()
    };
    let want = [("message", mem(b"one")), ("e", mem(b" two\nthree")), ("message", Body::None), ("message", mem(b"\n")), ("message", mem(b"a:b"))];
    for size in 1..=STREAM.len() {
        assert_eq!(events(size), want.clone().map(|(n, d)| (n.to_string(), d)), "{size}");
    }
}

/// Большое событие уходит в файл целиком; неоконченное с концом запроса файла не оставляет.
#[test]
fn an_unfinished_event_leaves_no_file() {
    let dir = Dir::new();
    let j = journal(BodyLimits { max_body: 4, max_session: 1 << 20, spill_dir: Some(dir.0.clone()) });
    let mut t = stream(&j);
    t.data(b"data: abc\ndata: def\n\n");
    let Body::File { path, len: 7 } = j.frames(1, 0)[0].1.data.clone() else { panic!("{:?}", j.frames(1, 0)) };
    assert_eq!(std::fs::read(path).unwrap(), b"abc\ndef");
    t.data(b"data: 0123456789");
    t.end(None, false);
    // Событие и тело ответа.
    assert_eq!((files(&dir.0), j.frames(1, 0).len()), (2, 1));
}

/// Адреса и заголовки записей — в своём пределе, откуда бы ни пришли и собираются ли тела: сверх него уходят
/// старейшие записи, тела новых остаются.
#[test]
fn urls_and_headers_are_bounded() {
    const MB: usize = 1024 * 1024;
    let long = "x".repeat(MB);
    let over = NET_JOURNAL_HEADS as usize / MB + 8;
    let field = || vec![("x-long".to_string(), long.clone())];
    let plain = || Request::navigation(Url::parse("http://a.test/").unwrap());
    type Case<'a> = (&'a str, Box<dyn Fn(&NetJournal) + 'a>);
    let cases: Vec<Case> = vec![
        ("url", Box::new(|j| drop(begin(j, &format!("/{long}"), None)))),
        ("method", Box::new(|j| {
            let mut r = plain();
            r.method = long.clone();
            drop(j.begin(&r, 1, NetOrigin::default(), false));
        })),
        ("status text", Box::new(|j| {
            begin(j, "/", None).probe().received(NetHop { reply: NetReply { status: 200, status_text: long.clone(), ..NetReply::default() }, ..NetHop::default() });
        })),
        ("many short headers", Box::new(|j| begin(j, "/", None).probe().sent(vec![(String::new(), String::new()); MB / 48 + 1]))),
        ("author headers", Box::new(|j| {
            let mut r = plain();
            r.headers = field();
            drop(j.begin(&r, 1, NetOrigin::default(), false));
        })),
        ("initiator", Box::new(|j| {
            let initiator = Initiator { url: Some(long.clone()), ..Initiator::default() };
            drop(j.begin(&plain(), 1, NetOrigin { initiator, ..NetOrigin::default() }, false));
        })),
        ("sent", Box::new(|j| begin(j, "/", None).probe().sent(field()))),
        ("received", Box::new(|j| {
            begin(j, "/", None).probe().received(NetHop { reply: NetReply { status: 200, headers: field(), ..NetReply::default() }, ..NetHop::default() });
        })),
        ("hop", Box::new(|j| {
            let t = begin(j, "/", None);
            t.probe().received(NetHop::default());
            t.probe().hop("GET", &format!("http://a.test/{long}"), false);
        })),
        ("preflight", Box::new(|j| drop(begin(j, "/", None).probe().preflight(&format!("http://a.test/{long}"))))),
        ("error", Box::new(|j| begin(j, "/", None).end(Some(&long), false))),
        ("socket", Box::new(|j| {
            let r = WebSocketRequest { url: "ws://a.test/".into(), origin: "http://a.test".into(), top_frame: None, protocols: Vec::new(), agent: None };
            j.socket(&r, 1, NetSource::Page, Initiator::default()).handshake(&field(), 101, "", &[]);
        })),
    ];
    for (name, case) in &cases {
        for capture in [BodyCapture::Off, BodyCapture::On(BodyLimits::default())] {
            let on = capture != BodyCapture::Off;
            let j = NetJournal::new(capture);
            for _ in 0..over {
                case(&j);
            }
            assert!(j.dropped().records >= 8, "{name}: {:?}", j.dropped());
            let id = load(&j, "/", &[b"ab"]);
            assert_eq!(body(&j, id), if on { mem(b"ab") } else { Body::Off }, "{name}");
        }
    }
}

/// Вытеснение по адресам и заголовкам щадит идущие записи: у открытых `WebSocket` и `EventSource` кадры и исход идут
/// дальше. Идущая уходит, только когда завершённых нет; предел держится и тогда.
#[test]
fn running_records_outlive_finished_ones() {
    const MB: usize = 1024 * 1024;
    let long = format!("/{}", "x".repeat(MB));
    let over = NET_JOURNAL_HEADS as usize / MB + 8;
    let j = journal(BodyLimits::default());
    let r = WebSocketRequest { url: "ws://a.test/".into(), origin: "http://a.test".into(), top_frame: None, protocols: Vec::new(), agent: None };
    let socket = j.socket(&r, 1, NetSource::Page, Initiator::default());
    let mut events = stream(&j);
    let chain = begin(&j, "/a", None);
    let flood = || {
        for _ in 0..over {
            load(&j, &long, &[]);
        }
    };
    flood();
    assert!(j.dropped().records >= 8 && j.held().2 <= NET_JOURNAL_HEADS, "{:?} {:?}", j.dropped(), j.held());
    socket.sent(&WebSocketCommand::Text("late".into()));
    events.data(b"data: late\n\n");
    chain.probe().received(NetHop::default());
    chain.probe().hop("GET", "http://a.test/b", false);
    let last = chain.id();
    flood();
    assert_eq!([j.frames(1, 0)[0].1.data.clone(), j.frames(2, 0)[0].1.data.clone()], [mem(b"late"), mem(b"late")]);
    drop(socket);
    events.end(None, false);
    chain.end(None, false);
    let state = |id| j.entry(id).map(|r| r.state.clone());
    assert_eq!([state(1), state(2), state(last)], [Some(NetState::Cancelled), Some(NetState::Finished), Some(NetState::Finished)]);

    let j = journal(BodyLimits::default());
    load(&j, "/done", &[]);
    let running: Vec<_> = (0..over).map(|_| begin(&j, &long, None)).collect();
    let left: Vec<_> = j.changes_since(0).1.iter().map(|r| r.id).collect();
    assert!(j.held().2 <= NET_JOURNAL_HEADS && j.dropped().records as usize == over + 1 - left.len(), "{:?}", j.held());
    assert_eq!((left[0], *left.last().unwrap()), (j.dropped().records + 1, over as u64 + 1));
    // Одна запись больше предела — журнал пуст, а не в цикле.
    let huge = begin(&j, &long.repeat(NET_JOURNAL_HEADS as usize / MB + 1), None);
    assert_eq!((j.changes_since(0).1.len(), j.held().2), (0, 0));
    huge.end(None, false);
    drop(running);
    let id = load(&j, "/", &[b"ab"]);
    assert_eq!(body(&j, id), mem(b"ab"));
}

/// Длинный адрес `data:` в записи обрезан и помечен — журнала он не вытесняет; адрес, уходящий на сервер, цел.
#[test]
fn data_urls_are_cut() {
    let data = format!("data:text/plain,{}", "x".repeat(5 * 1024 * 1024));
    let j = journal(BodyLimits::default());
    let first = load(&j, "/first", &[]);
    let start = |url: &str, initiator: Option<&str>| {
        let r = Request::navigation(Url::parse(url).unwrap());
        let initiator = Initiator { url: initiator.map(Into::into), ..Initiator::default() };
        let mut t = j.begin(&r, 1, NetOrigin { initiator, ..NetOrigin::default() }, false);
        t.data(b"xx");
        let id = t.id();
        t.end(None, false);
        j.entry(id).unwrap()
    };
    let cut = format!("{}…{}", &data[..1024], data.len());
    for _ in 0..20 {
        let r = start(&data, Some(&data));
        assert_eq!((&r.url, r.initiator.url.as_ref(), &r.response_body), (&cut, Some(&cut), &mem(b"xx")));
    }
    assert!(j.entry(first).is_some() && j.dropped().records == 0);
    let fits = &data[..1024];
    assert_eq!(start(fits, None).url, fits);
    let sent = format!("http://a.test/{}", "x".repeat(5000));
    assert_eq!(start(&sent, Some(&sent)).url, sent);
    // Знак `…` в самом адресе закодирован — с пометкой не спутать.
    assert_eq!(start("data:text/plain,…", None).url, "data:text/plain,%E2%80%A6");
}

/// Имя файла кадра не повторяется: путь вытесненного кадра не отдаёт чужой.
#[test]
fn frame_files_have_their_own_names() {
    let dir = Dir::new();
    let limits = || BodyLimits { max_body: 1, max_session: 400, spill_dir: Some(dir.0.clone()) };
    let paths = |j: &NetJournal, send: &mut dyn FnMut(&str)| {
        let mut seen = std::collections::BTreeSet::new();
        for text in ["aa", "bb", "cc", "dd", "ee", "ff"] {
            send(text);
            let Body::File { path, .. } = j.frames(1, 0).last().unwrap().1.data.clone() else { panic!("{:?}", j.frames(1, 0)) };
            assert_eq!(std::fs::read(&path).unwrap(), text.as_bytes());
            assert!(seen.insert(path), "{text}");
        }
        assert!(j.dropped().frames >= 3);
    };
    let j = journal(limits());
    let r = WebSocketRequest { url: "ws://a.test/".into(), origin: "http://a.test".into(), top_frame: None, protocols: Vec::new(), agent: None };
    let s = j.socket(&r, 1, NetSource::Page, Initiator::default());
    paths(&j, &mut |t| s.sent(&WebSocketCommand::Text(t.into())));
    let j = journal(limits());
    let mut t = stream(&j);
    paths(&j, &mut |text| t.data(format!("data: {text}\n\n").as_bytes()));
}

/// Имя события длиннее 64 КБ обрезано по целому знаку; предел — у раскодированного.
#[test]
fn a_long_event_name_is_cut() {
    const MAX: usize = 64 * 1024;
    let named = |name: &[u8]| {
        let j = NetJournal::new(BodyCapture::Off);
        let mut t = stream(&j);
        t.data(&[b"event: ", name, b"\ndata: x\n\n"].concat());
        j.frames(1, 0)[0].1.event.clone().unwrap()
    };
    assert_eq!(named(&b"n".repeat(MAX + 10)), "n".repeat(MAX));
    assert_eq!(named(&b"\xFF".repeat(MAX)), "\u{FFFD}".repeat(MAX / 3));
    for lead in 0..4 {
        let name = "n".repeat(lead) + &"😀".repeat(MAX / 4 + 1);
        assert_eq!(named(name.as_bytes()), name[..name.floor_char_boundary(MAX)], "{lead}");
    }
    // Запаса памяти сверх счёта нет.
    let name = event_name(&b"\xFF".repeat(MAX));
    assert!(name.capacity() < name.len() + 64, "{} {}", name.capacity(), name.len());
}

/// Очередь вытеснения не копит номера ушедших записей.
#[test]
fn gone_records_leave_the_queue() {
    let j = journal(BodyLimits::default());
    for _ in 0..3 * NET_JOURNAL_RECORDS {
        load(&j, "/", &[b"ab"]);
    }
    let (stored, queue, _) = j.held();
    assert_eq!(stored, 2 * NET_JOURNAL_RECORDS as u64);
    assert!(queue <= 2 * NET_JOURNAL_RECORDS + 1024, "{queue}");
}

/// Запись ушла раньше конца тела — файла тела не остаётся.
#[test]
fn a_gone_record_leaves_no_file() {
    let dir = Dir::new();
    let j = journal(BodyLimits { max_body: 1, spill_dir: Some(dir.0.clone()), ..BodyLimits::default() });
    let mut late = begin(&j, "/late", None);
    late.data(b"abc");
    assert_eq!(files(&dir.0), 1);
    // Уходит идущая, только когда завершённых нет.
    let _running: Vec<_> = (0..NET_JOURNAL_RECORDS).map(|_| begin(&j, "/", None)).collect();
    assert!(j.entry(1).is_none());
    late.end(None, false);
    assert_eq!(files(&dir.0), 0);
}

/// Перезапуск цепочки с начала (`Critical-CH`): тело первого запроса снова уходит, хотя у прошлого звена его не было;
/// и пока звено его держит, оно в счёте сессии, даже если первая запись ушла.
#[test]
fn a_restarted_chain_repeats_the_body() {
    let j = journal(BodyLimits::default());
    let t = begin(&j, "/a", Some(b"b=1"));
    for (method, to, has_body) in [("GET", "http://a.test/b", false), ("POST", "http://a.test/a", true)] {
        t.probe().received(NetHop::default());
        t.probe().hop(method, to, has_body);
    }
    let sent = |id| j.entry(id).map(|r| (r.url.clone(), r.request_body.clone())).unwrap();
    assert_eq!([sent(1), sent(2), sent(3)], [("/a", mem(b"b=1")), ("/b", Body::None), ("/a", mem(b"b=1"))].map(|(p, b)| (format!("http://a.test{p}"), b)));
    for _ in 0..NET_JOURNAL_RECORDS - 2 {
        load(&j, "/", &[]);
    }
    assert!(j.entry(1).is_none());
    assert_eq!((sent(3).1, j.held().0), (mem(b"b=1"), 3));
}

/// Отменённый запрос — отмена, даже если загрузчик закончил его ошибкой обрыва.
#[test]
fn cancelled_is_not_a_failure() {
    let j = journal(BodyLimits::default());
    let t = begin(&j, "/", None);
    t.end(Some("net::ERR_ABORTED"), true);
    let t = begin(&j, "/", None);
    t.end(Some("net::ERR_FAILED"), false);
    assert_eq!(j.entry(1).unwrap().state, NetState::Cancelled);
    assert_eq!(j.entry(2).unwrap().state, NetState::Failed("net::ERR_FAILED".into()));
}

/// Отмена обрывает только неоконченный ответ: пришедший целиком и тот, что кончился заголовками, — окончены.
#[test]
fn cancelled_after_the_end() {
    let j = journal(BodyLimits::default());
    begin(&j, "/", None).end(None, true);
    assert_eq!(j.entry(1).unwrap().state, NetState::Finished);
    let head = |method: &str, status, headers: &[(&str, &str)]| {
        let mut r = Request::navigation(Url::parse("http://a.test/").unwrap());
        r.method = method.into();
        let t = j.begin(&r, 1, NetOrigin::default(), false);
        let headers = headers.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect();
        t.probe().received(NetHop { reply: NetReply { status, headers, ..NetReply::default() }, ..NetHop::default() });
        let id = t.id();
        t.abandon(true);
        let r = j.entry(id).unwrap();
        (r.state.clone(), r.encoded_size)
    };
    let (ended, cut) = ((NetState::Finished, Some(0)), (NetState::Cancelled, None));
    assert_eq!([head("GET", 204, &[]), head("GET", 304, &[]), head("HEAD", 200, &[]), head("GET", 205, &[("Content-Length", "0")])], [(); 4].map(|()| ended.clone()));
    assert_eq!([head("GET", 200, &[]), head("GET", 200, &[("Content-Length", "10")])], [(); 2].map(|()| cut.clone()));
}

/// Ноль байтов тела известен без замера: перенаправление с `Content-Length: 0` и рукопожатие WebSocket. У перенаправления
/// с телом, которое никто не читал, размер неизвестен; у отменённого сокета исход — отмена.
#[test]
fn a_reply_without_a_body_weighs_zero() {
    let j = journal(BodyLimits::default());
    let hop = |status, len: &str| NetHop {
        reply: NetReply { status, headers: vec![("Content-Length".into(), len.into())], ..NetReply::default() },
        ..NetHop::default()
    };
    let t = begin(&j, "/a", None);
    for (len, to) in [("0", "http://a.test/b"), ("5", "http://a.test/c")] {
        t.probe().received(hop(302, len));
        t.probe().hop("GET", to, false);
    }
    let size = |id| j.entry(id).map(|r| (r.state.clone(), r.encoded_size)).unwrap();
    assert_eq!([size(1), size(2)], [(NetState::Finished, Some(0)), (NetState::Finished, None)]);
    let t = begin(&j, "/ws", None);
    let id = t.id();
    t.probe().received(NetHop { reply: NetReply { status: 101, ..NetReply::default() }, ..NetHop::default() });
    t.abandon(true);
    assert_eq!(size(id), (NetState::Cancelled, Some(0)));
}

/// Загрузчик, бросающий тело: `/drop` — сразу, `/hold` — после отмены страницей. На проводе — 31 байт.
struct Cut;

impl ResourceLoader for Cut {
    fn start(&self, request: Request, reply: Reply) {
        let head = |body: &[u8]| Response {
            status: 200,
            status_text: "OK".into(),
            headers: vec![("content-type".into(), "text/html".into())],
            body: body.to_vec(),
            url: request.url.clone(),
            redirects: Vec::new(),
            tainting: Tainting::Basic,
            nav: None,
        };
        let wait = match request.url.path() {
            "/drop" => false,
            "/hold" => true,
            _ => return reply.send(Ok(head(b"<!DOCTYPE html>"))),
        };
        let mut sink = reply.stream(head(b"pa"));
        std::thread::spawn(move || {
            sink.push(b"rt".to_vec());
            sink.measured(Some(31), -1.0);
            while wait && !sink.is_cancelled() {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        });
    }
}

/// Тело брошено без исхода: сколько пришло по проводу, записано — и у потока страницы, и у ответа, ждущего целиком.
#[test]
fn dropped_body_keeps_its_wire_size() {
    let j = journal(BodyLimits::default());
    let open = |path: &str| {
        let opts = LoadOptions { loader: Some(Arc::new(Cut)), net_journal: Some(j.clone()), ..LoadOptions::DEFAULT };
        Page::load_url(Url::parse(&format!("http://a.test{path}")).unwrap(), opts)
    };
    let settled = |path: &str| {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let r = j.changes_since(0).1.into_iter().find(|r| r.url.ends_with(path));
            if let Some(r) = r.filter(|r| r.state != NetState::Pending) {
                return r;
            }
            assert!(std::time::Instant::now() < until, "{path}");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    };
    let mut p = open("/").unwrap();
    let run = "(async () => {
        const c = new AbortController(), r = await fetch('/hold', {signal: c.signal}), b = r.body.getReader();
        await b.read(); c.abort(); return b.read().catch(e => e.name);
    })()";
    assert_eq!(p.evaluate(run).unwrap(), "AbortError");
    let r = settled("/hold");
    assert_eq!((&r.state, r.encoded_size, r.decoded_size), (&NetState::Cancelled, Some(31), 4));
    let _ = open("/drop");
    let r = settled("/drop");
    assert_eq!((matches!(r.state, NetState::Failed(_)), r.encoded_size, r.decoded_size), (true, Some(31), 4));
}

/// Кадры `console.*` и ошибок — только у страницы, чью консоль читают; журнала самого по себе мало.
#[test]
fn console_stacks_need_a_reader() {
    let html = "<script>const deep = (n, f) => n ? deep(n - 1, f) : f(); Error.stackTraceLimit = 50;
        deep(40, () => console.log('c')); setTimeout(() => deep(20, () => { throw new Error('e'); }), 0);</script>";
    let depth = |net_journal: Option<NetJournal>| {
        let mut p = Page::load_with(html.as_bytes(), LoadOptions { net_journal, ..LoadOptions::DEFAULT }).unwrap();
        p.evaluate("new Promise(r => setTimeout(r, 10))").unwrap();
        let (said, thrown) = (p.console_log(), p.exception_log_after(0));
        assert_eq!((said.len(), thrown.len()), (1, 1));
        (said[0].stack.len(), thrown[0].stack.len())
    };
    let silent = journal(BodyLimits::default());
    assert_eq!(depth(None), (1, 0));
    assert_eq!(depth(Some(silent.clone())), (1, 0));
    assert_eq!(depth(Some(silent.with_console().clone())), (usize::try_from(crate::console::JOURNAL_STACK).unwrap(), 23));
}

/// Поток погиб в загрузчике, до сети: `Reply` сброшен раскруткой стека, и запись закрыта — исхода никто не ждёт.
#[test]
fn a_dead_thread_closes_its_request() {
    struct Dies;
    impl ResourceLoader for Dies {
        fn start(&self, _: Request, _reply: Reply) {
            panic!("поток погиб");
        }
    }
    let log = crate::netlog::NetLog::new(false, None);
    let loader = crate::netlog::wrap(Arc::new(Dies), &log);
    let request = Request::navigation(Url::parse("http://a.test/").unwrap());
    assert!(std::thread::spawn(move || loader.start(request, Reply::channel().0)).join().is_err());
    let entries = crate::NetWatch::of(&log).changes_since(0).1;
    assert_eq!(entries.iter().map(|e| (e.failed.is_some(), e.duration_ms.is_some())).collect::<Vec<_>>(), [(true, true)]);
}

/// События `EventSource` — в пределе тел: старейшие уходят по одному, служебные поля в счёте, вытесненная запись забирает свои.
#[test]
fn event_source_events_stay_within_the_body_budget() {
    struct Hangs(std::sync::Mutex<Vec<Reply>>);
    impl ResourceLoader for Hangs {
        fn start(&self, _: Request, reply: Reply) {
            self.0.lock().unwrap().push(reply);
        }
    }
    let log = crate::netlog::NetLog::new(true, None);
    let loader = crate::netlog::wrap(Arc::new(Hangs(Default::default())), &log);
    let ask = || loader.start(Request::navigation(Url::parse("http://a.test/sse").unwrap()), Reply::channel().0);
    let watch = crate::NetWatch::of(&log);
    let events = |since: u64| watch.changes_since(since).1.into_iter().flat_map(|e| e.events).map(|m| m.id.clone()).collect::<Vec<_>>();
    ask();
    let data = "d".repeat(crate::NET_BODY_BUDGET / 4);
    for id in ["1", "2", "3", "4", "5"] {
        crate::netlog::event(&log, 0, Some("message"), id, &data, 0);
    }
    assert_eq!(events(0), ["3", "4", "5"]);
    // Пустое событие не бесплатно: предел держит и их.
    crate::netlog::event(&log, 0, Some(""), "", &data[..data.len() - 1000], 0);
    let seen = watch.revision();
    for _ in 0..100 {
        crate::netlog::event(&log, 0, Some(""), "", "", 0);
    }
    assert_eq!(events(seen).len(), 100);
    assert_eq!(events(0).len(), 103);
    (0..crate::NET_LOG_ENTRIES).for_each(|_| ask());
    assert!(events(0).is_empty());
    for id in ["6", "7", "8"] {
        crate::netlog::event(&log, 1, Some("message"), id, &data, 0);
    }
    assert_eq!(events(0), ["6", "7", "8"]);
}
