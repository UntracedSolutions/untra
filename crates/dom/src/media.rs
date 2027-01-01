//! Медиа-элементы `audio` и `video` (Blink `HTMLMediaElement`): алгоритм загрузки (HTML «media
//! element load algorithm», `InvokeLoadAlgorithm`), выбор ресурса из атрибута `src`
//! (`SelectMediaResource`, `LoadSourceFromAttribute`, `LoadResource`), отложенная загрузка при
//! `preload=none` (`DeferLoad`), запрос ресурса через хозяина страницы и исход
//! (`MediaLoadingFailed`, `NoneSupported`, `ChangeNetworkStateFromLoadingToIdle`), события задачами
//! в порядке Blink (`async_event_queue_`) и задержка `load` документа (`SetShouldDelayLoadEvent`).
//!
//! Декодера нет (PLAN: воспроизведения нет): демуксер узнаёт контейнер по сигнатуре тела;
//! метаданных и `readyState` выше `HAVE_NOTHING` нет (SPEC, долги). Состояние — чистый автомат
//! [`MediaState`], его шаги возвращают [`Effects`]; клей ниже применяет их к элементу.

pub(crate) mod codecs;

use crate::Dom;
use crate::events::{self, Event, EventKind, Target};
use crate::media_source::{MediaSource, TimeRanges};
use crate::node::{self, Node, window_of};
use crate::subresources::{self, CrossOrigin, Fetch};
use crate::window::Window;
use std::cell::RefCell;
use untra_bindings::{CanPlayTypeResult, EventInit, HTMLMediaElementMethods, MediaErrorMethods};
use untra_js::event_loop::{TaskSource, post_task};
use untra_js::{
    Error, Fallible, Gc, GcCell, JsPromise, MemberVec, Root, Scope, Trace, TracedPromise, Wrappable, WrapperSlot,
};

// --- MediaError ---

/// `MediaError` (HTML «media error»): код и сообщение Blink.
#[derive(Trace)]
pub struct MediaError {
    wrapper: WrapperSlot,
    #[no_trace]
    code: u16,
    #[no_trace]
    message: String,
}

impl Wrappable for MediaError {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "MediaError"
    }
}

impl MediaErrorMethods<Dom> for MediaError {
    fn code<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> u16 {
        this.code
    }
    fn message<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.message.clone()
    }
}

/// `MEDIA_ERR_SRC_NOT_SUPPORTED`.
pub(crate) const ERR_SRC_NOT_SUPPORTED: u16 = 4;

// --- автомат ---

/// `HTMLMediaElement::NetworkState` (значения IDL).
pub(crate) const NETWORK_EMPTY: u16 = 0;
pub(crate) const NETWORK_IDLE: u16 = 1;
pub(crate) const NETWORK_LOADING: u16 = 2;
pub(crate) const NETWORK_NO_SOURCE: u16 = 3;

/// `HTMLMediaElement::ReadyState`: `HAVE_METADATA` (без декодера не достигается).
const HAVE_METADATA: u16 = 1;
/// `HTMLMediaElement::ReadyState`: `HAVE_CURRENT_DATA`.
const HAVE_CURRENT_DATA: u16 = 2;

/// Blink `LoadState`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum LoadState {
    #[default]
    WaitingForSource,
    LoadingFromSrcAttr,
}

/// Blink `DeferredLoadState`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Deferred {
    #[default]
    Off,
    WaitingForStopDelayingLoadEventTask,
    WaitingForTrigger,
    ExecuteOnStopDelayingLoadEventTask,
}

/// Состояние ошибки `WebMediaPlayer::NetworkState`, с которым игрок сообщает о сбое.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Failure {
    Format,
    Network,
}

/// Игрок (Blink `web_media_player_`): создан `StartPlayerLoad`, живёт до следующей загрузки.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Player {
    /// Blink `WouldTaintOrigin`: ответ непрозрачный или заблокирован ORB.
    tainted: bool,
    /// Ждёт ответа сети.
    fetching: bool,
}

/// Режим выбора ресурса (Blink `SelectMediaResource`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    /// Атрибут `src`: значение и URL, разобранный относительно документа (`None` — не разобрался).
    Attribute { empty: bool, url: Option<String> },
    /// Дочерние `source` (выбор из них — долг).
    Children,
    Nothing,
}

/// Исход ответа ресурса для игрока.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fetched {
    /// Источник данных не открылся (ошибка сети, статус, блок ORB):
    /// `DataSourceInitialized(false)`.
    SourceFailed { tainted: bool },
    /// Тело не открыл демуксер (`DEMUXER_ERROR_COULD_NOT_OPEN`).
    DemuxerFailed { tainted: bool },
    /// Контейнер открыт; `progress` — данные пришли.
    Opened { tainted: bool, progress: bool },
}

/// Отложенное действие автомата.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Timer {
    /// Blink `load_timer_` → `LoadTimerFired`.
    Load,
    /// Blink `deferred_load_timer_` → `DeferredLoadTimerFired`.
    Deferred,
}

/// Причина отклонения промисов `play()` (Blink `PlayPromiseError`, `GetPlayErrorMessage`,
/// `RejectPlayPromises`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Rejection {
    /// `NoneSupported` (`kNotSupported`).
    NoSupportedSource,
    /// `pause()` (`kPaused_PauseCalled`).
    PauseCalled,
    /// Новая загрузка (`InvokeLoadAlgorithm`).
    NewLoad,
    /// Политика автозапуска (`AutoplayPolicy::GetPlayErrorMessage`, `kErrorAutoplayFuncUnified`).
    NotAllowed,
    /// `play()` после `MEDIA_ERR_SRC_NOT_SUPPORTED`.
    NotSupported,
}

impl Rejection {
    /// Имя `DOMException` и сообщение Blink.
    pub(crate) fn exception(self) -> (&'static str, &'static str) {
        match self {
            Rejection::NoSupportedSource => {
                ("NotSupportedError", "Failed to load because no supported source was found.")
            }
            Rejection::PauseCalled => {
                ("AbortError", "The play() request was interrupted by a call to pause(). https://goo.gl/LdLk22")
            }
            Rejection::NewLoad => {
                ("AbortError", "The play() request was interrupted by a new load request. https://goo.gl/LdLk22")
            }
            Rejection::NotAllowed => (
                "NotAllowedError",
                "play() failed because the user didn't interact with the document first. https://goo.gl/xX8pDD",
            ),
            Rejection::NotSupported => ("NotSupportedError", "The element has no supported sources."),
        }
    }
}

/// Что делать с ждущими промисами `play()`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reject {
    /// Blink `RejectPlayPromises`: сразу.
    Now(Rejection),
    /// Blink `ScheduleRejectPlayPromises`: задачей.
    Later(Rejection),
}

/// Что шаг автомата требует от элемента.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Effects {
    /// События по порядку (Blink `ScheduleNamedEvent`).
    pub(crate) events: Vec<&'static str>,
    /// `Some(x)` — `SetError(x)`: код и сообщение.
    pub(crate) error: Option<Option<(u16, String)>>,
    pub(crate) timers: Vec<Timer>,
    /// Запрос ресурса `current_src` игроком.
    pub(crate) fetch: bool,
    /// Промисы `play()`.
    pub(crate) reject: Option<Reject>,
    /// Blink `CloseMediaSource`: закрыть подключённый `MediaSource` перед событием с этим номером.
    pub(crate) close_at: Option<usize>,
}

/// Воспроизведение (Blink `paused_`, `muted_`, `volume_`, `default_playback_start_position_`).
#[derive(Clone, Debug, PartialEq)]
struct Playback {
    /// `!paused_`.
    playing: bool,
    muted: bool,
    volume: f64,
    default_start: f64,
}

impl Default for Playback {
    fn default() -> Self {
        Playback { playing: false, muted: false, volume: 1.0, default_start: 0.0 }
    }
}

