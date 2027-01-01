//! Ссылки на объекты кучи cppgc (ADR 001 п. 1–2, ADR 014).
//!
//! Каждый объект лежит в `GcBox<T>`: указатель на сведения о типе (`TypeId`,
//! имя, размер) и затем значение. Сведения позволяют проверить тип при снятии
//! обёртки (`Object::unwrap` в крейте `v8` типа не проверяет — только тег).
//!
//! Граница крейта (ADR 014):
//! - `Gc` точно укоренён: при создании его объект попадает в стек корней
//!   ([`crate::roots`]), который обходит сборщик;
//! - GC-ссылки в полях (`Member`, `WeakMember`, `MemberVec`, `TracedRef`)
//!   создаются пустыми и читаются и пишутся, только если сами лежат внутри
//!   объекта кучи cppgc ([`crate::cage`]), иначе паника;
//! - `Gc::new` принимает значение только без непустых GC-ссылок;
//! - `Trace` — `unsafe trait`, безопасный путь — `#[derive(Trace)]`.

use crate::{JsValue, Scope, cage, roots, testing};
use std::any::TypeId;
use std::cell::UnsafeCell;
use std::ffi::{CStr, c_void};
use std::marker::PhantomData;
use std::ops::Deref;
use std::ptr::NonNull;
use v8::cppgc::{self, GetRustObj, UnsafePtr};

/// Метка «не `Send` и не `Sync`»: GC-ссылка принадлежит куче своего потока.
type NotSend = PhantomData<*const ()>;

/// Обходчик рёбер. Создаётся только внутри крейта: сборщиком при маркировке
/// и `Gc::new` при проверке, что в новом значении нет GC-ссылок.
pub struct Visitor<'a>(Mode<'a>);

enum Mode<'a> {
    Mark(&'a mut cppgc::Visitor),
    /// Проверка значения перед размещением; строка — имя типа.
    CheckEmpty(&'static str),
}

impl Visitor<'_> {
    fn edge<X, M>(&mut self, m: &M)
    where
        X: cppgc::GarbageCollected,
        M: cppgc::Traced + GetRustObj<X>,
    {
        match &mut self.0 {
            Mode::Mark(v) => v.trace(m),
            Mode::CheckEmpty(name) => assert!(
                m.get_rust_obj().is_null(),
                "Gc::new({name}): значение уже содержит GC-ссылку"
            ),
        }
    }

    pub(crate) fn traced<X>(&mut self, t: &v8::TracedReference<X>) {
        match &mut self.0 {
            Mode::Mark(v) => v.trace(t),
            Mode::CheckEmpty(name) => assert!(
                traced_is_empty(t),
                "Gc::new({name}): значение уже содержит ссылку на JS"
            ),
        }
    }
}

fn traced_is_empty<X>(t: &v8::TracedReference<X>) -> bool {
    const {
        assert!(size_of::<v8::TracedReference<v8::Data>>() == size_of::<usize>());
    }
    // SAFETY: `v8::TracedReference<T>` (handle.rs крейта `v8` =152.2.0) —
    // `#[repr(C)]` с единственным полем `[u8; size_of::<usize>()]` (размер
    // проверен выше): это `location_` из `IndirectHandleBase`, у пустой
    // ссылки он нулевой (`IsEmpty`). Читаем байты, не меняя их.
    unsafe { std::ptr::read_unaligned((t as *const v8::TracedReference<X>).cast::<usize>()) == 0 }
}

