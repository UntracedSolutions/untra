// Copyright (C) 2012 Google Inc. All rights reserved.
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions
// are met:
//
// 1. Redistributions of source code must retain the above copyright
//    notice, this list of conditions and the following disclaimer.
// 2. Redistributions in binary form must reproduce the above copyright
//    notice, this list of conditions and the following disclaimer
//    in the documentation and/or other materials provided with the
//    distribution.
// 3. Neither the name of Google Inc. nor the names of its contributors
//    may be used to endorse or promote products derived from this
//    software without specific prior written permission.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
// "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
// LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
// A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
// OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
// SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
// LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
// DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
// THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
// (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
// OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
//
// Перенесено из Chromium 157.0.8103.78, third_party/blink/renderer/modules/peerconnection/
//   rtc_peer_connection.cc, rtc_data_channel.cc, rtc_session_description.cc.

//! WebRTC (W3C webrtc-pc §4–6) под политикой Chrome `disable_non_proxied_udp` (ADR 114):
//! `RTCPeerConnection`, `RTCDataChannel`, `RTCSessionDescription`, `RTCPeerConnectionIceEvent`.
//!
//! Сокетов нет: Chrome с этой политикой (`peer_connection_dependency_factory.cc`,
//! `platform/p2p/port_allocator.cc`) не перечисляет адаптеры (`EmptyNetworkManager`),
//! выключает UDP, STUN и UDP-TURN, а TCP-кандидат с адресом «any» отсекает — без TURN поверх
//! TCP кандидатов ноль. Так здесь: сбор ICE после `setLocalDescription` идёт
//! «new» → «gathering» → «complete» без единого `icecandidate`, кроме завершающего `null`;
//! в SDP нет `a=candidate`, адресов хоста и имён mDNS (`c=IN IP4 0.0.0.0`, порт 9).
//!
//! Предложение SDP — как у libwebrtc (`WebRtcSessionDescriptionFactory`): номер сессии
//! `CreateRandomId64() & INT64_MAX`, версия с 2 и +1 на каждое предложение, ICE ufrag 4
//! и pwd 24 символа алфавита base64, отпечаток DTLS `sha-256` — одни на соединение (новые —
//! при `iceRestart`). Это случайность самого Chrome (`crypto::random_bytes`), не профиля.
//! Отпечаток — 32 случайных байта: сертификата DTLS нет, соединения тоже (долг, ADR 114).
//!
//! События соединения — как у Blink: смена `signalingState` из итога
//! `setLocalDescription` — сразу, до исполнения промиса; прочие — через очередь
//! `ScheduleDispatchEvent` (одна задача `Networking` рассылает накопленное, перед событием —
//! его установка: `SetIceGatheringState`, `ShouldFireNegotiationNeededEvent`). После
//! `close()` события подавлены, итоги ожидающих операций не приходят (`ShouldFireDefaultCallbacks`).

use crate::Dom;
use crate::events::{self, Event, Listeners, Target};
use crate::exception::DomException;
use untra_bindings::{
    AddEventListenerOptionsOrBoolean, BinaryType, BooleanOrEventListenerOptions, EventTargetMethods, RTCDataChannelMethods, RTCDataChannelState, RTCIceConnectionState, RTCIceGatheringState,
    RTCPeerConnectionMethods, RTCPeerConnectionState, RTCSdpType, RTCSessionDescriptionMethods, RTCSignalingState,
};
use untra_js::event_loop::{self, TaskSource};
use untra_js::{
    Error, Fallible, Gc, GcCell, JsFunction, JsObject, JsPromise, JsValue, Member, MemberVec, Root, Scope, Trace,
    TracedPromise, TracedRef, Wrappable, WrapperSlot,
};

/// Blink `kSignalingStateClosedMessage`.
const CLOSED: &str = "The RTCPeerConnection's signalingState is 'closed'.";
/// Blink `kModifiedSdpMessage`.
const MODIFIED_SDP: &str = "The SDP does not match the previously generated SDP for this type";
/// Blink `setLocalDescription`: тип без SDP не подходит к состоянию.
const TYPE_MISMATCH: &str = "The type of the description does not match the expected signaling state.";

fn dom_err(name: &'static str, message: impl Into<String>) -> Error {
    Error::Dom { name, message: message.into() }
}

/// `RTCSignalingState` (без удалённого описания — только эти три).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Signaling {
    Stable,
    HaveLocalOffer,
    Closed,
}

impl Signaling {
    fn idl(self) -> RTCSignalingState {
        match self {
            Signaling::Stable => RTCSignalingState::Stable,
            Signaling::HaveLocalOffer => RTCSignalingState::HaveLocalOffer,
            Signaling::Closed => RTCSignalingState::Closed,
        }
    }
    fn as_str(self) -> &'static str {
        self.idl().as_str()
    }
}

/// `RTCIceGatheringState`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum IceGathering {
    New,
    Gathering,
    Complete,
}

impl IceGathering {
    fn idl(self) -> RTCIceGatheringState {
        match self {
            IceGathering::New => RTCIceGatheringState::New,
            IceGathering::Gathering => RTCIceGatheringState::Gathering,
            IceGathering::Complete => RTCIceGatheringState::Complete,
        }
    }
}

/// `RTCSdpType` по строке типа описания (тип хранится строкой: `setLocalDescription` и
/// libwebrtc работают со строками).
fn sdp_type(kind: &str) -> Option<RTCSdpType> {
    match kind {
        "offer" => Some(RTCSdpType::Offer),
        "pranswer" => Some(RTCSdpType::Pranswer),
        "answer" => Some(RTCSdpType::Answer),
        "rollback" => Some(RTCSdpType::Rollback),
        _ => None,
    }
}