/// Политика автозапуска для шага автомата (Blink `AutoplayPolicy`, тип
/// `kDocumentUserActivationRequired`, как у Chrome для настольных ОС).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Autoplay {
    /// `IsLockedPendingUserGesture`: документу нельзя играть со звуком (нет липкой активации).
    pub(crate) locked: bool,
    /// `HasTransientUserActivation`.
    pub(crate) transient: bool,
    /// Элемент — `video`.
    pub(crate) video: bool,
}

/// Состояние медиа-элемента (`NodeRare::media`).
#[derive(Clone, Debug, Default)]
pub(crate) struct MediaState {
    network: u16,
    network_max: u16,
    ready: u16,
    load_state: LoadState,
    deferred: Deferred,
    /// Blink `current_src_`.
    current_src: String,
    /// Номер запуска алгоритма загрузки: задачи прежних запусков отменены
    /// (`CancelPendingEventsAndCallbacks`, `load_timer_.Stop`).
    generation: u32,
    /// Ждёт ли `load_timer_`.
    load_pending: bool,
    player: Option<Player>,
    /// Blink `should_delay_load_event_`.
    delay: bool,
    /// Blink `ignore_preload_none_`.
    ignore_preload_none: bool,
    playback: Playback,
    /// `error_` с кодом `MEDIA_ERR_SRC_NOT_SUPPORTED`.
    src_error: bool,
    /// Blink `duration_` (`None` — NaN): без декодера её задаёт только `MediaSource`.
    duration: Option<f64>,
}

impl MediaState {
    fn set_network(&mut self, state: u16) {
        self.network = state;
        self.network_max = self.network_max.max(state);
    }

    /// Blink `MediaShouldBeOpaque`.
    fn should_be_opaque(&self) -> bool {
        self.player.is_some_and(|p| p.tainted) && self.ready < HAVE_METADATA && self.network_max >= NETWORK_LOADING
    }

    /// Blink `currentTime` (без метаданных — `default_playback_start_position_` или 0).
    fn current_time(&self) -> f64 {
        self.playback.default_start
    }

    /// Blink `InvokeLoadAlgorithm` → `InvokeResourceSelectionAlgorithm` (задачу отклонения
    /// промисов `play()` клей исполняет до шага).
    pub(crate) fn invoke_load(&mut self, fx: &mut Effects) {
        let old_position = self.current_time();
        self.generation = self.generation.wrapping_add(1);
        self.load_pending = false;
        self.deferred = Deferred::Off;
        self.load_state = LoadState::WaitingForSource;
        if matches!(self.network, NETWORK_LOADING | NETWORK_IDLE) {
            fx.events.push("abort");
        }
        // `ResetMediaPlayerAndMediaSource`.
        fx.close_at = Some(fx.events.len());
        self.player = None;
        if self.network != NETWORK_EMPTY {
            fx.events.push("emptied");
            self.set_network(NETWORK_EMPTY);
            self.ready = 0;
            self.network_max = NETWORK_EMPTY;
            if std::mem::take(&mut self.playback.playing) {
                fx.reject = Some(Reject::Now(Rejection::NewLoad));
            }
            if old_position != 0.0 {
                fx.events.push("timeupdate");
            }
        }
        fx.error = Some(None);
        self.src_error = false;
        self.resource_selection(fx);
    }

    /// Blink `InvokeResourceSelectionAlgorithm`.
    fn resource_selection(&mut self, fx: &mut Effects) {
        self.set_network(NETWORK_NO_SOURCE);
        self.duration = None;
        self.delay = true;
        self.load_pending = true;
        fx.timers.push(Timer::Load);
    }

    /// Blink `LoadTimerFired` → `SelectMediaResource`. `has_window` — у документа есть кадр,
    /// `preload_none` — действующий `preload` равен `none` (`EffectivePreloadType`).
    pub(crate) fn select(&mut self, mode: Mode, has_window: bool, preload_none: bool, fx: &mut Effects) {
        if !std::mem::take(&mut self.load_pending) {
            return;
        }
        let (empty, url) = match mode {
            Mode::Nothing => {
                self.load_state = LoadState::WaitingForSource;
                self.delay = false;
                if self.player.is_none() {
                    self.set_network(NETWORK_EMPTY);
                }
                return;
            }
            Mode::Children => {
                // `LoadNextSourceChild` без выбора `source` (долг): как «подходящего нет».
                self.set_network(NETWORK_LOADING);
                fx.events.push("loadstart");
                self.wait_for_source_change();
                return;
            }
            Mode::Attribute { empty, url } => (empty, url),
        };
        self.set_network(NETWORK_LOADING);
        fx.events.push("loadstart");
        // `LoadSourceFromAttribute`.
        self.load_state = LoadState::LoadingFromSrcAttr;
        if empty {
            return self.loading_failed(Failure::Format, "MEDIA_ELEMENT_ERROR: Empty src attribute", fx);
        }
        let Some(url) = url else {
            return self.loading_failed(Failure::Format, "MEDIA_ELEMENT_ERROR: Media load rejected by URL safety check", fx);
        };
        // `LoadResource`.
        if !has_window {
            return self.loading_failed(
                Failure::Format,
                "MEDIA_ELEMENT_ERROR: Resource load failure: document has no frame",
                fx,
            );
        }
        self.set_network(NETWORK_LOADING);
        let blob = url.starts_with("blob:");
        self.current_src = url;
        if !blob && preload_none {
            // `DeferLoad`.
            self.loading_to_idle(false, fx);
            fx.timers.push(Timer::Deferred);
            self.deferred = Deferred::WaitingForStopDelayingLoadEventTask;
        } else {
            self.start_player(fx);
        }
    }

    /// Blink `StartPlayerLoad`.
    fn start_player(&mut self, fx: &mut Effects) {
        self.player = Some(Player { tainted: false, fetching: true });
        fx.fetch = true;
    }

    /// Blink `DeferredLoadTimerFired`.
    pub(crate) fn deferred_timer(&mut self, fx: &mut Effects) {
        match self.deferred {
            Deferred::WaitingForStopDelayingLoadEventTask => {
                self.delay = false;
                self.deferred = Deferred::WaitingForTrigger;
            }
            Deferred::ExecuteOnStopDelayingLoadEventTask => {
                self.delay = false;
                self.execute_deferred(fx);
            }
            Deferred::Off | Deferred::WaitingForTrigger => {}
        }
    }

    /// Blink `SetPlayerPreload` → `StartDeferredLoad`: `preload` больше не `none`.
    pub(crate) fn preload_changed(&mut self, preload_none: bool, fx: &mut Effects) {
        if preload_none {
            return;
        }
        match self.deferred {
            Deferred::WaitingForTrigger => self.execute_deferred(fx),
            Deferred::WaitingForStopDelayingLoadEventTask => {
                self.deferred = Deferred::ExecuteOnStopDelayingLoadEventTask;
            }
            Deferred::Off | Deferred::ExecuteOnStopDelayingLoadEventTask => {}
        }
    }

    /// Blink `ExecuteDeferredLoad`.
    fn execute_deferred(&mut self, fx: &mut Effects) {
        self.deferred = Deferred::Off;
        self.delay = true;
        self.set_network(NETWORK_LOADING);
        self.start_player(fx);
    }

    /// Ответ ресурса пришёл игроку текущей загрузки.
    pub(crate) fn fetched(&mut self, outcome: Fetched, fx: &mut Effects) {
        let Some(p) = self.player.as_mut().filter(|p| p.fetching) else { return };
        p.fetching = false;
        match outcome {
            Fetched::SourceFailed { tainted } => {
                p.tainted = tainted;
                // `DataSourceInitialized(false)`: журнал игрока пуст.
                self.loading_failed(Failure::Format, "", fx);
            }
            Fetched::DemuxerFailed { tainted } => {
                p.tainted = tainted;
                self.loading_failed(Failure::Format, "DEMUXER_ERROR_COULD_NOT_OPEN: FFmpegDemuxer: open context failed", fx);
            }
            Fetched::Opened { tainted, progress } => {
                p.tainted = tainted;
                // Метаданных без декодера нет (долг): загрузка кончилась —
                // `kNetworkStateLoaded`; `load` документа больше не ждёт.
                self.loading_to_idle(progress, fx);
                self.delay = false;
            }
        }
    }

