//! CDP `Page.startScreencast`, `Page.stopScreencast`, `Page.screencastFrameAck` и событие `Page.screencastFrame`
//! (Chromium `content/browser/devtools/protocol/page_handler.cc`, `PageHandler`). Поток кадров у Chrome — кадры
//! композитора (`DevToolsVideoConsumer`); у страницы без композитора сигнала «кадр изменился» нет, поэтому цель
//! опрашивается потоком раз в [`POLL`], а кадр с теми же пикселями, что предыдущий, пропускается
//! ([`FullPage::screencast_frame`]). Остальное — как у Chrome: учёт неподтверждённых кадров, `everyNthFrame`,
//! `sendLastFrame`, номер сессии потока, метаданные кадра. Состояние — на пару (сессия, цель): у Chrome
//! `PageHandler` свой на сессию; события уходят по шине всем сессиям цели с включённым `Page`.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use untra_cdp::{CdpError, PageReply};
use untra_page::{ScreenshotFormat, ScreenshotParams};

use super::{CdpBackend, EVAL_WAIT, de_error, int32, op};
use crate::fullpage::CastFrame;

/// Период опроса цели. Не из Chromium: замена кадрам композитора (у Chrome `kDefaultMinCapturePeriod` — 10 мс,
/// `devtools_video_consumer.cc:24`, но кадр идёт только при смене картинки).
const POLL: Duration = Duration::from_millis(100);
/// `kDefaultScreenshotQuality` (`page_handler.cc:98`): качество по умолчанию и при выходе за 0..=100 (`GetEncoder`, :132).
const DEFAULT_QUALITY: u8 = 80;
/// Неподтверждённых кадров по умолчанию (`max_frames_in_flight.value_or(3)`, `page_handler.cc:1682`).
const DEFAULT_IN_FLIGHT: i64 = 3;

/// Поток экрана пары (сессия, цель).
struct Cast {
    /// `session_id_`: растёт с каждым запуском, остаётся после остановки (подтверждение чужого номера игнорируется).
    session_id: i64,
    active: bool,
    every_nth: i64,
    max_in_flight: i64,
    send_last: bool,
    format: ScreenshotFormat,
    max_width: i32,
    max_height: i32,
    /// `frames_in_flight_`: без зажима снизу, как у Chrome (лишнее подтверждение даёт запас).
    in_flight: i64,
    /// `frame_counter_`: кадры, у которых картинка сменилась.
    counter: i64,
    /// Хеш пикселей последнего виденного кадра: кадр считается один раз, при смене картинки (у Chrome — один раз на
    /// кадр композитора, `page_handler.cc:1900`), отправлен он или отброшен из-за неподтверждённых.
    seen_hash: Option<u64>,
    /// Виденный кадр выбран `everyNthFrame`, но не отправлен (очередь была полна): уйдёт после подтверждения, без
    /// повторного счёта.
    owed: bool,
    /// `last_frame_` при `sendLastFrame`: готовое событие, ждёт подтверждения.
    pending: Option<Value>,
}

/// Потоки экрана всех сессий.
#[derive(Default)]
pub(super) struct Casts(Mutex<HashMap<(String, String), Cast>>);

impl Casts {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<(String, String), Cast>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Сессия закрыта: её потоки забываются (рабочий поток видит это и выходит).
    pub(super) fn close(&self, session: &str) {
        self.lock().retain(|k, _| k.0 != session);
    }
}

fn key(session: &str, target: &str) -> (String, String) {
    (session.to_string(), target.to_string())
}

/// Типы `format` и `quality` (разбор диспетчера): строка и int32.
fn encoder_args(p: &Value) -> Result<(Option<String>, Option<i32>), CdpError> {
    let quality = int32(p.get("quality"), "quality")?;
    let format = match p.get("format") {
        None | Some(Value::Null) => None,
        Some(Value::String(f)) => Some(f.clone()),
        Some(_) => return Err(de_error("format", "string value expected")),
    };
    Ok((format, quality))
}

