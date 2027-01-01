//! Отложенная загрузка изображений `loading=lazy` (Blink 157 `LazyImageHelper`,
//! `LazyLoadMediaObserver`): отложенное изображение наблюдает внутренний
//! [`IntersectionObserver`] корневого документа (неявный корень, поля прокрутки — расстояние по
//! типу соединения, вертикаль целиком, горизонталь — половина; порог — наименьшее
//! положительное `float`); пересечение — загрузка через загрузчик изображений и снятие
//! наблюдения.

use crate::intersection_observer::{EntryBag, Margin};
use crate::node::{self, Node};
use crate::{Dom, IntersectionObserver, Window};
use untra_bindings::IntersectionObserverMethods;
use untra_js::{Gc, Scope};
use untra_profile::types::EffectiveType;

/// Blink `Settings::lazyLoadingImageMarginPx*` (`settings.json5`) по `effectiveType` профиля;
/// без профиля — `Unknown`.
fn margin_px(t: Option<EffectiveType>) -> i32 {
    match t {
        None => 3000,
        Some(EffectiveType::Slow2g) => 8000,
        Some(EffectiveType::G2) => 6000,
        Some(EffectiveType::G3) => 2500,
        Some(EffectiveType::G4) => 1250,
    }
}

/// Окно корневого документа (Blink `LocalFrame::LocalFrameRoot`; кадры — в одном процессе).
fn root_window<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Gc<'s, Window> {
    let mut w = w;
    while let Some(p) = w.parent_window(cx) {
        w = p;
    }
    w
}

/// Blink `LazyImageHelper::ShouldDeferImageLoad`: скрипты документа исполняются
/// (`CanExecuteScripts`; без исполнителя — загрузка сразу) и `loading=lazy`.
pub(crate) fn should_defer<'s>(cx: &mut Scope<'s, '_>, img: Gc<'s, Node>) -> bool {
    if !crate::subresources::is_lazy(img.attribute(cx, "loading").as_deref()) {
        return false;
    }
    let Some(doc) = node::doc_of(cx, img) else { return false };
    crate::parser::doc_host(cx, doc).is_some_and(|h| h.strong_count() > 0)
}

/// Blink `LazyImageHelper::StartMonitoring` → `LazyLoadMediaObserver::StartMonitoringNearViewport`.
pub(crate) fn start_monitoring<'s>(cx: &mut Scope<'s, '_>, img: Gc<'s, Node>) {
    let Some(w) = node::doc_of(cx, img).and_then(|d| node::window_of(cx, d)) else { return };
    let root = root_window(cx, w);
    let a = crate::rendering::frames_of(cx, root);
    let io = match a.lazy_media.get(cx) {
        Some(io) => io,
        None => {
            let margin = margin_px(root.profile().map(|p| p.connection.effective_type));
            let (v, h) = (Margin::Fixed(margin as f32), Margin::Fixed((margin / 2) as f32));
            let io = IntersectionObserver::internal(cx, root, [v, h, v, h], vec![f32::MIN_POSITIVE], load_if_near_viewport);
            a.lazy_media.set(cx, Some(io));
            io
        }
    };
    let _ = <IntersectionObserver as IntersectionObserverMethods<Dom>>::observe(io, cx, img);
}

/// Blink `LazyImageHelper::StopMonitoring`.
pub(crate) fn stop_monitoring<'s>(cx: &mut Scope<'s, '_>, img: Gc<'s, Node>) {
    let Some(w) = node::doc_of(cx, img).and_then(|d| node::window_of(cx, d)) else { return };
    let root = root_window(cx, w);
    let Some(io) = root.animation_frames(cx).and_then(|a| a.lazy_media.get(cx)) else { return };
    let _ = <IntersectionObserver as IntersectionObserverMethods<Dom>>::unobserve(io, cx, img);
}

/// Blink `LazyLoadMediaObserver::LoadIfNearViewport`: пересекающееся изображение грузится
/// (`LoadDeferredImageFromMicrotask`) и снимается с наблюдения. Ветку Blink для невидимых
/// изображений без `loading=lazy` не берём: отложено только изображение с `lazy`, а смена
/// атрибута грузит его сразу (`load_deferred`).
fn load_if_near_viewport<'s>(cx: &mut Scope<'s, '_>, io: Gc<'s, IntersectionObserver>, entries: Gc<'s, EntryBag>) {
    for i in 0..entries.len(cx) {
        let Some((el, intersecting)) = entries.entry(cx, i) else { continue };
        if !intersecting {
            continue;
        }
        if el.is_html_element("img") {
            crate::subresources::load_deferred(cx, el);
        }
        let _ = <IntersectionObserver as IntersectionObserverMethods<Dom>>::unobserve(io, cx, el);
    }
}

#[cfg(test)]
mod tests {
    use super::margin_px;
    use untra_profile::types::EffectiveType;

    #[test]
    fn margins_by_connection() {
        assert_eq!(margin_px(None), 3000);
        assert_eq!(margin_px(Some(EffectiveType::G4)), 1250);
        assert_eq!(margin_px(Some(EffectiveType::G3)), 2500);
        assert_eq!(margin_px(Some(EffectiveType::G2)), 6000);
        assert_eq!(margin_px(Some(EffectiveType::Slow2g)), 8000);
    }
}
