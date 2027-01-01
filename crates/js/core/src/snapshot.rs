//! Снимок контекста V8 (ADR 007): построение, таблица внешних ссылок, запуск.
//!
//! Снимок — заголовок ядра и блоб V8. Заголовок держит всё, чего V8 не
//! проверяет сам, но без чего запуск — неопределённое поведение: версию V8,
//! строку флагов, состав и порядок таблицы внешних ссылок (имена колбэков), а
//! ещё реестр «интерфейс → шаблон» (номера данных изолята снимка), отметки
//! контекста, длину и хеш блоба V8 (FNV-1a 64: случайная порча и обрезка, не
//! противник — V8 сам блоб в release не сверяет, а короткий роняет `CHECK` в
//! `StartupData::is_valid`). Несовпадение — [`SnapshotError`] до передачи
//! блоба V8.
//!
//! Таблица внешних ссылок ([`ExternalRefs`]) — явный список колбэков клея в
//! одном порядке при построении и при запуске. Адрес колбэка в шаблоне при
//! построении берётся из таблицы (по `TypeId`), а не из своей мономорфизации,
//! поэтому копии одного колбэка в разных крейтах не расходятся с таблицей;
//! колбэк не из таблицы — паника построения. Ленивые свойства в снимке идут
//! через один сырой геттер ядра ([`crate::callback::lazy_dispatch`]): номер
//! тела в таблице и число клея лежат в `data` свойства.

use crate::callback::{Callback, DataCallback, LazyCallback, LazyFn, call_lazy};
use crate::callback::{data_trampoline, lazy_data, lazy_dispatch, trampoline};
use crate::collection::{Collection, Raw};
use crate::native::{NativeFn, native_trampoline};
use crate::runtime::{STRESS_GC_FLAGS, v8_flags};
use crate::wrap::{register_interface, registry};
use crate::{Error, Fallible, Runtime, context};
use std::any::{TypeId, type_name};
use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;
use std::sync::OnceLock;
use v8::{Local, MapFnTo, PinScope};

const MAGIC: &[u8; 8] = b"UNTRASNP";
const FORMAT: u32 = 4;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Callback = 1,
    Data = 2,
    Lazy = 3,
    Collection = 4,
    /// Нативная функция уровня 3 ([`crate::NativeFn`]).
    Native = 5,
}

#[derive(Clone, Copy)]
enum Ptr {
    Fn(v8::FunctionCallback),
    Lazy(LazyFn),
    /// Перехватчики коллекции ([`crate::collection`]).
    Collection(Raw),
}

#[derive(Clone)]
struct Entry {
    kind: Kind,
    name: &'static str,
    id: TypeId,
    ptr: Ptr,
}

/// Таблица внешних ссылок снимка: все колбэки клея, которые могут попасть в
/// снимок, перечисленные явно и один раз. Одна и та же функция клея строит её
/// для [`build`] и для [`runtime_from_snapshot`] (в разных исполняемых файлах):
/// состав и порядок сверяются по именам типов колбэков. Колбэк — именованная
/// функция или замыкание; два замыкания одной функции неразличимы по имени —
/// паника.
#[derive(Clone, Default)]
pub struct ExternalRefs {
    entries: Vec<Entry>,
}

impl ExternalRefs {
    pub fn new() -> Self {
        Self::default()
    }

    /// Тело [`crate::glue::function_template`] / [`crate::glue::function`].
    pub fn callback<F: Callback>(self, f: F) -> Self {
        let _ = f;
        let p: v8::FunctionCallback = trampoline::<F>.map_fn_to();
        self.push::<F>(Kind::Callback, Ptr::Fn(p))
    }

    /// Тело `*_with_data`.
    pub fn data_callback<F: DataCallback>(self, f: F) -> Self {
        let _ = f;
        let p: v8::FunctionCallback = data_trampoline::<F>.map_fn_to();
        self.push::<F>(Kind::Data, Ptr::Fn(p))
    }

    /// Тело [`crate::glue::lazy_data_property`].
    pub fn lazy<F: LazyCallback>(self, f: F) -> Self {
        let _ = f;
        // `call_lazy::<F>` создаётся только здесь, где значение `F` передано.
        self.push::<F>(Kind::Lazy, Ptr::Lazy(call_lazy::<F>))
    }