/// `GetEncoder` (`page_handler.cc:127-150`): качество вне 0..=100 — 80; формат `png`/`jpeg`. Chrome принимает и `webp`
/// (:147), здесь его нет (долг в SPEC): `Invalid image format`, как для неизвестного.
fn encoder(format: Option<&str>, quality: Option<i32>) -> Result<ScreenshotFormat, CdpError> {
    let quality = match quality {
        Some(q) if (0..=100).contains(&q) => q as u8,
        _ => DEFAULT_QUALITY,
    };
    match format {
        None | Some("png") => Ok(ScreenshotFormat::Png),
        Some("jpeg") => Ok(ScreenshotFormat::Jpeg { quality }),
        Some(_) => Err(CdpError::new(-32602, "Invalid image format")),
    }
}

/// Метаданные кадра (`BuildScreencastFrameMetadata`, `page_handler.cc:159-190`): размер и прокрутка уже в DIP.
fn metadata(f: &CastFrame, monotonic: f64) -> Value {
    let wall = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
    json!({
        "offsetTop": 0.0, "pageScaleFactor": 1.0, "deviceWidth": f.width, "deviceHeight": f.height,
        "scrollOffsetX": f.scroll_x, "scrollOffsetY": f.scroll_y, "timestamp": wall, "monotonicTimestamp": monotonic,
    })
}

impl CdpBackend {
    /// Команды потока экрана; прочее — `None`.
    pub(super) fn screencast_command(&self, session: &str, target: &str, method: &str, p: &Value) -> Option<Result<PageReply, CdpError>> {
        Some(match method {
            "Page.startScreencast" => self.cast_start(session, target, p),
            "Page.stopScreencast" => {
                if let Some(c) = self.casts.lock().get_mut(&key(session, target)) {
                    c.active = false;
                    c.pending = None;
                }
                Ok(PageReply { result: json!({}), ..Default::default() })
            }
            "Page.screencastFrameAck" => self.cast_ack(session, target, p),
            _ => return None,
        })
    }

    fn cast_start(&self, session: &str, target: &str, p: &Value) -> Result<PageReply, CdpError> {
        let k = key(session, target);
        let int = |name: &str| int32(p.get(name), name);
        let (max_width, max_height, every_nth, in_flight) = (int("maxWidth")?, int("maxHeight")?, int("everyNthFrame")?, int("maxFramesInFlight")?);
        let (format, quality) = encoder_args(p)?;
        let send_last = match p.get("sendLastFrame") {
            None | Some(Value::Null) => false,
            Some(v) => v.as_bool().ok_or_else(|| de_error("sendLastFrame", "boolean value expected"))?,
        };
        if self.casts.lock().get(&k).is_some_and(|c| c.active) {
            return Err(CdpError::server("Screencast is already active"));
        }
        if in_flight.is_some_and(|n| n <= 0) {
            return Err(CdpError::new(-32602, "maxFramesInFlight must be a positive integer"));
        }
        if every_nth.is_some_and(|n| n <= 0) {
            return Err(CdpError::new(-32602, "everyNthFrame must be a positive integer"));
        }
        let format = encoder(format.as_deref(), quality)?;
        let id = {
            let mut m = self.casts.lock();
            let id = m.get(&k).map_or(0, |c| c.session_id) + 1;
            m.insert(
                k,
                Cast {
                    session_id: id,
                    active: true,
                    every_nth: i64::from(every_nth.unwrap_or(1)),
                    max_in_flight: in_flight.map_or(DEFAULT_IN_FLIGHT, i64::from),
                    send_last,
                    format,
                    max_width: max_width.unwrap_or(-1),
                    max_height: max_height.unwrap_or(-1),
                    in_flight: 0,
                    counter: 0,
                    seen_hash: None,
                    owed: false,
                    pending: None,
                },
            );
            id
        };
        // Первый кадр — сразу после запуска (Chrome: `StartCapture` просит кадр без смены картинки), после ответа.
        let mut r = PageReply { result: json!({}), ..Default::default() };
        r.events.push(("Page.screencastVisibilityChanged".into(), json!({"visible": true})));
        if let Some(ev) = self.cast_grab(session, target, id) {
            r.after.push(("Page.screencastFrame".into(), ev));
        }
        self.cast_spawn(session.to_string(), target.to_string(), id);
        Ok(r)
    }