/// Установка отложенного события (Blink `EventWrapper::Setup`): `false` — событие не рассылается.
#[derive(Clone, Copy)]
enum Setup {
    None,
    /// `SetIceGatheringState`.
    Gathering(IceGathering),
    /// `ShouldFireNegotiationNeededEvent`.
    NegotiationNeeded,
}

/// ICE ufrag и pwd транспорта (`a=ice-ufrag`, `a=ice-pwd`).
#[derive(Clone, PartialEq, Eq)]
struct IceCredentials {
    ufrag: String,
    pwd: String,
}

/// libwebrtc `CreateRandomString`: алфавит base64, символ — байт по модулю 64.
fn random_ice_string(len: usize) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    crate::crypto::random_bytes(len).iter().map(|b| char::from(TABLE[usize::from(b % 64)])).collect()
}

/// libwebrtc `ICE_UFRAG_LENGTH` (4) и `ICE_PWD_LENGTH` (24).
fn ice_credentials() -> IceCredentials {
    IceCredentials { ufrag: random_ice_string(4), pwd: random_ice_string(24) }
}

/// `a=fingerprint:sha-256`: 32 байта заглавным HEX через двоеточие.
fn dtls_fingerprint() -> String {
    let bytes = crate::crypto::random_bytes(32);
    let hex: Vec<String> = bytes.iter().map(|b| format!("{b:02X}")).collect();
    hex.join(":")
}

/// libwebrtc `CreateRandomId64() & INT64_MAX`.
fn session_id() -> u64 {
    let b = crate::crypto::random_bytes(8);
    let mut a = [0u8; 8];
    a.copy_from_slice(&b);
    u64::from_le_bytes(a) & (i64::MAX as u64)
}

/// ICE ufrag и pwd m-секции; `None` — m-секций нет (транспорта нет).
fn sdp_ice_credentials(sdp: &str) -> Option<IceCredentials> {
    let line = |prefix: &str| {
        sdp.lines().find_map(|l| l.trim_end_matches('\r').strip_prefix(prefix)).unwrap_or_default().to_string()
    };
    sdp.lines().any(|l| l.starts_with("m=")).then(|| IceCredentials { ufrag: line("a=ice-ufrag:"), pwd: line("a=ice-pwd:") })
}

/// Blink `FingerprintMismatch`: строка `a=fingerprint:` добавлена или изменена.
fn fingerprint_mismatch(old: &str, new: &str) -> bool {
    fn line(sdp: &str) -> Option<&str> {
        let at = sdp.find("\na=fingerprint:")?;
        let rest = &sdp[at..];
        let end = rest.find("\r\n").or_else(|| rest[1..].find('\n').map(|i| i + 1)).unwrap_or(rest.len());
        Some(&rest[..end])
    }
    let Some(new_line) = line(new) else { return false };
    match line(old) {
        None => true,
        Some(old_line) => old_line != new_line,
    }
}

/// Состояние соединения.
struct PcState {
    signaling: Signaling,
    gathering: IceGathering,
    /// `iceConnectionState`/`connectionState` — «closed» (иначе «new»: удалённой стороны нет).
    closed: bool,
    /// `suppress_events_` Blink (с `close()`).
    suppress: bool,
    session_id: u64,
    /// Версия следующего предложения (`o=`): с 2.
    session_version: u64,
    /// Транспорт m-секции локального описания (`a=ice-ufrag`/`a=ice-pwd`); `None` — нет.
    ice: Option<IceCredentials>,
    /// Учётные данные транспорта, для которого уже шёл сбор.
    gathered: Option<IceCredentials>,
    /// Поколение транспортов: задачи сбора прежнего поколения не действуют (откат).
    transport_gen: u32,
    fingerprint: String,
    /// Есть канал данных: в предложении — m-секция SCTP.
    has_data: bool,
    /// libwebrtc `is_negotiation_needed_`.
    negotiation_needed: bool,
    /// Blink `last_offer_`.
    last_offer: String,
    /// Установки событий очереди (параллельно `PeerConnection::scheduled`).
    setups: Vec<Setup>,
    dispatch_posted: bool,
}

/// `RTCPeerConnection`.
#[derive(Trace)]
pub struct PeerConnection {
    wrapper: WrapperSlot,
    pub(crate) listeners: Listeners,
    #[no_trace]
    state: GcCell<PcState>,
    pending_local: Member<SessionDescription>,
    current_local: Member<SessionDescription>,
    channels: MemberVec<DataChannel>,
    scheduled: MemberVec<Event>,
}

impl Wrappable for PeerConnection {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "RTCPeerConnection"
    }
}

/// Итог операции: промис или легаси-колбэки (Blink `RTCVoidRequestPromiseImpl`,
/// `RTCVoidRequestImpl`, `RTCSessionDescriptionRequest*Impl`).
#[derive(Trace)]
struct Request {
    promise: TracedPromise,
    success: TracedRef,
    failure: TracedRef,
}

