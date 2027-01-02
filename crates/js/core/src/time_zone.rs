//! Часовой пояс страницы и её воркеров ([`TimeZoneGroup`]): у Chrome он один на процесс
//! рендерера (`TimeZoneController`), у нас страницы — потоки одного процесса. Пояс ICU
//! по потокам — прослойка `time_zone.cc`.

use crate::Scope;
use crate::event_loop::{self, Sender, TaskSource};
use std::cell::RefCell;
use std::ffi::{CString, c_char};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

// SAFETY (всех вызовов): строки — живые, с нулём на конце; нулевой указатель допускают
// `set_shared`, `set_thread` и второй аргумент `same`. Прослойка указателей не хранит.
unsafe extern "C" {
    fn untra_time_zone_set_shared(id: *const c_char) -> bool;
    fn untra_time_zone_known(id: *const c_char) -> bool;
    fn untra_time_zone_same(a: *const c_char, b: *const c_char) -> bool;
    fn untra_time_zone_set_thread(id: *const c_char) -> bool;
}

/// Стоит ли умолчанием ICU прослойка; замок упорядочивает замены умолчания.
static INSTALLED: Mutex<bool> = Mutex::new(false);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn ptr(id: Option<&CString>) -> *const c_char {
    id.map_or(std::ptr::null(), |s| s.as_ptr())
}

fn unknown(id: &str) -> String {
    format!("time zone {id:?} is unknown to ICU")
}

/// ID для ICU: не пуст, без нуля. Цифры смещения `GMT±…` ICU принимает любые (`Nd` Unicode).
fn zone_id(id: &str) -> Result<CString, String> {
    if id.is_empty() {
        return Err(unknown(id));
    }
    CString::new(id).map_err(|_| unknown(id))
}

/// Общий пояс процесса ([`crate::set_intl_defaults`]): у потоков без [`TimeZoneGroup`].
pub(crate) fn set_shared(id: &str) -> Result<(), String> {
    let zone = zone_id(id)?;
    let mut installed = lock(&INSTALLED);
    // SAFETY: см. объявление.
    if !unsafe { untra_time_zone_set_shared(zone.as_ptr()) } {
        return Err(unknown(id));
    }
    *installed = true;
    Ok(())
}

/// Прослойка — до первого пояса потока; общим остаётся пояс хоста.
fn install() {
    let mut installed = lock(&INSTALLED);
    if !*installed {
        // SAFETY: см. объявление.
        *installed = unsafe { untra_time_zone_set_shared(std::ptr::null()) };
    }
}

struct State {
    /// Переопределение, каким его поставили.
    id: Option<CString>,
    /// Пояс ICU членов; `None` — `Inner::base`.
    zone: Option<CString>,
    next: u64,
    members: Vec<(u64, Sender<()>)>,
}

struct Inner {
    /// Исходный пояс (профиль); `None` — общий пояс процесса.
    base: Option<CString>,
    state: Mutex<State>,
}

/// Часовой пояс, общий у страницы и её воркеров: исходный и переопределение (CDP
/// `Emulation.setTimezoneOverride`). Чужие группы его не видят. `Send + Sync + Clone`.
#[derive(Clone)]
pub struct TimeZoneGroup(Arc<Inner>);

/// Членство изолята потока; отброшено — группа его больше не уведомляет.
struct Member {
    group: Arc<Inner>,
    id: u64,
}

impl Drop for Member {
    fn drop(&mut self) {
        let gone = {
            let mut s = lock(&self.group.state);
            s.members.iter().position(|(id, _)| *id == self.id).map(|i| s.members.swap_remove(i))
        };
        // Ручка закрывает канал в цикле — вне замка группы.
        drop(gone);
    }
}

thread_local! {
    static MEMBER: RefCell<Option<Member>> = const { RefCell::new(None) };
}

impl TimeZoneGroup {
    /// `base` — исходный пояс (`None` — общий пояс процесса), `zone` — переопределение.
    /// Звать после [`crate::init`]. Ошибка — пояс ICU не знает.
    pub fn new(base: Option<&str>, zone: Option<&str>) -> Result<Self, String> {
        install();
        let base = match base {
            Some(id) => {
                let c = zone_id(id)?;
                // SAFETY: см. объявление.
                if !unsafe { untra_time_zone_known(c.as_ptr()) } {
                    return Err(unknown(id));
                }
                Some(c)
            }
            None => None,
        };
        let group = TimeZoneGroup(Arc::new(Inner {
            base,
            state: Mutex::new(State { id: None, zone: None, next: 0, members: Vec::new() }),
        }));
        group.edit(&mut lock(&group.0.state), zone)?;
        Ok(group)
    }

