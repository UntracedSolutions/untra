// Copyright 2013 The Chromium Authors (Blink `idb_transaction.cc`, `idb_object_store.cc`
// `IndexPopulator`; BSD-3-Clause). Перенос на Rust — Untra (ADR 010 п. 5).
//! `IDBTransaction`: состояние (активна/неактивна/фиксируется/прерывается/закончена),
//! запросы в полёте, автофиксация, наполнение новых индексов, `abort()`/`commit()` с откатом
//! метаданных, события `complete`/`abort`.

use std::collections::{HashMap, VecDeque};

use untra_bindings::{
    AddEventListenerOptionsOrBoolean, BooleanOrEventListenerOptions, EventTargetMethods, IDBTransactionDurability,
    IDBTransactionMethods, IDBTransactionMode,
};
use untra_js::event_loop::queue_end_of_checkpoint_task;
use untra_js::{Fallible, Gc, GcCell, JsObject, Member, MemberVec, Root, Scope, Trace, Wrappable, WrapperSlot};
use untra_web::idb::{DbMeta, Direction, DomError, Durability, IndexKey, KeyRange, Mode, Op, Response, Source, TxId, What, index_keys};

use super::request::ReqSource;
use super::value::{value_to_js, with_kv};
use super::{
    IdbDatabase, IdbObjectStore, IdbRequest, NO_SUCH_OBJECT_STORE, TRANSACTION_FINISHED, TRANSACTION_INACTIVE, dom_error, err,
    host,
};
use crate::events::{self, Target};
use crate::exception::DomException;
use crate::microtask::Waiting;
use crate::{Dom, DomStringList, Event};

/// Blink `IDBTransaction::State`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum St {
    Active,
    Inactive,
    Committing,
    Aborting,
    Finished,
}

/// Внутренний запрос транзакции (наполнение индекса, Blink `IndexPopulator`).
#[derive(Clone, Copy, Debug)]
pub(crate) enum Internal {
    /// Записи хранилища для нового индекса.
    Populate { store: i64, index: i64 },
    /// Ключи индекса одной записи.
    SetKeys,
}

pub(crate) struct TxState {
    pub id: TxId,
    pub mode: Mode,
    pub durability: Durability,
    /// Область (имена по порядку); у `versionchange` — все хранилища базы.
    pub scope: Vec<String>,
    pub st: St,
    /// Метаданные базы до апгрейда (откат при прерывании `versionchange`).
    pub old_meta: Option<DbMeta>,
    /// Внутренние запросы в полёте.
    internal: HashMap<u64, Internal>,
    /// Идёт наполнение индекса: запросы ждут его конца (у Blink — задачи `Preemptive`
    /// наполнения идут раньше обычных).
    populating: bool,
    /// Отложенные до конца наполнения запросы: номер и операция.
    held: VecDeque<(u64, Op)>,
}

#[derive(Trace)]
pub struct IdbTransaction {
    wrapper: WrapperSlot,
    pub(crate) listeners: crate::events::Listeners,
    db: Member<IdbDatabase>,
    pub(crate) open_request: Member<IdbRequest>,
    error: Member<DomException>,
    stores: MemberVec<IdbObjectStore>,
    /// Запросы в полёте (Blink `request_list_`).
    requests: MemberVec<IdbRequest>,
    #[no_trace]
    pub(crate) state: GcCell<TxState>,
    /// Активна до задачи конца контрольной точки ([`IdbTransaction::new_normal`]).
    #[no_trace]
    created: Waiting,
}

impl Wrappable for IdbTransaction {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "IDBTransaction"
    }
}