    /// Ответа нет и не будет (хозяин медиа не грузит): как при медленной сети — `NETWORK_LOADING`
    /// без событий, `load` окна больше не ждёт.
    pub(crate) fn stalled(&mut self) {
        if self.player.is_some_and(|p| p.fetching) {
            self.delay = false;
        }
    }

    /// Blink `ChangeNetworkStateFromLoadingToIdle` (таймер `progress` не нужен: начало тела приходит
    /// одним ответом, дальше загрузка приостановлена).
    fn loading_to_idle(&mut self, progress: bool, fx: &mut Effects) {
        if self.should_be_opaque() {
            return;
        }
        if progress && self.player.is_some() {
            fx.events.push("progress");
        }
        fx.events.push("suspend");
        self.set_network(NETWORK_IDLE);
    }

    /// Blink `WaitForSourceChange`.
    fn wait_for_source_change(&mut self) {
        self.load_state = LoadState::WaitingForSource;
        self.set_network(NETWORK_NO_SOURCE);
        self.delay = false;
    }

    /// Blink `MediaLoadingFailed` (без метаданных и без `source`).
    fn loading_failed(&mut self, error: Failure, message: &str, fx: &mut Effects) {
        let opaque = self.should_be_opaque();
        let error = if opaque { Failure::Network } else { error };
        let message = if opaque { "" } else { message };
        if self.load_state == LoadState::LoadingFromSrcAttr {
            let message = if !message.is_empty() {
                message.to_owned()
            } else if error == Failure::Format {
                "MEDIA_ELEMENT_ERROR: Format error".to_owned()
            } else {
                "MEDIA_ELEMENT_ERROR: Network error".to_owned()
            };
            self.none_supported(&message, fx);
        }
    }

    /// Blink `NoneSupported`.
    fn none_supported(&mut self, message: &str, fx: &mut Effects) {
        self.load_state = LoadState::WaitingForSource;
        let message = if self.should_be_opaque() { String::new() } else { message.to_owned() };
        fx.error = Some(Some((ERR_SRC_NOT_SUPPORTED, message)));
        self.src_error = true;
        self.set_network(NETWORK_NO_SOURCE);
        fx.events.push("error");
        fx.reject = Some(Reject::Later(Rejection::NoSupportedSource));
        fx.close_at = Some(fx.events.len());
        self.delay = false;
    }

    /// Источник не подключён (Blink `LoadResource`, ветка `attempt_load = false`).
    fn attach_failed(&mut self, message: &str, fx: &mut Effects) {
        self.player = None;
        self.loading_failed(Failure::Format, message, fx);
    }

    /// Blink `HTMLMediaElement::ContextDestroyed`: длительность и адрес остаются.
    fn context_destroyed(&mut self, fx: &mut Effects) {
        self.generation = self.generation.wrapping_add(1);
        self.load_pending = false;
        self.deferred = Deferred::Off;
        self.player = None;
        self.ready = 0;
        self.set_network(NETWORK_EMPTY);
        self.delay = false;
        self.playback.playing = false;
        fx.close_at = Some(0);
    }

    /// Подключён `MediaSource`: ответа сети игрок не ждёт.
    fn attached(&mut self) {
        if let Some(p) = &mut self.player {
            p.fetching = false;
        }
    }

    /// Blink `DurationChanged(duration, false)`: NaN не равен и самому себе.
    fn duration_changed(&mut self, duration: f64, fx: &mut Effects) {
        if self.duration.is_none_or(|d| d != duration) {
            self.duration = Some(duration);
            fx.events.push("durationchange");
        }
    }

    /// Blink `paused`.
    pub(crate) fn paused(&self) -> bool {
        !self.playback.playing
    }

    /// Blink `Play` (`AutoplayPolicy::RequestPlay`): `Some` — отклонить промис вызова.
    pub(crate) fn play(&mut self, policy: Autoplay, fx: &mut Effects) -> Option<Rejection> {
        if !policy.transient && self.gesture_needed(policy) {
            if self.playback.playing {
                self.play_internal(fx);
                return None;
            }
            return Some(Rejection::NotAllowed);
        }
        if self.src_error {
            return Some(Rejection::NotSupported);
        }
        self.play_internal(fx);
        None
    }

    /// Blink `AutoplayPolicy::IsGestureNeededForPlayback`: документ заперт, и элемент не может
    /// играть без звука (`IsEligibleForAutoplayMuted`: `video` с нулевой громкостью).
    fn gesture_needed(&self, policy: Autoplay) -> bool {
        policy.locked && !(policy.video && self.effective_volume() == 0.0)
    }

    /// Blink `EffectiveMediaVolume`.
    fn effective_volume(&self) -> f64 {
        if self.playback.muted { 0.0 } else { self.playback.volume }
    }

    /// Blink `PlayInternal` (без метаданных: `waiting`, промисы ждут).
    fn play_internal(&mut self, fx: &mut Effects) {
        if self.network == NETWORK_EMPTY {
            self.resource_selection(fx);
        }
        if !self.playback.playing {
            self.playback.playing = true;
            fx.events.push("play");
            if self.ready <= HAVE_CURRENT_DATA {
                fx.events.push("waiting");
            }
        }
        // `SetIgnorePreloadNone` → `SetPlayerPreload`.
        self.ignore_preload_none = true;
        self.preload_changed(false, fx);
    }

    /// Blink `pause` → `PauseInternal(kPauseCalled)`.
    pub(crate) fn pause(&mut self, fx: &mut Effects) {
        if self.network == NETWORK_EMPTY {
            self.resource_selection(fx);
        }
        if std::mem::take(&mut self.playback.playing) {
            fx.events.push("timeupdate");
            fx.events.push("pause");
            fx.reject = Some(Reject::Later(Rejection::PauseCalled));
        }
    }

    /// Blink `setMuted`.
    pub(crate) fn set_muted(&mut self, muted: bool, policy: Autoplay, fx: &mut Effects) {
        let was = self.playback.muted;
        self.playback.muted = muted;
        if was != muted {
            fx.events.push("volumechange");
            self.unmuted(policy, fx);
        }
    }

    /// Blink `setVolume` (значение уже проверено).
    pub(crate) fn set_volume(&mut self, volume: f64, policy: Autoplay, fx: &mut Effects) {
        if self.playback.volume != volume {
            self.playback.volume = volume;
            fx.events.push("volumechange");
            self.unmuted(policy, fx);
        }
    }

    /// Blink: `EffectiveMediaVolume() && !RequestAutoplayUnmute()` → `pause()`; звук включён у
    /// элемента, который играл без звука по политике (`IsAutoplayingMutedInternal(true)`), а
    /// жеста всё ещё нет.
    fn unmuted(&mut self, policy: Autoplay, fx: &mut Effects) {
        if self.effective_volume() != 0.0 && self.playback.playing && policy.video && policy.locked {
            self.pause(fx);
        }
    }

    /// Blink `setCurrentTime` при `HAVE_NOTHING`.
    pub(crate) fn set_current_time(&mut self, t: f64) {
        self.playback.default_start = t;
    }
}

/// Исход ответа ресурса (Blink `ResourceMultiBufferDataProvider`, `UrlData`, демуксер):
/// непрозрачный ответ, который не пропускает ORB (`web::orb`), — ошибка сети
/// (`ERR_BLOCKED_BY_ORB`, ответ помечен непрозрачным); статус не 200/206 — сбой источника
/// (416 у прозрачного — конец файла, пустое тело); тело — демуксеру.
pub(crate) fn classify(response: Option<&MediaResponse>) -> Fetched {
    let Some(r) = response else { return Fetched::SourceFailed { tainted: false } };
    let tainted = r.opaque;
    if tainted && !untra_web::orb::allows(r.status, &r.headers, &r.body) {
        return Fetched::SourceFailed { tainted: true };
    }
    let body: &[u8] = match r.status {
        200 | 206 => &r.body,
        416 if !tainted => &[],
        _ => return Fetched::SourceFailed { tainted },
    };
    if !demuxable(body) {
        return Fetched::DemuxerFailed { tainted };
    }
    Fetched::Opened { tainted, progress: !body.is_empty() }
}

