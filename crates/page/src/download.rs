//! Загрузки, запрошенные страницей: ссылка с атрибутом `download` (Blink `LocalFrame::DownloadURL`,
//! Chrome 157). Страница отдаёт запрос очередью ([`Page::take_requested_downloads`]); тело `http(s)`
//! получает, файл пишет и события CDP шлёт вызывающий.

use crate::frames::Frames;
use crate::loader::{ReferrerPolicy, referrer_by};
use crate::{FrameId, Page, Url};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;
use untra_dom::{DownloadHost, DownloadRequest, Window};
use untra_js::event_loop;
use untra_js::{Gc, Scope};
use untra_web::DownloadBody;

/// Запрошенная страницей загрузка.
#[derive(Debug)]
pub struct RequestedDownload {
    pub url: Url,
    /// Имя из атрибута `download` как есть, без очистки; `None` — пустой атрибут.
    pub suggested_name: Option<String>,
    /// Кадр документа ссылки.
    pub frame: FrameId,
    /// URL документа ссылки.
    pub initiator_url: Url,
    /// Происхождение этого документа на момент запроса, как [`crate::RequestedNavigation::initiator_origin`].
    pub initiator_origin: String,
    /// Готовое значение `Referer`; `None` — без реферера.
    pub referrer: Option<String>,
    /// У кадра была активация пользователя (`has_user_gesture`).
    pub user_activation: bool,
    pub source: DownloadSource,
}

/// Откуда тело загрузки.
#[derive(Debug)]
pub enum DownloadSource {
    /// Запрос сети по [`RequestedDownload::url`].
    Network,
    /// `data:` в самом адресе ([`crate::data_url`]).
    Data,
    /// Содержимое `blob:` на момент запроса: отзыв адреса после щелчка его не отнимает. `None` — адреса в
    /// хранилище уже не было, загрузка отменяется сразу после начала.
    Blob(Option<DownloadBody>),
}

/// Предел очереди, пока загрузки никто не забирает: защита памяти.
const MAX_QUEUE: usize = 256;

/// Blink `kBurstDownloadLimit`, `kBurstDownloadLimitResetInterval`.
const BURST: u32 = 10;
const BURST_RESET: Duration = Duration::from_secs(1);

/// Blink `num_burst_download_requests_` и `burst_download_start_time_` кадра.
#[derive(Clone, Copy)]
struct Burst {
    count: u32,
    start: Duration,
}

/// Хозяин загрузок страницы.
pub(crate) struct Downloads {
    frames: Rc<Frames>,
    queue: RefCell<Vec<RequestedDownload>>,
    bursts: RefCell<HashMap<FrameId, Burst>>,
    /// Число принятых запросов ([`Page::activity`]).
    requested: Cell<u64>,
}

impl Downloads {
    pub(crate) fn requested(&self) -> u64 {
        self.requested.get()
    }

    /// Blink `LocalFrame::ShouldThrottleDownload`.
    fn throttled(&self, frame: FrameId, now: Duration) -> bool {
        let mut bursts = self.bursts.borrow_mut();
        let b = bursts.entry(frame).or_insert(Burst { count: 0, start: now });
        if b.count < BURST {
            b.count += 1;
            return false;
        }
        if now.saturating_sub(b.start) > BURST_RESET {
            *b = Burst { count: 1, start: now };
            return false;
        }
        true
    }
}

fn unsupported(url: &Url) {
    eprintln!("untra: downloads are not supported: {}", untra_url::without_userinfo(url.as_str()));
}

impl DownloadHost for Downloads {
    fn request<'s>(&self, cx: &mut Scope<'s, '_>, source: Gc<'s, Window>, request: DownloadRequest) {
        let frame = self.frames.frame_of(cx, source);
        if self.throttled(frame, event_loop::now(cx)) {
            return;
        }
        let mut queue = self.queue.borrow_mut();
        if queue.len() >= MAX_QUEUE {
            return unsupported(&request.url);
        }
        let policy = request.referrer_policy.and_then(ReferrerPolicy::parse).unwrap_or_default();
        let referrer = Window::outgoing_referrer(source, cx).and_then(|d| referrer_by(policy, &d, &request.url));
        let body = match request.url.scheme() {
            "data" => DownloadSource::Data,
            "blob" => DownloadSource::Blob(request.blob),
            _ => DownloadSource::Network,
        };
        queue.push(RequestedDownload {
            url: request.url,
            suggested_name: request.suggested_name,
            frame,
            initiator_url: source.url(cx),
            initiator_origin: source.origin_text(cx),
            referrer,
            user_activation: request.user_activation,
            source: body,
        });
        self.requested.set(self.requested.get() + 1);
    }
}

impl Drop for Downloads {
    /// Загрузки, которые никто не забрал.
    fn drop(&mut self) {
        self.queue.get_mut().iter().for_each(|d| unsupported(&d.url));
    }
}

/// Хозяин загрузок страницы `frames`; `dom` держит его слабо, живёт он в странице.
pub(crate) fn install(frames: &Rc<Frames>) -> Rc<Downloads> {
    let host = Rc::new(Downloads {
        frames: frames.clone(),
        queue: RefCell::default(),
        bursts: RefCell::default(),
        requested: Cell::new(0),
    });
    let dyn_host: Rc<dyn DownloadHost> = host.clone();
    untra_dom::set_download_host(Some(&dyn_host));
    host
}

impl Page {
    /// Загрузки, запрошенные страницей с прошлого вызова, по порядку. Очередь — документа: забирать до
    /// уничтожения страницы, в том числе перед фиксацией нового документа.
    pub fn take_requested_downloads(&mut self) -> Vec<RequestedDownload> {
        self.downloads.queue.take()
    }
}
