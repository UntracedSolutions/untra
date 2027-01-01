use super::*;
use crate::idb::{IndexKey, MemoryIdbBackend};

const O: &str = "https://a.test";

fn host() -> (IdbHost, Arc<MemoryIdbBackend>) {
    let b = Arc::new(MemoryIdbBackend::new());
    (IdbHost::new(b.clone()), b)
}

fn num(n: f64) -> IdbKey {
    IdbKey::Number(n)
}

/// Открыть базу версии `v` и в `upgradeneeded` выполнить `f`; соединение.
fn open_with(h: &IdbHost, c: ClientId, name: &str, v: u64, f: impl FnOnce(TxId)) -> ConnId {
    h.open(c, O, name, Some(v), 1);
    let m = h.take_messages(c);
    let Some(Message::UpgradeNeeded { conn, tx, .. }) = m.first().cloned() else { panic!("{m:?}") };
    f(tx);
    h.commit(tx);
    let m: Vec<Message> = h.take_messages(c).into_iter().filter(|m| !matches!(m, Message::Result { .. })).collect();
    assert!(matches!(m[..], [Message::Complete { .. }, Message::Opened { conn: c2, .. }] if c2 == conn), "{m:?}");
    conn
}

fn put(h: &IdbHost, tx: TxId, store: i64, key: Option<IdbKey>, v: u8) {
    h.request(tx, 0, Op::Put { store, value: vec![v], key, index_keys: vec![], add: false });
}

fn results(h: &IdbHost, c: ClientId) -> Vec<Result<Response, DomError>> {
    h.take_messages(c)
        .into_iter()
        .filter_map(|m| match m {
            Message::Result { result, .. } => Some(result),
            _ => None,
        })
        .collect()
}

fn cursor_keys(h: &IdbHost, c: ClientId, tx: TxId, source: Source, range: KeyRange, direction: Direction) -> Vec<(IdbKey, IdbKey)> {
    h.request(tx, 0, Op::OpenCursor { source, range, direction, key_only: true });
    let mut out = Vec::new();
    loop {
        let r = results(h, c);
        let Some(Ok(Response::Cursor(Some(p)))) = r.last().cloned() else { return out };
        out.push((p.key.clone(), p.primary_key.clone()));
        h.request(tx, 0, Op::Continue { cursor: p.cursor, key: None, primary_key: None });
    }
}

#[test]
fn upgrade_put_get_and_persist() {
    let (h, b) = host();
    let c = h.connect_client(None);
    let mut store = 0;
    let conn = open_with(&h, c, "db", 2, |tx| {
        store = h.create_store(tx, "s", KeyPath::None, false).unwrap();
        put(&h, tx, store, Some(IdbKey::string("a")), 1);
    });
    let tx = h.transaction(conn, vec![store], Mode::ReadOnly, Durability::Default).unwrap();
    h.request(tx, 0, Op::Get { source: Source::Store(store), range: KeyRange::only(IdbKey::string("a")), what: What::Values });
    h.request(tx, 0, Op::Put { store, value: vec![], key: Some(num(1.0)), index_keys: vec![], add: false });
    h.commit(tx);
    let r = results(&h, c);
    assert!(matches!(&r[0], Ok(Response::Value(Some(v))) if v.bytes == [1]));
    assert_eq!(r[1].as_ref().unwrap_err().name, "ReadOnlyError");

    // Новый брокер над тем же бэкендом видит базу.
    let h2 = IdbHost::new(b);
    let c2 = h2.connect_client(None);
    h2.databases(c2, O, 7);
    assert_eq!(h2.take_messages(c2), vec![Message::Databases { req: 7, list: vec![("db".into(), 2)] }]);
    h2.open(c2, O, "db", None, 1);
    let m = h2.take_messages(c2);
    let [Message::Opened { meta, .. }] = &m[..] else { panic!("{m:?}") };
    assert_eq!((meta.version, meta.stores[0].name.as_str()), (2, "s"));
}