/// Контейнер, который открывает демуксер Chrome 157 (FFmpeg: MP4/MOV, Matroska/WebM, Ogg, WAV,
/// FLAC, MP3, AAC ADTS), — по сигнатуре начала тела.
pub(crate) fn demuxable(b: &[u8]) -> bool {
    b.get(4..8).is_some_and(|t| matches!(t, b"ftyp" | b"moov" | b"mdat" | b"free" | b"skip" | b"wide"))
        || b.starts_with(b"\x1a\x45\xdf\xa3")
        || b.starts_with(b"OggS")
        || (b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WAVE"))
        || b.starts_with(b"fLaC")
        || b.starts_with(b"ID3")
        || (b.len() >= 2 && b[0] == 0xff && b[1] & 0xe0 == 0xe0 && b[1] & 0x06 != 0)
        || (b.len() >= 2 && b[0] == 0xff && b[1] & 0xf6 == 0xf0)
}

// --- граница с хозяином страницы ---

/// Ответ ресурса медиа-элемента (не ошибка сети): статус, заголовки как пришли, тело (хватает
/// начала: ORB и сигнатура контейнера смотрят первые байты) и непрозрачность (Fetch «response
/// tainting» `opaque`). ORB применяет документ.
#[derive(Clone, Debug, Default)]
pub struct MediaResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub opaque: bool,
}

/// Ручка загрузки ресурса медиа-элемента: исход — [`media_done`] (на потоке страницы).
pub struct MediaLoad {
    el: Root<Node>,
    generation: u32,
}

/// Загрузка ресурса медиа-элемента завершена (`None` — ошибка сети). Ответ устаревшей загрузки
/// (элемент начал новую) отбрасывается.
pub fn media_done<'s>(cx: &mut Scope<'s, '_>, load: MediaLoad, response: Option<MediaResponse>) {
    let el = load.el.get(cx);
    let Some(rare) = el.rare(cx) else { return };
    if rare.media.get(cx).generation != load.generation {
        return;
    }
    let outcome = classify(response.as_ref());
    step(cx, el, |s, fx| s.fetched(outcome, fx));
}

/// Хозяин медиа не грузит: ответа не будет, элемент остаётся в `NETWORK_LOADING` без `error`
/// (сразу ошибка на любой адрес отличала бы страницу от Chrome), задержка `load` окна снята.
pub(crate) fn stall<'s>(cx: &mut Scope<'s, '_>, load: MediaLoad) {
    let el = load.el.get(cx);
    if el.rare(cx).is_some_and(|r| r.media.get(cx).generation == load.generation) {
        step(cx, el, |s, _| s.stalled());
    }
}

/// Ошибка сети задачей `Networking` (хозяина нет).
pub(crate) fn fail_later<'s>(cx: &mut Scope<'s, '_>, load: MediaLoad) {
    post_task(cx, TaskSource::Networking, move |cx| {
        media_done(cx, load, None);
        Ok(())
    });
}

// --- клей ---

thread_local! {
    /// Элементы, задерживающие `load` окон (Blink `IncrementLoadEventDelayCount`).
    static DELAYING: RefCell<Vec<(Root<Window>, Root<Node>)>> = const { RefCell::new(Vec::new()) };
}

/// Новая страница потока.
pub(crate) fn reset() {
    drop(DELAYING.take());
    crate::media_source::reset();
}

/// HTML-элемент `audio` или `video`.
pub(crate) fn is_media(el: &Node) -> bool {
    el.is_html_element("audio") || el.is_html_element("video")
}

/// Окно документа узла.
pub(crate) fn window<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Gc<'s, Window>> {
    let doc = node::doc_of(cx, el)?;
    window_of(cx, doc)
}

/// Задерживают ли медиа-элементы `load` окна `w`.
pub(crate) fn delaying<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> bool {
    let list = DELAYING.take();
    let mut live = Vec::with_capacity(list.len());
    let mut found = false;
    for (win, el) in list {
        let n = el.get(cx);
        if !n.rare(cx).is_some_and(|r| r.media.get(cx).delay) {
            continue;
        }
        found |= Gc::ptr_eq(win.get(cx), w);
        live.push((win, el));
    }
    DELAYING.with_borrow_mut(|v| v.extend(live));
    found
}

/// Шаг автомата элемента `el` и применение его действий.
fn step<'s, R>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, f: impl FnOnce(&mut MediaState, &mut Effects) -> R) -> R {
    let rare = el.ensure_rare(cx);
    let mut fx = Effects::default();
    let (before, after, generation, out) = rare.media.with(cx, |s| {
        let before = s.delay;
        let out = f(s, &mut fx);
        (before, s.delay, s.generation, out)
    });
    if let Some(error) = fx.error.take() {
        let error = error.map(|(code, message)| Gc::new(cx, MediaError { wrapper: WrapperSlot::new(), code, message }));
        rare.media_error.set(cx, error);
    }
    let close_at = fx.close_at.take();
    let count = fx.events.len();
    for (i, name) in fx.events.drain(..).enumerate() {
        if close_at == Some(i) {
            close_source(cx, el);
        }
        schedule_event(cx, el, name, generation);
    }
    if close_at == Some(count) {
        close_source(cx, el);
    }
    match fx.reject {
        Some(Reject::Now(why)) => reject_now(cx, el, why),
        Some(Reject::Later(why)) => schedule_reject(cx, el, why),
        None => {}
    }
    for t in fx.timers.drain(..) {
        post_timer(cx, el, t, generation);
    }
    if before != after {
        delay_changed(cx, el, after);
    }
    if fx.fetch {
        start_fetch(cx, el, generation);
    }
    out
}

// --- `MediaSource` ---

/// Blink `CloseMediaSource`.
fn close_source<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    let Some(rare) = el.rare(cx) else { return };
    if let Some(source) = rare.media_source.get(cx) {
        rare.media_source.set(cx, None);
        MediaSource::close(source, cx);
    }
}

/// Подключён ли к элементу источник `source` в загрузке `generation`.
fn is_attached<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, source: Gc<'s, MediaSource>, generation: u32) -> bool {
    el.rare(cx).is_some_and(|r| {
        r.media.get(cx).generation == generation && r.media_source.get(cx).is_some_and(|s| Gc::ptr_eq(s, source))
    })
}

/// Blink `LoadResource` с `media_source_attachment_`: источник занят сразу (URL больше не
/// действует), открывается задачей — когда игрок создал демуксер.
fn attach_source<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, source: Gc<'s, MediaSource>, url: &url::Url, generation: u32) {
    let check = crate::csp::Check::url(crate::csp::Directive::MediaSrc, url);
    let allowed = subresources::active_window(cx, el).is_none_or(|(_, w)| crate::csp::allow_request(cx, w, &check, false));
    if !allowed {
        return step(cx, el, |s, fx| s.attach_failed("MEDIA_ELEMENT_ERROR: Media load rejected by URL safety check", fx));
    }
    if !MediaSource::attach(source, cx, el) {
        return step(cx, el, |s, fx| s.attach_failed("MEDIA_ELEMENT_ERROR: Unable to attach MediaSource", fx));
    }
    crate::media_source::revoke(url.as_str());
    el.ensure_rare(cx).media_source.set(cx, Some(source));
    step(cx, el, |s, _| s.attached());
    let (el, source) = (Root::new(el), Root::new(source));
    post_task(cx, TaskSource::DomManipulation, move |cx| {
        let (el, source) = (el.get(cx), source.get(cx));
        if is_attached(cx, el, source, generation) {
            MediaSource::open(source, cx);
            step(cx, el, |s, _| s.delay = false);
        }
        Ok(())
    });
}