impl Request {
    fn with_promise<'s>(cx: &mut Scope<'s, '_>) -> Fallible<(Gc<'s, Request>, JsPromise<'s>)> {
        let p = JsPromise::new(cx).ok_or(Error::Thrown)?;
        let r = Gc::new(cx, Request { promise: TracedPromise::empty(), success: TracedRef::empty(), failure: TracedRef::empty() });
        r.promise.set(cx, Some(p));
        Ok((r, p))
    }

    fn legacy<'s>(cx: &mut Scope<'s, '_>, success: Option<JsFunction<'s>>, failure: Option<JsFunction<'s>>) -> Gc<'s, Request> {
        let r = Gc::new(cx, Request { promise: TracedPromise::empty(), success: TracedRef::empty(), failure: TracedRef::empty() });
        r.success.set(cx, success.map(Into::into));
        r.failure.set(cx, failure.map(Into::into));
        r
    }

    /// `InvokeAndReportException` колбэка.
    fn invoke<'s>(cx: &mut Scope<'s, '_>, f: Option<JsValue<'s>>, args: &[JsValue<'s>]) {
        if let Some(f) = f.and_then(|f| f.as_function()) {
            let this = JsValue::undefined(cx);
            if let Err(c) = f.call_caught(cx, this, args) {
                event_loop::report_caught(cx, c);
            }
        }
    }

    fn succeed<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Option<JsValue<'s>>) {
        if let Some(p) = this.promise.get(cx) {
            let v = value.unwrap_or_else(|| JsValue::undefined(cx));
            let _ = p.resolve(cx, v);
            return;
        }
        let f = this.success.get(cx);
        let args: Vec<JsValue<'s>> = value.into_iter().collect();
        Self::invoke(cx, f, &args);
    }

    fn fail<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, message: String) {
        let e = DomException::new(cx, name.to_string(), message, None);
        let v: JsValue<'s> = untra_js::to_js(cx, e).into();
        if let Some(p) = this.promise.get(cx) {
            let _ = p.reject(cx, v);
            return;
        }
        let f = this.failure.get(cx);
        Self::invoke(cx, f, &[v]);
    }
}

/// Легаси-вызов на закрытом соединении (Blink `CallErrorCallbackIfSignalingStateClosed`):
/// колбэк ошибки — микрозадачей.
fn legacy_closed_error<'s>(cx: &mut Scope<'s, '_>, failure: Option<JsFunction<'s>>) {
    let Some(f) = failure else { return };
    let r = Root::new(Request::legacy(cx, None, Some(f)));
    event_loop::queue_native_microtask(cx, move |cx| {
        let r = r.get(cx);
        Request::fail(r, cx, "InvalidStateError", CLOSED.into());
        Ok(())
    });
}

/// Описание для `setLocalDescription`: тип и SDP словаря (без типа — неявное).
struct LocalDescription {
    kind: Option<String>,
    sdp: String,
}

impl PeerConnection {
    fn signaling<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Signaling {
        this.state.with(cx, |s| s.signaling)
    }