impl IdbTransaction {
    /// `old_meta` есть только у `versionchange`: она создаётся неактивной (активна лишь в
    /// `upgradeneeded`), обычная — активной.
    fn alloc<'s>(cx: &mut Scope<'s, '_>, db: Gc<'s, IdbDatabase>, id: TxId, mode: Mode, durability: Durability, scope: Vec<String>, old_meta: Option<DbMeta>) -> Gc<'s, Self> {
        let st = if old_meta.is_some() { St::Inactive } else { St::Active };
        let state = TxState {
            id,
            mode,
            durability,
            scope,
            st,
            old_meta,
            internal: HashMap::new(),
            populating: false,
            held: VecDeque::new(),
        };
        let t = Gc::new(
            cx,
            IdbTransaction {
                wrapper: WrapperSlot::new(),
                listeners: MemberVec::new(),
                db: Member::empty(),
                open_request: Member::empty(),
                error: Member::empty(),
                stores: MemberVec::new(),
                requests: MemberVec::new(),
                state: GcCell::new(state),
                created: Waiting::default(),
            },
        );
        t.db.set(cx, Some(db));
        IdbDatabase::transaction_created(db, cx);
        let f = db.factory.get(cx).expect("у базы есть фабрика");
        super::IdbFactory::track_tx(f, cx, t);
        t
    }

    /// Blink `CreateNonVersionChange`: активна до конца контрольной точки микрозадач.
    pub(crate) fn new_normal<'s>(
        cx: &mut Scope<'s, '_>,
        db: Gc<'s, IdbDatabase>,
        id: TxId,
        scope: Vec<String>,
        mode: Mode,
        durability: Durability,
    ) -> Gc<'s, Self> {
        let t = Self::alloc(cx, db, id, mode, durability, scope, None);
        // Blink `IDBTransaction::CreateNonVersionChange` (idb_transaction.cc):
        // `EnqueueEndOfMicrotaskCheckpointTask(SetActive(false))`.
        let root = Root::new(t);
        let ticket = t.created.start();
        queue_end_of_checkpoint_task(cx, move |cx| {
            let _ticket = ticket;
            let t = root.get(cx);
            Self::set_active(t, cx, false);
            Ok(())
        });
        t
    }

    /// Blink `CreateVersionChange`: неактивна, активна только в обработчике `upgradeneeded`.
    pub(crate) fn new_version_change<'s>(
        cx: &mut Scope<'s, '_>,
        db: Gc<'s, IdbDatabase>,
        id: TxId,
        request: Gc<'s, IdbRequest>,
        old_meta: DbMeta,
    ) -> Gc<'s, Self> {
        let scope = IdbDatabase::store_names(db, cx);
        let t = Self::alloc(cx, db, id, Mode::VersionChange, Durability::Default, scope, Some(old_meta));
        t.open_request.set(cx, Some(request));
        db.version_change.set(cx, Some(t));
        t
    }

    pub(crate) fn id(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> TxId {
        this.state.with(cx, |s| s.id)
    }

    /// Состояние. Задачу конца контрольной точки сторож отбрасывает вместе с очередью (у Blink
    /// `EventLoop::RunEndOfMicrotaskCheckpointTasks` идёт и после прерывания): тогда конец
    /// активности наступает здесь.
    pub(crate) fn st(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> St {
        if this.created.is_lost() {
            Self::set_active(this, cx, false);
        }
        this.state.with(cx, |s| s.st)
    }

    pub(crate) fn parent<'s>(&self, cx: &mut Scope<'s, '_>) -> Gc<'s, IdbDatabase> {
        self.db.get(cx).expect("у транзакции есть база")
    }

    pub(crate) fn is_read_only(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> bool {
        this.state.with(cx, |s| s.mode == Mode::ReadOnly)
    }

    /// Blink `IsFinished() || IsFinishing()`.
    pub(crate) fn is_finishing(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> bool {
        matches!(Self::st(this, cx), St::Committing | St::Aborting | St::Finished)
    }

    /// `TransactionInactiveError` с текстом Blink `InactiveErrorMessage`.
    pub(crate) fn check_active(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> Fallible<()> {
        match Self::st(this, cx) {
            St::Active => Ok(()),
            St::Inactive => Err(err("TransactionInactiveError", TRANSACTION_INACTIVE)),
            _ => Err(err("TransactionInactiveError", TRANSACTION_FINISHED)),
        }
    }

    fn pending(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> usize {
        this.requests.len(cx) + this.state.with(cx, |s| s.internal.len())
    }

    /// Blink `IDBTransaction::SetActive`: неактивная без запросов — фиксация.
    pub(crate) fn set_active(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, active: bool) {
        this.created.clear();
        let pending = Self::pending(this, cx);
        let commit = this.state.with(cx, |s| {
            if matches!(s.st, St::Committing | St::Aborting | St::Finished) {
                return None;
            }
            s.st = if active { St::Active } else { St::Inactive };
            (!active && pending == 0).then(|| {
                s.st = St::Committing;
                s.id
            })
        });
        if let Some(id) = commit {
            host().commit(id);
        }
    }

    /// Blink `SetActiveDuringSerialization`: на время сериализации значения транзакция
    /// неактивна (без фиксации).
    pub(crate) fn set_serializing(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, on: bool) {
        this.state.with(cx, |s| match (on, s.st) {
            (true, St::Active) => s.st = St::Inactive,
            (false, St::Inactive) => s.st = St::Active,
            _ => {}
        });
    }

    /// Новый запрос транзакции с источником.
    pub(crate) fn new_request<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, source: ReqSource<'s>) -> Gc<'s, IdbRequest> {
        let id = Self::next_id(this, cx);
        let r = IdbRequest::new(cx, id, false);
        r.tx.set(cx, Some(this));
        IdbRequest::set_source(r, cx, source);
        r
    }

    fn next_id(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> u64 {
        let db = this.parent(cx);
        let f = db.factory.get(cx).expect("у базы есть фабрика");
        super::IdbFactory::next_id(f, cx)
    }

    /// Запрос в работу (Blink `RegisterRequest` и вызов брокера).
    pub(crate) fn issue<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, r: Gc<'s, IdbRequest>, op: Op) {
        this.requests.push(cx, r);
        let id = IdbRequest::id(r, cx);
        Self::send(this, cx, id, op);
    }

    fn send(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, id: u64, op: Op) {
        let tx = this.state.with(cx, |s| {
            if s.populating || !s.held.is_empty() {
                s.held.push_back((id, op));
                None
            } else {
                Some((s.id, op))
            }
        });
        if let Some((tx, op)) = tx {
            host().request(tx, id, op);
        }
    }

    /// Наполнение нового индекса (Blink `IDBObjectStore::createIndex` → `IndexPopulator`):
    /// записи хранилища, ключи индекса по клону каждой записи, `SetIndexKeys`.
    pub(crate) fn populate_index(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, store: i64, index: i64) {
        let id = Self::next_id(this, cx);
        let op = Op::GetAll { source: Source::Store(store), range: KeyRange::all(), count: None, what: What::Records, direction: Direction::Next };
        let send = this.state.with(cx, |s| {
            s.internal.insert(id, Internal::Populate { store, index });
            if s.populating || !s.held.is_empty() {
                s.held.push_back((id, op));
                None
            } else {
                s.populating = true;
                Some((s.id, op))
            }
        });
        if let Some((tx, op)) = send {
            host().request(tx, id, op);
        }
    }

    /// Конец наполнения: отложенные запросы — брокеру по порядку до следующего наполнения.
    fn flush_held(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) {
        let (tx, out) = this.state.with(cx, |s| {
            s.populating = false;
            let mut out = Vec::new();
            while let Some((id, op)) = s.held.pop_front() {
                let populate = matches!(s.internal.get(&id), Some(Internal::Populate { .. }));
                out.push((id, op));
                if populate {
                    s.populating = true;
                    break;
                }
            }
            (s.id, out)
        });
        for (id, op) in out {
            host().request(tx, id, op);
        }
    }

    /// Ответ брокера на запрос транзакции (Blink `IDBTransaction::OnResultReady` и
    /// `IDBRequest::DispatchEventInternal`: запрос снят с учёта до события).
    pub(crate) fn on_result<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, req: u64, result: Result<Response, DomError>) {
        if let Some(kind) = this.state.with(cx, |s| s.internal.remove(&req)) {
            match kind {
                Internal::Populate { store, index } => Self::populated(this, cx, store, index, result),
                Internal::SetKeys => {
                    if let Err(e) = result {
                        let ex = dom_error(cx, &e);
                        Self::start_aborting(this, cx, Some(ex));
                    }
                }
            }
            Self::maybe_commit(this, cx);
            return;
        }
        let Some(i) = (0..this.requests.len(cx)).find(|&i| this.requests.get(cx, i).is_some_and(|r| IdbRequest::id(r, cx) == req)) else {
            return;
        };
        let r = this.requests.get(cx, i).expect("найден");
        this.requests.remove(cx, i);
        IdbRequest::on_response(r, cx, result);
    }

    /// Неактивная транзакция без запросов в полёте — фиксация.
    fn maybe_commit(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) {
        if Self::st(this, cx) == St::Inactive && Self::pending(this, cx) == 0 {
            Self::set_active(this, cx, false);
        }
    }

    /// Записи хранилища для нового индекса: ключи индекса — по клону значения с первичным
    /// ключом (Blink `IndexPopulator::Invoke` → `GenerateIndexKeysForValue`).
    fn populated<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, store: i64, index: i64, result: Result<Response, DomError>) {
        if Self::is_finishing(this, cx) {
            return;
        }
        let records = match result {
            Ok(Response::Records(r)) => r,
            Ok(_) => Vec::new(),
            Err(e) => {
                let ex = dom_error(cx, &e);
                Self::start_aborting(this, cx, Some(ex));
                return;
            }
        };
        let db = this.parent(cx);
        let meta = db.state.with(cx, |s| {
            let st = s.meta.stores.iter().find(|m| m.id == store)?;
            let ix = st.indexes.iter().find(|(id, _)| *id == index)?;
            Some((st.key_path.clone(), ix.1.clone()))
        });
        let tx = Self::id(this, cx);
        if let Some((store_path, ix)) = meta {
            for (_, pk, v) in records {
                let js = value_to_js(cx, &v);
                let keys = with_kv(cx, js, |kv| index_keys(kv, &store_path, &ix.key_path, ix.multi_entry)).unwrap_or_default();
                let keys: Vec<_> = keys
                    .into_iter()
                    .filter_map(|k| match k {
                        IndexKey::Key(k) => Some(k),
                        IndexKey::Holes(_) => None,
                    })
                    .collect();
                if keys.is_empty() {
                    continue;
                }
                let id = Self::next_id(this, cx);
                this.state.with(cx, |s| s.internal.insert(id, Internal::SetKeys));
                host().request(tx, id, Op::SetIndexKeys { store, index, key: pk, keys });
            }
        }
        Self::flush_held(this, cx);
    }

    /// Хранилище транзакции по номеру (один объект на хранилище, Blink `object_store_map_`).
    pub(crate) fn object_store_for<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, id: i64) -> Gc<'s, IdbObjectStore> {
        for i in 0..this.stores.len(cx) {
            if let Some(s) = this.stores.get(cx, i)
                && IdbObjectStore::id(s, cx) == id
                && !IdbObjectStore::is_deleted(s, cx)
            {
                return s;
            }
        }
        let db = this.parent(cx);
        let meta = db.state.with(cx, |s| s.meta.stores.iter().find(|m| m.id == id).cloned()).expect("хранилище есть");
        let s = IdbObjectStore::new(cx, this, meta);
        this.stores.push(cx, s);
        s
    }

    pub(crate) fn is_version_change(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> bool {
        this.state.with(cx, |s| s.mode == Mode::VersionChange)
    }

    /// Blink `IDBTransaction::ObjectStoreRenamed`: область транзакции апгрейда — все хранилища.
    pub(crate) fn store_renamed(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) {
        let db = this.parent(cx);
        let names = IdbDatabase::store_names(db, cx);
        this.state.with(cx, |s| s.scope = names);
    }

    /// Blink `IDBTransaction::ObjectStoreDeleted`.
    pub(crate) fn store_deleted(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, id: i64) {
        for i in 0..this.stores.len(cx) {
            if let Some(s) = this.stores.get(cx, i)
                && IdbObjectStore::id(s, cx) == id
            {
                IdbObjectStore::mark_deleted(s, cx);
            }
        }
        Self::store_renamed(this, cx);
    }

    /// Blink `IDBTransaction::OnComplete`.
    pub(crate) fn on_complete<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        this.state.with(cx, |s| s.st = St::Finished);
        Self::will_finish(this, cx);
        let e = crate::events::simple_event(cx, "complete", false, false);
        events::dispatch(cx, Target::IdbTx(this), e, None);
        Self::finished(this, cx);
    }

    /// Blink `IDBTransaction::OnAbort`: прерывание брокером — откат и `AbortError` запросам
    /// сразу; апгрейд закрывает соединение; `abort` всплывает.
    pub(crate) fn on_abort<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, error: Option<Gc<'s, DomException>>) {
        if Self::st(this, cx) != St::Aborting {
            Self::start_aborting_impl(this, cx, error, false);
        }
        this.state.with(cx, |s| s.st = St::Finished);
        let db = this.parent(cx);
        if Self::is_version_change(this, cx) {
            IdbDatabase::close_connection(db, cx);
        }
        Self::will_finish(this, cx);
        let e = crate::events::simple_event(cx, "abort", true, false);
        events::dispatch(cx, Target::IdbTx(this), e, None);
        Self::finished(this, cx);
    }

    /// Blink `IDBDatabase::TransactionWillFinish`: у базы больше нет транзакции апгрейда.
    fn will_finish(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) {
        let db = this.parent(cx);
        if db.version_change.get(cx).is_some_and(|t| Gc::ptr_eq(t, this)) {
            db.version_change.set(cx, None);
        }
    }

    /// Blink `IDBTransaction::Finished` и `IDBDatabase::TransactionFinished`.
    fn finished<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        if let Some(r) = this.open_request.get(cx) {
            IdbRequest::upgrade_finished(r, cx);
            this.open_request.set(cx, None);
        }
        let db = this.parent(cx);
        IdbDatabase::transaction_finished(db, cx);
        if let Some(f) = db.factory.get(cx) {
            super::IdbFactory::untrack_tx(f, cx, this);
        }
    }

    /// Blink `StartAborting` (прерывание движком страницы): откат метаданных, `AbortError`
    /// запросам задачами, прерывание у брокера; событие `abort` — его ответом.
    pub(crate) fn start_aborting<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, error: Option<Gc<'s, DomException>>) {
        Self::start_aborting_impl(this, cx, error, true);
    }

    fn start_aborting_impl<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, error: Option<Gc<'s, DomException>>, frontend: bool) {
        // Blink `SetError`: первая ошибка — причина прерывания.
        if error.is_some() && this.error.get(cx).is_none() {
            this.error.set(cx, error);
        }
        if Self::is_finishing(this, cx) {
            return;
        }
        let id = this.state.with(cx, |s| {
            s.st = St::Aborting;
            s.internal.clear();
            s.held.clear();
            s.populating = false;
            s.id
        });
        Self::revert_metadata(this, cx);
        let n = this.requests.len(cx);
        let requests: Vec<_> = (0..n).filter_map(|i| this.requests.get(cx, i)).collect();
        for _ in 0..n {
            this.requests.remove(cx, 0);
        }
        for r in requests {
            IdbRequest::abort(r, cx, frontend);
        }
        if frontend {
            host().abort(id);
        }
    }

    /// Blink `IDBTransaction::RevertDatabaseMetadata`: у апгрейда — метаданные базы до него;
    /// хранилища и индексы, созданные в нём, — удалены, прежние — со старыми метаданными.
    fn revert_metadata(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) {
        let Some(old) = this.state.with(cx, |s| s.old_meta.clone()) else { return };
        if !Self::is_version_change(this, cx) {
            return;
        }
        let db = this.parent(cx);
        db.state.with(cx, |s| s.meta = old.clone());
        for i in 0..this.stores.len(cx) {
            if let Some(s) = this.stores.get(cx, i) {
                let id = IdbObjectStore::id(s, cx);
                IdbObjectStore::revert(s, cx, old.stores.iter().find(|m| m.id == id).cloned());
            }
        }
    }
}