    /// `PageHandler::ScreencastFrameAck` (`page_handler.cc:1784`): чужой номер сессии игнорируется; подтверждение
    /// освобождает место и отправляет сохранённый кадр (`MaybeSendLastScreencastFrame`).
    fn cast_ack(&self, session: &str, target: &str, p: &Value) -> Result<PageReply, CdpError> {
        let id = int32(p.get("sessionId"), "sessionId")?.ok_or_else(|| de_error("sessionId", "mandatory field missing"))?;
        let mut r = PageReply { result: json!({}), ..Default::default() };
        if let Some(c) = self.casts.lock().get_mut(&key(session, target))
            && i64::from(id) == c.session_id
        {
            c.in_flight -= 1;
            if c.in_flight < c.max_in_flight
                && let Some(ev) = c.pending.take()
            {
                c.in_flight += 1;
                r.after.push(("Page.screencastFrame".into(), ev));
            }
        }
        Ok(r)
    }

    /// Снимок цели по настройкам потока `id` и учёт кадра; `Some` — событие `screencastFrame` к отправке.
    /// Нет раскладки (`NoLayout`), та же картинка или любая ошибка снимка — кадра нет, не ошибка.
    fn cast_grab(&self, session: &str, target: &str, id: i64) -> Option<Value> {
        let k = key(session, target);
        let (format, max_width, max_height, last, blocked) = {
            let m = self.casts.lock();
            let c = m.get(&k).filter(|c| c.active && c.session_id == id)?;
            let blocked = c.in_flight >= c.max_in_flight && !c.send_last;
            // Долг виденного кадра можно отдать — снимок нужен и при той же картинке.
            let last = if c.owed && !blocked { None } else { c.seen_hash };
            (c.format, c.max_width, c.max_height, last, blocked)
        };
        // Кадр, который нельзя отправить, всё равно считается (`++frame_counter_` стоит до проверки «в полёте»,
        // `page_handler.cc:1900-1908`): его снимают без кодирования и отбрасывают.
        let params = ScreenshotParams { format, ..ScreenshotParams::default() };
        let frame = self.call(target, EVAL_WAIT, op::ScreencastFrame { params, max_width, max_height, last, encode: !blocked }).ok()?.ok()??;
        let meta = metadata(&frame, self.now());
        let mut m = self.casts.lock();
        let c = m.get_mut(&k).filter(|c| c.active && c.session_id == id)?;
        // `++frame_counter_ % capture_every_nth_frame_` (`page_handler.cc:1900`) — только на новую картинку.
        if c.seen_hash != Some(frame.hash) {
            c.seen_hash = Some(frame.hash);
            c.counter += 1;
            c.owed = c.counter % c.every_nth == 0;
        }
        if !c.owed || blocked {
            return None;
        }
        c.owed = false;
        let ev = json!({"data": crate::cdpnet::base64(&frame.data.0), "metadata": meta, "sessionId": id});
        // Кадров в полёте не меньше предела (возможно только при `sendLastFrame`): кадр ждёт подтверждения.
        if c.in_flight >= c.max_in_flight {
            c.pending = Some(ev);
            return None;
        }
        c.in_flight += 1;
        Some(ev)
    }

    /// Поток опроса цели: живёт, пока поток `id` не остановлен, сессия не закрыта и цель жива.
    fn cast_spawn(&self, session: String, target: String, id: i64) {
        let me = self.me.clone();
        let _ = std::thread::Builder::new().name("untra-cdp-screencast".into()).spawn(move || {
            loop {
                std::thread::sleep(POLL);
                let Some(b) = me.upgrade() else { return };
                if !b.cast_tick(&session, &target, id) {
                    return;
                }
            }
        });
    }

    /// Один шаг опроса; `false` — поток кончился. Как `OnFrameFromVideoConsumer` (`page_handler.cc:1893`): кадр не снимают,
    /// пока неподтверждённых не меньше предела и нет `sendLastFrame` (производительность вместо задержки): такой кадр считается, но не кодируется.
    fn cast_tick(&self, session: &str, target: &str, id: i64) -> bool {
        {
            let m = self.casts.lock();
            match m.get(&key(session, target)) {
                Some(c) if c.active && c.session_id == id => {}
                _ => return false,
            }
        }
        let Some(gate) = self.lock().pages.get(target).map(|e| e.gate.clone()) else { return false };
        let _g = gate.lock().unwrap_or_else(|e| e.into_inner());
        self.wait_owed(target);
        if let Some(ev) = self.cast_grab(session, target, id) {
            self.emit(target, "Page.screencastFrame", ev);
        }
        true
    }
}