#[test]
fn version_error_and_aborted_upgrade() {
    let (h, _) = host();
    let c = h.connect_client(None);
    let conn = open_with(&h, c, "db", 3, |_| {});
    h.close(conn);
    h.open(c, O, "db", Some(2), 5);
    let m = h.take_messages(c);
    let [Message::OpenFailed { req: 5, error }] = &m[..] else { panic!("{m:?}") };
    assert_eq!(error.message, "The requested version (2) is less than the existing version (3).");

    // Отмена апгрейда новой базы: базы нет.
    h.open(c, O, "new", Some(1), 6);
    let Some(Message::UpgradeNeeded { tx, .. }) = h.take_messages(c).pop() else { panic!() };
    h.create_store(tx, "s", KeyPath::None, false).unwrap();
    h.abort(tx);
    let m = h.take_messages(c);
    assert!(matches!(&m[..], [Message::Abort { error: None, .. }, Message::OpenFailed { req: 6, error }] if error.name == "AbortError"), "{m:?}");
    h.databases(c, O, 1);
    assert_eq!(h.take_messages(c), vec![Message::Databases { req: 1, list: vec![("db".into(), 3)] }]);
}

#[test]
fn versionchange_blocked_then_proceeds() {
    let (h, _) = host();
    let (a, b) = (h.connect_client(None), h.connect_client(None));
    let conn_a = open_with(&h, a, "db", 1, |_| {});
    h.open(b, O, "db", Some(2), 9);
    assert_eq!(h.take_messages(a), vec![Message::VersionChange { conn: conn_a, old: 1, new: Some(2) }]);
    assert!(h.take_messages(b).is_empty());
    h.version_change_handled(conn_a);
    assert_eq!(h.take_messages(b), vec![Message::Blocked { req: 9, old: 1, new: Some(2) }]);
    h.close(conn_a);
    let m = h.take_messages(b);
    assert!(matches!(&m[..], [Message::UpgradeNeeded { req: 9, old: 1, new: 2, .. }]), "{m:?}");

    // Удаление ждёт соединения `b`.
    let Message::UpgradeNeeded { tx, conn, .. } = m[0].clone() else { panic!() };
    h.commit(tx);
    h.take_messages(b);
    h.delete_database(a, O, "db", 3);
    assert_eq!(h.take_messages(b), vec![Message::VersionChange { conn, old: 2, new: None }]);
    h.close(conn);
    assert_eq!(h.take_messages(a), vec![Message::Deleted { req: 3, old: 2 }]);
}

#[test]
fn abort_rolls_back_and_generator() {
    let (h, _) = host();
    let c = h.connect_client(None);
    let mut s = 0;
    let conn = open_with(&h, c, "db", 1, |tx| {
        s = h.create_store(tx, "s", KeyPath::String("id".into()), true).unwrap();
    });
    let tx = h.transaction(conn, vec![s], Mode::ReadWrite, Durability::Default).unwrap();
    put(&h, tx, s, None, 1);
    put(&h, tx, s, Some(num(10.5)), 2);
    put(&h, tx, s, None, 3);
    put(&h, tx, s, Some(num(3.0)), 4);
    let r = results(&h, c);
    assert_eq!(r, vec![Ok(Response::Key(num(1.0))), Ok(Response::Key(num(10.5))), Ok(Response::Key(num(11.0))), Ok(Response::Key(num(3.0)))]);
    h.abort(tx);
    h.take_messages(c);

    let tx = h.transaction(conn, vec![s], Mode::ReadWrite, Durability::Default).unwrap();
    h.request(tx, 0, Op::Count { source: Source::Store(s), range: KeyRange::all() });
    put(&h, tx, s, None, 1);
    h.request(tx, 0, Op::Get { source: Source::Store(s), range: KeyRange::all(), what: What::Values });
    put(&h, tx, s, Some(num(MAX_GENERATED)), 2);
    put(&h, tx, s, None, 3);
    let r = results(&h, c);
    assert_eq!(r[0], Ok(Response::Count(0)));
    assert_eq!(r[1], Ok(Response::Key(num(1.0))));
    assert!(matches!(&r[2], Ok(Response::Value(Some(v))) if v.inject.as_deref() == Some("id")));
    assert_eq!(r[4].as_ref().unwrap_err().message, "Maximum key generator value reached.");
}