    /// Тело нативной функции уровня 3 ([`crate::JsFunction::native`], реакции
    /// [`crate::ScriptPromise::then`]).
    pub fn native<F: NativeFn>(self, f: F) -> Self {
        let _ = f;
        let p: v8::FunctionCallback = native_trampoline::<F>.map_fn_to();
        self.push::<F>(Kind::Native, Ptr::Fn(p))
    }

    /// Перехватчики коллекции [`crate::glue::collection`] тела `C`.
    pub fn collection<C: Collection>(self) -> Self {
        self.push::<C>(Kind::Collection, Ptr::Collection(Raw::of::<C>()))
    }

    /// Тела самого ядра, которые попадают в снимок без ведома клея (реакция
    /// «пропустить значение» [`crate::ScriptPromise::upon_rejection`]):
    /// дописываются в конец таблицы одинаково в [`build`] и в
    /// [`runtime_from_snapshot`].
    fn with_core(self) -> Self {
        self.native(crate::native::pass_through)
    }

    #[track_caller]
    fn push<F: 'static>(mut self, kind: Kind, ptr: Ptr) -> Self {
        let (name, id) = (type_name::<F>(), TypeId::of::<F>());
        if let Some(e) = self.entries.iter().find(|e| e.name == name) {
            if e.id == id {
                panic!("таблица внешних ссылок: колбэк {name} внесён дважды");
            }
            panic!("таблица внешних ссылок: два колбэка с именем {name} (замыкания одной функции?)");
        }
        self.entries.push(Entry {
            kind,
            name,
            id,
            ptr,
        });
        self
    }
}

/// Таблица в изоляте: поиск по типу и тела ленивых свойств по номеру.
pub(crate) struct Table {
    entries: Vec<Entry>,
    by_type: HashMap<TypeId, usize>,
    lazy: Vec<LazyFn>,
    /// Номер ленивого тела среди `lazy` по номеру записи.
    lazy_no: HashMap<usize, u32>,
}

impl Table {
    fn new(refs: ExternalRefs) -> Self {
        let mut by_type = HashMap::new();
        let mut lazy = Vec::new();
        let mut lazy_no = HashMap::new();
        for (i, e) in refs.entries.iter().enumerate() {
            by_type.insert(e.id, i);
            if let Ptr::Lazy(f) = e.ptr {
                lazy_no.insert(i, u32::try_from(lazy.len()).expect("ленивых тел < 2^32"));
                lazy.push(f);
            }
        }
        Table {
            entries: refs.entries,
            by_type,
            lazy,
            lazy_no,
        }
    }

    /// Таблица для V8: общий геттер ленивых свойств, затем колбэки функций в
    /// порядке списка.
    fn v8_refs(&self) -> Vec<v8::ExternalReference> {
        let mut v = vec![v8::ExternalReference {
            pointer: dispatch_ptr() as *mut std::ffi::c_void,
        }];
        for e in &self.entries {
            match e.ptr {
                Ptr::Fn(f) => v.push(v8::ExternalReference { function: f }),
                Ptr::Collection(r) => v.extend(r.refs()),
                Ptr::Lazy(_) => {}
            }
        }
        v
    }
}

/// Состояние снимка в реестре изолята.
#[derive(Default)]
pub(crate) struct IsolateSnap {
    table: Option<Rc<Table>>,
    /// Изолят строит снимок: колбэки — только из таблицы, обёрток нет.
    building: bool,
    /// Колбэки не из таблицы, встреченные при построении.
    missing: Vec<&'static str>,
    /// Изолят запущен из снимка: отметки контекста снимка.
    loaded: Option<Loaded>,
}

struct Loaded {
    marks: Vec<u32>,
    provided: Vec<&'static str>,
    /// Шаблоны снимка (номер данных изолята, интерфейс): в реестр — при
    /// первом `context_from_snapshot` (V8 отдаёт данные только в контексте).
    pending: Vec<(usize, &'static str)>,
    /// Внутренние поля глобального прокси контекста снимка: прокси для
    /// [`context_from_snapshot_reusing`] обязан быть того же размера.
    proxy_fields: usize,
}

pub(crate) fn building(isolate: &mut v8::Isolate) -> bool {
    registry(isolate).snap.building
}

/// Запись таблицы для тела `F` в изоляте построения; `None` — не строится.
#[track_caller]
fn entry<F: 'static>(isolate: &mut v8::Isolate, kind: Kind) -> Option<(usize, Ptr)> {
    entry_of(isolate, TypeId::of::<F>(), type_name::<F>(), kind)
}