/// Тип, чьи GC-ссылки умеет обойти сборщик.
///
/// # Safety
/// `trace` обязан передать обходчику каждую GC-ссылку ([`Member`],
/// [`WeakMember`], [`MemberVec`], [`WrapperSlot`], [`TracedRef`]), которую
/// значение содержит или которой владеет. Безопасный путь — `#[derive(Trace)]`
/// (поле с `#[no_trace]` обязано быть `Send`, а все GC-ссылки — не `Send`);
/// ручные реализации есть только в `untra-js`.
pub unsafe trait Trace {
    /// Имя типа для учёта живых объектов.
    const NAME: &'static str = "?";
    /// То же имя для снимков кучи V8.
    const CNAME: &'static CStr = c"untra";
    fn trace(&self, visitor: &mut Visitor<'_>);
}

macro_rules! no_trace {
    ($($t:ty),*) => {$(
        // SAFETY: тип не содержит GC-ссылок.
        unsafe impl Trace for $t {
            #[inline(always)]
            fn trace(&self, _: &mut Visitor<'_>) {}
        }
    )*};
}
no_trace!(
    (),
    bool,
    char,
    u8,
    u16,
    u32,
    u64,
    usize,
    i8,
    i16,
    i32,
    i64,
    isize,
    f32,
    f64,
    String,
    &'static str
);

// SAFETY: обходит содержимое, если оно есть.
unsafe impl<T: Trace> Trace for Option<T> {
    fn trace(&self, v: &mut Visitor<'_>) {
        if let Some(x) = self {
            x.trace(v);
        }
    }
}
// SAFETY: обходит каждый элемент.
unsafe impl<T: Trace> Trace for Vec<T> {
    fn trace(&self, v: &mut Visitor<'_>) {
        for x in self {
            x.trace(v);
        }
    }
}
// SAFETY: обходит каждый элемент.
unsafe impl<T: Trace, const N: usize> Trace for [T; N] {
    fn trace(&self, v: &mut Visitor<'_>) {
        for x in self {
            x.trace(v);
        }
    }
}
// SAFETY: обходит содержимое.
unsafe impl<T: Trace> Trace for Box<T> {
    fn trace(&self, v: &mut Visitor<'_>) {
        (**self).trace(v);
    }
}

/// Сведения о типе объекта; одни на тип, `'static`.
pub(crate) struct TypeInfo {
    type_id: fn() -> TypeId,
    pub(crate) name: &'static str,
    pub(crate) size: usize,
}

#[repr(C)]
pub(crate) struct GcBox<T> {
    info: &'static TypeInfo,
    value: T,
}

fn type_info<T: Trace + 'static>() -> &'static TypeInfo {
    const {
        &TypeInfo {
            type_id: TypeId::of::<T>,
            name: T::NAME,
            size: heap_size::<T>(),
        }
    }
}

// SAFETY: `trace` посещает всё, что посещает `T::trace`; `GcBox` своих ссылок не держит.
unsafe impl<T: Trace + 'static> cppgc::GarbageCollected for GcBox<T> {
    fn trace(&self, visitor: &mut cppgc::Visitor) {
        self.value.trace(&mut Visitor(Mode::Mark(visitor)));
    }
    fn get_name(&self) -> &'static CStr {
        T::CNAME
    }
}

impl<T> Drop for GcBox<T> {
    fn drop(&mut self) {
        testing::on_free(self.info);
    }
}

/// Размер объекта в куче cppgc: заголовок cppgc (8), `RustObj` (8),
/// толстый указатель на `dyn GarbageCollected` (16) и сам `GcBox<T>`.
const fn heap_size<T>() -> usize {
    (8 + 24 + size_of::<GcBox<T>>()).div_ceil(8) * 8
}

/// Указатель на `RustObj` объекта. Тип `RustObj` крейт `v8` не экспортирует,
/// поэтому храним `c_void` и восстанавливаем `UnsafePtr` выводом типа.
pub(crate) type RawObj = NonNull<c_void>;

pub(crate) fn erase<X: cppgc::GarbageCollected, P: GetRustObj<X>>(p: &P) -> Option<RawObj> {
    NonNull::new(p.get_rust_obj().cast::<c_void>())
}

/// # Safety
/// `p` указывает на живой объект `GcBox<T>`.
pub(crate) unsafe fn unsafe_ptr<T: Trace + 'static>(p: RawObj) -> UnsafePtr<GcBox<T>> {
    let q = p.as_ptr().cast();
    // SAFETY: см. контракт функции.
    unsafe { UnsafePtr::new(&q) }.expect("ненулевой указатель")
}