#[test]
fn unique_index_and_add() {
    let (h, _) = host();
    let c = h.connect_client(None);
    let (mut s, mut i) = (0, 0);
    let conn = open_with(&h, c, "db", 1, |tx| {
        s = h.create_store(tx, "s", KeyPath::None, false).unwrap();
        let meta = IndexMeta { name: "by".into(), key_path: KeyPath::String("x".into()), unique: true, multi_entry: false };
        i = h.create_index(tx, s, meta).unwrap();
    });
    let tx = h.transaction(conn, vec![s], Mode::ReadWrite, Durability::Strict).unwrap();
    let p = |k: f64, ix: &str, add| Op::Put { store: s, value: vec![], key: Some(num(k)), index_keys: vec![(i, vec![IndexKey::Key(IdbKey::string(ix))])], add };
    h.request(tx, 1, p(1.0, "a", false));
    h.request(tx, 2, p(1.0, "a", false));
    h.request(tx, 3, p(2.0, "a", false));
    h.request(tx, 4, p(1.0, "b", true));
    let r = results(&h, c);
    assert!(r[0].is_ok() && r[1].is_ok());
    assert_eq!(r[2].as_ref().unwrap_err().message, "Unable to add key to index 'by': at least one key does not satisfy the uniqueness requirements.");
    assert_eq!(r[3].as_ref().unwrap_err().message, "Key already exists in the object store.");
}

#[test]
fn cursors_over_index() {
    let (h, _) = host();
    let c = h.connect_client(None);
    let (mut s, mut i) = (0, 0);
    let conn = open_with(&h, c, "db", 1, |tx| {
        s = h.create_store(tx, "s", KeyPath::None, false).unwrap();
        let meta = IndexMeta { name: "i".into(), key_path: KeyPath::String("x".into()), unique: false, multi_entry: false };
        i = h.create_index(tx, s, meta).unwrap();
    });
    let tx = h.transaction(conn, vec![s], Mode::ReadWrite, Durability::Default).unwrap();
    for (pk, ik) in [(1.0, "b"), (2.0, "a"), (3.0, "b"), (4.0, "c"), (5.0, "a")] {
        h.request(tx, 0, Op::Put { store: s, value: vec![], key: Some(num(pk)), index_keys: vec![(i, vec![IndexKey::Key(IdbKey::string(ik))])], add: false });
    }
    results(&h, c);
    let src = Source::Index(s, i);
    let k = |a: &str, p: f64| (IdbKey::string(a), num(p));
    assert_eq!(cursor_keys(&h, c, tx, src, KeyRange::all(), Direction::Next), vec![k("a", 2.0), k("a", 5.0), k("b", 1.0), k("b", 3.0), k("c", 4.0)]);
    assert_eq!(cursor_keys(&h, c, tx, src, KeyRange::all(), Direction::NextUnique), vec![k("a", 2.0), k("b", 1.0), k("c", 4.0)]);
    assert_eq!(cursor_keys(&h, c, tx, src, KeyRange::all(), Direction::Prev), vec![k("c", 4.0), k("b", 3.0), k("b", 1.0), k("a", 5.0), k("a", 2.0)]);
    assert_eq!(cursor_keys(&h, c, tx, src, KeyRange::all(), Direction::PrevUnique), vec![k("c", 4.0), k("b", 1.0), k("a", 2.0)]);
    let r = KeyRange::bound(IdbKey::string("a"), IdbKey::string("b"), true, false).unwrap();
    assert_eq!(cursor_keys(&h, c, tx, src, r, Direction::Next), vec![k("b", 1.0), k("b", 3.0)]);

    // continuePrimaryKey и advance.
    h.request(tx, 0, Op::OpenCursor { source: src, range: KeyRange::all(), direction: Direction::Next, key_only: false });
    let Some(Ok(Response::Cursor(Some(p)))) = results(&h, c).pop() else { panic!() };
    h.request(tx, 0, Op::Continue { cursor: p.cursor, key: Some(IdbKey::string("b")), primary_key: Some(num(2.0)) });
    h.request(tx, 0, Op::Advance { cursor: p.cursor, count: 2 });
    h.request(tx, 0, Op::Advance { cursor: p.cursor, count: 1 });
    let r = results(&h, c);
    let pos = |r: &Result<Response, DomError>| match r {
        Ok(Response::Cursor(Some(p))) => Some((p.key.clone(), p.primary_key.clone())),
        _ => None,
    };
    assert_eq!(r.iter().map(pos).collect::<Vec<_>>(), vec![Some(k("b", 3.0)), None, None]);

    h.request(tx, 0, Op::GetAll { source: src, range: KeyRange::all(), count: Some(2), what: What::Keys, direction: Direction::Prev });
    h.request(tx, 0, Op::Count { source: src, range: KeyRange::only(IdbKey::string("b")) });
    h.request(tx, 0, Op::Delete { store: s, range: KeyRange::upper_bound(num(3.0), false) });
    h.request(tx, 0, Op::Count { source: src, range: KeyRange::all() });
    let r = results(&h, c);
    assert_eq!(r, vec![Ok(Response::Keys(vec![num(4.0), num(3.0)])), Ok(Response::Count(2)), Ok(Response::Undefined), Ok(Response::Count(2))]);
}