/// Тело [`entry`] — одно на все `F`: копия на каждый колбэк стоила 1,6 МБ кода.
#[track_caller]
#[inline(never)]
fn entry_of(isolate: &mut v8::Isolate, ty: TypeId, name: &'static str, kind: Kind) -> Option<(usize, Ptr)> {
    let snap = &mut registry(isolate).snap;
    if !snap.building {
        return None;
    }
    let table = snap.table.as_ref().expect("таблица построения");
    let found = table
        .by_type
        .get(&ty)
        .map(|&i| (i, &table.entries[i]))
        .filter(|(_, e)| e.kind == kind)
        .map(|(i, e)| (i, e.ptr));
    if found.is_none() {
        snap.missing.push(name);
        panic!(
            "снимок: колбэк {name} ({kind:?}) не внесён в таблицу внешних ссылок (glue::snapshot::ExternalRefs)"
        );
    }
    found
}

/// Сырой колбэк функции для тела `F`: при построении снимка — адрес из
/// таблицы, иначе — свой.
#[track_caller]
pub(crate) fn function_ptr<F: 'static>(
    isolate: &mut v8::Isolate,
    data: bool,
    own: v8::FunctionCallback,
) -> v8::FunctionCallback {
    let kind = if data { Kind::Data } else { Kind::Callback };
    match entry::<F>(isolate, kind) {
        Some((_, Ptr::Fn(p))) => p,
        _ => own,
    }
}

/// Сырой колбэк нативной функции уровня 3 для тела `F`: при построении снимка —
/// адрес из таблицы, иначе — свой.
#[track_caller]
pub(crate) fn native_ptr<F: 'static>(isolate: &mut v8::Isolate, own: v8::FunctionCallback) -> v8::FunctionCallback {
    match entry::<F>(isolate, Kind::Native) {
        Some((_, Ptr::Fn(p))) => p,
        _ => own,
    }
}

/// Перехватчики коллекции `C`: при построении снимка — адреса из таблицы.
#[track_caller]
pub(crate) fn collection_ptrs<C: 'static>(isolate: &mut v8::Isolate) -> Option<Raw> {
    match entry::<C>(isolate, Kind::Collection) {
        Some((_, Ptr::Collection(r))) => Some(r),
        _ => None,
    }
}

/// Номер ленивого тела `F` в таблице, если изолят строит снимок.
#[track_caller]
pub(crate) fn lazy_no<F: 'static>(isolate: &mut v8::Isolate) -> Option<u32> {
    let (i, _) = entry::<F>(isolate, Kind::Lazy)?;
    let table = registry(isolate).snap.table.as_ref().expect("таблица");
    Some(table.lazy_no[&i])
}

/// Адрес общего геттера ленивых свойств — один на процесс: обёртка C,
/// которую крейт `v8` строит из `lazy_dispatch`, мономорфизуется и может
/// копироваться по единицам кодогенерации, а V8 ищет в таблице именно тот
/// адрес, что стоит в свойстве.
pub(crate) fn dispatch_ptr() -> v8::AccessorNameGetterCallback {
    static P: OnceLock<v8::AccessorNameGetterCallback> = OnceLock::new();
    *P.get_or_init(|| lazy_dispatch.map_fn_to())
}

// `v8__Object__SetLazyDataProperty` — привязка крейта `v8` 152.2.0
// (`src/object.rs`, `src/binding.cc`; `MaybeBool` — `enum class` с `int`,
// `src/support.h`); сверять при `./x bump`. Открытый метод крейта принимает
// только тип колбэка (`MapFnTo`), не адрес.
unsafe extern "C" {
    fn v8__Object__SetLazyDataProperty(
        this: *const v8::Object,
        context: *const v8::Context,
        key: *const v8::Name,
        getter: v8::AccessorNameGetterCallback,
        data_or_null: *const v8::Value,
        attr: v8::PropertyAttribute,
        getter_side_effect_type: v8::SideEffectType,
        setter_side_effect_type: v8::SideEffectType,
    ) -> std::ffi::c_int;
}