    /// Известный ICU ID; ошибка — незнакомый.
    fn known(id: CString) -> Result<CString, String> {
        // SAFETY: см. объявление.
        if unsafe { untra_time_zone_known(id.as_ptr()) } {
            Ok(id)
        } else {
            Err(unknown(&id.to_string_lossy()))
        }
    }

    /// Один ли это пояс по каноническому ID; `None` — исходный пояс.
    fn same(&self, a: &CString, b: Option<&CString>) -> bool {
        // SAFETY: см. объявление.
        unsafe { untra_time_zone_same(a.as_ptr(), ptr(b.or(self.0.base.as_ref()))) }
    }

    /// Правка состояния по Blink `TimeZoneController`: псевдоним действующего переопределения ничего не
    /// меняет (`ChangeTimeZoneOverride`), первое переопределение псевдонимом исходного пояса и его снятие
    /// пояс ICU не трогают (`SetTimeZoneOverride`, `ClearTimeZoneOverride`).
    fn edit(&self, s: &mut State, zone: Option<&str>) -> Result<(), String> {
        let Some(id) = zone else {
            if s.id.take().is_some_and(|old| !self.same(&old, None)) {
                s.zone = None;
            }
            return Ok(());
        };
        // Переопределение Blink передаёт в ICU как ASCII (`timezone_id.Ascii()`, timezone_controller.cc:229).
        let id = Some(id).filter(|id| id.is_ascii()).ok_or_else(|| unknown(id)).and_then(zone_id)?;
        match &s.id {
            Some(old) if self.same(&id, Some(old)) => return Ok(()),
            None if self.same(&id, None) => {}
            _ => s.zone = Some(Self::known(id.clone())?),
        }
        s.id = Some(id);
        Ok(())
    }

    /// Действующее переопределение: ID, каким его поставили; псевдоним его не сменил.
    pub fn zone_override(&self) -> Option<String> {
        lock(&self.0.state).id.as_ref().map(|id| id.to_string_lossy().into_owned())
    }

    /// Изолят потока входит в группу: её пояс виден `Date`, `Intl` и `Temporal` сразу, а
    /// смена с другого потока — задачей цикла. Звать до первого скрипта; прежняя группа
    /// потока покидается, `Runtime` уничтожен — эта тоже.
    pub fn join(&self, cx: &mut Scope<'_, '_>) {
        let group = self.0.clone();
        let notify = event_loop::channel(cx, TaskSource::DomManipulation, move |cx, ()| {
            apply(cx, &group);
            Ok(())
        });
        let id = {
            let mut s = lock(&self.0.state);
            s.next += 1;
            let id = s.next;
            s.members.push((id, notify));
            id
        };
        let old = MEMBER.with(|m| m.borrow_mut().replace(Member { group: self.0.clone(), id }));
        drop(old);
        // После записи в члены: смена между ними придёт задачей.
        apply(cx, &self.0);
    }

    /// Меняет переопределение (`None` — снять): изолят `cx`, член группы, видит его сразу,
    /// остальные — задачей. Псевдоним действующего пояса его не меняет
    /// ([`Self::zone_override`]). Ошибка — пояс ICU не знает, прежний остаётся.
    pub fn set(&self, cx: &mut Scope<'_, '_>, zone: Option<&str>) -> Result<(), String> {
        let own = MEMBER.with(|m| m.borrow().as_ref().filter(|m| Arc::ptr_eq(&m.group, &self.0)).map(|m| m.id));
        let others: Vec<Sender<()>> = {
            let mut s = lock(&self.0.state);
            let old = s.zone.clone();
            self.edit(&mut s, zone)?;
            if s.zone == old {
                return Ok(());
            }
            s.members.iter().filter(|(id, _)| Some(*id) != own).map(|(_, n)| n.clone()).collect()
        };
        for n in &others {
            n.send(());
        }
        if own.is_some() {
            apply(cx, &self.0);
        }
        Ok(())
    }
}

/// Ставит поток на нынешний пояс группы и сбрасывает кеш дат изолята: `Date` и `Intl`
/// меняются вместе.
fn apply(cx: &mut Scope<'_, '_>, group: &Inner) {
    let zone = lock(&group.state).zone.clone().or_else(|| group.base.clone());
    // SAFETY: см. объявление.
    let known = unsafe { untra_time_zone_set_thread(ptr(zone.as_ref())) };
    debug_assert!(known, "пояс группы проверен при записи");
    // `Redetect` заменил бы умолчание ICU всего процесса поясом хоста.
    cx.pin().date_time_configuration_change_notification(v8::TimeZoneDetection::Skip);
}

/// `Runtime` потока уничтожается: поток покидает группу.
pub(crate) fn leave_thread() {
    let old = MEMBER.with(|m| m.borrow_mut().take());
    drop(old);
    // SAFETY: см. объявление.
    unsafe { untra_time_zone_set_thread(std::ptr::null()) };
}