#[test]
fn scheduling_by_scope() {
    let (h, _) = host();
    let c = h.connect_client(None);
    let (mut s1, mut s2) = (0, 0);
    let conn = open_with(&h, c, "db", 1, |tx| {
        s1 = h.create_store(tx, "a", KeyPath::None, false).unwrap();
        s2 = h.create_store(tx, "b", KeyPath::None, false).unwrap();
    });
    let w1 = h.transaction(conn, vec![s1], Mode::ReadWrite, Durability::Default).unwrap();
    let r1 = h.transaction(conn, vec![s1], Mode::ReadOnly, Durability::Default).unwrap();
    let w2 = h.transaction(conn, vec![s2], Mode::ReadWrite, Durability::Default).unwrap();
    put(&h, w1, s1, Some(num(1.0)), 1);
    h.request(r1, 0, Op::Count { source: Source::Store(s1), range: KeyRange::all() });
    put(&h, w2, s2, Some(num(1.0)), 1);
    let m = h.take_messages(c);
    let txs: Vec<TxId> = m.iter().filter_map(|m| if let Message::Result { tx, .. } = m { Some(*tx) } else { None }).collect();
    assert_eq!(txs, vec![w1, w2]);
    h.commit(r1);
    h.commit(w1);
    let m = h.take_messages(c);
    assert_eq!(m.len(), 3, "{m:?}");
    assert_eq!(m[1], Message::Result { tx: r1, req: 0, result: Ok(Response::Count(1)) });
    assert_eq!(m[2], Message::Complete { tx: r1 });
}

#[test]
fn generated_key_fills_index_holes() {
    let (h, _) = host();
    let c = h.connect_client(None);
    let (mut s, mut by_id, mut compound) = (0, 0, 0);
    let conn = open_with(&h, c, "db", 1, |tx| {
        s = h.create_store(tx, "s", KeyPath::String("id".into()), true).unwrap();
        let meta = |name: &str, key_path| IndexMeta { name: name.into(), key_path, unique: false, multi_entry: false };
        by_id = h.create_index(tx, s, meta("id", KeyPath::String("id".into()))).unwrap();
        compound = h.create_index(tx, s, meta("c", KeyPath::Array(vec!["id".into(), "x".into()]))).unwrap();
    });
    let tx = h.transaction(conn, vec![s], Mode::ReadWrite, Durability::Default).unwrap();
    let holes = IndexKey::Holes(vec![None, Some(IdbKey::string("a"))]);
    h.request(tx, 0, Op::Put { store: s, value: vec![], key: None, index_keys: vec![(compound, vec![holes.clone()])], add: false });
    // Явный ключ: дыр не бывает, составной ключ с дырой отбрасывается.
    h.request(tx, 0, Op::Put { store: s, value: vec![], key: Some(num(7.0)), index_keys: vec![(compound, vec![holes])], add: false });
    results(&h, c);
    let keys = |source| {
        h.request(tx, 0, Op::GetAll { source, range: KeyRange::all(), count: None, what: What::Records, direction: Direction::Next });
        match results(&h, c).pop() {
            Some(Ok(Response::Records(r))) => r.into_iter().map(|(k, pk, _)| (k, pk)).collect::<Vec<_>>(),
            other => panic!("{other:?}"),
        }
    };
    let one = num(1.0);
    assert_eq!(keys(Source::Index(s, compound)), vec![(IdbKey::Array(vec![one.clone(), IdbKey::string("a")]), one.clone())]);
    assert_eq!(keys(Source::Index(s, by_id)), vec![(one.clone(), one)]);
}

