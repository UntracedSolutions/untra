//! «Адрес внутри кучи cppgc»: клетка (caged heap) cppgc.
//!
//! V8 152 на 64-битных платформах собран с `cppgc_enable_caged_heap`, а с ним
//! — со сжатием указателей cppgc (`Member` — 4 байта). Все страницы кучи cppgc
//! процесса лежат в одном зарезервированном окне `[base, base + size)`,
//! выровненном по `size`; под окно резервируется весь диапазон
//! (`CagedHeap::ReserveCagedHeap`), поэтому стек, куча malloc и статики в него
//! не попадают. Проверка та же, что `CagedHeapBase::IsWithinCage`.
//!
//! Раскладку не предполагаем: база и размер читаются из V8
//! (`CagedHeapBase::g_heap_base_`, `CageBaseGlobal::g_base_`, где младшие
//! биты — маска окна), а при первом `Runtime::new` утверждается, что окно
//! согласовано и содержит только что выделенный объект.

use std::sync::atomic::{AtomicUsize, Ordering};

static BASE: AtomicUsize = AtomicUsize::new(0);
static MASK: AtomicUsize = AtomicUsize::new(0);

// Статики C++ V8 (cppgc/internal/caged-heap.h и member-storage.h) — через
// прослойку `v8_api.cc` (ADR 057), их открытые `GetBase()`/`Get()`.
unsafe extern "C" {
    /// `CagedHeapBase::g_heap_base_`.
    fn untra_cppgc_heap_base() -> usize;
    /// Первое слово `union Base { uintptr_t base; char cache_line[...]; }`
    /// `CageBaseGlobal::g_base_`.
    fn untra_cppgc_cage_base_global() -> usize;
}

/// Читает окно клетки из V8 и проверяет его на объекте `probe`, только что
/// выделенном в куче cppgc. Вызывается из `Runtime::new` после создания кучи.
pub(crate) fn init(probe: *const u8) {
    const {
        // Сжатый `Member` ⇒ CPPGC_POINTER_COMPRESSION ⇒ CPPGC_CAGED_HEAP
        // (v8/BUILD.gn: assert(!cppgc_enable_pointer_compression || cppgc_enable_caged_heap)).
        assert!(size_of::<v8::cppgc::Member<crate::gc::GcBox<()>>>() == 4);
    }
    // SAFETY: обе переменные пишутся один раз при создании клетки (первая
    // куча cppgc процесса), до этого вызова; функции читают копию слова.
    let (heap_base, global) = unsafe { (untra_cppgc_heap_base(), untra_cppgc_cage_base_global()) };
    // `g_base_ = heap_base | (kCagedHeapReservationAlignment - 1)`.
    let mask = global ^ heap_base;
    let size = mask.wrapping_add(1);
    let stack_probe = 0u8;
    let malloc_probe = Box::new(0u8);
    let ok = heap_base != 0
        && size.is_power_of_two()
        && size >= 1 << 32
        && global & mask == mask
        && heap_base & mask == 0
        && (probe as usize & !mask) == heap_base
        && ((&raw const stack_probe) as usize & !mask) != heap_base
        && ((&raw const *malloc_probe) as usize & !mask) != heap_base;
    assert!(
        ok,
        "untra-js: cppgc cage check failed (base {heap_base:#x}, g_base_ {global:#x}, object {probe:p})"
    );
    let old_mask = MASK.swap(mask, Ordering::Relaxed);
    let old = BASE.swap(heap_base, Ordering::Relaxed);
    assert!(
        (old == 0 || old == heap_base) && (old_mask == 0 || old_mask == mask),
        "клетка cppgc сменилась"
    );
}

/// Лежит ли адрес в клетке cppgc, т. е. внутри объекта кучи cppgc.
#[inline]
pub(crate) fn contains(p: *const u8) -> bool {
    let base = BASE.load(Ordering::Relaxed);
    base != 0 && (p as usize & !MASK.load(Ordering::Relaxed)) == base
}