/// Окно `w` уничтожено: его `load` никто не ждёт.
pub(crate) fn window_destroyed<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let mut all = DELAYING.take();
    all.retain(|(x, _)| !Gc::ptr_eq(x.get(cx), w));
    DELAYING.with_borrow_mut(|v| v.extend(all));
}

/// Окно элемента уничтожено.
pub(crate) fn context_destroyed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    step(cx, el, MediaState::context_destroyed);
}

/// Длительность источника сменилась (Blink `NotifyDurationChanged`).
pub(crate) fn source_duration<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, duration: f64) {
    step(cx, el, |s, fx| s.duration_changed(duration, fx));
}

/// `endOfStream` до инициализации демуксера: задачей — отказ загрузки.
pub(crate) fn source_ended_early<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, source: Gc<'s, MediaSource>) {
    const MESSAGE: &str = "PipelineStatus::DEMUXER_ERROR_COULD_NOT_OPEN: MediaSource endOfStream before demuxer \
        initialization completes (before HAVE_METADATA) is treated as an error. This may also occur as consequence of \
        other MediaSource errors before HAVE_METADATA.";
    let generation = el.ensure_rare(cx).media.get(cx).generation;
    let (el, source) = (Root::new(el), Root::new(source));
    post_task(cx, TaskSource::DomManipulation, move |cx| {
        let (el, source) = (el.get(cx), source.get(cx));
        if is_attached(cx, el, source, generation) {
            step(cx, el, |s, fx| s.loading_failed(Failure::Format, MESSAGE, fx));
        }
        Ok(())
    });
}

/// `HTMLMediaElement.error` не `null`.
pub(crate) fn has_error<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    el.rare(cx).is_some_and(|r| r.media_error.get(cx).is_some())
}

/// Blink `ExceptionMessages::FormatNumber`: за пределами ±1e20 — показательная запись с кратчайшей
/// мантиссой (1e21 → «1e+21», -1.5e20 → «-1.5e+20»), иначе `String::Number` (шесть значащих цифр:
/// 1.0000001 → «1»). Сверено с Chrome 157.
pub(crate) fn format_number(value: f64) -> String {
    if value.is_finite() && value.abs() > 1e20 {
        format!("{value:e}").replacen('e', "e+", 1)
    } else {
        crate::xpath::number_to_string(value)
    }
}

// --- промисы `play()` ---

/// Промис `play()`.
#[derive(Trace)]
pub(crate) struct PlayPromise {
    promise: TracedPromise,
}

/// Промисы `play()` элемента (`NodeRare::play_promises`).
#[derive(Trace)]
pub(crate) struct PlayPromises {
    /// Blink `play_promise_resolvers_`.
    pending: MemberVec<PlayPromise>,
    /// Blink `play_promise_reject_list_`.
    rejecting: MemberVec<PlayPromise>,
    /// Ждущая задача отклонения и её причина (`play_promise_reject_task_handle_`,
    /// `play_promise_error_code_`).
    #[no_trace]
    task: GcCell<Option<Rejection>>,
}

impl Default for PlayPromises {
    fn default() -> Self {
        PlayPromises { pending: MemberVec::new(), rejecting: MemberVec::new(), task: GcCell::new(None) }
    }
}

/// Переносит все промисы из `from` в конец `to`.
fn move_all<'s>(cx: &mut Scope<'s, '_>, from: &MemberVec<PlayPromise>, to: &MemberVec<PlayPromise>) {
    while let Some(p) = from.get(cx, 0) {
        from.remove(cx, 0);
        to.push(cx, p);
    }
}

/// Blink `RejectPlayPromisesInternal`: отклоняет список отклонения.
fn reject_list<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, why: Rejection) {
    let Some(rare) = el.rare(cx) else { return };
    let mut list = Vec::new();
    while let Some(p) = rare.play_promises.rejecting.get(cx, 0) {
        rare.play_promises.rejecting.remove(cx, 0);
        list.push(Root::new(p));
    }
    let (name, message) = why.exception();
    for p in list {
        let Some(promise) = p.get(cx).promise.get(cx) else { continue };
        let reason = Error::Dom { name, message: message.to_owned() };
        let reason = reason.into_value(cx).unwrap_or_else(|| untra_js::JsValue::undefined(cx));
        let _ = promise.reject(cx, reason);
    }
}

/// Blink `RejectPlayPromises`: ждущие промисы — сразу.
fn reject_now<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, why: Rejection) {
    let rare = el.ensure_rare(cx);
    move_all(cx, &rare.play_promises.pending, &rare.play_promises.rejecting);
    reject_list(cx, el, why);
}

/// Blink `ScheduleRejectPlayPromises`: ждущие промисы — в список отклонения; задача одна на
/// список, причина — первой постановки.
fn schedule_reject<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, why: Rejection) {
    let rare = el.ensure_rare(cx);
    if rare.play_promises.pending.is_empty(cx) {
        return;
    }
    move_all(cx, &rare.play_promises.pending, &rare.play_promises.rejecting);
    if rare.play_promises.task.get(cx).is_some() {
        return;
    }
    rare.play_promises.task.set(cx, Some(why));
    let el = Root::new(el);
    post_task(cx, TaskSource::DomManipulation, move |cx| {
        let el = el.get(cx);
        if let Some(why) = el.rare(cx).and_then(|r| r.play_promises.task.with(cx, Option::take)) {
            reject_list(cx, el, why);
        }
        Ok(())
    });
}

/// Blink `InvokeLoadAlgorithm`: ждущая задача отклонения отменена и исполнена сразу.
fn flush_scheduled_reject<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    if let Some(why) = el.rare(cx).and_then(|r| r.play_promises.task.with(cx, Option::take)) {
        reject_list(cx, el, why);
    }
}

/// Политика автозапуска элемента (Blink `AutoplayPolicy`).
fn autoplay<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Autoplay {
    let video = el.is_html_element("video");
    let Some(w) = window(cx, el) else { return Autoplay { locked: true, transient: false, video } };
    Autoplay { locked: !allowed_to_play(cx, w), transient: crate::user_activation::has_transient(cx, w), video }
}

/// Blink `AutoplayPolicy::IsDocumentAllowedToPlay`: липкая активация кадра или предка, пока
/// возможность `autoplay` включена (по умолчанию `'self'`: кадр того же происхождения, что и
/// родитель, — атрибут `allow` и заголовок не учтены, долг).
fn allowed_to_play<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> bool {
    let mut enabled = true;
    let mut cur = Some(w);
    while let Some(f) = cur {
        let parent = f.parent_window(cx);
        if let Some(p) = parent
            && !f.same_origin(cx, &p)
        {
            enabled = false;
        }
        cur = parent;
    }
    let mut cur = Some(w);
    while let Some(f) = cur {
        if crate::user_activation::has_sticky(f) {
            return true;
        }
        if !enabled {
            return false;
        }
        cur = f.parent_window(cx);
    }
    false
}

/// Blink `SetShouldDelayLoadEvent`: события в очереди держат `load` окна сами
/// (`posted_subresource_events`), снятие задержки — проверка конца загрузки окна.
fn delay_changed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, delay: bool) {
    let Some(w) = window(cx, el) else { return };
    if delay {
        let entry = (Root::new(w), Root::new(el));
        DELAYING.with_borrow_mut(|v| v.push(entry));
    } else {
        crate::frames::settle(cx, w);
    }
}

