//! Готовность явного снимка. Chrome 157 перед `Page.captureScreenshot` ждёт один принудительный кадр
//! (`RenderWidgetHostImpl::GetSnapshotFromBrowser` → `WidgetBase::ForceRedraw`), а сеть не ждёт: картинка и шрифт,
//! пришедшие до этого кадра, в снимке есть, остальные — нет. Здесь так же: готовые задачи цикла исполняются, а пока
//! картинки или шрифты в пути, цикл идёт ещё не дольше периода кадра. Страница получает те же задачи в том же порядке,
//! что и без снимка. Декодирование отдельно не ждётся: картинку декодирует сама отрисовка.

use crate::{Page, RunLimits, ScreenshotParams, netlog};
use std::time::Instant;
use untra_js::event_loop;

/// Картинка или шрифт, запрос которых не завершён.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unloaded {
    /// `image` или `font` ([`crate::NetEntry::resource_type`]).
    pub kind: &'static str,
    /// Адрес без имени и пароля.
    pub url: String,
}

#[derive(Default)]
pub(crate) struct Shot {
    unloaded: Vec<Unloaded>,
    /// Параметры пикселей, снятых после последней прокачки цикла: снимок с ними же — тот же кадр (поток
    /// `Page.startScreencast`), ждать ему нечего.
    pub(crate) taken: Option<ScreenshotParams>,
}

impl Page {
    /// Картинки и шрифты, не пришедшие к последнему [`Page::capture_screenshot`]: по всей странице с кадрами, в порядке
    /// запроса. Ленивых вне области тут нет: их страница не запрашивала.
    pub fn screenshot_unloaded(&self) -> &[Unloaded] {
        &self.shot.unloaded
    }

    /// Ожидание перед снимком `params`. Периода кадров у профиля нет — кадров нет, ждать нечего.
    pub(crate) fn ready_for_shot(&mut self, params: &ScreenshotParams) {
        if self.shot.taken.take().as_ref() != Some(params)
            && let Some(frame) = self.frame_period
        {
            let start = Instant::now();
            self.frames.lifecycle().network_quiet(start);
            let mut ran = false;
            while start.elapsed() < frame && !self.navigations.has_current() && self.runtime.scope(event_loop::run_one) {
                ran = true;
            }
            if ran {
                self.refresh_watch();
            }
            let left = frame.saturating_sub(start.elapsed());
            if !left.is_zero() && !self.loading().is_empty() {
                self.run_until_idle_or_navigation(RunLimits { max_tasks: usize::MAX, max_time: left });
            }
        }
        self.shot.unloaded = self.loading();
    }

    fn loading(&self) -> Vec<Unloaded> {
        let log = netlog::lock(&self.net_log);
        if log.pending() == 0 {
            return Vec::new();
        }
        let open = log.entries().into_iter().filter(|e| e.duration_ms.is_none() && matches!(e.resource_type, "image" | "font"));
        open.map(|e| Unloaded { kind: e.resource_type, url: e.url }).collect()
    }
}