/// Уход клиента виден другому клиенту по порядку: соединение за соединением в порядке открытия,
/// у каждого транзакции по возрастанию номера (по исходнику Chromium 157, `connection.cc`).
#[test]
fn disconnect_goes_connection_by_connection() {
    let (h, _) = host();
    let (a, b) = (h.connect_client(None), h.connect_client(None));
    let names: Vec<String> = (0..6).map(|i| format!("d{}", 5 - i)).collect();
    for n in &names[..3] {
        open_with(&h, a, n, 1, |_| {});
    }
    let mut stores = Vec::new();
    let conn_a = open_with(&h, a, "w", 1, |tx| {
        stores = (0..6).map(|i| h.create_store(tx, &format!("s{i}"), KeyPath::None, false).unwrap()).collect();
    });
    for n in &names[3..] {
        open_with(&h, a, n, 1, |_| {});
    }
    h.open(b, O, "w", Some(1), 1);
    let m = h.take_messages(b);
    let [Message::Opened { conn: conn_b, .. }] = m[..] else { panic!("{m:?}") };
    for &s in &stores {
        h.transaction(conn_a, vec![s], Mode::ReadWrite, Durability::Default).unwrap();
    }
    for (i, &s) in stores.iter().enumerate() {
        let tx = h.transaction(conn_b, vec![s], Mode::ReadOnly, Durability::Default).unwrap();
        h.request(tx, 100 + i as u64, Op::Count { source: Source::Store(s), range: KeyRange::all() });
    }
    for (i, n) in names.iter().enumerate() {
        h.delete_database(b, O, n, 10 + i as u64);
    }
    assert!(h.take_messages(b).is_empty());
    h.disconnect_client(a);
    let got: Vec<u64> = h
        .take_messages(b)
        .into_iter()
        .map(|m| match m {
            Message::Deleted { req, .. } | Message::Result { req, .. } => req,
            m => panic!("{m:?}"),
        })
        .collect();
    assert_eq!(got, [10, 11, 12, 100, 101, 102, 103, 104, 105, 13, 14, 15]);
}

/// Ушедший клиент ждал апгрейда: база не остаётся занятой его соединением, версия прежняя.
#[test]
fn upgrade_of_gone_client_does_not_hold_the_database() {
    // Ждал закрытия собственного соединения.
    let (h, _) = host();
    let (a, b) = (h.connect_client(None), h.connect_client(None));
    open_with(&h, a, "db", 1, |_| {});
    h.open(a, O, "db", Some(2), 2);
    h.disconnect_client(a);
    h.open(b, O, "db", None, 3);
    let m = h.take_messages(b);
    assert!(matches!(&m[..], [Message::Opened { req: 3, meta, .. }] if meta.version == 1), "{m:?}");

    // Ждал закрытия чужого.
    let (h, _) = host();
    let (a, b) = (h.connect_client(None), h.connect_client(None));
    let conn = open_with(&h, b, "db", 1, |_| {});
    h.open(a, O, "db", Some(2), 2);
    h.disconnect_client(a);
    h.take_messages(b);
    h.close(conn);
    h.open(b, O, "db", None, 3);
    let m = h.take_messages(b);
    assert!(matches!(&m[..], [Message::Opened { req: 3, meta, .. }] if meta.version == 1), "{m:?}");
}

/// Сколько запросов страница ставит в очередь в тестах глубины стека.
const WAITING: u64 = 100_000;

/// Клиент с соединением версии 1 ставит апгрейд, за ним `WAITING` открытий версии `version` и уходит;
/// открытие второго клиента в той же базе доходит до конца.
fn leave_with_waiting_opens(version: u64) {
    let (h, _) = host();
    let (a, b) = (h.connect_client(None), h.connect_client(None));
    open_with(&h, a, "db", 1, |_| {});
    h.open(a, O, "db", Some(2), 2);
    for i in 0..WAITING {
        h.open(a, O, "db", Some(version), 3 + i);
    }
    h.open(b, O, "db", None, 9);
    assert!(h.take_messages(b).is_empty());
    h.disconnect_client(a);
    let m = h.take_messages(b);
    assert!(matches!(&m[..], [Message::Opened { req: 9, meta, .. }] if meta.version == 1), "{m:?}");
    let s = h.lock();
    assert_eq!((s.conns.len(), s.txs.len()), (1, 0));
    assert!(s.origins[O]["db"].queue.is_empty());
}