    /// Предложение libwebrtc (`CreateOffer`): следующая версия `o=`, m-секция SCTP при
    /// канале данных; `ice_restart` — новые ICE ufrag и pwd.
    fn make_offer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, ice_restart: bool) -> String {
        this.state.with(cx, |s| {
            // libwebrtc `AddTransportOffer`: учётные данные текущего транспорта, без него
            // или с `iceRestart` — новые (`IceCredentialsIterator`).
            let ice = match &s.ice {
                Some(ice) if !ice_restart => ice.clone(),
                _ => ice_credentials(),
            };
            let version = s.session_version;
            s.session_version += 1;
            let mut sdp = format!("v=0\r\no=- {} {version} IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\n", s.session_id);
            if s.has_data {
                sdp.push_str("a=group:BUNDLE 0\r\n");
            }
            sdp.push_str("a=extmap-allow-mixed\r\na=msid-semantic: WMS\r\n");
            if s.has_data {
                sdp.push_str("m=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\nc=IN IP4 0.0.0.0\r\n");
                sdp.push_str(&format!("a=ice-ufrag:{}\r\na=ice-pwd:{}\r\n", ice.ufrag, ice.pwd));
                sdp.push_str("a=ice-options:trickle\r\n");
                sdp.push_str(&format!("a=fingerprint:sha-256 {}\r\n", s.fingerprint));
                sdp.push_str("a=setup:actpass\r\na=mid:0\r\na=sctp-port:5000\r\na=max-message-size:262144\r\n");
            }
            sdp
        })
    }

    /// `createOffer` (обе формы): предложение — задачей, итог — словарь `{sdp, type}`
    /// (Blink `RTCSessionDescriptionInit`, ключи по алфавиту).
    /// Описание снимается при вызове (libwebrtc `CreateOffer` синхронно на сигнальном потоке,
    /// сертификат готов), Blink получает его задачей.
    fn create_offer_with<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, req: Gc<'s, Request>, ice_restart: bool) {
        let sdp = Self::make_offer(this, cx, ice_restart);
        let (pc, req) = (Root::new(this), Root::new(req));
        event_loop::post_task(cx, TaskSource::Networking, move |cx| {
            let (this, req) = (pc.get(cx), req.get(cx));
            if this.state.with(cx, |s| s.suppress) {
                return Ok(());
            }
            this.state.with(cx, |s| s.last_offer = sdp.clone());
            let o = JsObject::object(cx);
            let sdp_v = JsValue::string(cx, &sdp);
            let type_v = JsValue::string(cx, "offer");
            let _ = o.create_data_property(cx, "sdp", sdp_v);
            let _ = o.create_data_property(cx, "type", type_v);
            Request::succeed(req, cx, Some(o.into()));
            Ok(())
        });
    }

    /// `setLocalDescription` до вызова libwebrtc (Blink): `Err` — исключение промисной формы,
    /// у легаси-формы — колбэк ошибки микрозадачей.
    fn set_local_check<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, d: &LocalDescription) -> Result<Option<String>, (&'static str, &'static str)> {
        let signaling = Self::signaling(this, cx);
        if signaling == Signaling::Closed {
            return Err(("InvalidStateError", CLOSED));
        }
        let Some(kind) = d.kind.as_deref() else { return Ok(None) };
        let last_offer = this.state.with(cx, |s| s.last_offer.clone());
        let mut sdp = d.sdp.clone();
        if sdp.is_empty() {
            sdp = if kind == "offer" { last_offer.clone() } else { String::new() };
            if sdp.is_empty() && kind != "rollback" {
                let allowed = match kind {
                    "offer" => matches!(signaling, Signaling::Stable | Signaling::HaveLocalOffer),
                    _ => false,
                };
                if !allowed {
                    return Err(("InvalidStateError", TYPE_MISMATCH));
                }
                return Ok(None);
            }
        }
        if kind != "rollback" {
            let last = if kind == "offer" { last_offer.as_str() } else { "" };
            if sdp != last && fingerprint_mismatch(last, &sdp) {
                return Err(("InvalidModificationError", MODIFIED_SDP));
            }
        }
        Ok(Some(sdp))
    }

    /// Применение описания (libwebrtc `SetLocalDescription`) — задачей: `sdp` `None` —
    /// неявное (новое предложение).
    fn apply_local<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, kind: Option<String>, sdp: Option<String>, req: Gc<'s, Request>) {
        let (pc, req) = (Root::new(this), Root::new(req));
        event_loop::post_task(cx, TaskSource::Networking, move |cx| {
            let (this, req) = (pc.get(cx), req.get(cx));
            if this.state.with(cx, |s| s.suppress) {
                return Ok(());
            }
            let kind = kind.unwrap_or_else(|| "offer".into());
            let signaling = Self::signaling(this, cx);
            match kind.as_str() {
                "offer" => {
                    let sdp = match sdp {
                        Some(s) => s,
                        None => {
                            let s = Self::make_offer(this, cx, false);
                            this.state.with(cx, |st| st.last_offer = s.clone());
                            s
                        }
                    };
                    let ice = sdp_ice_credentials(&sdp);
                    this.state.with(cx, |s| s.ice = ice);
                    let desc = SessionDescription::create(cx, Some("offer".into()), Some(sdp));
                    this.pending_local.set(cx, Some(desc));
                    Self::change_signaling(this, cx, Signaling::HaveLocalOffer);
                    Request::succeed(req, cx, None);
                    Self::start_gathering(this, cx);
                }
                "rollback" if signaling == Signaling::HaveLocalOffer => {
                    this.pending_local.set(cx, None);
                    // Транспорты возвращаются к текущему описанию; созданные предложением —
                    // закрываются, сбор — «new» (libwebrtc `Rollback`).
                    let current = this.current_local.get(cx).and_then(|d| d.sdp.with(cx, |s| s.clone()));
                    let ice = current.as_deref().and_then(sdp_ice_credentials);
                    let reset = this.state.with(cx, |s| {
                        let reset = ice.is_none() && s.ice.is_some();
                        s.ice = ice;
                        if reset {
                            s.gathered = None;
                            s.transport_gen += 1;
                        }
                        reset
                    });
                    Self::change_signaling(this, cx, Signaling::Stable);
                    if reset {
                        Self::change_gathering(this, cx, IceGathering::New);
                    }
                    Request::succeed(req, cx, None);
                    if this.state.with(cx, |s| s.negotiation_needed) {
                        Self::post_negotiation_needed(this, cx);
                    }
                }
                "rollback" => {
                    let msg = format!("Called in wrong signalingState: {}", signaling.as_str());
                    Request::fail(req, cx, "InvalidStateError", msg);
                }
                other => {
                    let msg = format!("Failed to set local {other} sdp: Called in wrong state: {}", signaling.as_str());
                    Request::fail(req, cx, "InvalidStateError", msg);
                }
            }
            Ok(())
        });
    }

    /// Blink `ChangeSignalingState(state, /*dispatch_event_immediately=*/true)`.
    fn change_signaling<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, to: Signaling) {
        let changed = this.state.with(cx, |s| {
            if s.signaling == to || s.signaling == Signaling::Closed {
                return false;
            }
            s.signaling = to;
            true
        });
        if changed && !this.state.with(cx, |s| s.suppress) {
            let e = events::simple_event(cx, "signalingstatechange", false, false);
            events::dispatch(cx, Target::Rtc(this), e, None);
        }
    }

    /// Сбор ICE транспорта m-секции после `setLocalDescription` (libwebrtc
    /// `MaybeStartGathering`): с новыми учётными данными — «gathering», затем «complete»
    /// без кандидатов (политика `disable_non_proxied_udp`, ADR 114).
    fn start_gathering<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let start = this.state.with(cx, |s| {
            if s.ice.is_none() || s.gathered == s.ice {
                return None;
            }
            s.gathered = s.ice.clone();
            Some(s.transport_gen)
        });
        let Some(generation) = start else { return };
        let pc = Root::new(this);
        event_loop::post_task(cx, TaskSource::Networking, move |cx| {
            let this = pc.get(cx);
            if this.state.with(cx, |s| s.transport_gen != generation) {
                return Ok(());
            }
            Self::change_gathering(this, cx, IceGathering::Gathering);
            let pc = Root::new(this);
            event_loop::post_task(cx, TaskSource::Networking, move |cx| {
                let this = pc.get(cx);
                if this.state.with(cx, |s| s.transport_gen != generation) {
                    return Ok(());
                }
                Self::change_gathering(this, cx, IceGathering::Complete);
                Ok(())
            });
            Ok(())
        });
    }

    /// Blink `ChangeIceGatheringState`: событие смены, у «complete» — затем
    /// `icecandidate` с `candidate` `null`.
    fn change_gathering<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, to: IceGathering) {
        if this.state.with(cx, |s| s.closed) {
            return;
        }
        let e = events::simple_event(cx, "icegatheringstatechange", false, false);
        Self::schedule(this, cx, e, Setup::Gathering(to));
        if to == IceGathering::Complete {
            let e = events::rtc_ice_event(cx);
            Self::schedule(this, cx, e, Setup::None);
        }
    }

    /// libwebrtc `OnNegotiationNeededEvent` → Blink `DidGenerateNegotiationNeededEvent`.
    fn post_negotiation_needed<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let pc = Root::new(this);
        event_loop::post_task(cx, TaskSource::Networking, move |cx| {
            let this = pc.get(cx);
            let e = events::simple_event(cx, "negotiationneeded", false, false);
            Self::schedule(this, cx, e, Setup::NegotiationNeeded);
            Ok(())
        });
    }

    /// Blink `ScheduleDispatchEvent`.
    fn schedule<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, e: Gc<'s, Event>, setup: Setup) {
        let post = this.state.with(cx, |s| {
            if s.suppress {
                return None;
            }
            s.setups.push(setup);
            Some(!std::mem::replace(&mut s.dispatch_posted, true))
        });
        let Some(post) = post else { return };
        this.scheduled.push(cx, e);
        if post {
            let pc = Root::new(this);
            event_loop::post_task(cx, TaskSource::Networking, move |cx| {
                let this = pc.get(cx);
                Self::dispatch_scheduled(this, cx);
                Ok(())
            });
        }
    }

    /// Blink `DispatchScheduledEvents`.
    fn dispatch_scheduled<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let setups = this.state.with(cx, |s| {
            s.dispatch_posted = false;
            std::mem::take(&mut s.setups)
        });
        let mut list = Vec::with_capacity(setups.len());
        for (i, setup) in setups.into_iter().enumerate() {
            if let Some(e) = this.scheduled.get(cx, i) {
                list.push((e, setup));
            }
        }
        while !this.scheduled.is_empty(cx) {
            let last = this.scheduled.len(cx) - 1;
            this.scheduled.remove(cx, last);
        }
        if this.state.with(cx, |s| s.suppress) {
            return;
        }
        for (e, setup) in list {
            if Self::run_setup(this, cx, setup) {
                events::dispatch(cx, Target::Rtc(this), e, None);
            }
        }
    }

    fn run_setup<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, setup: Setup) -> bool {
        this.state.with(cx, |s| match setup {
            Setup::None => true,
            Setup::Gathering(g) => {
                if s.closed || s.gathering == g {
                    return false;
                }
                s.gathering = g;
                true
            }
            Setup::NegotiationNeeded => !s.closed && s.negotiation_needed && s.signaling == Signaling::Stable,
        })
    }

    /// Blink `ParseConfiguration`: проверка `iceServers` (серверы не используются — UDP и
    /// STUN выключены политикой, ADR 114).
    fn check_ice_servers(servers: &[untra_bindings::RTCIceServer]) -> Fallible<()> {
        use untra_bindings::SequenceStringOrString as Urls;
        for server in servers {
            let urls: Vec<String> = match (&server.urls, &server.url) {
                (Some(Urls::String(u)), _) => vec![u.clone()],
                (Some(Urls::SequenceString(v)), _) => v.clone(),
                (None, Some(u)) => vec![u.clone()],
                (None, None) => return Err(Error::Type("Malformed RTCIceServer".into())),
            };
            for u in &urls {
                let url = untra_url::Url::parse(u);
                if !url.is_valid() {
                    return Err(dom_err("SyntaxError", format!("'{u}' is not a valid URL.")));
                }
                let turn = is_valid_turn_url(&url);
                if !turn && !is_valid_stun_url(&url) {
                    return Err(dom_err("SyntaxError", format!("'{u}' is not a valid stun or turn URL.")));
                }
                if turn && (server.username.is_none() || server.credential.is_none()) {
                    return Err(dom_err(
                        "InvalidAccessError",
                        "Both username and credential are required when the URL scheme is \"turn\" or \"turns\".",
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Blink `IsValidStunURL`.
fn is_valid_stun_url(url: &untra_url::Url) -> bool {
    (url.protocol_is("stun") || url.protocol_is("stuns")) && url.query().unwrap_or("").is_empty()
}

/// Blink `IsValidTurnURL`.
fn is_valid_turn_url(url: &untra_url::Url) -> bool {
    if !url.protocol_is("turn") && !url.protocol_is("turns") {
        return false;
    }
    let query = url.query().unwrap_or("");
    if query.is_empty() {
        return true;
    }
    let parts: Vec<&str> = query.split('=').filter(|p| !p.is_empty()).collect();
    parts.len() >= 2 && parts[0] == "transport"
}

impl RTCPeerConnectionMethods<Dom> for PeerConnection {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, configuration: untra_bindings::RTCConfiguration<'s>) -> Fallible<Gc<'s, Self>> {
        Self::check_ice_servers(&configuration.ice_servers)?;
        let state = PcState {
            signaling: Signaling::Stable,
            gathering: IceGathering::New,
            closed: false,
            suppress: false,
            session_id: session_id(),
            session_version: 2,
            ice: None,
            gathered: None,
            transport_gen: 0,
            fingerprint: dtls_fingerprint(),
            has_data: false,
            negotiation_needed: false,
            last_offer: String::new(),
            setups: Vec::new(),
            dispatch_posted: false,
        };
        Ok(Gc::new(
            cx,
            PeerConnection {
                wrapper: WrapperSlot::new(),
                listeners: MemberVec::new(),
                state: GcCell::new(state),
                pending_local: Member::empty(),
                current_local: Member::empty(),
                channels: MemberVec::new(),
                scheduled: MemberVec::new(),
            },
        ))
    }

    fn create_offer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, options: untra_bindings::RTCOfferOptions) -> Fallible<JsPromise<'s>> {
        if Self::signaling(this, cx) == Signaling::Closed {
            return Err(dom_err("InvalidStateError", CLOSED));
        }
        let (req, p) = Request::with_promise(cx)?;
        Self::create_offer_with(this, cx, req, options.ice_restart);
        Ok(p)
    }

    fn create_offer_2<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        success_callback: JsFunction<'s>,
        failure_callback: JsFunction<'s>,
        options: untra_bindings::RTCOfferOptions,
    ) -> Fallible<JsPromise<'s>> {
        let p = JsPromise::new(cx).ok_or(Error::Thrown)?;
        let undefined = JsValue::undefined(cx);
        let _ = p.resolve(cx, undefined);
        if Self::signaling(this, cx) == Signaling::Closed {
            legacy_closed_error(cx, Some(failure_callback));
            return Ok(p);
        }
        let req = Request::legacy(cx, Some(success_callback), Some(failure_callback));
        Self::create_offer_with(this, cx, req, options.ice_restart);
        Ok(p)
    }

    fn set_local_description<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        description: untra_bindings::RTCSessionDescriptionInit,
    ) -> Fallible<JsPromise<'s>> {
        let d = LocalDescription { kind: description.type_.map(|t| t.as_str().into()), sdp: description.sdp };
        let sdp = Self::set_local_check(this, cx, &d).map_err(|(name, msg)| dom_err(name, msg))?;
        let (req, p) = Request::with_promise(cx)?;
        Self::apply_local(this, cx, d.kind.filter(|_| sdp.is_some()), sdp, req);
        Ok(p)
    }

    fn set_local_description_2<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        description: untra_bindings::RTCSessionDescriptionInit,
        success_callback: JsFunction<'s>,
        failure_callback: Option<Option<JsFunction<'s>>>,
    ) -> Fallible<JsPromise<'s>> {
        let p = JsPromise::new(cx).ok_or(Error::Thrown)?;
        let undefined = JsValue::undefined(cx);
        let failure_callback = failure_callback.flatten();
        let _ = p.resolve(cx, undefined);
        let d = LocalDescription { kind: description.type_.map(|t| t.as_str().into()), sdp: description.sdp };
        match Self::set_local_check(this, cx, &d) {
            Err((name, msg)) => {
                if let Some(f) = failure_callback {
                    let r = Root::new(Request::legacy(cx, None, Some(f)));
                    event_loop::queue_native_microtask(cx, move |cx| {
                        let r = r.get(cx);
                        Request::fail(r, cx, name, msg.into());
                        Ok(())
                    });
                }
            }
            Ok(sdp) => {
                let req = Request::legacy(cx, Some(success_callback), failure_callback);
                Self::apply_local(this, cx, d.kind.filter(|_| sdp.is_some()), sdp, req);
            }
        }
        Ok(p)
    }

    /// Blink `localDescription`: ожидающее, иначе текущее.
    fn local_description<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, SessionDescription>> {
        this.pending_local.get(cx).or_else(|| this.current_local.get(cx))
    }
    fn current_local_description<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, SessionDescription>> {
        this.current_local.get(cx)
    }
    fn pending_local_description<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, SessionDescription>> {
        this.pending_local.get(cx)
    }
    /// Удалённого описания нет: `setRemoteDescription` не реализован (долг, ADR 114).
    fn remote_description<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<Gc<'s, SessionDescription>> {
        None
    }
    fn current_remote_description<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<Gc<'s, SessionDescription>> {
        None
    }
    fn pending_remote_description<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<Gc<'s, SessionDescription>> {
        None
    }

    fn signaling_state<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> RTCSignalingState {
        Self::signaling(this, cx).idl()
    }
    fn ice_gathering_state<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> RTCIceGatheringState {
        this.state.with(cx, |s| s.gathering).idl()
    }
    fn ice_connection_state<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> RTCIceConnectionState {
        if this.state.with(cx, |s| s.closed) { RTCIceConnectionState::Closed } else { RTCIceConnectionState::New }
    }
    fn connection_state<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> RTCPeerConnectionState {
        if this.state.with(cx, |s| s.closed) { RTCPeerConnectionState::Closed } else { RTCPeerConnectionState::New }
    }
    /// Blink: `null`, пока нет удалённого описания.
    fn can_trickle_ice_candidates<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<bool> {
        None
    }

    /// Blink `close`/`CloseInternal`: события подавлены, состояния — «closed»; каналы данных
    /// закрываются без событий (webrtc-pc §4.4.1.6 «close the connection»).
    fn close<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let was_closed = this.state.with(cx, |s| {
            s.suppress = true;
            let was = s.signaling == Signaling::Closed;
            if !was {
                s.closed = true;
                s.signaling = Signaling::Closed;
            }
            was
        });
        if was_closed {
            return;
        }
        let mut i = 0;
        while let Some(c) = this.channels.get(cx, i) {
            c.state.with(cx, |s| s.ready = Ready::Closed);
            i += 1;
        }
    }

    fn create_data_channel<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        label: String,
        init: untra_bindings::RTCDataChannelInit,
    ) -> Fallible<Gc<'s, DataChannel>> {
        if Self::signaling(this, cx) == Signaling::Closed {
            return Err(dom_err("InvalidStateError", CLOSED));
        }
        let id = if init.negotiated { init.id } else { None };
        if label.len() > 65535 {
            return Err(Error::Type("RTCDataChannel label too long".into()));
        }
        if init.protocol.len() > 65535 {
            return Err(Error::Type("RTCDataChannel protocol too long".into()));
        }
        if init.negotiated && id.is_none() {
            return Err(Error::Type("RTCDataChannel must have id set if negotiated is true".into()));
        }
        if init.max_packet_life_time.is_some() && init.max_retransmits.is_some() {
            return Err(Error::Type("RTCDataChannel cannot have both max retransmits and max lifetime".into()));
        }
        if id == Some(u16::MAX) {
            return Err(Error::Type("RTCDataChannel cannot have id > 65534".into()));
        }
        // libwebrtc: занятый номер согласованного канала — отказ создания.
        if let Some(id) = id {
            let mut i = 0;
            while let Some(c) = this.channels.get(cx, i) {
                let busy = c.config.id == Some(id) && c.state.with(cx, |s| s.ready != Ready::Closed);
                if busy {
                    return Err(dom_err("OperationError", "RTCDataChannel creation failed"));
                }
                i += 1;
            }
        }
        let config = ChannelConfig {
            label,
            ordered: init.ordered,
            max_packet_life_time: init.max_packet_life_time,
            max_retransmits: init.max_retransmits,
            protocol: init.protocol,
            negotiated: init.negotiated,
            id,
        };
        let channel = Gc::new(
            cx,
            DataChannel {
                wrapper: WrapperSlot::new(),
                listeners: MemberVec::new(),
                config,
                state: GcCell::new(ChannelState {
                    ready: Ready::Connecting,
                    buffered_amount_low_threshold: 0,
                    blob: false,
                }),
            },
        );
        this.channels.push(cx, channel);
        // Первый канал данных требует m-секции SCTP: переговоры нужны (libwebrtc
        // `UpdateNegotiationNeeded`).
        let first = this.state.with(cx, |s| {
            let first = !s.has_data;
            s.has_data = true;
            if first {
                s.negotiation_needed = true;
            }
            first
        });
        if first {
            Self::post_negotiation_needed(this, cx);
        }
        Ok(channel)
    }

    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        events::event_handler(cx, &this.listeners, name)
    }
    fn set_event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: Option<JsObject<'s>>) {
        events::set_event_handler(cx, &this.listeners, name, value);
    }
}

