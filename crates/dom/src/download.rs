//! Загрузка по ссылке с атрибутом `download` (Blink `AnchorElementUtils::HandleDownloadAttribute`,
//! `LocalFrame::DownloadURL`; Chrome 157): проверки документа, событие `navigate` с `downloadRequest`,
//! запрос хозяину страницы. Сам файл получает и пишет хозяин.

use crate::address;
use crate::navigation::{self, Dispatch, EventType, NavType};
use crate::{Node, Window};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;
use untra_js::event_loop::{TaskSource, post_delayed_task};
use untra_js::{Gc, Scope};
use untra_url::Url;
use untra_web::DownloadBody;

/// Blink `kMaxDownloadAttrLength`: предел атрибута в единицах UTF-16.
const MAX_NAME: usize = 1_000_000;

/// Снято в Chrome 157: источник `other`, уровень `warning`.
const SANDBOXED: &str = "Download is disallowed. The frame initiating or instantiating the download is sandboxed, but the flag \
     ‘allow-downloads’ is not set. See https://www.chromestatus.com/feature/5706745674465280 for more details.";

/// Через сколько после щелчка приходит [`SANDBOXED`]: в Chrome 157 — 104–115 мс, если документу больше 200 мс.
const WARNING_DELAY: Duration = Duration::from_millis(100);

/// Запрос загрузки (Blink `mojom::DownloadURLParams`).
#[derive(Debug)]
pub struct DownloadRequest {
    pub url: url::Url,
    /// Значение атрибута `download`; пустое — `None`.
    pub suggested_name: Option<String>,
    /// Политика реферера ссылки, иначе документа.
    pub referrer_policy: Option<&'static str>,
    /// Временная активация пользователя у окна-источника; загрузка её не расходует.
    pub user_activation: bool,
    /// Содержимое `blob:` на момент запроса; адреса в хранилище нет или он не `blob:` — `None`.
    pub blob: Option<DownloadBody>,
}

/// Хозяин загрузок страницы (`untra-page`).
pub trait DownloadHost {
    /// `source` — окно документа ссылки.
    fn request<'s>(&self, cx: &mut Scope<'s, '_>, source: Gc<'s, Window>, request: DownloadRequest);
}

thread_local! {
    static HOST: RefCell<Option<Weak<dyn DownloadHost>>> = const { RefCell::new(None) };
    /// [`SANDBOXED`] страница уже получила: Chrome пишет его раз на страницу со всеми кадрами.
    static WARNED: Cell<bool> = const { Cell::new(false) };
}

/// Хозяин загрузок страницы потока (как [`crate::set_dialog_host`]); `dom` держит слабо. `None` — снять.
pub fn set_download_host(host: Option<&Rc<dyn DownloadHost>>) {
    HOST.with_borrow_mut(|h| *h = host.map(Rc::downgrade));
    WARNED.set(false);
}

/// Blink `SecurityOrigin::CanReadContent` документа окна `w`: иначе атрибут `download` не действует и
/// щелчок — обычный переход. У непрозрачного происхождения читаемы только `data:` и свои `blob:`.
pub(crate) fn can_read_content<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, url: &Url) -> bool {
    if url.protocol() == "data" {
        return true;
    }
    let origin = w.origin_text(cx);
    if origin == "null" {
        return untra_web::download_body(&origin, url.as_str()).is_some();
    }
    address::url_origin(url) == origin
}

/// [`SANDBOXED`] через [`WARNING_DELAY`], если страница его ещё не получила. Документ ушёл раньше — задача
/// снята вместе с его контекстом.
fn warn_sandboxed(cx: &mut Scope<'_, '_>) {
    if WARNED.get() {
        return;
    }
    post_delayed_task(cx, TaskSource::DomManipulation, WARNING_DELAY, |_| {
        warn_sandboxed_download();
        Ok(())
    });
}

/// [`SANDBOXED`] сразу, если страница его ещё не получила. Счёт один со щелчком: в Chromium это один счётчик страницы
/// `kDownloadInSandbox` (`NavigationRequest::RecordDownloadUseCountersPrePolicyCheck`).
pub fn warn_sandboxed_download() {
    if !WARNED.replace(true) {
        crate::csp::browser_message(crate::ConsoleSource::Other, "warning", SANDBOXED.into());
    }
}

/// Песочница запрещает загрузку по навигации кадра элемента `owner` в окне `parent`, начатой документом окна `source`
/// (Blink `initiator_frame_has_download_sandbox_flag`, `FrameLoader::PendingEffectiveSandboxFlags`): флаги документа
/// `source`, атрибута `sandbox` сейчас и документа `parent`.
pub fn frame_downloads_sandboxed<'s>(cx: &mut Scope<'s, '_>, source: Gc<'s, Window>, owner: Gc<'s, Node>, parent: Gc<'s, Window>) -> bool {
    crate::frames::sandbox_of(cx, source).downloads || crate::frames::sandbox_flags(cx, owner, parent).downloads
}

/// Загрузка `url` по ссылке `el` документа окна `w`; `name` — атрибут `download`, `trusted` — щелчок
/// доверенный. Порядок — Blink: песочница, длина имени, `navigate`, активация, реферер, `blob:`.
pub(crate) fn start<'s>(
    cx: &mut Scope<'s, '_>,
    w: Gc<'s, Window>,
    el: Gc<'s, Node>,
    url: Url,
    name: String,
    referrer_policy: Option<&'static str>,
    trusted: bool,
) {
    if crate::frames::sandbox_of(cx, w).downloads {
        warn_sandboxed(cx);
        return;
    }
    // Единиц UTF-16 не больше, чем байт UTF-8.
    if name.len() > MAX_NAME {
        let given = name.encode_utf16().count();
        if given > MAX_NAME {
            let text = format!("Download attribute for anchor element is too long. Max: {MAX_NAME}, given: {given}");
            crate::top_navigation::console_error(crate::ConsoleSource::Rendering, text);
            return;
        }
    }
    let mut params = navigation::Params::new(url.clone(), EventType::CrossDocument, NavType::Push);
    params.user_initiated = trusted;
    params.download_request = Some(name.clone());
    if navigation::dispatch_navigate_from(cx, w, params, Some(el)) != Dispatch::Continue || w.is_closed(cx) {
        return;
    }
    let host = HOST.with_borrow(|h| h.as_ref().and_then(Weak::upgrade));
    let (Some(host), Some(boundary)) = (host, address::to_boundary(&url)) else {
        eprintln!("untra: downloads are not supported: {}", untra_url::without_userinfo(url.as_str()));
        return;
    };
    let blob = match url.protocol() {
        "blob" => untra_web::download_body(&w.origin_text(cx), url.as_str()),
        _ => None,
    };
    let request = DownloadRequest {
        url: boundary,
        suggested_name: Some(name).filter(|n| !n.is_empty()),
        referrer_policy: referrer_policy.or_else(|| w.referrer_policy()),
        user_activation: crate::user_activation::has_transient(cx, w),
        blob,
    };
    host.request(cx, w, request);
}