/// # Safety
/// `p` указывает на живой объект `GcBox<T>`, живущий не меньше `'a`.
unsafe fn box_ref<'a, T: Trace + 'static>(p: RawObj) -> &'a GcBox<T> {
    // SAFETY: см. контракт функции.
    unsafe {
        let u = unsafe_ptr::<T>(p);
        &*(u.as_ref() as *const GcBox<T>)
    }
}

/// Паника, если `p` лежит не внутри объекта кучи cppgc (а на стеке, в куче
/// malloc или в статике): такую ссылку сборщик не обходит.
#[track_caller]
fn check_place<P>(p: &P, what: &str) {
    assert!(
        cage::contains((p as *const P).cast()),
        "{what} вне объекта кучи cppgc: GC-ссылки допустимы только в полях GC-объектов"
    );
}

/// Ссылка на объект кучи. Время жизни `'s` — область V8, в которой она
/// получена; ссылку нельзя положить в `'static`-место или отдать другому
/// потоку. Объект жив, пока жива ссылка: при создании она записывается в стек
/// корней, который сборщик обходит точно, поэтому `Gc` можно держать и в
/// `Vec`/`Box` в пределах области.
pub struct Gc<'s, T: Trace + 'static> {
    raw: RawObj,
    _type: PhantomData<fn() -> T>,
    _scope: PhantomData<&'s ()>,
    _thread: NotSend,
}

impl<T: Trace + 'static> Clone for Gc<'_, T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T: Trace + 'static> Copy for Gc<'_, T> {}

impl<'s, T: Trace + 'static> Gc<'s, T> {
    /// Выделяет объект в куче cppgc изолята. Может запустить сборку.
    /// Паникует, если значение уже содержит непустую GC-ссылку: ссылки
    /// заполняются после размещения (`set`).
    #[track_caller]
    pub fn new(scope: &mut Scope<'s, '_>, value: T) -> Self {
        const {
            // Снятие обёртки читает заголовок как `GcBox<()>`: смещение поля
            // `value` в `RustObjConcrete` зависит только от выравнивания.
            assert!(align_of::<GcBox<T>>() == align_of::<GcBox<()>>());
            assert!(align_of::<GcBox<T>>() <= 16);
        }
        value.trace(&mut Visitor(Mode::CheckEmpty(T::NAME)));
        testing::maybe_stress(scope);
        let info = type_info::<T>();
        let boxed = GcBox { info, value };
        let heap = scope.pin().get_cpp_heap().expect("изолят без кучи cppgc");
        // SAFETY: в значении нет GC-ссылок (проверено выше), поэтому сборка
        // внутри выделения в нём ничего не теряет; указатель сразу попадает в
        // стек корней, до любого следующего выделения или вызова JS.
        let raw = unsafe { cppgc::make_garbage_collected(heap, boxed) };
        testing::on_alloc(info);
        Gc::rooted(erase(&raw).expect("выделение"))
    }

    /// Совпадают ли объекты.
    pub fn ptr_eq(a: Self, b: Self) -> bool {
        a.raw == b.raw
    }

    /// Порядок двух живых объектов по адресу в куче — как сравнение
    /// указателей в Blink (DOM «implementation-specific» порядок несвязанных
    /// деревьев в `compareDocumentPosition`). Устойчив, пока живы оба: куча
    /// cppgc изолята объекты не перемещает (уплотнение — только у своих
    /// пространств cppgc, их у ядра нет). Сам адрес наружу не выдаётся.
    pub fn ptr_cmp(a: Self, b: Self) -> std::cmp::Ordering {
        a.raw.as_ptr().cmp(&b.raw.as_ptr())
    }

    /// Укореняет живой объект и возвращает ссылку на него.
    pub(crate) fn rooted(raw: RawObj) -> Self {
        roots::push(raw);
        Gc {
            raw,
            _type: PhantomData,
            _scope: PhantomData,
            _thread: PhantomData,
        }
    }

    pub(crate) fn raw(&self) -> UnsafePtr<GcBox<T>> {
        // SAFETY: объект жив, пока жив `Gc` (он в стеке корней).
        unsafe { unsafe_ptr(self.raw) }
    }
}