/// Blink `ScheduleNamedEvent`: `Event` (отменяемое, не всплывает) задачей; событие прежнего
/// запуска загрузки не приходит. До неё `load` окна задержан.
fn schedule_event<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, name: &'static str, generation: u32) {
    let w = window(cx, el);
    if let Some(w) = w {
        let c = w.posted_subresource_events();
        c.set(c.get() + 1);
    }
    let (el, w) = (Root::new(el), w.map(Root::new));
    post_task(cx, TaskSource::DomManipulation, move |cx| {
        let el = el.get(cx);
        let w = w.map(|w| w.get(cx));
        if let Some(w) = w {
            let c = w.posted_subresource_events();
            c.set(c.get().saturating_sub(1));
        }
        if el.rare(cx).is_some_and(|r| r.media.get(cx).generation == generation) {
            let init = EventInit { bubbles: false, cancelable: true, composed: false };
            let event = Event::new(cx, EventKind::Event, name.to_owned(), &init, true);
            events::dispatch(cx, Target::Node(el), event, None);
        }
        if let Some(w) = w {
            crate::frames::settle(cx, w);
        }
        Ok(())
    });
}

/// Таймер автомата задачей (Blink `TaskRunnerTimer` с нулевой задержкой).
fn post_timer<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, timer: Timer, generation: u32) {
    let el = Root::new(el);
    post_task(cx, TaskSource::DomManipulation, move |cx| {
        let el = el.get(cx);
        if el.rare(cx).is_none_or(|r| r.media.get(cx).generation != generation) {
            return Ok(());
        }
        match timer {
            Timer::Load => select(cx, el),
            Timer::Deferred => step(cx, el, |s, fx| s.deferred_timer(fx)),
        }
        Ok(())
    });
}

/// Blink `SelectMediaResource`: режим по атрибуту `src` и детям.
fn select<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    let mode = match el.attribute(cx, "src") {
        Some(src) => {
            let url = if src.is_empty() {
                None
            } else {
                node::encoding_parse_url(cx, el, &src).ok().map(|u| u.as_str().to_owned())
            };
            Mode::Attribute { empty: src.is_empty(), url }
        }
        None => {
            let mut child = el.first_child(cx);
            let mut found = false;
            while let Some(c) = child {
                if c.is_html_element("source") {
                    found = true;
                    break;
                }
                child = c.next_sibling(cx);
            }
            if found { Mode::Children } else { Mode::Nothing }
        }
    };
    let has_window = window(cx, el).is_some();
    let none = preload_none(cx, el);
    step(cx, el, |s, fx| s.select(mode, has_window, none, fx));
}

/// Действующий `preload` — `none` (Blink `EffectivePreloadType`; `autoplay` с политикой — долг).
fn preload_none<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    let none = el.attribute(cx, "preload").is_some_and(|p| p.eq_ignore_ascii_case("none"));
    none && !el.rare(cx).is_some_and(|r| r.media.get(cx).ignore_preload_none)
}

/// Blink `StartPlayerLoad`: ресурс `current_src` — `data:` разбирается без сети, остальное —
/// хозяину страницы (назначение `audio` или `video`, режим по `crossorigin`).
fn start_fetch<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, generation: u32) {
    let src = el.rare(cx).map(|r| r.media.get(cx).current_src).unwrap_or_default();
    let load = MediaLoad { el: Root::new(el), generation };
    let Ok(url) = url::Url::parse(&src) else { return fail_later(cx, load) };
    if let Some(source) = crate::media_source::lookup(cx, el, &src) {
        return attach_source(cx, el, source, &url, generation);
    }
    if url.scheme() == "data" {
        // CSP `media-src` — до разбора `data:` (`base_fetch_context.cc:280`).
        let check = crate::csp::Check::url(crate::csp::Directive::MediaSrc, &url);
        let allowed = subresources::active_window(cx, el).is_none_or(|(_, w)| crate::csp::allow_request(cx, w, &check, false));
        let response = subresources::data_url(&url).filter(|_| allowed).map(|(mime, body)| MediaResponse {
            status: 200,
            headers: vec![("Content-Type".into(), mime)],
            body,
            opaque: false,
        });
        post_task(cx, TaskSource::Networking, move |cx| {
            media_done(cx, load, response);
            Ok(())
        });
        return;
    }
    let Some(w) = window(cx, el) else { return fail_later(cx, load) };
    let cross_origin: Option<CrossOrigin> = subresources::cross_origin(el.attribute(cx, "crossorigin").as_deref());
    let video = el.is_html_element("video");
    match subresources::host() {
        Some(host) => {
            let initiator = if video { "video" } else { "audio" };
            let fetch = Fetch { url, cross_origin, referrer_policy: None, referrer: None, initiator, render_blocking: false, untimed: false };
            host.media(cx, w, fetch, video, load);
        }
        None => fail_later(cx, load),
    }
}

/// Blink `InvokeLoadAlgorithm`; `load()` — с `ignore_preload_none`.
fn invoke_load<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, ignore_preload_none: bool) {
    flush_scheduled_reject(cx, el);
    step(cx, el, |s, fx| {
        s.ignore_preload_none = ignore_preload_none;
        s.invoke_load(fx);
    });
}

/// «Attribute change steps» медиа-элемента (Blink `ParseAttribute`).
pub(crate) fn attr_changed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, local: &str) {
    match local {
        "src" if el.attribute(cx, "src").is_some() => invoke_load(cx, el, false),
        "preload" => {
            let none = preload_none(cx, el);
            step(cx, el, |s, fx| s.preload_changed(none, fx));
        }
        _ => {}
    }
}

/// Новый элемент от разборщика или `cloneNode` (Blink `ParseAttribute` с `kByParser`,
/// `CloneNonAttributePropertiesFrom`): атрибут `muted` включает `muted`.
pub(crate) fn created<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    if el.attribute(cx, "muted").is_some() {
        el.ensure_rare(cx).media.with(cx, |s| s.playback.muted = true);
    }
}

/// Медиа-элемент подключён к документу (Blink `InsertedInto`): `src` не пуст, загрузки не было.
pub(crate) fn inserted<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    let src = el.attribute(cx, "src").is_some_and(|s| !s.is_empty());
    if src && el.rare(cx).is_none_or(|r| r.media.get(cx).network == NETWORK_EMPTY) {
        invoke_load(cx, el, false);
    }
}