/// `RTCIceCandidate`: тип `RTCPeerConnectionIceEvent.candidate`. Кандидатов политика не даёт
/// (ADR 114); члены — заглушки привязок.
#[derive(Trace)]
pub struct IceCandidate {
    wrapper: WrapperSlot,
}

impl Wrappable for IceCandidate {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "RTCIceCandidate"
    }
}

impl untra_bindings::RTCIceCandidateMethods<Dom> for IceCandidate {}

/// `RTCSessionDescription` (Blink: тип и SDP — строки с `null`).
#[derive(Trace)]
pub struct SessionDescription {
    wrapper: WrapperSlot,
    #[no_trace]
    kind: GcCell<Option<String>>,
    #[no_trace]
    sdp: GcCell<Option<String>>,
}

impl Wrappable for SessionDescription {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "RTCSessionDescription"
    }
}

impl SessionDescription {
    fn create<'s>(cx: &mut Scope<'s, '_>, kind: Option<String>, sdp: Option<String>) -> Gc<'s, Self> {
        Gc::new(cx, SessionDescription { wrapper: WrapperSlot::new(), kind: GcCell::new(kind), sdp: GcCell::new(sdp) })
    }
}

impl RTCSessionDescriptionMethods<Dom> for SessionDescription {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, init: untra_bindings::RTCSessionDescriptionInit) -> Fallible<Gc<'s, Self>> {
        Ok(Self::create(cx, init.type_.map(|t| t.as_str().into()), Some(init.sdp)))
    }
    fn type_<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<RTCSdpType> {
        this.kind.with(cx, |k| k.as_deref().and_then(sdp_type))
    }
    fn set_type<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Option<RTCSdpType>) {
        this.kind.set(cx, value.map(|t| t.as_str().into()));
    }
    fn sdp<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<String> {
        this.sdp.with(cx, |s| s.clone())
    }
    fn set_sdp<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Option<String>) {
        this.sdp.set(cx, value);
    }
    /// Blink `toJSONForBinding`: `type`, затем `sdp` (`null` — `null`).
    fn to_json<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsObject<'s> {
        let o = JsObject::object(cx);
        let kind = this.kind.with(cx, |k| k.clone());
        let sdp = this.sdp.with(cx, |s| s.clone());
        for (key, v) in [("type", kind), ("sdp", sdp)] {
            let v = match v {
                Some(s) => JsValue::string(cx, &s),
                None => JsValue::null(cx),
            };
            let _ = o.create_data_property(cx, key, v);
        }
        o
    }
}