impl<T: Trace + 'static> Deref for Gc<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: объект в стеке корней, пока жив `Gc`; `'s` не даёт `Gc`
        // пережить границу, на которой стек корней усекается.
        unsafe { &box_ref::<T>(self.raw).value }
    }
}

impl<T: Trace + 'static> std::fmt::Debug for Gc<'_, T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Gc<{}>({:p})", T::NAME, self.raw)
    }
}

/// Ссылка неизвестного типа (результат снятия обёртки), укоренена как `Gc`.
#[derive(Clone, Copy)]
pub struct AnyGc<'s> {
    raw: RawObj,
    _scope: PhantomData<&'s ()>,
    _thread: NotSend,
}

impl<'s> AnyGc<'s> {
    #[inline]
    pub(crate) fn rooted(raw: RawObj) -> Self {
        roots::push(raw);
        AnyGc {
            raw,
            _scope: PhantomData,
            _thread: PhantomData,
        }
    }

    #[inline]
    pub(crate) fn from_unwrapped(raw: UnsafePtr<GcBox<()>>) -> Self {
        AnyGc::rooted(erase(&raw).expect("ненулевой указатель"))
    }

    #[inline]
    fn info(&self) -> &'static TypeInfo {
        // SAFETY: у любого `GcBox<T>` поле `info` первое и по тому же смещению
        // (`repr(C)`, выравнивание проверено в `Gc::new`); объект укоренён.
        unsafe { box_ref::<()>(self.raw).info }
    }

    /// `TypeId` типа объекта.
    pub(crate) fn type_id(&self) -> TypeId {
        (self.info().type_id)()
    }

    /// Имя типа объекта.
    pub fn type_name(&self) -> &'static str {
        self.info().name
    }

    /// Приведение к конкретному типу с проверкой по `TypeId`.
    pub fn downcast<T: Trace + 'static>(self) -> Option<Gc<'s, T>> {
        ((self.info().type_id)() == TypeId::of::<T>()).then_some(Gc {
            raw: self.raw,
            _type: PhantomData,
            _scope: PhantomData,
            _thread: PhantomData,
        })
    }
}

impl<'s, T: Trace + 'static> From<Gc<'s, T>> for AnyGc<'s> {
    fn from(g: Gc<'s, T>) -> Self {
        AnyGc {
            raw: g.raw,
            _scope: PhantomData,
            _thread: PhantomData,
        }
    }
}

macro_rules! member_type {
    ($(#[$m:meta])* $name:ident, $inner:ident) => {
        $(#[$m])*
        pub struct $name<T: Trace + 'static> {
            m: UnsafeCell<cppgc::$inner<GcBox<T>>>,
            _thread: NotSend,
        }

        impl<T: Trace + 'static> $name<T> {
            /// Пустая ссылка; заполняется `set` после размещения объекта-владельца.
            pub fn empty() -> Self {
                $name {
                    m: UnsafeCell::new(cppgc::$inner::empty()),
                    _thread: PhantomData,
                }
            }

            /// Читает ссылку. Паника, если ссылка лежит не в объекте кучи.
            #[track_caller]
            pub fn get<'s>(&self, _scope: &Scope<'s, '_>) -> Option<Gc<'s, T>> {
                check_place(self, stringify!($name));
                // SAFETY: запись — только в `set`, которая не удерживает
                // ссылку и не вызывает чужой код; обход сборщика не идёт
                // параллельно (маркировка атомарная).
                erase(unsafe { &*self.m.get() }).map(Gc::rooted)
            }

            /// Перенаправляет ссылку. Паника, если ссылка лежит не в объекте кучи.
            #[track_caller]
            pub fn set(&self, _scope: &mut Scope<'_, '_>, gc: Option<Gc<'_, T>>) {
                check_place(self, stringify!($name));
                // SAFETY: см. `get`; других ссылок на ячейку сейчас нет.
                let m = unsafe { &mut *self.m.get() };
                match gc {
                    Some(g) => m.set(&g.raw()),
                    None => *m = cppgc::$inner::empty(),
                }
            }
        }

        // SAFETY: посещает единственную ссылку.
        unsafe impl<T: Trace + 'static> Trace for $name<T> {
            fn trace(&self, v: &mut Visitor<'_>) {
                // SAFETY: обход идёт, когда никто не держит `&mut` (см. `get`).
                v.edge(unsafe { &*self.m.get() });
            }
        }
    };
}

member_type!(
    /// Сильная ссылка из поля GC-объекта на другой GC-объект.
    Member,
    Member
);
member_type!(
    /// Слабая ссылка из поля GC-объекта; обнуляется сборщиком.
    WeakMember,
    WeakMember
);

/// Список сильных ссылок в поле GC-объекта. Элементы лежат в куче malloc и
/// наружу не выдаются; проверяется место самого списка.
pub struct MemberVec<T: Trace + 'static> {
    v: UnsafeCell<Vec<cppgc::Member<GcBox<T>>>>,
    _thread: NotSend,
}

impl<T: Trace + 'static> Default for MemberVec<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Trace + 'static> MemberVec<T> {
    pub fn new() -> Self {
        MemberVec {
            v: UnsafeCell::new(Vec::new()),
            _thread: PhantomData,
        }
    }

    #[track_caller]
    fn with_vec<R>(&self, f: impl FnOnce(&mut Vec<cppgc::Member<GcBox<T>>>) -> R) -> R {
        check_place(self, "MemberVec");
        // SAFETY: `f` — замыкания методов ниже: не вызывают чужой код и не
        // выделяют в куче cppgc, поэтому второго заимствования и обхода
        // сборщиком во время `f` нет.
        f(unsafe { &mut *self.v.get() })
    }

    #[track_caller]
    pub fn len(&self, _scope: &Scope<'_, '_>) -> usize {
        self.with_vec(|v| v.len())
    }

    #[track_caller]
    pub fn is_empty(&self, scope: &Scope<'_, '_>) -> bool {
        self.len(scope) == 0
    }

    /// Элемент по индексу.
    #[track_caller]
    pub fn get<'s>(&self, _scope: &Scope<'s, '_>, i: usize) -> Option<Gc<'s, T>> {
        self.with_vec(|v| v.get(i).and_then(erase)).map(Gc::rooted)
    }

    #[track_caller]
    pub fn push(&self, _scope: &mut Scope<'_, '_>, gc: Gc<'_, T>) {
        self.with_vec(|v| v.push(cppgc::Member::new(&gc.raw())));
    }

    /// Удаляет элемент; паника, если индекс вне списка.
    #[track_caller]
    pub fn remove(&self, _scope: &mut Scope<'_, '_>, i: usize) {
        self.with_vec(|v| {
            v.remove(i);
        });
    }

    /// Удаляет элемент за O(1): на его место встаёт последний; паника, если
    /// индекс вне списка.
    #[track_caller]
    pub(crate) fn swap_remove(&self, _scope: &mut Scope<'_, '_>, i: usize) {
        self.with_vec(|v| {
            v.swap_remove(i);
        });
    }
}

// SAFETY: посещает каждый элемент.
unsafe impl<T: Trace + 'static> Trace for MemberVec<T> {
    fn trace(&self, v: &mut Visitor<'_>) {
        // SAFETY: обход идёт, когда никто не держит `&mut` (см. `with_vec`).
        for m in unsafe { &*self.v.get() } {
            v.edge(m);
        }
    }
}

/// Ячейка для изменяемых полей GC-объектов без GC-ссылок (`T: Send`, а все
/// GC-ссылки — не `Send`). Доступ — только с `&mut Scope`: пока ячейка
/// заимствована, нельзя выделить объект или вызвать JS, а повторный вход из JS
/// не создаст второй `&mut`.
pub struct GcCell<T>(UnsafeCell<T>);

impl<T> GcCell<T> {
    pub fn new(value: T) -> Self {
        GcCell(UnsafeCell::new(value))
    }
}

impl<T: Send> GcCell<T> {
    /// Доступ на время замыкания. Замыкание не получает области.
    pub fn with<R>(&self, _scope: &mut Scope<'_, '_>, f: impl FnOnce(&mut T) -> R) -> R {
        // SAFETY: `&mut Scope` исключителен на потоке; замыкание без области
        // не может войти в JS или сборщик, значит второго заимствования нет.
        f(unsafe { &mut *self.0.get() })
    }

    pub fn get(&self, scope: &mut Scope<'_, '_>) -> T
    where
        T: Clone,
    {
        self.with(scope, |v| v.clone())
    }

    pub fn set(&self, scope: &mut Scope<'_, '_>, value: T) {
        let old = self.with(scope, |v| std::mem::replace(v, value));
        drop(old);
    }
}

// SAFETY: обходит содержимое.
unsafe impl<T: Trace> Trace for GcCell<T> {
    fn trace(&self, v: &mut Visitor<'_>) {
        // SAFETY: обход идёт из сборщика или `Gc::new`, а ни то ни другое не
        // работает, пока ячейка заимствована (`with` занимает `&mut Scope`).
        unsafe { &*self.0.get() }.trace(v);
    }
}

/// Корень: держит объект вне стека и вне кучи GC (`cppgc::Persistent`).
pub struct Root<T: Trace + 'static> {
    p: cppgc::Persistent<GcBox<T>>,
    rt: crate::runtime::RtRef,
}

impl<T: Trace + 'static> Root<T> {
    pub fn new(gc: Gc<'_, T>) -> Self {
        Root {
            p: cppgc::Persistent::new(&gc.raw()),
            rt: crate::runtime::RtRef::current(),
        }
    }

    /// Объект корня. Паникует, если `Runtime` корня уже уничтожен.
    #[track_caller]
    pub fn get<'s>(&self, _scope: &Scope<'s, '_>) -> Gc<'s, T> {
        // Живой `Runtime` на потоке один, и область может быть только его.
        self.rt.assert_alive("Root");
        Gc::rooted(erase(&self.p).expect("корень не пуст"))
    }
}

impl<T: Trace + 'static> Clone for Root<T> {
    fn clone(&self) -> Self {
        Root {
            p: cppgc::Persistent::new(&self.p),
            rt: self.rt.clone(),
        }
    }
}

/// Слот обёртки главного мира (`TracedReference` на JS-объект); обёртки
/// изолированных миров — в таблице потока по адресу слота (ADR 060), их рёбра
/// тоже ведёт слот, а снимает запись его деструктор. Создаётся
/// пустым; читать и писать его может только `untra-js`, и только если слот
/// лежит внутри своего объекта (см. [`crate::to_js`]).
pub struct WrapperSlot {
    r: UnsafeCell<v8::TracedReference<v8::Object>>,
    _thread: NotSend,
}

impl WrapperSlot {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        WrapperSlot {
            r: UnsafeCell::new(v8::TracedReference::empty()),
            _thread: PhantomData,
        }
    }

    /// Вызывающий проверил, что слот лежит в объекте кучи.
    #[inline]
    pub(crate) fn get<'s>(
        &self,
        scope: &v8::PinScope<'s, '_>,
    ) -> Option<v8::Local<'s, v8::Object>> {
        // SAFETY: запись только через `set` без удержания ссылки.
        unsafe { &*self.r.get() }.get(scope)
    }

    /// Вызывающий проверил, что слот лежит в объекте кучи.
    pub(crate) fn set<'s>(&self, scope: &mut v8::PinScope<'s, '_>, obj: v8::Local<'s, v8::Object>) {
        // SAFETY: других ссылок на ячейку сейчас нет (см. `get`).
        unsafe { &mut *self.r.get() }.reset(scope, Some(obj));
    }

    /// Вызывающий проверил, что слот лежит в объекте кучи.
    pub(crate) fn clear(&self, scope: &mut v8::PinScope<'_, '_>) {
        // SAFETY: см. `set`.
        unsafe { &mut *self.r.get() }.reset(scope, None);
    }
}

// SAFETY: посещает ссылку главного мира и обёртки изолированных миров объекта.
unsafe impl Trace for WrapperSlot {
    fn trace(&self, v: &mut Visitor<'_>) {
        // SAFETY: см. `GcCell::trace`.
        v.traced(unsafe { &*self.r.get() });
        crate::world::trace(self, v);
    }
}

impl Drop for WrapperSlot {
    fn drop(&mut self) {
        crate::world::forget(self);
    }
}

/// Ссылка из поля GC-объекта на значение JS (например, обработчик события).
/// Создаётся пустой и заполняется `set` уже внутри размещённого объекта:
/// хендл V8 на стеке до размещения корнем не считается (ADR 014 п. 5).
pub struct TracedRef {
    r: UnsafeCell<v8::TracedReference<v8::Value>>,
    _thread: NotSend,
}

impl TracedRef {
    pub fn empty() -> Self {
        TracedRef {
            r: UnsafeCell::new(v8::TracedReference::empty()),
            _thread: PhantomData,
        }
    }

    /// Паника, если ссылка лежит не в объекте кучи.
    #[track_caller]
    pub fn set<'s>(&self, scope: &mut Scope<'s, '_>, value: Option<JsValue<'s>>) {
        check_place(self, "TracedRef");
        // SAFETY: других ссылок на ячейку сейчас нет: `get` не удерживает её.
        unsafe { &mut *self.r.get() }.reset(scope.pin(), value.map(|v| v.0));
    }

    /// Паника, если ссылка лежит не в объекте кучи.
    #[track_caller]
    pub fn get<'s>(&self, scope: &Scope<'s, '_>) -> Option<JsValue<'s>> {
        check_place(self, "TracedRef");
        // SAFETY: запись только через `set` без удержания ссылки.
        unsafe { &*self.r.get() }.get(scope.pin_ref()).map(JsValue)
    }
}

// SAFETY: посещает единственную ссылку.
unsafe impl Trace for TracedRef {
    fn trace(&self, v: &mut Visitor<'_>) {
        // SAFETY: см. `GcCell::trace`.
        v.traced(unsafe { &*self.r.get() });
    }
}

/// Поле GC-объекта с промисом, который исполняет агент ([`crate::JsPromise`]):
/// положить можно только `JsPromise`, поэтому прочитанное — снова резолвер.
/// Произвольный промис страницы в резолвер не превращается (исполнить чужой
/// промис уровень 3 не может).
pub struct TracedPromise(TracedRef);

impl TracedPromise {
    pub fn empty() -> Self {
        TracedPromise(TracedRef::empty())
    }

    #[track_caller]
    pub fn set<'s>(&self, scope: &mut Scope<'s, '_>, p: Option<crate::JsPromise<'s>>) {
        self.0.set(scope, p.map(JsValue::from));
    }

    #[track_caller]
    pub fn get<'s>(&self, scope: &Scope<'s, '_>) -> Option<crate::JsPromise<'s>> {
        self.0.get(scope).and_then(crate::JsPromise::from_stored)
    }
}

// SAFETY: посещает единственную ссылку (поле `TracedRef`).
unsafe impl Trace for TracedPromise {
    fn trace(&self, v: &mut Visitor<'_>) {
        self.0.trace(v);
    }
}