/// Ленивое свойство из снимка: общий геттер по адресу из таблицы, в `data` —
/// номер тела и число клея.
pub(crate) fn set_lazy_dispatch<'s>(
    scope: &mut PinScope<'s, '_>,
    obj: Local<'s, v8::Object>,
    name: Local<'s, v8::Name>,
    no: u32,
    data: u32,
    attr: v8::PropertyAttribute,
) -> Option<bool> {
    let d: Local<v8::Value> = lazy_data(scope, no, data).into();
    let ctx = scope.get_current_context();
    // SAFETY: хендлы живы в области `scope`, контекст — текущий; сигнатура —
    // как у привязки крейта `v8` (см. объявление); геттер — `extern "C"` того
    // же типа, что строит крейт.
    let r = unsafe {
        v8__Object__SetLazyDataProperty(
            &*obj,
            &*ctx,
            &*name,
            dispatch_ptr(),
            &*d,
            attr,
            v8::SideEffectType::HasSideEffect,
            v8::SideEffectType::HasSideEffect,
        )
    };
    match r {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

/// Тело ленивого свойства по номеру (для `lazy_dispatch`).
pub(crate) fn lazy_fn(isolate: &mut v8::Isolate, no: u32) -> Fallible<LazyFn> {
    registry(isolate)
        .snap
        .table
        .as_ref()
        .and_then(|t| t.lazy.get(no as usize).copied())
        .ok_or_else(|| Error::Error("untra internal error: ленивое тело снимка".into()))
}

/// Флаги, к которым привязан снимок: строка `init_with_flags` без флагов
/// стресса сборщика (`STRESS_GC_FLAGS`): они меняют режим сборки, не форму кучи.
fn bound_flags() -> String {
    let stress: Vec<&str> = STRESS_GC_FLAGS.split_whitespace().collect();
    v8_flags()
        .split_whitespace()
        .filter(|t| !stress.contains(t))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Несовпадение снимка с процессом: обнаруживается до передачи блоба V8.
#[derive(Debug)]
pub enum SnapshotError {
    /// Не снимок ядра или повреждён заголовок.
    Format(&'static str),
    V8Version { snapshot: String, process: String },
    Flags { snapshot: String, process: String },
    /// Таблицы внешних ссылок различаются: первая расходящаяся запись.
    ExternalRefs {
        index: usize,
        snapshot: String,
        process: String,
    },
}

impl fmt::Display for SnapshotError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Format(m) => write!(f, "снимок: формат: {m}"),
            Self::V8Version { snapshot, process } => {
                write!(f, "снимок: V8 {snapshot}, процесс — V8 {process}")
            }
            Self::Flags { snapshot, process } => {
                write!(f, "снимок: флаги V8 «{snapshot}», процесс — «{process}»")
            }
            Self::ExternalRefs {
                index,
                snapshot,
                process,
            } => write!(
                f,
                "снимок: таблица внешних ссылок расходится в записи {index}: в снимке {snapshot}, в процессе {process}"
            ),
        }
    }
}

impl std::error::Error for SnapshotError {}

/// Строит снимок: изолят создателя снимка с кучей cppgc (обычный `Runtime`
/// для клея: реестр, отметки, поставщик), `f` ставит шаблоны и свойства
/// обычными вызовами `glue` и возвращает контекст для снимка. Колбэки — только
/// из `refs`; обёрток (`to_js`, `wrap_this`, `bind_global`) нет — объектов cppgc
/// в снимке нет (ADR 007 п. 4); живые `Root`/`GlobalRef` после `f` — паника.
/// В снимок идут: контекст `f` (номер 0), чистый контекст по умолчанию
/// (`new_context` при запуске), все шаблоны реестра, отметки `context_mark` и
/// интерфейсы поставщика контекста `f`. При панике изолят создателя остаётся
/// (крейт `v8` уничтожает его только через `create_blob`).
pub fn build(
    refs: ExternalRefs,
    f: impl for<'s, 'i> FnOnce(&mut PinScope<'s, 'i, ()>) -> Local<'s, v8::Context>,
) -> Vec<u8> {
    let flags = bound_flags();
    let table = Rc::new(Table::new(refs.with_core()));
    let v8_refs = table.v8_refs();
    let mut rt = Runtime::with_isolate(true, |p| {
        v8::Isolate::snapshot_creator(Some(Cow::Owned(v8_refs)), Some(p))
    });
    let mut w = Writer::default();
    rt.scope(|rs| {
        let hs = rs.pin();
        let snap = &mut registry(hs).snap;
        snap.table = Some(table.clone());
        snap.building = true;
        let ctx = f(hs);
        let missing = std::mem::take(&mut registry(hs).snap.missing);
        assert!(
            missing.is_empty(),
            "снимок: колбэки не из таблицы внешних ссылок: {missing:?}"
        );
        let clean = v8::Context::new(hs, Default::default());
        hs.set_default_context(clean);
        assert_eq!(hs.add_context(ctx), 0, "снимок: контекст клея не первый");

        w.bytes(MAGIC);
        w.u32(FORMAT);
        w.str(v8::V8::get_version());
        w.str(&flags);
        w.u32(len32(table.entries.len()));
        for e in &table.entries {
            w.u32(e.kind as u32);
            w.str(e.name);
        }
        let mut names: Vec<&'static str> = registry(hs).templates.keys().copied().collect();
        names.sort_unstable();
        w.u32(len32(names.len()));
        for n in names {
            let t = crate::wrap::interface_template(hs, n).expect("шаблон реестра");
            let i = hs.add_isolate_data(t);
            w.u32(len32(i));
            w.str(n);
        }
        let st = context::state_of(hs, ctx);
        let mut marks: Vec<u32> = st.marks.iter().collect();
        marks.sort_unstable();
        let mut provided: Vec<&str> = st.provided.iter().copied().collect();
        provided.sort_unstable();
        w.u32(len32(marks.len()));
        for m in marks {
            w.u32(m);
        }
        w.u32(len32(provided.len()));
        for p in provided {
            w.str(p);
        }
        let proxy = ctx.global(hs);
        w.u32(len32(proxy.internal_field_count()));
        let keys = crate::cached::names(hs);
        w.u32(len32(keys.len()));
        for k in keys {
            w.str(k);
        }
    });
    let isolate = rt.into_creator_isolate();
    let blob = isolate
        .create_blob(v8::FunctionCodeHandling::Clear)
        .expect("снимок: V8 не создал блоб");
    w.u64(blob.len() as u64);
    w.u64(fnv1a64(&blob));
    while !w.0.len().is_multiple_of(8) {
        w.0.push(0);
    }
    let mut out = w.0;
    out.extend_from_slice(&blob);
    out
}

/// `Runtime` из снимка [`build`]: проверяет заголовок (версия V8, флаги,
/// таблица внешних ссылок — та же по составу и порядку) до передачи блоба V8,
/// восстанавливает реестр «интерфейс → шаблон». Поставщика шаблонов клей
/// задаёт заново ([`crate::glue::set_interface_provider`]).
pub fn runtime_from_snapshot(
    snapshot: &'static [u8],
    refs: ExternalRefs,
) -> Result<Runtime, SnapshotError> {
    let refs = refs.with_core();
    let mut r = Reader { b: snapshot, at: 0 };
    if r.take(8)? != MAGIC {
        return Err(SnapshotError::Format("нет сигнатуры"));
    }
    if r.u32()? != FORMAT {
        return Err(SnapshotError::Format("версия формата"));
    }
    let version = r.str()?;
    if version != v8::V8::get_version() {
        return Err(SnapshotError::V8Version {
            snapshot: version.into(),
            process: v8::V8::get_version().into(),
        });
    }
    let flags = r.str()?;
    let process_flags = bound_flags();
    if flags != process_flags {
        return Err(SnapshotError::Flags {
            snapshot: flags.into(),
            process: process_flags,
        });
    }
    let n = r.u32()? as usize;
    let mut snap_refs = Vec::new();
    for _ in 0..n {
        let k = r.u32()?;
        snap_refs.push((k, r.str()?));
    }
    let shown = |e: Option<(u32, &str)>| e.map_or("—".into(), |(k, n)| format!("{n} (вид {k})"));
    for i in 0..n.max(refs.entries.len()) {
        let s = snap_refs.get(i).copied();
        let p = refs.entries.get(i).map(|e| (e.kind as u32, e.name));
        if s != p {
            return Err(SnapshotError::ExternalRefs {
                index: i,
                snapshot: shown(s),
                process: shown(p),
            });
        }
    }
    let mut templates = Vec::new();
    for _ in 0..r.u32()? {
        let i = r.u32()? as usize;
        templates.push((i, r.str()?));
    }
    let marks = (0..r.u32()?).map(|_| r.u32()).collect::<Result<Vec<_>, _>>()?;
    let provided = (0..r.u32()?)
        .map(|_| r.str())
        .collect::<Result<Vec<_>, _>>()?;
    let proxy_fields = r.u32()? as usize;
    let cache_keys = (0..r.u32()?)
        .map(|_| r.str())
        .collect::<Result<Vec<_>, _>>()?;
    let len = r.u64()?;
    let hash = r.u64()?;
    let start = r.at.next_multiple_of(8);
    if start >= snapshot.len() {
        return Err(SnapshotError::Format("нет блоба V8"));
    }
    let bytes = &snapshot[start..];
    if bytes.len() as u64 != len {
        return Err(SnapshotError::Format("длина блоба V8"));
    }
    if fnv1a64(bytes) != hash {
        return Err(SnapshotError::Format("хеш блоба V8"));
    }
    let blob = v8::StartupData::from(bytes);
    if !blob.is_valid() {
        return Err(SnapshotError::Format("блоб V8 не подходит этому V8"));
    }
    hold_read_only_heap();
    let table = Rc::new(Table::new(refs));
    let v8_refs = table.v8_refs();
    let mut rt = Runtime::with_isolate(false, |p| {
        v8::Isolate::new(
            p.snapshot_blob(blob)
                .external_references(Cow::Owned(v8_refs)),
        )
    });
    rt.scope(|rs| {
        let snap = &mut registry(rs.pin()).snap;
        snap.table = Some(table);
        snap.loaded = Some(Loaded {
            marks,
            provided,
            pending: templates,
            proxy_fields,
        });
        crate::cached::restore(rs.pin(), cache_keys);
    });
    Ok(rt)
}

/// Контекст из снимка: контекст клея [`build`] со своим глобальным объектом;
/// его отметки `context_mark` и интерфейсы поставщика — как при построении.
/// Первый вызов переносит шаблоны снимка в реестр (`interface_template`).
/// Обёртки (`bind_global` и др.) — после создания. `Runtime` не из снимка —
/// паника.
#[track_caller]
pub fn context_from_snapshot<'s>(scope: &mut PinScope<'s, '_, ()>) -> Local<'s, v8::Context> {
    from_snapshot_on(scope, None)
}

/// То же на глобальном прокси `old` (Blink `V8ContextSnapshot::
/// CreateContextFromSnapshot` с прежним `global_proxy_` при навигации кадра):
/// тождество прокси сохраняется, глобальный объект, отметки и интерфейсы — как у
/// [`context_from_snapshot`]. Прокси, ещё ведущий к `old`, сначала отсоединяется
/// (`glue::detach_global`). Паника: `Runtime` не из снимка, прокси у другого
/// контекста или его размер (внутренние поля) не как у контекста снимка.
#[track_caller]
pub fn context_from_snapshot_reusing<'s>(
    scope: &mut PinScope<'s, '_, ()>,
    old: Local<'s, v8::Context>,
) -> Local<'s, v8::Context> {
    let Some(l) = &registry(scope).snap.loaded else {
        panic!("context_from_snapshot_reusing: Runtime не из снимка");
    };
    let fields = l.proxy_fields;
    let world = crate::world::context_world(scope, old);
    let global = context::reusable_global(scope, old, fields);
    let ctx = from_snapshot_on(scope, Some(global));
    // Прокси мира остаётся в своём мире (ADR 060).
    crate::world::assign(scope, ctx, world);
    ctx
}