impl HTMLMediaElementMethods<Dom> for Node {
    fn text_tracks<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::text_track::TextTrackList> {
        crate::text_track::text_tracks(cx, this)
    }
    fn add_text_track<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        kind: untra_bindings::TextTrackKind,
        label: String,
        language: String,
    ) -> Fallible<Gc<'s, crate::text_track::TextTrack>> {
        Ok(crate::text_track::add_text_track(cx, this, kind, label, language))
    }
    fn controls_list<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::DomTokenList> {
        crate::DomTokenList::controls_list(cx, this)
    }
    fn error<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, MediaError>> {
        this.rare(cx).and_then(|r| r.media_error.get(cx))
    }
    fn current_src<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.rare(cx).map(|r| r.media.get(cx).current_src).unwrap_or_default()
    }
    fn network_state<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u16 {
        this.rare(cx).map_or(NETWORK_EMPTY, |r| r.media.get(cx).network)
    }
    fn ready_state<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u16 {
        this.rare(cx).map_or(0, |r| r.media.get(cx).ready)
    }
    fn load<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        invoke_load(cx, this, true);
    }
    fn can_play_type<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, ty: String) -> CanPlayTypeResult {
        let doc = node::doc_of(cx, this);
        let w = doc.and_then(|d| window_of(cx, d)).or_else(|| node::current_window(cx));
        let profile = w.and_then(|w| w.profile().cloned());
        let codecs = profile.as_deref().map_or(&[][..], |p| &p.media.codecs[..]);
        match codecs::can_play_type(codecs, &ty) {
            codecs::Support::No => CanPlayTypeResult::Empty,
            codecs::Support::Maybe => CanPlayTypeResult::Maybe,
            codecs::Support::Probably => CanPlayTypeResult::Probably,
        }
    }
    fn seeking<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        false
    }
    fn current_time<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        this.rare(cx).map_or(0.0, |r| r.media.get(cx).current_time())
    }
    fn set_current_time<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: f64) {
        this.ensure_rare(cx).media.with(cx, |s| s.set_current_time(value));
    }
    fn duration<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        this.rare(cx).and_then(|r| r.media.get(cx).duration).unwrap_or(f64::NAN)
    }
    fn buffered<'s>(_this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, TimeRanges> {
        TimeRanges::new(cx, None)
    }
    fn seekable<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, TimeRanges> {
        let source = this.rare(cx).and_then(|r| r.media_source.get(cx));
        let range = source.and_then(|s| MediaSource::seekable(s, cx));
        TimeRanges::new(cx, range)
    }
    fn played<'s>(_this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, TimeRanges> {
        TimeRanges::new(cx, None)
    }
    fn paused<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.rare(cx).is_none_or(|r| r.media.get(cx).paused())
    }
    fn ended<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        false
    }
    fn play<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        let promise = JsPromise::new(cx).ok_or(Error::Thrown)?;
        let policy = autoplay(cx, this);
        match step(cx, this, |s, fx| s.play(policy, fx)) {
            Some(why) => {
                let (name, message) = why.exception();
                let reason = Error::Dom { name, message: message.to_owned() };
                let reason = reason.into_value(cx).unwrap_or_else(|| untra_js::JsValue::undefined(cx));
                let _ = promise.reject(cx, reason);
            }
            None => {
                let p = Gc::new(cx, PlayPromise { promise: TracedPromise::empty() });
                p.promise.set(cx, Some(promise));
                this.ensure_rare(cx).play_promises.pending.push(cx, p);
            }
        }
        Ok(promise)
    }
    fn pause<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        step(cx, this, |s, fx| s.pause(fx));
    }
    fn volume<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        this.rare(cx).map_or(1.0, |r| r.media.get(cx).playback.volume)
    }
    fn set_volume<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: f64) -> Fallible<()> {
        let current = this.rare(cx).map_or(1.0, |r| r.media.get(cx).playback.volume);
        if current == value {
            return Ok(());
        }
        if !(0.0..=1.0).contains(&value) {
            let given = format_number(value);
            return Err(Error::Dom {
                name: "IndexSizeError",
                message: format!("The volume provided ({given}) is outside the range [0, 1]."),
            });
        }
        let policy = autoplay(cx, this);
        step(cx, this, |s, fx| s.set_volume(value, policy, fx));
        Ok(())
    }
    fn muted<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.rare(cx).is_some_and(|r| r.media.get(cx).playback.muted)
    }
    fn set_muted<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: bool) {
        let policy = autoplay(cx, this);
        step(cx, this, |s, fx| s.set_muted(value, policy, fx));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resp(status: u16, ty: &str, body: &[u8], opaque: bool) -> MediaResponse {
        MediaResponse { status, headers: vec![("Content-Type".into(), ty.into())], body: body.to_vec(), opaque }
    }

    const MP4: &[u8] = b"\0\0\0\x20ftypisom\0\0\x02\0isomiso2avc1mp41";

    /// Атрибут `src` с разобранным URL, окно есть, `preload` по умолчанию.
    fn started(s: &mut MediaState) -> Effects {
        let mut fx = Effects::default();
        s.invoke_load(&mut fx);
        assert_eq!((fx.events.clone(), fx.timers.clone()), (vec![], vec![Timer::Load]));
        assert_eq!((s.network, s.delay), (NETWORK_NO_SOURCE, true));
        let mut fx = Effects::default();
        s.select(Mode::Attribute { empty: false, url: Some("https://a.test/v.mp4".into()) }, true, false, &mut fx);
        fx
    }

    #[test]
    fn success_loadstart_then_idle() {
        let mut s = MediaState::default();
        let fx = started(&mut s);
        assert_eq!(fx.events, ["loadstart"]);
        assert!(fx.fetch);
        assert_eq!((s.network, s.current_src.as_str()), (NETWORK_LOADING, "https://a.test/v.mp4"));
        let mut fx = Effects::default();
        s.fetched(classify(Some(&resp(200, "video/mp4", MP4, false))), &mut fx);
        assert_eq!(fx.events, ["progress", "suspend"]);
        assert_eq!((s.network, s.ready, s.delay, fx.error), (NETWORK_IDLE, 0, false, None));
        // Повторный ответ того же игрока не применяется.
        let mut fx = Effects::default();
        s.fetched(classify(None), &mut fx);
        assert_eq!(fx, Effects::default());
    }

    #[test]
    fn stalled_without_host() {
        // Хозяин медиа не грузит: ни `error`, ни других событий, `NETWORK_LOADING`, `load` окна не ждёт.
        let mut s = MediaState::default();
        started(&mut s);
        s.stalled();
        assert_eq!((s.network, s.delay, s.ready), (NETWORK_LOADING, false, 0));
        // Ответ, если он всё же придёт, применяется.
        let mut fx = Effects::default();
        s.fetched(classify(Some(&resp(200, "video/mp4", MP4, false))), &mut fx);
        assert_eq!((fx.events, s.network), (vec!["progress", "suspend"], NETWORK_IDLE));
        // Без идущего запроса (`preload=none`) задержка не трогается.
        let mut s = MediaState::default();
        s.invoke_load(&mut Effects::default());
        s.select(Mode::Attribute { empty: false, url: Some("https://a.test/a.ogg".into()) }, true, true, &mut Effects::default());
        s.stalled();
        assert!(s.delay);
    }

    #[test]
    fn not_found_error() {
        let mut s = MediaState::default();
        started(&mut s);
        let mut fx = Effects::default();
        s.fetched(classify(Some(&resp(404, "text/html", b"<html>", false))), &mut fx);
        assert_eq!(fx.events, ["error"]);
        assert_eq!(fx.error, Some(Some((ERR_SRC_NOT_SUPPORTED, "MEDIA_ELEMENT_ERROR: Format error".into()))));
        assert_eq!((s.network, s.delay), (NETWORK_NO_SOURCE, false));
        // Непрозрачный 404: сообщение скрыто.
        let mut s = MediaState::default();
        started(&mut s);
        let mut fx = Effects::default();
        s.fetched(classify(Some(&resp(404, "video/mp4", b"", true))), &mut fx);
        assert_eq!((fx.events, fx.error), (vec!["error"], Some(Some((ERR_SRC_NOT_SUPPORTED, String::new())))));
    }

    #[test]
    fn orb_blocked_error() {
        assert_eq!(classify(Some(&resp(200, "application/json", b"{\"a\":1}", true))), Fetched::SourceFailed { tainted: true });
        // `text/plain` без `nosniff` ORB пропускает: тело не открыл демуксер.
        assert_eq!(classify(Some(&resp(200, "text/plain", b"hello", true))), Fetched::DemuxerFailed { tainted: true });
        // Тот же ответ прозрачным ORB не проверяет: тело не открыл демуксер.
        assert_eq!(classify(Some(&resp(200, "application/json", b"{\"a\":1}", false))), Fetched::DemuxerFailed { tainted: false });
        assert_eq!(classify(Some(&resp(200, "video/mp4", MP4, true))), Fetched::Opened { tainted: true, progress: true });
        let mut s = MediaState::default();
        started(&mut s);
        let mut fx = Effects::default();
        s.fetched(classify(Some(&resp(200, "application/json", b"{\"a\":1}", true))), &mut fx);
        assert_eq!(fx.events, ["error"]);
        assert_eq!(fx.error, Some(Some((ERR_SRC_NOT_SUPPORTED, String::new()))));
        assert_eq!(s.network, NETWORK_NO_SOURCE);
    }

    #[test]
    fn undecodable_body() {
        let mut s = MediaState::default();
        started(&mut s);
        let mut fx = Effects::default();
        s.fetched(classify(Some(&resp(200, "image/png", b"\x89PNG\r\n\x1a\n", false))), &mut fx);
        assert_eq!(
            fx.error,
            Some(Some((ERR_SRC_NOT_SUPPORTED, "DEMUXER_ERROR_COULD_NOT_OPEN: FFmpegDemuxer: open context failed".into())))
        );
        // Непрозрачный открытый ответ: ни `progress`, ни `suspend` (Blink `MediaShouldBeOpaque`).
        let mut s = MediaState::default();
        started(&mut s);
        let mut fx = Effects::default();
        s.fetched(classify(Some(&resp(200, "audio/ogg", b"OggS\0\x02", true))), &mut fx);
        assert_eq!((fx.events.len(), s.network, s.delay), (0, NETWORK_LOADING, false));
    }

    #[test]
    fn empty_and_invalid_src() {
        for (mode, msg) in [
            (Mode::Attribute { empty: true, url: None }, "MEDIA_ELEMENT_ERROR: Empty src attribute"),
            (Mode::Attribute { empty: false, url: None }, "MEDIA_ELEMENT_ERROR: Media load rejected by URL safety check"),
        ] {
            let mut s = MediaState::default();
            s.invoke_load(&mut Effects::default());
            let mut fx = Effects::default();
            s.select(mode, true, false, &mut fx);
            assert_eq!(fx.events, ["loadstart", "error"]);
            assert_eq!(fx.error, Some(Some((ERR_SRC_NOT_SUPPORTED, msg.into()))));
            assert!(!fx.fetch);
        }
        let mut s = MediaState::default();
        s.invoke_load(&mut Effects::default());
        let mut fx = Effects::default();
        s.select(Mode::Nothing, true, false, &mut fx);
        assert_eq!((fx.events.len(), s.network, s.delay), (0, NETWORK_EMPTY, false));
    }

    #[test]
    fn reload_aborts_and_empties() {
        let mut s = MediaState::default();
        started(&mut s);
        let generation = s.generation;
        let mut fx = Effects::default();
        s.invoke_load(&mut fx);
        assert_eq!(fx.events, ["abort", "emptied"]);
        assert_eq!(fx.error, Some(None));
        assert_ne!(s.generation, generation);
        // Ответ прежнего игрока не применяется.
        let mut fx = Effects::default();
        s.fetched(classify(None), &mut fx);
        assert_eq!(fx, Effects::default());
    }

    #[test]
    fn preload_none_defers() {
        let mut s = MediaState::default();
        s.invoke_load(&mut Effects::default());
        let mut fx = Effects::default();
        s.select(Mode::Attribute { empty: false, url: Some("https://a.test/a.ogg".into()) }, true, true, &mut fx);
        assert_eq!((fx.events.clone(), fx.timers.clone(), fx.fetch), (vec!["loadstart", "suspend"], vec![Timer::Deferred], false));
        assert_eq!(s.network, NETWORK_IDLE);
        let mut fx = Effects::default();
        s.deferred_timer(&mut fx);
        assert_eq!((s.delay, fx.fetch), (false, false));
        let mut fx = Effects::default();
        s.preload_changed(false, &mut fx);
        assert_eq!((s.delay, fx.fetch, s.network), (true, true, NETWORK_LOADING));
    }

    #[test]
    fn containers() {
        assert!(demuxable(MP4));
        assert!(demuxable(b"\x1a\x45\xdf\xa3\x01"));
        assert!(demuxable(b"RIFF\0\0\0\0WAVEfmt "));
        assert!(demuxable(b"ID3\x04"));
        assert!(demuxable(b"\xff\xfb\x90\x00"));
        assert!(demuxable(b"\xff\xf1\x50\x80"));
        assert!(!demuxable(b"\x89PNG\r\n\x1a\n"));
        assert!(!demuxable(b"RIFF\0\0\0\0AVI "));
        assert!(!demuxable(b""));
        assert!(!demuxable(b"<html>"));
    }

    const LOCKED: Autoplay = Autoplay { locked: true, transient: false, video: true };
    const ALLOWED: Autoplay = Autoplay { locked: false, transient: false, video: true };

    #[test]
    fn autoplay_policy() {
        // Без активации видео со звуком не играет; без звука — играет.
        let mut s = MediaState::default();
        let mut fx = Effects::default();
        assert_eq!(s.play(LOCKED, &mut fx), Some(Rejection::NotAllowed));
        assert_eq!((fx, s.paused()), (Effects::default(), true));
        s.playback.muted = true;
        let mut fx = Effects::default();
        assert_eq!(s.play(LOCKED, &mut fx), None);
        assert_eq!((fx.events, s.paused()), (vec!["play", "waiting"], false));
        // Звук без жеста — пауза (`RequestAutoplayUnmute`).
        let mut fx = Effects::default();
        s.set_muted(false, LOCKED, &mut fx);
        assert_eq!(fx.events, ["volumechange", "timeupdate", "pause"]);
        assert_eq!((fx.reject, s.paused()), (Some(Reject::Later(Rejection::PauseCalled)), true));
        // Аудио без звука тоже заперто; временная активация открывает.
        let audio = Autoplay { video: false, ..LOCKED };
        assert_eq!(MediaState::default().play(audio, &mut Effects::default()), Some(Rejection::NotAllowed));
        let transient = Autoplay { transient: true, ..audio };
        assert_eq!(MediaState::default().play(transient, &mut Effects::default()), None);
    }

    #[test]
    fn play_pause_and_load() {
        let mut s = MediaState::default();
        let mut fx = Effects::default();
        // Пустой элемент: выбор ресурса, `play`, `waiting`; повторный `play` событий не даёт.
        assert_eq!(s.play(ALLOWED, &mut fx), None);
        assert_eq!((fx.events, fx.timers, s.network), (vec!["play", "waiting"], vec![Timer::Load], NETWORK_NO_SOURCE));
        let mut fx = Effects::default();
        assert_eq!(s.play(ALLOWED, &mut fx), None);
        assert!(fx.events.is_empty());
        // Новая загрузка играющего: промисы отклонены сразу.
        s.select(Mode::Attribute { empty: false, url: Some("https://a.test/v.mp4".into()) }, true, false, &mut fx);
        let mut fx = Effects::default();
        s.invoke_load(&mut fx);
        assert_eq!(fx.events, ["abort", "emptied"]);
        assert_eq!((fx.reject, s.paused()), (Some(Reject::Now(Rejection::NewLoad)), true));
        // Ошибка источника: промисы задачей, затем `play()` — `NotSupportedError`.
        let mut fx = Effects::default();
        s.select(Mode::Attribute { empty: true, url: None }, true, false, &mut fx);
        assert_eq!(fx.reject, Some(Reject::Later(Rejection::NoSupportedSource)));
        assert_eq!(s.play(ALLOWED, &mut Effects::default()), Some(Rejection::NotSupported));
        // `pause()` на паузе: событий нет.
        let mut fx = Effects::default();
        s.pause(&mut fx);
        assert_eq!((fx.events, fx.reject), (vec![], None));
    }

    #[test]
    fn play_starts_deferred_load() {
        let mut s = MediaState::default();
        s.invoke_load(&mut Effects::default());
        s.select(Mode::Attribute { empty: false, url: Some("https://a.test/a.ogg".into()) }, true, true, &mut Effects::default());
        s.deferred_timer(&mut Effects::default());
        let mut fx = Effects::default();
        assert_eq!(s.play(ALLOWED, &mut fx), None);
        assert_eq!((fx.events, fx.fetch, s.network), (vec!["play", "waiting"], true, NETWORK_LOADING));
    }

    #[test]
    fn current_time_before_metadata() {
        let mut s = MediaState::default();
        s.set_current_time(5.0);
        assert_eq!(s.current_time(), 5.0);
        s.invoke_load(&mut Effects::default());
        s.select(Mode::Nothing, true, false, &mut Effects::default());
        let mut fx = Effects::default();
        s.play(ALLOWED, &mut fx);
        s.select(Mode::Attribute { empty: false, url: Some("https://a.test/v.mp4".into()) }, true, false, &mut fx);
        let mut fx = Effects::default();
        s.invoke_load(&mut fx);
        assert_eq!(fx.events, ["abort", "emptied", "timeupdate"]);
    }
}
