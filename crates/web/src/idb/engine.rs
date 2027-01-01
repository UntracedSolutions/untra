//! База IndexedDB у брокера (сторона браузера Chrome, `content/browser/indexed_db`): соединения,
//! очередь открытия и удаления (§5.1-5.3: `versionchange`, `blocked`, `upgradeneeded`),
//! планирование транзакций по пересечению областей (§2.7.2), исполнение запросов по порядку,
//! откат по журналу отмены, курсоры (§7.6 «iterate a cursor»), генератор ключей (§2.12).
//!
//! Движок страницы — клиент ([`ClientId`]): вызовы — как сообщения `blink.mojom.IDB*`, ответы —
//! [`Message`] в очереди клиента (будит его `notify`). Состояние «активна» транзакции, события,
//! автофиксация после задачи — у движка страницы (Blink `IDBTransaction`): он шлёт
//! [`IdbHost::commit`], когда транзакция неактивна и запросов в полёте нет.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::ops::Bound;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::DomError;
use super::backend::{Change, DbImage, IdbBackend, IndexMeta, Record};
use super::key::{IdbKey, KeyRange};
use super::key_path::{IndexKey, KeyPath};

pub type ClientId = u64;
pub type ConnId = u64;
pub type TxId = u64;
pub type CursorId = u64;

/// 2^53: предел генератора ключей.
const MAX_GENERATED: f64 = 9_007_199_254_740_992.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    ReadOnly,
    ReadWrite,
    VersionChange,
}

/// `IDBTransactionDurability`: `default` у Chrome — без сброса на носитель (как `relaxed`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Durability {
    #[default]
    Default,
    Strict,
    Relaxed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Direction {
    #[default]
    Next,
    NextUnique,
    Prev,
    PrevUnique,
}

/// Источник запроса: хранилище объектов или индекс (хранилище, индекс).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Store(i64),
    Index(i64, i64),
}

impl Source {
    fn store(self) -> i64 {
        match self {
            Source::Store(s) | Source::Index(s, _) => s,
        }
    }
}

/// Что вернуть: значения (`get`, `getAll`), первичные ключи (`getKey`, `getAllKeys`) или записи
/// (`getAllRecords`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    Values,
    Keys,
    Records,
}

/// Запрос транзакции (исполняются по порядку).
#[derive(Clone, Debug)]
pub enum Op {
    /// `put`/`add` (`add` — без перезаписи): ключ вне строки или извлечённый движком; `None` —
    /// из генератора. Ключи индексов — вычисленные движком страницы по значению
    /// ([`super::index_keys`]; дыры заполняет сгенерированный ключ).
    Put { store: i64, value: Vec<u8>, key: Option<IdbKey>, index_keys: Vec<(i64, Vec<IndexKey>)>, add: bool },
    /// `get`/`getKey`: первая запись диапазона.
    Get { source: Source, range: KeyRange, what: What },
    /// `getAll`/`getAllKeys`/`getAllRecords`; `count` 0 или `None` — все.
    GetAll { source: Source, range: KeyRange, count: Option<u32>, what: What, direction: Direction },
    Count { source: Source, range: KeyRange },
    Delete { store: i64, range: KeyRange },
    Clear { store: i64 },
    OpenCursor { source: Source, range: KeyRange, direction: Direction, key_only: bool },
    /// `continue(key)`/`continuePrimaryKey(key, primaryKey)` (проверки позиции — у движка страницы).
    Continue { cursor: CursorId, key: Option<IdbKey>, primary_key: Option<IdbKey> },
    Advance { cursor: CursorId, count: u32 },
    /// Наполнение нового индекса (Blink `IndexPopulator`): ключи индекса записи.
    SetIndexKeys { store: i64, index: i64, key: IdbKey, keys: Vec<IdbKey> },
}

/// Значение записи: байты сериализации, первичный ключ и путь, по которому движок страницы
/// вставляет ключ в значение (хранилище с генератором и путём ключа, Blink `SetInjectedPrimaryKey`).
#[derive(Clone, Debug, PartialEq)]
pub struct Value {
    pub bytes: Vec<u8>,
    pub primary_key: IdbKey,
    pub inject: Option<String>,
}