impl IDBTransactionMethods<Dom> for IdbTransaction {
    fn object_store_names<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, DomStringList> {
        let names = if this.state.with(cx, |s| s.mode == Mode::VersionChange) {
            IdbDatabase::store_names(this.parent(cx), cx)
        } else {
            this.state.with(cx, |s| s.scope.clone())
        };
        DomStringList::new(cx, names)
    }

    fn mode<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> IDBTransactionMode {
        match this.state.with(cx, |s| s.mode) {
            Mode::ReadOnly => IDBTransactionMode::Readonly,
            Mode::ReadWrite => IDBTransactionMode::Readwrite,
            Mode::VersionChange => IDBTransactionMode::Versionchange,
        }
    }

    fn durability<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> IDBTransactionDurability {
        match this.state.with(cx, |s| s.durability) {
            Durability::Default => IDBTransactionDurability::Default,
            Durability::Strict => IDBTransactionDurability::Strict,
            Durability::Relaxed => IDBTransactionDurability::Relaxed,
        }
    }

    fn db<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, IdbDatabase> {
        this.parent(cx)
    }

    fn error<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, DomException>> {
        this.error.get(cx)
    }

    /// Blink `IDBTransaction::objectStore` (idb_transaction.cc:172-200).
    fn object_store<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Fallible<Gc<'s, IdbObjectStore>> {
        let (st, vc, in_scope) = this.state.with(cx, |s| (s.st, s.mode == Mode::VersionChange, s.scope.contains(&name)));
        if matches!(st, St::Committing | St::Aborting | St::Finished) {
            return Err(err("InvalidStateError", TRANSACTION_FINISHED));
        }
        if !vc && !in_scope {
            return Err(err("NotFoundError", NO_SUCH_OBJECT_STORE));
        }
        let Some(id) = IdbDatabase::store_id(this.parent(cx), cx, &name) else {
            return Err(err("NotFoundError", NO_SUCH_OBJECT_STORE));
        };
        Ok(Self::object_store_for(this, cx, id))
    }

    /// Blink `IDBTransaction::commit`.
    fn commit<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<()> {
        match Self::st(this, cx) {
            St::Committing | St::Aborting | St::Finished => Err(err("InvalidStateError", TRANSACTION_FINISHED)),
            St::Inactive => Err(err("InvalidStateError", TRANSACTION_INACTIVE)),
            St::Active => {
                let id = this.state.with(cx, |s| {
                    s.st = St::Committing;
                    s.id
                });
                host().commit(id);
                Ok(())
            }
        }
    }

    /// Blink `IDBTransaction::abort`.
    fn abort<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<()> {
        if matches!(Self::st(this, cx), St::Committing | St::Aborting | St::Finished) {
            return Err(err("InvalidStateError", TRANSACTION_FINISHED));
        }
        Self::start_aborting(this, cx, None);
        Ok(())
    }

    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        events::event_handler(cx, &this.listeners, name)
    }

    fn set_event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: Option<JsObject<'s>>) {
        events::set_event_handler(cx, &this.listeners, name, value);
    }
}

impl EventTargetMethods<Dom> for IdbTransaction {
    fn add_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<AddEventListenerOptionsOrBoolean<'s>>,
    ) {
        events::add_event_listener(cx, Target::IdbTx(this), type_, listener, options);
    }

    fn remove_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<BooleanOrEventListenerOptions>,
    ) {
        events::remove_event_listener(cx, Target::IdbTx(this), &type_, listener, options);
    }

    fn dispatch_event<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, event: Gc<'s, Event>) -> Fallible<bool> {
        events::dispatch_event(cx, Target::IdbTx(this), event)
    }
}