/// `RTCDataChannelState`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ready {
    Connecting,
    Closing,
    Closed,
}

/// Параметры канала (`RTCDataChannelInit` после проверок).
struct ChannelConfig {
    label: String,
    ordered: bool,
    max_packet_life_time: Option<u16>,
    max_retransmits: Option<u16>,
    protocol: String,
    negotiated: bool,
    id: Option<u16>,
}

struct ChannelState {
    ready: Ready,
    buffered_amount_low_threshold: u32,
    /// `binaryType` — «blob» (иначе «arraybuffer»).
    blob: bool,
}

/// `RTCDataChannel`: транспорта SCTP нет (соединения нет), канал не открывается.
#[derive(Trace)]
pub struct DataChannel {
    wrapper: WrapperSlot,
    pub(crate) listeners: Listeners,
    #[no_trace]
    config: ChannelConfig,
    #[no_trace]
    state: GcCell<ChannelState>,
}

impl Wrappable for DataChannel {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "RTCDataChannel"
    }
}

impl DataChannel {
    /// Blink `send`: канал не открыт (открыться ему не через что) — `InvalidStateError`.
    fn send_any() -> Fallible<()> {
        Err(dom_err("InvalidStateError", "RTCDataChannel.readyState is not 'open'"))
    }
}

impl RTCDataChannelMethods<Dom> for DataChannel {
    fn label<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.config.label.clone()
    }
    fn ordered<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        this.config.ordered
    }
    fn max_packet_life_time<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<u16> {
        this.config.max_packet_life_time
    }
    fn max_retransmits<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<u16> {
        this.config.max_retransmits
    }
    fn protocol<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.config.protocol.clone()
    }
    fn negotiated<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        this.config.negotiated
    }
    /// Номер несогласованного канала выбирается по роли DTLS — её нет: `null`.
    fn id<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<u16> {
        this.config.id
    }
    fn ready_state<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> RTCDataChannelState {
        match this.state.with(cx, |s| s.ready) {
            Ready::Connecting => RTCDataChannelState::Connecting,
            Ready::Closing => RTCDataChannelState::Closing,
            Ready::Closed => RTCDataChannelState::Closed,
        }
    }
    fn buffered_amount<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> u32 {
        0
    }
    fn buffered_amount_low_threshold<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        this.state.with(cx, |s| s.buffered_amount_low_threshold)
    }
    fn set_buffered_amount_low_threshold<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: u32) {
        this.state.with(cx, |s| s.buffered_amount_low_threshold = value);
    }
    /// Blink `close`: «closing» сразу (без события `closing` — закрыл владелец), «closed» и
    /// `close` — когда канал закроется (транспорта нет — следующей задачей).
    fn close<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let go = this.state.with(cx, |s| {
            if s.ready != Ready::Connecting {
                return false;
            }
            s.ready = Ready::Closing;
            true
        });
        if !go {
            return;
        }
        let ch = Root::new(this);
        event_loop::post_task(cx, TaskSource::Networking, move |cx| {
            let this = ch.get(cx);
            let fire = this.state.with(cx, |s| {
                let fire = s.ready == Ready::Closing;
                s.ready = Ready::Closed;
                fire
            });
            if fire {
                let e = events::simple_event(cx, "close", false, false);
                events::dispatch(cx, Target::RtcChannel(this), e, None);
            }
            Ok(())
        });
    }
    fn binary_type<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> BinaryType {
        if this.state.with(cx, |s| s.blob) { BinaryType::Blob } else { BinaryType::Arraybuffer }
    }
    fn set_binary_type<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: BinaryType) {
        let blob = matches!(value, BinaryType::Blob);
        this.state.with(cx, |s| s.blob = blob);
    }
    fn send<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>, _data: String) -> Fallible<()> {
        Self::send_any()
    }
    fn send_2<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>, _data: Gc<'s, untra_web::Blob>) -> Fallible<()> {
        Self::send_any()
    }
    fn send_3<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>, _data: untra_js::JsBuffer<'s>) -> Fallible<()> {
        Self::send_any()
    }
    fn send_4<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>, _data: untra_js::JsBuffer<'s>) -> Fallible<()> {
        Self::send_any()
    }
    /// libwebrtc `reliable`: без ограничений повторов и времени жизни.
    fn reliable<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        this.config.max_packet_life_time.is_none() && this.config.max_retransmits.is_none()
    }
    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        events::event_handler(cx, &this.listeners, name)
    }
    fn set_event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: Option<JsObject<'s>>) {
        events::set_event_handler(cx, &this.listeners, name, value);
    }
}

impl EventTargetMethods<Dom> for PeerConnection {
    fn add_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<AddEventListenerOptionsOrBoolean<'s>>,
    ) {
        events::add_event_listener(cx, Target::Rtc(this), type_, listener, options);
    }

    fn remove_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<BooleanOrEventListenerOptions>,
    ) {
        events::remove_event_listener(cx, Target::Rtc(this), &type_, listener, options);
    }

    fn dispatch_event<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, event: Gc<'s, Event>) -> Fallible<bool> {
        events::dispatch_event(cx, Target::Rtc(this), event)
    }
}

impl EventTargetMethods<Dom> for DataChannel {
    fn add_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<AddEventListenerOptionsOrBoolean<'s>>,
    ) {
        events::add_event_listener(cx, Target::RtcChannel(this), type_, listener, options);
    }

    fn remove_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<BooleanOrEventListenerOptions>,
    ) {
        events::remove_event_listener(cx, Target::RtcChannel(this), &type_, listener, options);
    }

    fn dispatch_event<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, event: Gc<'s, Event>) -> Fallible<bool> {
        events::dispatch_event(cx, Target::RtcChannel(this), event)
    }
}