#[track_caller]
fn from_snapshot_on<'s>(
    scope: &mut PinScope<'s, '_, ()>,
    global: Option<Local<'s, v8::Object>>,
) -> Local<'s, v8::Context> {
    let Some(l) = &mut registry(scope).snap.loaded else {
        panic!("context_from_snapshot: Runtime не из снимка");
    };
    let (marks, provided) = (l.marks.clone(), l.provided.clone());
    let pending = std::mem::take(&mut l.pending);
    let options = v8::ContextOptions {
        global_object: global.map(Into::into),
        ..Default::default()
    };
    let ctx = v8::Context::from_snapshot(scope, 0, options).expect("снимок: V8 не создал контекст");
    if !pending.is_empty() {
        let cs = &mut v8::ContextScope::new(scope, ctx);
        for (i, name) in pending {
            let t = cs
                .get_isolate_data_from_snapshot_once::<v8::FunctionTemplate>(i)
                .unwrap_or_else(|_| panic!("снимок: нет шаблона {name}"));
            register_interface(cs, name, t);
        }
    }
    let st = context::state_of(scope, ctx);
    st.marks.extend(marks);
    st.provided.extend(provided);
    crate::cached::init_global(scope, ctx);
    crate::console::install(scope, ctx);
    ctx
}

/// Держатель read-only кучи. Куча общая на процесс (группа изолятов),
/// создаётся первым изолятом из его блоба и задаёт изолятам после себя
/// счётчик номеров `SharedFunctionInfo` (`unique_id`), который входит в снимок.
/// Изолят из снимка ядра, оказавшийся первым живым, нёс бы счётчик своего
/// блоба (больше на число функций в нём), и снимок, построенный рядом,
/// расходился бы с прежним. Поэтому до первого изолята из снимка создаётся
/// изолят из встроенного снимка V8 и живёт до конца процесса: куча всегда из
/// встроенного снимка и не пересоздаётся. Он ни на каком потоке не входит и не
/// запирается. Процесс без снимков его не создаёт. Верно только вместе с
/// `--no-extensible-ro-snapshot` (`init_with_flags`): read-only часть нашего
/// блоба тогда не используется и совпадает со встроенной, кроме хвоста номеров
/// SFI; иначе отладочная V8 упала бы на `CHECK_EQ` в
/// `ReadOnlyArtifacts::VerifyChecksum`. ADR 020, дополнение 2026-11-17.
fn hold_read_only_heap() {
    static KEEPER: OnceLock<v8::SharedIsolate> = OnceLock::new();
    KEEPER.get_or_init(|| {
        let keeper = v8::Isolate::new(Default::default());
        // SAFETY: изолят только что создан на этом потоке и вошёл последним;
        // `Global`, `Weak` и кучи cppgc у него нет.
        unsafe { keeper.try_into_shared() }
            .unwrap_or_else(|e| panic!("снимок: держатель read-only кучи: {e}"))
    });
}