/// Позиция курсора после шага.
#[derive(Clone, Debug, PartialEq)]
pub struct CursorPos {
    pub cursor: CursorId,
    pub key: IdbKey,
    pub primary_key: IdbKey,
    /// `None` — курсор ключей.
    pub value: Option<Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Response {
    Undefined,
    /// Ключ записи (`put`/`add`).
    Key(IdbKey),
    /// `get` (`None` — `undefined`).
    Value(Option<Value>),
    /// `getKey` (`None` — `undefined`).
    PrimaryKey(Option<IdbKey>),
    Values(Vec<Value>),
    Keys(Vec<IdbKey>),
    /// `getAllRecords`: ключ (индекса или записи), первичный ключ, значение.
    Records(Vec<(IdbKey, IdbKey, Value)>),
    Count(u64),
    /// Курсор на записи или `None` — обход закончен (результат запроса `null`).
    Cursor(Option<CursorPos>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct StoreMeta {
    pub id: i64,
    pub name: String,
    pub key_path: KeyPath,
    pub auto_increment: bool,
    pub indexes: Vec<(i64, IndexMeta)>,
}

/// Метаданные базы для `IDBDatabase` (Blink `IDBDatabaseMetadata`).
#[derive(Clone, Debug, PartialEq)]
pub struct DbMeta {
    pub name: String,
    pub version: u64,
    pub stores: Vec<StoreMeta>,
}

/// Сообщение клиенту (движку страницы); `req` — номер запроса клиента.
#[derive(Clone, Debug, PartialEq)]
pub enum Message {
    /// Событие `versionchange` у соединения (`new` `None` — удаление базы).
    VersionChange { conn: ConnId, old: u64, new: Option<u64> },
    /// Событие `blocked` у запроса открытия или удаления.
    Blocked { req: u64, old: u64, new: Option<u64> },
    /// `upgradeneeded`: соединение и транзакция `versionchange` уже созданы.
    UpgradeNeeded { req: u64, conn: ConnId, tx: TxId, old: u64, new: u64, meta: DbMeta },
    Opened { req: u64, conn: ConnId, meta: DbMeta },
    OpenFailed { req: u64, error: DomError },
    Deleted { req: u64, old: u64 },
    Databases { req: u64, list: Vec<(String, u64)> },
    Result { tx: TxId, req: u64, result: Result<Response, DomError> },
    Complete { tx: TxId },
    /// Транзакция прервана; `error` — причина со стороны брокера (у прерванной движком — `None`).
    Abort { tx: TxId, error: Option<DomError> },
}

struct Index {
    meta: IndexMeta,
    map: BTreeMap<IdbKey, BTreeSet<IdbKey>>,
}

struct Store {
    name: String,
    key_path: KeyPath,
    auto_increment: bool,
    generator: f64,
    indexes: BTreeMap<i64, Index>,
    records: BTreeMap<IdbKey, Record>,
}

impl Store {
    fn index_add(&mut self, pk: &IdbKey, rec: &Record) {
        for (i, keys) in &rec.index_keys {
            if let Some(ix) = self.indexes.get_mut(i) {
                for k in keys {
                    ix.map.entry(k.clone()).or_default().insert(pk.clone());
                }
            }
        }
    }

    fn index_remove(&mut self, pk: &IdbKey, rec: &Record) {
        for (i, keys) in &rec.index_keys {
            if let Some(ix) = self.indexes.get_mut(i) {
                for k in keys {
                    if let Some(set) = ix.map.get_mut(k) {
                        set.remove(pk);
                        if set.is_empty() {
                            ix.map.remove(k);
                        }
                    }
                }
            }
        }
    }

    /// Уникальные индексы: ключ занят другой записью — `ConstraintError` (текст Chrome).
    fn check_unique(&self, pk: &IdbKey, index_keys: &[(i64, Vec<IdbKey>)]) -> Result<(), DomError> {
        for (i, keys) in index_keys {
            let Some(ix) = self.indexes.get(i) else { continue };
            if ix.meta.unique && keys.iter().any(|k| ix.map.get(k).is_some_and(|s| s.iter().any(|p| p != pk))) {
                return Err(DomError::constraint(format!(
                    "Unable to add key to index '{}': at least one key does not satisfy the uniqueness requirements.",
                    ix.meta.name
                )));
            }
        }
        Ok(())
    }

    /// Заменить запись (с индексами); старая — для отмены.
    fn set(&mut self, pk: &IdbKey, rec: Option<Record>) -> Option<Record> {
        let old = self.records.remove(pk);
        if let Some(o) = &old {
            self.index_remove(pk, o);
        }
        if let Some(r) = rec {
            self.index_add(pk, &r);
            self.records.insert(pk.clone(), r);
        }
        old
    }

    fn inject(&self) -> Option<String> {
        match &self.key_path {
            KeyPath::String(p) if self.auto_increment => Some(p.clone()),
            _ => None,
        }
    }

    fn value(&self, pk: &IdbKey) -> Option<Value> {
        self.records.get(pk).map(|r| Value { bytes: r.value.clone(), primary_key: pk.clone(), inject: self.inject() })
    }
}

/// Запись журнала отмены транзакции (применяется в обратном порядке).
enum Undo {
    Record(i64, IdbKey, Option<Record>),
    Generator(i64, f64),
    Version(u64),
    StoreCreated(i64),
    StoreDeleted(i64, Box<Store>),
    StoreRenamed(i64, String),
    IndexCreated(i64, i64),
    IndexDeleted(i64, i64, Box<Index>),
    IndexRenamed(i64, i64, String),
    Cleared(i64, BTreeMap<IdbKey, Record>, Vec<(i64, BTreeMap<IdbKey, BTreeSet<IdbKey>>)>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TxState {
    Queued,
    Running,
}

struct Tx {
    conn: ConnId,
    client: ClientId,
    origin: String,
    db: String,
    scope: Vec<i64>,
    mode: Mode,
    durability: Durability,
    state: TxState,
    queued: VecDeque<(u64, Op)>,
    commit_requested: bool,
    changes: Vec<Change>,
    undo: Vec<Undo>,
    cursors: Vec<CursorId>,
}

struct Cursor {
    source: Source,
    range: KeyRange,
    direction: Direction,
    key_only: bool,
    pos: Option<(IdbKey, IdbKey)>,
}

enum PendingKind {
    Open(Option<u64>),
    Delete,
}

struct Pending {
    client: ClientId,
    req: u64,
    kind: PendingKind,
    /// `versionchange` разослан; ждём подтверждения этих соединений.
    notified: Option<Vec<ConnId>>,
    blocked_sent: bool,
}

struct Upgrade {
    req: u64,
    conn: ConnId,
    old: u64,
    created: bool,
}

struct Db {
    name: String,
    version: u64,
    next_id: i64,
    stores: BTreeMap<i64, Store>,
    /// Есть у бэкенда.
    persisted: bool,
    conns: Vec<ConnId>,
    queue: VecDeque<Pending>,
    /// Незавершённые транзакции в порядке создания.
    txs: Vec<TxId>,
    upgrade: Option<Upgrade>,
}

impl Db {
    fn from_image(img: DbImage) -> Self {
        let stores = img
            .stores
            .into_iter()
            .map(|(id, s)| {
                let mut store = Store {
                    name: s.name,
                    key_path: s.key_path,
                    auto_increment: s.auto_increment,
                    generator: s.generator,
                    indexes: s.indexes.into_iter().map(|(i, meta)| (i, Index { meta, map: BTreeMap::new() })).collect(),
                    records: BTreeMap::new(),
                };
                for (k, r) in s.records {
                    store.set(&k, Some(r));
                }
                (id, store)
            })
            .collect();
        Db { name: img.name, version: img.version, next_id: img.next_id, stores, persisted: true, conns: Vec::new(), queue: VecDeque::new(), txs: Vec::new(), upgrade: None }
    }

    fn new(name: &str) -> Self {
        Self::from_image(DbImage::new(name)).with_persisted(false)
    }

    fn with_persisted(mut self, p: bool) -> Self {
        self.persisted = p;
        self
    }

    fn meta(&self) -> DbMeta {
        DbMeta {
            name: self.name.clone(),
            version: self.version,
            stores: self
                .stores
                .iter()
                .map(|(&id, s)| StoreMeta {
                    id,
                    name: s.name.clone(),
                    key_path: s.key_path.clone(),
                    auto_increment: s.auto_increment,
                    indexes: s.indexes.iter().map(|(&i, ix)| (i, ix.meta.clone())).collect(),
                })
                .collect(),
        }
    }

    fn store(&mut self, id: i64) -> Result<&mut Store, DomError> {
        self.stores.get_mut(&id).ok_or_else(|| DomError::new("NotFoundError", "The specified object store was not found."))
    }
}

struct Conn {
    client: ClientId,
    origin: String,
    db: String,
    close_pending: bool,
}

type Notify = Arc<dyn Fn() + Send + Sync>;

struct Client {
    queue: Vec<Message>,
    notify: Option<Notify>,
}

struct Inner {
    backend: Arc<dyn IdbBackend>,
    next: u64,
    clients: HashMap<ClientId, Client>,
    origins: HashMap<String, BTreeMap<String, Db>>,
    conns: HashMap<ConnId, Conn>,
    txs: HashMap<TxId, Tx>,
    cursors: HashMap<CursorId, Cursor>,
    wake: Vec<ClientId>,
}

/// Базы IndexedDB сессии (сторона брокера); `Clone` делит состояние.
#[derive(Clone)]
pub struct IdbHost {
    inner: Arc<Mutex<Inner>>,
}

impl IdbHost {
    pub fn new(backend: Arc<dyn IdbBackend>) -> Self {
        IdbHost {
            inner: Arc::new(Mutex::new(Inner {
                backend,
                next: 1,
                clients: HashMap::new(),
                origins: HashMap::new(),
                conns: HashMap::new(),
                txs: HashMap::new(),
                cursors: HashMap::new(),
                wake: Vec::new(),
            })),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Вызов под замком; будит клиентов с новыми сообщениями после снятия замка.
    fn with<R>(&self, f: impl FnOnce(&mut Inner) -> R) -> R {
        let (r, wake) = {
            let mut g = self.lock();
            let r = f(&mut g);
            let wake: Vec<Notify> = std::mem::take(&mut g.wake).into_iter().filter_map(|c| g.clients.get(&c)?.notify.clone()).collect();
            (r, wake)
        };
        for n in wake {
            n();
        }
        r
    }

    /// Новый клиент (realm страницы или воркера); `notify` — сигнал «есть сообщения».
    pub fn connect_client(&self, notify: Option<Notify>) -> ClientId {
        self.with(|s| {
            let id = s.id();
            s.clients.insert(id, Client { queue: Vec::new(), notify });
            id
        })
    }

    /// Клиент ушёл (документ выгружен): его транзакции прерываются, соединения закрываются,
    /// ожидающие открытия и удаления снимаются.
    pub fn disconnect_client(&self, client: ClientId) {
        self.with(|s| {
            s.clients.remove(&client);
            // Соединение за соединением: сперва его транзакции по возрастанию номера, затем оно само
            // (Chrome `Connection::AbortTransactionsAndClose`). Порядок самих соединений Chrome не
            // обещает (`HeapObserverList`), здесь — порядок открытия.
            let mut conns: Vec<ConnId> = s.conns.iter().filter(|(_, c)| c.client == client).map(|(&id, _)| id).collect();
            conns.sort_unstable();
            for c in conns {
                let mut txs: Vec<TxId> = s.txs.iter().filter(|(_, t)| t.conn == c).map(|(&id, _)| id).collect();
                txs.sort_unstable();
                for tx in txs {
                    s.abort(tx, None);
                }
                s.close(c);
            }
            let mut keys: Vec<(String, String)> =
                s.origins.iter().flat_map(|(o, m)| m.keys().map(move |n| (o.clone(), n.clone()))).collect();
            keys.sort_unstable();
            for (o, n) in keys {
                if let Some(db) = s.origins.get_mut(&o).and_then(|m| m.get_mut(&n)) {
                    // Голову очереди (уже в работе) не снимаем: её доведёт до конца брокер.
                    let head = db.queue.pop_front();
                    db.queue.retain(|p| p.client != client);
                    if let Some(h) = head {
                        db.queue.push_front(h);
                    }
                }
                s.pump(&o, &n);
            }
        });
    }

    /// Сообщения клиента по порядку.
    pub fn take_messages(&self, client: ClientId) -> Vec<Message> {
        self.with(|s| s.clients.get_mut(&client).map(|c| std::mem::take(&mut c.queue)).unwrap_or_default())
    }

    /// `indexedDB.open(name, version)`.
    pub fn open(&self, client: ClientId, origin: &str, name: &str, version: Option<u64>, req: u64) {
        self.with(|s| {
            s.db_entry(origin, name).queue.push_back(Pending { client, req, kind: PendingKind::Open(version), notified: None, blocked_sent: false });
            s.pump(origin, name);
        });
    }

    /// `indexedDB.deleteDatabase(name)`.
    pub fn delete_database(&self, client: ClientId, origin: &str, name: &str, req: u64) {
        self.with(|s| {
            s.db_entry(origin, name).queue.push_back(Pending { client, req, kind: PendingKind::Delete, notified: None, blocked_sent: false });
            s.pump(origin, name);
        });
    }

    /// `indexedDB.databases()`: имена и версии существующих баз (версия больше 0).
    pub fn databases(&self, client: ClientId, origin: &str, req: u64) {
        self.with(|s| {
            s.load(origin);
            let list = s.origins[origin].values().filter(|d| d.version > 0).map(|d| (d.name.clone(), d.version)).collect();
            s.send(client, Message::Databases { req, list });
        });
    }

    /// Событие `versionchange` у соединения разослано (обработчики отработали).
    pub fn version_change_handled(&self, conn: ConnId) {
        self.with(|s| {
            let Some(c) = s.conns.get(&conn) else { return };
            let (o, n) = (c.origin.clone(), c.db.clone());
            if let Some(p) = s.origins.get_mut(&o).and_then(|m| m.get_mut(&n)).and_then(|d| d.queue.front_mut())
                && let Some(list) = &mut p.notified
            {
                list.retain(|&c| c != conn);
            }
            s.pump(&o, &n);
        });
    }

    /// `IDBDatabase.close()`: соединение закрывается после своих транзакций.
    pub fn close(&self, conn: ConnId) {
        self.with(|s| s.close(conn));
    }

    /// `IDBDatabase.transaction(...)` (проверки имён и режима — у движка страницы).
    pub fn transaction(&self, conn: ConnId, scope: Vec<i64>, mode: Mode, durability: Durability) -> Result<TxId, DomError> {
        self.with(|s| {
            let c = s.conns.get(&conn).ok_or_else(closed)?;
            if c.close_pending {
                return Err(DomError::new("InvalidStateError", "The database connection is closing."));
            }
            let (client, origin, db) = (c.client, c.origin.clone(), c.db.clone());
            let id = s.id();
            s.txs.insert(id, Tx::new(conn, client, origin.clone(), db.clone(), scope, mode, durability));
            s.db_entry(&origin, &db).txs.push(id);
            s.schedule(&origin, &db);
            Ok(id)
        })
    }

    /// Запрос транзакции; ответ — [`Message::Result`] с тем же `req` (по порядку запросов).
    pub fn request(&self, tx: TxId, req: u64, op: Op) {
        self.with(|s| {
            let Some(t) = s.txs.get_mut(&tx) else { return };
            match t.state {
                TxState::Queued => t.queued.push_back((req, op)),
                TxState::Running => s.run(tx, req, op),
            }
        });
    }

    /// Фиксация (автофиксация движка или `IDBTransaction.commit()`): после всех запросов.
    pub fn commit(&self, tx: TxId) {
        self.with(|s| {
            let Some(t) = s.txs.get_mut(&tx) else { return };
            t.commit_requested = true;
            if t.state == TxState::Running {
                s.finish_commit(tx);
            }
        });
    }

    /// `IDBTransaction.abort()` и прерывание по ошибке запроса: откат, [`Message::Abort`].
    pub fn abort(&self, tx: TxId) {
        self.with(|s| s.abort(tx, None));
    }

    /// `createObjectStore` в транзакции `versionchange`: номер хранилища.
    pub fn create_store(&self, tx: TxId, name: &str, key_path: KeyPath, auto_increment: bool) -> Result<i64, DomError> {
        self.schema(tx, |db, t| {
            if db.stores.values().any(|s| s.name == name) {
                return Err(DomError::constraint("An object store with the specified name already exists."));
            }
            let id = db.next_id;
            db.next_id += 1;
            db.stores.insert(
                id,
                Store { name: name.to_owned(), key_path: key_path.clone(), auto_increment, generator: 1.0, indexes: BTreeMap::new(), records: BTreeMap::new() },
            );
            t.undo.push(Undo::StoreCreated(id));
            t.changes.push(Change::CreateStore { id, name: name.to_owned(), key_path, auto_increment });
            Ok(id)
        })
    }

    pub fn delete_store(&self, tx: TxId, store: i64) -> Result<(), DomError> {
        self.schema(tx, |db, t| {
            let s = db.stores.remove(&store).ok_or_else(|| DomError::new("NotFoundError", "The specified object store was not found."))?;
            t.undo.push(Undo::StoreDeleted(store, Box::new(s)));
            t.changes.push(Change::DeleteStore(store));
            Ok(())
        })
    }

    pub fn rename_store(&self, tx: TxId, store: i64, name: &str) -> Result<(), DomError> {
        self.schema(tx, |db, t| {
            if db.stores.iter().any(|(&id, s)| id != store && s.name == name) {
                return Err(DomError::constraint("An object store with the specified name already exists."));
            }
            let s = db.store(store)?;
            let old = std::mem::replace(&mut s.name, name.to_owned());
            t.undo.push(Undo::StoreRenamed(store, old));
            t.changes.push(Change::RenameStore(store, name.to_owned()));
            Ok(())
        })
    }

    /// `createIndex`: номер индекса; ключи существующих записей движок страницы шлёт
    /// запросами [`Op::SetIndexKeys`].
    pub fn create_index(&self, tx: TxId, store: i64, meta: IndexMeta) -> Result<i64, DomError> {
        self.schema(tx, |db, t| {
            let id = db.next_id;
            let s = db.store(store)?;
            if s.indexes.values().any(|i| i.meta.name == meta.name) {
                return Err(DomError::constraint("An index with the specified name already exists."));
            }
            s.indexes.insert(id, Index { meta: meta.clone(), map: BTreeMap::new() });
            db.next_id += 1;
            t.undo.push(Undo::IndexCreated(store, id));
            t.changes.push(Change::CreateIndex { store, id, meta });
            Ok(id)
        })
    }

    pub fn delete_index(&self, tx: TxId, store: i64, index: i64) -> Result<(), DomError> {
        self.schema(tx, |db, t| {
            let ix = db.store(store)?.indexes.remove(&index).ok_or_else(|| DomError::new("NotFoundError", "The specified index was not found."))?;
            t.undo.push(Undo::IndexDeleted(store, index, Box::new(ix)));
            t.changes.push(Change::DeleteIndex { store, id: index });
            Ok(())
        })
    }

    pub fn rename_index(&self, tx: TxId, store: i64, index: i64, name: &str) -> Result<(), DomError> {
        self.schema(tx, |db, t| {
            let s = db.store(store)?;
            if s.indexes.iter().any(|(&id, i)| id != index && i.meta.name == name) {
                return Err(DomError::constraint("An index with the specified name already exists."));
            }
            let ix = s.indexes.get_mut(&index).ok_or_else(|| DomError::new("NotFoundError", "The specified index was not found."))?;
            let old = std::mem::replace(&mut ix.meta.name, name.to_owned());
            t.undo.push(Undo::IndexRenamed(store, index, old));
            t.changes.push(Change::RenameIndex { store, id: index, name: name.to_owned() });
            Ok(())
        })
    }

    fn schema<R>(&self, tx: TxId, f: impl FnOnce(&mut Db, &mut Tx) -> Result<R, DomError>) -> Result<R, DomError> {
        self.with(|s| {
            let t = s.txs.get_mut(&tx).ok_or_else(|| DomError::new("InvalidStateError", "The transaction has finished."))?;
            if t.mode != Mode::VersionChange || t.state != TxState::Running {
                return Err(DomError::new("InvalidStateError", "The database is not running a version change transaction."));
            }
            let db = s.origins.get_mut(&t.origin).and_then(|m| m.get_mut(&t.db)).ok_or_else(closed)?;
            f(db, t)
        })
    }

    /// Сбросить хранилище на носитель (сон движка).
    pub fn flush(&self) -> std::io::Result<()> {
        let b = self.lock().backend.clone();
        b.flush()
    }
}

fn closed() -> DomError {
    DomError::new("InvalidStateError", "The database connection is closed.")
}

impl Tx {
    fn new(conn: ConnId, client: ClientId, origin: String, db: String, scope: Vec<i64>, mode: Mode, durability: Durability) -> Self {
        Tx {
            conn,
            client,
            origin,
            db,
            scope,
            mode,
            durability,
            state: TxState::Queued,
            queued: VecDeque::new(),
            commit_requested: false,
            changes: Vec::new(),
            undo: Vec::new(),
            cursors: Vec::new(),
        }
    }
}

impl Inner {
    fn id(&mut self) -> u64 {
        let id = self.next;
        self.next += 1;
        id
    }

    fn send(&mut self, client: ClientId, m: Message) {
        if let Some(c) = self.clients.get_mut(&client) {
            c.queue.push(m);
            if !self.wake.contains(&client) {
                self.wake.push(client);
            }
        }
    }

    fn load(&mut self, origin: &str) {
        if !self.origins.contains_key(origin) {
            let dbs = self.backend.load(origin).into_iter().map(|img| (img.name.clone(), Db::from_image(img))).collect();
            self.origins.insert(origin.to_owned(), dbs);
        }
    }

    fn db_entry(&mut self, origin: &str, name: &str) -> &mut Db {
        self.load(origin);
        self.origins.get_mut(origin).expect("загружен").entry(name.to_owned()).or_insert_with(|| Db::new(name))
    }

    /// Очередь открытия и удаления базы (§5.1, §5.3): голова идёт, пока не ждёт. Длину очереди задаёт
    /// страница, поэтому отсюда нельзя звать то, что само зовёт `pump` (`close`, `abort`, `after`):
    /// очередь двигает только этот цикл (Chrome `Database::RunTasks`).
    fn pump(&mut self, origin: &str, name: &str) {
        loop {
            let Some(db) = self.origins.get_mut(origin).and_then(|m| m.get_mut(name)) else { return };
            if db.upgrade.is_some() {
                return;
            }
            let Some(head) = db.queue.front() else { break };
            let cur = db.version;
            let (client, req) = (head.client, head.req);
            let new = match head.kind {
                PendingKind::Open(v) => {
                    let ver = v.unwrap_or(cur.max(1));
                    if ver < cur {
                        db.queue.pop_front();
                        let error = DomError::new("VersionError", format!("The requested version ({ver}) is less than the existing version ({cur})."));
                        self.send(client, Message::OpenFailed { req, error });
                        continue;
                    }
                    if ver == cur {
                        db.queue.pop_front();
                        let meta = db.meta();
                        let conn = self.new_conn(client, origin, name);
                        self.send(client, Message::Opened { req, conn, meta });
                        if !self.clients.contains_key(&client) {
                            self.detach(conn);
                        }
                        continue;
                    }
                    Some(ver)
                }
                PendingKind::Delete => {
                    if cur == 0 && db.conns.is_empty() && !db.persisted {
                        db.queue.pop_front();
                        self.send(client, Message::Deleted { req, old: 0 });
                        continue;
                    }
                    None
                }
            };
            if !self.wait_others(origin, name, cur, new) {
                return;
            }
            let db = self.origins.get_mut(origin).and_then(|m| m.get_mut(name)).expect("есть");
            db.queue.pop_front();
            match new {
                Some(ver) => {
                    let conn = self.new_conn(client, origin, name);
                    let tx = self.id();
                    let db = self.origins.get_mut(origin).and_then(|m| m.get_mut(name)).expect("есть");
                    let scope = db.stores.keys().copied().collect();
                    let mut t = Tx::new(conn, client, origin.to_owned(), name.to_owned(), scope, Mode::VersionChange, Durability::Default);
                    t.state = TxState::Running;
                    t.undo.push(Undo::Version(cur));
                    t.changes.push(Change::Version(ver));
                    db.version = ver;
                    db.txs.push(tx);
                    db.upgrade = Some(Upgrade { req, conn, old: cur, created: !db.persisted });
                    let meta = db.meta();
                    self.txs.insert(tx, t);
                    self.send(client, Message::UpgradeNeeded { req, conn, tx, old: cur, new: ver, meta });
                    // Открывший ушёл: Chrome рвёт соединение апгрейда (`UpgradeTransactionStarted`), база
                    // остаётся прежней, очередь идёт дальше.
                    if self.clients.contains_key(&client) {
                        return;
                    }
                    if let Some(t) = self.revert(tx, None) {
                        self.settle(&t, true);
                    }
                    self.detach(conn);
                }
                None => {
                    if db.persisted {
                        self.backend.delete_database(origin, name);
                    }
                    if let Some(m) = self.origins.get_mut(origin) {
                        let rest = m.remove(name).map(|d| d.queue).unwrap_or_default();
                        if !rest.is_empty() {
                            let mut fresh = Db::new(name);
                            fresh.queue = rest;
                            m.insert(name.to_owned(), fresh);
                        }
                    }
                    self.send(client, Message::Deleted { req, old: cur });
                }
            }
        }
        // Очередь пуста: несуществующая база без соединений не держится в памяти.
        if let Some(m) = self.origins.get_mut(origin)
            && m.get(name).is_some_and(|d| d.version == 0 && d.conns.is_empty() && d.queue.is_empty() && !d.persisted)
        {
            m.remove(name);
        }
    }

    /// Другие соединения базы: разослать `versionchange` (один раз), дождаться подтверждений,
    /// затем `blocked`, если кто-то открыт. `true` — все закрыты.
    fn wait_others(&mut self, origin: &str, name: &str, old: u64, new: Option<u64>) -> bool {
        let db = self.origins.get_mut(origin).and_then(|m| m.get_mut(name)).expect("есть");
        let open: Vec<ConnId> = db.conns.clone();
        if open.is_empty() {
            return true;
        }
        let head = db.queue.front_mut().expect("голова");
        let (client, req) = (head.client, head.req);
        if head.notified.is_none() {
            let targets: Vec<ConnId> = open.iter().copied().filter(|c| !self.conns[c].close_pending).collect();
            let head = self.origins.get_mut(origin).and_then(|m| m.get_mut(name)).and_then(|d| d.queue.front_mut()).expect("голова");
            head.notified = Some(targets.clone());
            for c in targets {
                let to = self.conns[&c].client;
                self.send(to, Message::VersionChange { conn: c, old, new });
            }
        }
        let head = self.origins.get_mut(origin).and_then(|m| m.get_mut(name)).and_then(|d| d.queue.front_mut()).expect("голова");
        if head.notified.as_ref().is_some_and(Vec::is_empty) && !head.blocked_sent {
            head.blocked_sent = true;
            self.send(client, Message::Blocked { req, old, new });
        }
        false
    }

    fn new_conn(&mut self, client: ClientId, origin: &str, name: &str) -> ConnId {
        let id = self.id();
        self.conns.insert(id, Conn { client, origin: origin.to_owned(), db: name.to_owned(), close_pending: false });
        self.db_entry(origin, name).conns.push(id);
        id
    }

    fn close(&mut self, conn: ConnId) {
        if let Some((o, n)) = self.detach(conn) {
            self.pump(&o, &n);
        }
    }

    /// Закрыть соединение, не двигая очередь; с незавершёнными транзакциями оно лишь помечается.
    /// Снятое — его источник и база.
    fn detach(&mut self, conn: ConnId) -> Option<(String, String)> {
        let c = self.conns.get_mut(&conn)?;
        c.close_pending = true;
        let (o, n) = (c.origin.clone(), c.db.clone());
        if self.txs.values().any(|t| t.conn == conn) {
            return None;
        }
        self.conns.remove(&conn);
        if let Some(db) = self.origins.get_mut(&o).and_then(|m| m.get_mut(&n)) {
            db.conns.retain(|&c| c != conn);
            if let Some(list) = db.queue.front_mut().and_then(|p| p.notified.as_mut()) {
                list.retain(|&c| c != conn);
            }
        }
        Some((o, n))
    }

    /// §2.7.2: транзакция стартует, когда нет более ранних незавершённых с пересекающейся
    /// областью (обе только для чтения — не мешают). Завершённые здесь же ведёт этот цикл, не
    /// `after`: число ждущих транзакций задаёт страница.
    fn schedule(&mut self, origin: &str, name: &str) {
        while let Some(id) = self.startable(origin, name) {
            let t = self.txs.get_mut(&id).expect("есть");
            t.state = TxState::Running;
            let ops = std::mem::take(&mut t.queued);
            for (req, op) in ops {
                self.run(id, req, op);
            }
            if self.txs.get(&id).is_some_and(|t| t.commit_requested) {
                let (t, aborted) = self.complete(id);
                self.release(&t, aborted);
            }
        }
    }

    /// Первая ждущая транзакция без более ранних пересекающихся (обе только для чтения не мешают).
    fn startable(&self, origin: &str, name: &str) -> Option<TxId> {
        let order = &self.origins.get(origin)?.get(name)?.txs;
        order.iter().enumerate().find_map(|(i, id)| {
            let t = self.txs.get(id)?;
            let blocked = t.state != TxState::Queued
                || order[..i].iter().filter_map(|e| self.txs.get(e)).any(|e| {
                    (t.mode != Mode::ReadOnly || e.mode != Mode::ReadOnly) && e.scope.iter().any(|s| t.scope.contains(s))
                });
            (!blocked).then_some(*id)
        })
    }

    fn run(&mut self, tx: TxId, req: u64, op: Op) {
        let Inner { txs, origins, cursors, next, .. } = self;
        let Some(t) = txs.get_mut(&tx) else { return };
        let client = t.client;
        let result = match origins.get_mut(&t.origin).and_then(|m| m.get_mut(&t.db)) {
            Some(db) => exec(db, t, cursors, next, op),
            None => Err(closed()),
        };
        self.send(client, Message::Result { tx, req, result });
    }

    fn finish_commit(&mut self, tx: TxId) {
        let (t, aborted) = self.complete(tx);
        self.after(t, aborted);
    }

    /// Зафиксировать (бэкенд отказал — откатить): снятая транзакция и прервана ли она.
    fn complete(&mut self, tx: TxId) -> (Tx, bool) {
        let t = &self.txs[&tx];
        if !t.changes.is_empty() {
            let strict = t.durability == Durability::Strict;
            if self.backend.commit(&t.origin, &t.db, &t.changes, strict).is_err() {
                let error = DomError::new("UnknownError", "Internal error committing transaction.");
                return (self.revert(tx, Some(error)).expect("есть"), true);
            }
            let (o, n) = (t.origin.clone(), t.db.clone());
            self.db_entry(&o, &n).persisted = true;
        }
        let t = self.end(tx);
        self.send(t.client, Message::Complete { tx });
        (t, false)
    }

    fn abort(&mut self, tx: TxId, error: Option<DomError>) {
        if let Some(t) = self.revert(tx, error) {
            self.after(t, true);
        }
    }

    /// Откатить и снять транзакцию.
    fn revert(&mut self, tx: TxId, error: Option<DomError>) -> Option<Tx> {
        let t = self.txs.get_mut(&tx)?;
        let undo = std::mem::take(&mut t.undo);
        let (o, n) = (t.origin.clone(), t.db.clone());
        if let Some(db) = self.origins.get_mut(&o).and_then(|m| m.get_mut(&n)) {
            for u in undo.into_iter().rev() {
                rollback(db, u);
            }
        }
        let t = self.end(tx);
        self.send(t.client, Message::Abort { tx, error });
        Some(t)
    }

    /// Снять транзакцию: из базы, курсоры.
    fn end(&mut self, tx: TxId) -> Tx {
        let t = self.txs.remove(&tx).expect("есть");
        for c in &t.cursors {
            self.cursors.remove(c);
        }
        if let Some(db) = self.origins.get_mut(&t.origin).and_then(|m| m.get_mut(&t.db)) {
            db.txs.retain(|&x| x != tx);
        }
        t
    }

    /// После завершения: исход открытия (`versionchange`), закрытие соединения, планирование.
    fn after(&mut self, t: Tx, aborted: bool) {
        self.release(&t, aborted);
        self.schedule(&t.origin, &t.db);
        self.pump(&t.origin, &t.db);
    }

    /// Исход открытия и закрытие соединения, ждавшего своих транзакций.
    fn release(&mut self, t: &Tx, aborted: bool) {
        self.settle(t, aborted);
        if self.conns.get(&t.conn).is_some_and(|c| c.close_pending) {
            self.close(t.conn);
        }
    }

    /// Исход открытия по его транзакции `versionchange`; соединение прерванного помечается к закрытию.
    fn settle(&mut self, t: &Tx, aborted: bool) {
        if t.mode == Mode::VersionChange
            && let Some(db) = self.origins.get_mut(&t.origin).and_then(|m| m.get_mut(&t.db))
            && let Some(up) = db.upgrade.take()
        {
            let closing = self.conns.get(&up.conn).is_none_or(|c| c.close_pending);
            if aborted {
                db.version = up.old;
                if up.created {
                    db.persisted = false;
                }
                let error = DomError::new("AbortError", "Version change transaction was aborted in upgradeneeded event handler.");
                self.send(t.client, Message::OpenFailed { req: up.req, error });
                if let Some(c) = self.conns.get_mut(&up.conn) {
                    c.close_pending = true;
                }
            } else if closing {
                self.send(t.client, Message::OpenFailed { req: up.req, error: DomError::new("AbortError", "The connection was closed.") });
            } else {
                let meta = db.meta();
                self.send(t.client, Message::Opened { req: up.req, conn: up.conn, meta });
            }
        }
    }
}

fn rollback(db: &mut Db, u: Undo) {
    match u {
        Undo::Record(s, k, old) => {
            if let Some(st) = db.stores.get_mut(&s) {
                st.set(&k, old);
            }
        }
        Undo::Generator(s, g) => {
            if let Some(st) = db.stores.get_mut(&s) {
                st.generator = g;
            }
        }
        Undo::Version(v) => db.version = v,
        Undo::StoreCreated(s) => {
            db.stores.remove(&s);
        }
        Undo::StoreDeleted(s, st) => {
            db.stores.insert(s, *st);
        }
        Undo::StoreRenamed(s, name) => {
            if let Some(st) = db.stores.get_mut(&s) {
                st.name = name;
            }
        }
        Undo::IndexCreated(s, i) => {
            if let Some(st) = db.stores.get_mut(&s) {
                st.indexes.remove(&i);
                for r in st.records.values_mut() {
                    r.index_keys.retain(|(x, _)| *x != i);
                }
            }
        }
        Undo::IndexDeleted(s, i, ix) => {
            if let Some(st) = db.stores.get_mut(&s) {
                st.indexes.insert(i, *ix);
            }
        }
        Undo::IndexRenamed(s, i, name) => {
            if let Some(ix) = db.stores.get_mut(&s).and_then(|st| st.indexes.get_mut(&i)) {
                ix.meta.name = name;
            }
        }
        Undo::Cleared(s, records, maps) => {
            if let Some(st) = db.stores.get_mut(&s) {
                st.records = records;
                for (i, map) in maps {
                    if let Some(ix) = st.indexes.get_mut(&i) {
                        ix.map = map;
                    }
                }
            }
        }
    }
}

fn read_only() -> DomError {
    DomError::new("ReadOnlyError", "The transaction is read-only.")
}

/// Исполнение запроса в идущей транзакции.
fn exec(db: &mut Db, t: &mut Tx, cursors: &mut HashMap<CursorId, Cursor>, next: &mut u64, op: Op) -> Result<Response, DomError> {
    let writes = matches!(op, Op::Put { .. } | Op::Delete { .. } | Op::Clear { .. } | Op::SetIndexKeys { .. });
    if writes && t.mode == Mode::ReadOnly {
        return Err(read_only());
    }
    match op {
        Op::Put { store, value, key, index_keys, add } => put(db, t, store, value, key, index_keys, add),
        Op::Get { source, range, what } => {
            let s = db.store(source.store())?;
            let first = View::of(s, source)?.first(&Lo::from_range(&range), &range);
            Ok(match (what, first) {
                (What::Keys, f) => Response::PrimaryKey(f.map(|(_, pk)| pk)),
                (_, f) => Response::Value(f.and_then(|(_, pk)| s.value(&pk))),
            })
        }
        Op::GetAll { source, range, count, what, direction } => {
            let s = db.store(source.store())?;
            let view = View::of(s, source)?;
            let limit = count.filter(|&c| c > 0).map_or(usize::MAX, |c| c as usize);
            let mut out = Vec::new();
            let mut pos: Option<(IdbKey, IdbKey)> = None;
            while out.len() < limit {
                let Some((k, pk)) = view.step(&range, direction, pos.as_ref(), None, None) else { break };
                pos = Some((k.clone(), pk.clone()));
                out.push((k, pk));
            }
            Ok(match what {
                What::Keys => Response::Keys(out.into_iter().map(|(_, pk)| pk).collect()),
                What::Values => Response::Values(out.iter().filter_map(|(_, pk)| s.value(pk)).collect()),
                What::Records => Response::Records(out.into_iter().filter_map(|(k, pk)| Some((k, pk.clone(), s.value(&pk)?))).collect()),
            })
        }
        Op::Count { source, range } => {
            let s = db.store(source.store())?;
            let n = match View::of(s, source)? {
                View::Store(r) => r.range(Lo::from_range(&range).bounds()).take_while(|(k, _)| !range.above(k)).count(),
                View::Index(m) => m.range(Lo::from_range(&range).bounds()).take_while(|(k, _)| !range.above(k)).map(|(_, s)| s.len()).sum(),
            };
            Ok(Response::Count(n as u64))
        }
        Op::Delete { store, range } => {
            let s = db.store(store)?;
            let keys: Vec<IdbKey> = s.records.range(Lo::from_range(&range).bounds()).map(|(k, _)| k).take_while(|k| !range.above(k)).cloned().collect();
            if !keys.is_empty() {
                for k in keys {
                    let old = s.set(&k, None);
                    t.undo.push(Undo::Record(store, k, old));
                }
                t.changes.push(Change::Delete { store, range });
            }
            Ok(Response::Undefined)
        }
        Op::Clear { store } => {
            let s = db.store(store)?;
            let records = std::mem::take(&mut s.records);
            let maps = s.indexes.iter_mut().map(|(&i, ix)| (i, std::mem::take(&mut ix.map))).collect();
            t.undo.push(Undo::Cleared(store, records, maps));
            t.changes.push(Change::Clear(store));
            Ok(Response::Undefined)
        }
        Op::OpenCursor { source, range, direction, key_only } => {
            let id = *next;
            *next += 1;
            t.cursors.push(id);
            cursors.insert(id, Cursor { source, range, direction, key_only, pos: None });
            cursor_step(db, cursors, id, 1, None, None)
        }
        Op::Continue { cursor, key, primary_key } => cursor_step(db, cursors, cursor, 1, key.as_ref(), primary_key.as_ref()),
        Op::Advance { cursor, count } => cursor_step(db, cursors, cursor, count.max(1), None, None),
        Op::SetIndexKeys { store, index, key, keys } => {
            let s = db.store(store)?;
            let ik = vec![(index, keys.clone())];
            s.check_unique(&key, &ik)?;
            let Some(old) = s.records.get(&key).cloned() else { return Ok(Response::Undefined) };
            let mut rec = old.clone();
            rec.index_keys.retain(|(i, _)| *i != index);
            if !keys.is_empty() {
                rec.index_keys.push((index, keys.clone()));
            }
            s.set(&key, Some(rec));
            t.undo.push(Undo::Record(store, key.clone(), Some(old)));
            t.changes.push(Change::IndexKeys { store, index, key, keys });
            Ok(Response::Undefined)
        }
    }
}

/// §5.4 «Store a record into an object store».
fn put(db: &mut Db, t: &mut Tx, store: i64, value: Vec<u8>, key: Option<IdbKey>, index_keys: Vec<(i64, Vec<IndexKey>)>, add: bool) -> Result<Response, DomError> {
    let s = db.store(store)?;
    let old_gen = s.generator;
    let generated = key.is_none();
    let key = match key {
        Some(k) => k,
        None if s.auto_increment => {
            if s.generator > MAX_GENERATED {
                return Err(DomError::constraint("Maximum key generator value reached."));
            }
            IdbKey::Number(s.generator)
        }
        None => return Err(DomError::data("The object store uses out-of-line keys and has no key generator and the key parameter was not provided.")),
    };
    let index_keys = resolve_index_keys(s, index_keys, generated.then_some(&key));
    if add && s.records.contains_key(&key) {
        return Err(DomError::constraint("Key already exists in the object store."));
    }
    s.check_unique(&key, &index_keys)?;
    if s.auto_increment {
        // Сгенерированный ключ равен текущему числу. Предел 2^53 + 1 в f64 не представим:
        // исчерпанный генератор — бесконечность.
        let next = match &key {
            IdbKey::Number(n) if *n >= s.generator && *n >= MAX_GENERATED => f64::INFINITY,
            IdbKey::Number(n) if *n >= s.generator => n.floor() + 1.0,
            _ => s.generator,
        };
        if next != old_gen {
            s.generator = next;
            t.undo.push(Undo::Generator(store, old_gen));
            t.changes.push(Change::Generator { store, current: next });
        }
    }
    let rec = Record { value, index_keys };
    let old = s.set(&key, Some(rec.clone()));
    t.undo.push(Undo::Record(store, key.clone(), old));
    t.changes.push(Change::Put { store, key: key.clone(), record: rec });
    Ok(Response::Key(key))
}

/// Ключи индексов записи (Chrome `MakeIndexWriters`): при сгенерированном ключе дыры составных
/// ключей заполняются им, индекс с путём хранилища получает его же (ключ вставлен в значение до
/// индексов). Без генерации дыр не бывает (путь хранилища дал значение); составной ключ с дырой
/// тогда отбрасывается.
fn resolve_index_keys(s: &Store, index_keys: Vec<(i64, Vec<IndexKey>)>, generated: Option<&IdbKey>) -> Vec<(i64, Vec<IdbKey>)> {
    let mut out: Vec<(i64, Vec<IdbKey>)> = index_keys
        .into_iter()
        .map(|(i, keys)| {
            let keys = keys
                .into_iter()
                .filter_map(|k| match k {
                    IndexKey::Key(k) => Some(k),
                    IndexKey::Holes(items) => {
                        let pk = generated?;
                        Some(IdbKey::Array(items.into_iter().map(|m| m.unwrap_or_else(|| pk.clone())).collect()))
                    }
                })
                .collect();
            (i, keys)
        })
        .collect();
    if let (Some(pk), KeyPath::String(p)) = (generated, &s.key_path) {
        for (&i, ix) in &s.indexes {
            if matches!(&ix.meta.key_path, KeyPath::String(q) if q == p) {
                match out.iter_mut().find(|(x, _)| *x == i) {
                    Some((_, keys)) => keys.push(pk.clone()),
                    None => out.push((i, vec![pk.clone()])),
                }
            }
        }
    }
    out.retain(|(_, keys)| !keys.is_empty());
    out
}

fn cursor_step(db: &mut Db, cursors: &mut HashMap<CursorId, Cursor>, id: CursorId, count: u32, key: Option<&IdbKey>, pk: Option<&IdbKey>) -> Result<Response, DomError> {
    let c = cursors.get_mut(&id).ok_or_else(|| DomError::new("InvalidStateError", "The cursor is being iterated or has iterated past its end."))?;
    let s = db.store(c.source.store())?;
    let view = View::of(s, c.source)?;
    let mut found = None;
    for i in 0..count {
        let (k, p) = if i == 0 { (key, pk) } else { (None, None) };
        found = view.step(&c.range, c.direction, c.pos.as_ref(), k, p);
        match &found {
            Some(f) => c.pos = Some(f.clone()),
            None => break,
        }
    }
    let Some((key, primary_key)) = found else {
        cursors.remove(&id);
        return Ok(Response::Cursor(None));
    };
    let value = if c.key_only { None } else { s.value(&primary_key) };
    Ok(Response::Cursor(Some(CursorPos { cursor: id, key, primary_key, value })))
}

/// Нижняя граница обхода по парам (ключ, первичный ключ).
#[derive(Clone)]
enum Lo {
    Start,
    /// Ключ `k` с первичным ключом в границе (`Unbounded` — от первого).
    At(IdbKey, Bound<IdbKey>),
    /// После всех записей ключа `k`.
    After(IdbKey),
}

/// Верхняя граница обхода назад.
#[derive(Clone)]
enum Hi {
    End,
    /// Ключ `k` с первичным ключом в границе (`Unbounded` — до последнего).
    At(IdbKey, Bound<IdbKey>),
    /// До всех записей ключа `k`.
    Before(IdbKey),
}

impl Lo {
    fn from_range(r: &KeyRange) -> Lo {
        match &r.lower {
            None => Lo::Start,
            Some(k) if r.lower_open => Lo::After(k.clone()),
            Some(k) => Lo::At(k.clone(), Bound::Unbounded),
        }
    }

    fn bounds(&self) -> (Bound<&IdbKey>, Bound<&IdbKey>) {
        match self {
            Lo::Start => (Bound::Unbounded, Bound::Unbounded),
            Lo::At(k, _) => (Bound::Included(k), Bound::Unbounded),
            Lo::After(k) => (Bound::Excluded(k), Bound::Unbounded),
        }
    }

    /// Порядок границ: (ключ, место первичного ключа).
    fn max(self, o: Lo) -> Lo {
        fn rank(l: &Lo) -> (Option<&IdbKey>, u8, Option<&IdbKey>, u8) {
            match l {
                Lo::Start => (None, 0, None, 0),
                Lo::At(k, Bound::Unbounded) => (Some(k), 0, None, 0),
                Lo::At(k, Bound::Included(p)) => (Some(k), 1, Some(p), 0),
                Lo::At(k, Bound::Excluded(p)) => (Some(k), 1, Some(p), 1),
                Lo::After(k) => (Some(k), 2, None, 0),
            }
        }
        if rank(&o) > rank(&self) { o } else { self }
    }
}

impl Hi {
    fn from_range(r: &KeyRange) -> Hi {
        match &r.upper {
            None => Hi::End,
            Some(k) if r.upper_open => Hi::Before(k.clone()),
            Some(k) => Hi::At(k.clone(), Bound::Unbounded),
        }
    }

    fn min(self, o: Hi) -> Hi {
        // Больше — дальше к концу; `None` ключа (конец) — больше любого.
        fn rank(h: &Hi) -> (u8, Option<&IdbKey>, u8, Option<&IdbKey>, u8) {
            match h {
                Hi::End => (1, None, 0, None, 0),
                Hi::Before(k) => (0, Some(k), 0, None, 0),
                Hi::At(k, Bound::Excluded(p)) => (0, Some(k), 1, Some(p), 0),
                Hi::At(k, Bound::Included(p)) => (0, Some(k), 1, Some(p), 1),
                Hi::At(k, Bound::Unbounded) => (0, Some(k), 2, None, 0),
            }
        }
        if rank(&o) < rank(&self) { o } else { self }
    }
}

/// Записи источника как упорядоченное отображение «ключ → первичные ключи».
enum View<'a> {
    Store(&'a BTreeMap<IdbKey, Record>),
    Index(&'a BTreeMap<IdbKey, BTreeSet<IdbKey>>),
}

impl<'a> View<'a> {
    fn of(s: &'a Store, src: Source) -> Result<View<'a>, DomError> {
        Ok(match src {
            Source::Store(_) => View::Store(&s.records),
            Source::Index(_, i) => View::Index(
                &s.indexes.get(&i).ok_or_else(|| DomError::new("NotFoundError", "The specified index was not found."))?.map,
            ),
        })
    }

    fn first_pk_after(&self, k: &IdbKey, lo: Bound<&IdbKey>) -> Option<IdbKey> {
        match self {
            View::Store(r) => r.get_key_value(k).map(|(k, _)| k).filter(|k| in_bounds(k, lo, Bound::Unbounded)).cloned(),
            View::Index(m) => m.get(k).and_then(|s| s.range((lo, Bound::Unbounded)).next().cloned()),
        }
    }

    fn last_pk_before(&self, k: &IdbKey, hi: Bound<&IdbKey>) -> Option<IdbKey> {
        match self {
            View::Store(r) => r.get_key_value(k).map(|(k, _)| k).filter(|k| in_bounds(k, Bound::Unbounded, hi)).cloned(),
            View::Index(m) => m.get(k).and_then(|s| s.range((Bound::Unbounded, hi)).next_back().cloned()),
        }
    }

    fn first_pk(&self, k: &IdbKey) -> Option<IdbKey> {
        self.first_pk_after(k, Bound::Unbounded)
    }

    fn key_after(&self, b: Bound<&IdbKey>) -> Option<IdbKey> {
        match self {
            View::Store(r) => r.range((b, Bound::Unbounded)).next().map(|(k, _)| k.clone()),
            View::Index(m) => m.range((b, Bound::Unbounded)).next().map(|(k, _)| k.clone()),
        }
    }

    fn key_before(&self, b: Bound<&IdbKey>) -> Option<IdbKey> {
        match self {
            View::Store(r) => r.range((Bound::Unbounded, b)).next_back().map(|(k, _)| k.clone()),
            View::Index(m) => m.range((Bound::Unbounded, b)).next_back().map(|(k, _)| k.clone()),
        }
    }

    /// Первая пара не раньше `lo`.
    fn first_from(&self, lo: &Lo) -> Option<(IdbKey, IdbKey)> {
        match lo {
            Lo::Start => {
                let k = self.key_after(Bound::Unbounded)?;
                let p = self.first_pk(&k)?;
                Some((k, p))
            }
            Lo::At(k, pb) => {
                if let Some(p) = self.first_pk_after(k, pb.as_ref()) {
                    return Some((k.clone(), p));
                }
                let k = self.key_after(Bound::Excluded(k))?;
                let p = self.first_pk(&k)?;
                Some((k, p))
            }
            Lo::After(k) => {
                let k = self.key_after(Bound::Excluded(k))?;
                let p = self.first_pk(&k)?;
                Some((k, p))
            }
        }
    }

    /// Последняя пара не позже `hi`.
    fn last_to(&self, hi: &Hi) -> Option<(IdbKey, IdbKey)> {
        let last_of = |k: IdbKey| -> Option<(IdbKey, IdbKey)> {
            let p = self.last_pk_before(&k, Bound::Unbounded)?;
            Some((k, p))
        };
        match hi {
            Hi::End => last_of(self.key_before(Bound::Unbounded)?),
            Hi::At(k, pb) => {
                if let Some(p) = self.last_pk_before(k, pb.as_ref()) {
                    return Some((k.clone(), p));
                }
                last_of(self.key_before(Bound::Excluded(k))?)
            }
            Hi::Before(k) => last_of(self.key_before(Bound::Excluded(k))?),
        }
    }

    /// Первая пара диапазона (`get`).
    fn first(&self, lo: &Lo, range: &KeyRange) -> Option<(IdbKey, IdbKey)> {
        self.first_from(lo).filter(|(k, _)| !range.above(k))
    }

    /// Шаг курсора (§7.6): от позиции `pos` в направлении, с целью `continue(key)` и
    /// `continuePrimaryKey(key, pk)`.
    fn step(&self, range: &KeyRange, dir: Direction, pos: Option<&(IdbKey, IdbKey)>, key: Option<&IdbKey>, pk: Option<&IdbKey>) -> Option<(IdbKey, IdbKey)> {
        let index = matches!(self, View::Index(_));
        match dir {
            Direction::Next | Direction::NextUnique => {
                let unique = dir == Direction::NextUnique;
                let mut lo = Lo::from_range(range);
                if let Some((k, p)) = pos {
                    lo = lo.max(if unique || !index { Lo::After(k.clone()) } else { Lo::At(k.clone(), Bound::Excluded(p.clone())) });
                }
                if let Some(k) = key {
                    lo = lo.max(Lo::At(k.clone(), pk.map_or(Bound::Unbounded, |p| Bound::Included(p.clone()))));
                }
                self.first_from(&lo).filter(|(k, _)| !range.above(k))
            }
            Direction::Prev | Direction::PrevUnique => {
                let unique = dir == Direction::PrevUnique;
                let mut hi = Hi::from_range(range);
                if let Some((k, p)) = pos {
                    hi = hi.min(if unique || !index { Hi::Before(k.clone()) } else { Hi::At(k.clone(), Bound::Excluded(p.clone())) });
                }
                if let Some(k) = key {
                    hi = hi.min(Hi::At(k.clone(), pk.map_or(Bound::Unbounded, |p| Bound::Included(p.clone()))));
                }
                let (k, p) = self.last_to(&hi).filter(|(k, _)| !range.below(k))?;
                // `prevunique` — первая (наименьшая по первичному ключу) запись ключа.
                if unique {
                    let first = self.first_pk(&k)?;
                    return Some((k, first));
                }
                Some((k, p))
            }
        }
    }
}

fn in_bounds(k: &IdbKey, lo: Bound<&IdbKey>, hi: Bound<&IdbKey>) -> bool {
    let lo_ok = match lo {
        Bound::Unbounded => true,
        Bound::Included(l) => k >= l,
        Bound::Excluded(l) => k > l,
    };
    let hi_ok = match hi {
        Bound::Unbounded => true,
        Bound::Included(h) => k <= h,
        Bound::Excluded(h) => k < h,
    };
    lo_ok && hi_ok
}

#[cfg(test)]
#[path = "engine_tests.rs"]
mod tests;