#[test]
fn gone_client_with_many_waiting_upgrades() {
    leave_with_waiting_opens(2);
}

#[test]
fn gone_client_with_many_waiting_opens_of_current_version() {
    leave_with_waiting_opens(1);
}

/// Запросы ушедшего клиента брокер доводит (Chromium 157, `connection_coordinator.cc`: `OpenRequest`
/// смотрит `factory_client_.is_connected()` только при исходе, `DeleteRequest` — никогда).
#[test]
fn requests_of_gone_client_run_in_queue_order() {
    let (h, _) = host();
    let (a, b) = (h.connect_client(None), h.connect_client(None));
    open_with(&h, a, "db", 1, |_| {});
    h.open(a, O, "db", Some(2), 2);
    h.open(b, O, "db", None, 9);
    h.open(a, O, "db", Some(2), 3);
    h.disconnect_client(a);
    let m = h.take_messages(b);
    let [Message::Opened { req: 9, conn, .. }, Message::VersionChange { conn: to, old: 1, new: Some(2) }] = m[..] else { panic!("{m:?}") };
    assert_eq!(conn, to);
    h.close(conn);
    h.databases(b, O, 1);
    assert_eq!(h.take_messages(b), vec![Message::Databases { req: 1, list: vec![("db".into(), 1)] }]);

    let a = h.connect_client(None);
    h.open(a, O, "db", None, 1);
    h.open(a, O, "db", Some(2), 2);
    h.delete_database(a, O, "db", 3);
    h.disconnect_client(a);
    h.databases(b, O, 2);
    assert_eq!(h.take_messages(b), vec![Message::Databases { req: 2, list: vec![] }]);
}

/// Живой клиент: подряд идущие удаления, открытия и отказы отвечают по порядку.
#[test]
fn many_waiting_requests_of_live_client() {
    let (h, _) = host();
    let (a, b) = (h.connect_client(None), h.connect_client(None));
    let conn = open_with(&h, b, "gone", 1, |_| {});
    for i in 0..WAITING {
        h.delete_database(a, O, "gone", i);
    }
    h.close(conn);
    let m = h.take_messages(a);
    assert_eq!(m.len() as u64, WAITING);
    assert!(m.iter().enumerate().all(|(i, m)| *m == Message::Deleted { req: i as u64, old: u64::from(i == 0) }));

    h.open(a, O, "db", Some(2), 0);
    for i in 1..=WAITING {
        h.open(a, O, "db", Some(1 + i % 2), i);
    }
    let m = h.take_messages(a);
    let [Message::UpgradeNeeded { tx, .. }] = m[..] else { panic!("{} сообщений", m.len()) };
    h.commit(tx);
    let m = h.take_messages(a);
    assert_eq!(m.len() as u64, WAITING + 2);
    assert!(m[1..].iter().enumerate().all(|(i, m)| match m {
        Message::Opened { req, .. } => *req == i as u64 && (i == 0 || i % 2 == 1),
        Message::OpenFailed { req, error } => *req == i as u64 && i % 2 == 0 && error.name == "VersionError",
        _ => false,
    }));
}

/// Ждущие транзакции с уже запрошенной фиксацией завершаются одна за другой без вложенных вызовов:
/// при вложенных малого стека потока не хватает.
#[test]
fn many_committed_transactions_behind_one() {
    let run = || {
        let (h, _) = host();
        let c = h.connect_client(None);
        let mut s = 0;
        let conn = open_with(&h, c, "db", 1, |tx| {
            s = h.create_store(tx, "s", KeyPath::None, false).unwrap();
        });
        let txs: Vec<TxId> = (0..2000).map(|_| h.transaction(conn, vec![s], Mode::ReadWrite, Durability::Default).unwrap()).collect();
        for &tx in &txs[1..] {
            h.commit(tx);
        }
        assert!(h.take_messages(c).is_empty());
        h.commit(txs[0]);
        let want: Vec<Message> = txs.iter().map(|&tx| Message::Complete { tx }).collect();
        assert!(h.take_messages(c) == want);
    };
    std::thread::Builder::new().stack_size(256 * 1024).spawn(run).expect("поток").join().expect("тест");
}