/// FNV-1a 64 — против случайной порчи и обрезки блоба, не против противника.
fn fnv1a64(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf2_9ce4_8422_2325, |h, &x| {
        (h ^ u64::from(x)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

fn len32(n: usize) -> u32 {
    u32::try_from(n).expect("снимок: больше 2^32")
}

#[derive(Default)]
struct Writer(Vec<u8>);

impl Writer {
    fn bytes(&mut self, b: &[u8]) {
        self.0.extend_from_slice(b);
    }
    fn u32(&mut self, v: u32) {
        self.bytes(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.bytes(&v.to_le_bytes());
    }
    fn str(&mut self, s: &str) {
        self.u32(len32(s.len()));
        self.bytes(s.as_bytes());
    }
}

struct Reader {
    b: &'static [u8],
    at: usize,
}

impl Reader {
    fn take(&mut self, n: usize) -> Result<&'static [u8], SnapshotError> {
        let s = self
            .b
            .get(self.at..self.at.saturating_add(n))
            .ok_or(SnapshotError::Format("заголовок обрезан"))?;
        self.at += n;
        Ok(s)
    }
    fn u32(&mut self) -> Result<u32, SnapshotError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn u64(&mut self) -> Result<u64, SnapshotError> {
        let b = self.take(8)?;
        Ok(u64::from_le_bytes(b.try_into().expect("8 байт")))
    }
    fn str(&mut self) -> Result<&'static str, SnapshotError> {
        let n = self.u32()? as usize;
        std::str::from_utf8(self.take(n)?).map_err(|_| SnapshotError::Format("строка заголовка"))
    }
}
