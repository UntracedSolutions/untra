//! Изменения хранилища для подписчиков (`net/cookies/cookie_monster_change_dispatcher.cc`,
//! `RestrictedCookieManager::Listener`).
//!
//! Изменения записывает само хранилище ([`Log`]), а раздаёт одно место — [`Feed::publish`], которое
//! `CookieJar` зовёт после каждой операции под её же блокировкой. Поэтому порядок очереди — порядок
//! изменений, кем бы они ни были сделаны. Обработчики исполняются без блокировок ([`Feed::drain`]).

use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, Weak,
        atomic::{AtomicBool, Ordering},
    },
};

use untra_url::Url;

use super::{
    CookieDetails, CookiePartitionKey, SameSiteContext, scope,
    store::{Cookie, Moment, Reader, Store, sees_unpartitioned},
};
use crate::subresource::host_ip;

/// Причина изменения (`net::CookieChangeCause`). Замена cookie — `Overwrite` прежней и вставка новой.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CookieChangeCause {
    Inserted,
    /// Вставка вместо cookie с тем же значением, но другими свойствами.
    InsertedNoValueChangeOverwrite,
    /// Вставка вместо cookie без видимых сайту отличий.
    InsertedNoChangeOverwrite,
    /// Удаление и очистка: отладчик, `Clear-Site-Data`.
    Explicit,
    Overwrite,
    /// Истёкшая убрана чтением или чисткой.
    Expired,
    /// Вытеснена пределом.
    Evicted,
    /// Замена записью с прошедшим сроком.
    ExpiredOverwrite,
}

impl CookieChangeCause {
    /// Появилась ли cookie; иначе — исчезла.
    pub fn is_insertion(self) -> bool {
        matches!(self, Self::Inserted | Self::InsertedNoValueChangeOverwrite | Self::InsertedNoChangeOverwrite)
    }
}

/// Изменение хранилища, видимое скрипту подписчика.
#[derive(Debug, Clone)]
pub struct CookieChange {
    pub cookie: CookieDetails,
    pub cause: CookieChangeCause,
}

/// Изменения под блокировкой хранилища, ещё не розданные. Без подписчиков не ведутся.
#[derive(Default)]
pub(super) struct Log {
    on: bool,
    changes: Vec<(Cookie, CookieChangeCause)>,
}

impl Log {
    /// Cookie покинула хранилище.
    pub fn removed(&mut self, cookie: Cookie, cause: CookieChangeCause) {
        if self.on {
            self.changes.push((cookie, cause));
        }
    }

    pub fn inserted(&mut self, cookie: &Cookie, cause: CookieChangeCause) {
        if self.on {
            self.changes.push((cookie.clone(), cause));
        }
    }
}

type OnChange = Box<dyn Fn(CookieChange) + Send + Sync>;
type Reply = Box<dyn FnOnce() + Send>;

/// Подписка скрипта документа: видит то же, что его чтение.
struct Subscriber {
    host: String,
    path: String,
    host_is_ip: bool,
    secure_origin: bool,
    context: SameSiteContext,
    partition: Option<CookiePartitionKey>,
    active: AtomicBool,
    on_change: OnChange,
}

impl Subscriber {
    fn sees(&self, cookie: &Cookie, now: Moment) -> bool {
        let in_reach = match &cookie.partition {
            None => sees_unpartitioned(self.partition.as_ref()),
            own => *own == self.partition,
        };
        in_reach
            && cookie.reaches(&self.host, self.host_is_ip, &self.path, self.secure_origin)
            && cookie.is_open_to(Reader::Script(self.context), now)
    }
}

enum Item {
    Reply(Reply),
    Change(Arc<Subscriber>, Box<CookieChange>),
}

#[derive(Default)]
struct State {
    subscribers: Vec<Arc<Subscriber>>,
    queue: VecDeque<Item>,
    /// Очередь уже разбирает какой-то поток: он заберёт и новые записи.
    draining: bool,
}

/// Подписчики и общая очередь ответов и уведомлений.
#[derive(Default)]
pub(super) struct Feed {
    state: Mutex<State>,
}

impl Feed {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Подписывает документ `url`; зовётся под блокировкой хранилища, чтобы прежние изменения
    /// подписчику не достались.
    pub fn subscribe(
        self: &Arc<Self>,
        store: &mut Store,
        url: &Url,
        context: SameSiteContext,
        partition: Option<&CookiePartitionKey>,
        on_change: OnChange,
    ) -> CookieSubscription {
        let subscriber = Arc::new(Subscriber {
            host: url.host().to_string(),
            path: url.path().to_string(),
            host_is_ip: host_ip(url.host()).is_some(),
            secure_origin: scope::may_use_secure(url),
            context,
            partition: partition.cloned(),
            active: AtomicBool::new(true),
            on_change,
        });
        store.log().on = true;
        self.state().subscribers.push(subscriber.clone());
        CookieSubscription(Some((Arc::downgrade(self), subscriber)))
    }

    /// Ставит в очередь ответ операции, затем её изменения; зовётся под блокировкой хранилища.
    pub fn publish(&self, store: &mut Store, reply: Option<Reply>) {
        let log = store.log();
        if reply.is_none() && !log.on {
            return;
        }
        let changes = std::mem::take(&mut log.changes);
        let now = Moment::now();
        let mut state = self.state();
        log.on = !state.subscribers.is_empty();
        state.queue.extend(reply.map(Item::Reply));
        for (cookie, cause) in changes {
            let State { subscribers, queue, .. } = &mut *state;
            for subscriber in subscribers.iter().filter(|s| s.sees(&cookie, now)) {
                let change = Box::new(CookieChange { cookie: cookie.details(), cause });
                queue.push_back(Item::Change(subscriber.clone(), change));
            }
        }
    }

    /// Исполняет очередь по порядку, пока она не опустеет. Очередь разбирает один поток; обработчик
    /// может сам обратиться к хранилищу.
    pub fn drain(&self) {
        /// Снимает признак и при панике обработчика: остаток разберёт следующая операция.
        struct Turn<'a>(&'a Feed);
        impl Drop for Turn<'_> {
            fn drop(&mut self) {
                self.0.state().draining = false;
            }
        }

        loop {
            {
                let mut state = self.state();
                if state.draining || state.queue.is_empty() {
                    return;
                }
                state.draining = true;
            }
            let _turn = Turn(self);
            while let Some(item) = self.next() {
                match item {
                    Item::Reply(reply) => reply(),
                    Item::Change(subscriber, change) => {
                        if subscriber.active.load(Ordering::Acquire) {
                            (subscriber.on_change)(*change);
                        }
                    }
                }
            }
            // Поставленное между последним взглядом и снятием признака разбирает новый круг.
        }
    }

    fn next(&self) -> Option<Item> {
        self.state().queue.pop_front()
    }
}

/// Подписка на изменения cookies; снимается, когда отброшена. Обработчик, уже начатый другим
/// потоком, может закончиться позже.
#[derive(Default)]
#[must_use]
pub struct CookieSubscription(Option<(Weak<Feed>, Arc<Subscriber>)>);

impl std::fmt::Debug for CookieSubscription {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("CookieSubscription").field(&self.0.is_some()).finish()
    }
}

impl Drop for CookieSubscription {
    fn drop(&mut self) {
        let Some((feed, subscriber)) = self.0.take() else { return };
        subscriber.active.store(false, Ordering::Release);
        if let Some(feed) = feed.upgrade() {
            feed.state().subscribers.retain(|s| !Arc::ptr_eq(s, &subscriber));
        }
    }
}
