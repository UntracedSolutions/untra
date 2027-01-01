//! `MemoryInfo` — `performance.memory` (Blink 157 `core/timing/memory_info.cc`,
//! `WindowPerformance::memory`). Занятое и выделенное — из кучи V8 нашего изолята
//! ([`untra_js::heap_info`]), предел — из профиля.

use crate::{Dom, Window};
use untra_bindings::MemoryInfoMethods;
use untra_js::{Gc, HeapInfo, HeapPrecision, Scope, Trace, Wrappable, WrapperSlot, heap_info};
use untra_url::Origin;

#[derive(Trace)]
pub struct MemoryInfo {
    wrapper: WrapperSlot,
    #[no_trace]
    info: HeapInfo,
}

impl Wrappable for MemoryInfo {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "MemoryInfo"
    }
}

/// Процесс документа привязан к сайту (Blink `Platform::IsLockedToSite`;
/// `RenderProcessHostImpl::NotifyRendererOfLockedStateUpdate`, `ProcessLock::IsASiteOrOrigin`): у
/// сайта есть хост. Нет его у `file:`, `data:` и начального `about:blank` вкладки
/// (`SiteInfo::GetAgentClusterKeyForSchemeOnlyOrigin`, `GetOriginBasedSiteURLForDataURL`); кадр без
/// своего хоста живёт в процессе родителя.
fn locked_to_site<'s>(cx: &mut Scope<'s, '_>, mut w: Gc<'s, Window>) -> bool {
    loop {
        if let Origin::Tuple { scheme, host, .. } = Origin::from_url(&w.origin_url(cx)) {
            return scheme != "file" && !host.is_empty();
        }
        match w.parent_window(cx) {
            Some(parent) => w = parent,
            None => return false,
        }
    }
}

impl MemoryInfo {
    /// `performance.memory`: точные значения в процессе, привязанном к сайту, иначе ступени.
    /// `None` — предела нет в профиле: член ведёт себя как заглушка.
    pub(crate) fn of_window<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Option<Gc<'s, MemoryInfo>> {
        let limit = w.profile()?.navigator.js_heap_size_limit?;
        let precision = if locked_to_site(cx, w) { HeapPrecision::Precise } else { HeapPrecision::Bucketized };
        let info = heap_info(cx, limit, precision);
        Some(Gc::new(cx, MemoryInfo { wrapper: WrapperSlot::new(), info }))
    }
}

impl MemoryInfoMethods<Dom> for MemoryInfo {
    fn total_js_heap_size<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> u64 {
        this.info.total
    }
    fn used_js_heap_size<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> u64 {
        this.info.used
    }
    fn js_heap_size_limit<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> u64 {
        this.info.limit
    }
}
