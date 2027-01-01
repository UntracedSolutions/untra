// Перенесено из Chromium 157.0.8103.78: third_party/blink/renderer/modules/netinfo/
// network_information.cc (Copyright 2014 The Chromium Authors) и
// third_party/blink/renderer/platform/network/network_state_notifier.cc (`RoundRtt`,
// `RoundMbps`; Copyright (C) 2008 Apple Inc. All Rights Reserved.). Use of this source code
// is governed by a BSD-style license that can be found in the LICENSE file
// (third_party/chromium-data/LICENSE).

//! `NetworkInformation` (`navigator.connection`, WICG Network Information): оценка качества
//! сети — из профиля (`connection`). На настольных ОС `type`, `downlinkMax` и `ontypechange`
//! не выставлены (`[RuntimeEnabled=NetInfoDownlinkMax]`: stable только Android и ChromeOS).
//!
//! Шум по хосту — как `NetworkStateNotifier::GetRandomMultiplier` (`network_state_notifier.cc`):
//! множитель 0.90–1.10 от `GetHash(host)` (`HashString24`) и соли рендерера; у Chrome соль
//! случайна на процесс, здесь — `derive::blink_salt` (вывод из `meta.id`, ADR 101). Профиль
//! несёт сырые оценки (`rtt_raw_ms`, `downlink_raw_kbps`). Значения не меняются, событие
//! `change` не наступает.

use crate::events::{self, Listeners, Target};
use crate::{Dom, Event, Window};
use std::sync::Arc;
use untra_bindings::{
    AddEventListenerOptionsOrBoolean, BooleanOrEventListenerOptions, EffectiveConnectionType,
    EventTargetMethods, NetworkInformationMethods,
};
use untra_js::{Fallible, Gc, JsObject, Member, MemberVec, Scope, Trace, Wrappable, WrapperSlot};
use untra_profile::{Profile, derive};
use untra_profile::types::EffectiveType;

/// `navigator.connection` (один на `Navigator`, `[SameObject]`).
#[derive(Trace)]
pub struct NetworkInformation {
    wrapper: WrapperSlot,
    pub(crate) listeners: Listeners,
    #[no_trace]
    profile: Arc<Profile>,
    /// Окно-владелец: хост — по его URL при каждом обращении (`KURL::Host()` контекста).
    window: Member<Window>,
    /// Хост скрипта воркера (у окна — `None`).
    #[no_trace]
    worker_host: Option<String>,
}

impl NetworkInformation {
    pub(crate) fn new<'s>(
        cx: &mut Scope<'s, '_>,
        profile: Arc<Profile>,
        window: Option<Gc<'s, Window>>,
        worker_host: Option<String>,
    ) -> Gc<'s, NetworkInformation> {
        let n = Gc::new(
            cx,
            NetworkInformation {
                wrapper: WrapperSlot::new(),
                listeners: MemberVec::new(),
                profile,
                window: Member::empty(),
                worker_host,
            },
        );
        if let Some(w) = window {
            n.window.set(cx, Some(w));
        }
        n
    }

    /// Хост контекста выполнения, чьим шумом округляются значения.
    /// Нет хоста (`about:blank`, `data:`, `file:`, `blob:`-воркер) — `None`.
    fn host(&self, cx: &mut Scope<'_, '_>) -> Option<String> {
        let h = match self.window.get(cx) {
            Some(w) => w.kurl(cx).host().to_owned(),
            None => self.worker_host.clone().unwrap_or_default(),
        };
        (!h.is_empty()).then_some(h)
    }
}

impl Wrappable for NetworkInformation {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "NetworkInformation"
    }
}

/// `NetworkStateNotifier::GetRandomMultiplier`: `0.9 + ((GetHash(host) + salt) % 21) × 0.01`
/// (`unsigned`, сумма по модулю 2^32).
/// Без хоста — 1.0 (`if (!host) return 1.0`).
fn random_multiplier(host: Option<&str>, salt: u8) -> f64 {
    let Some(host) = host else { return 1.0 };
    0.9 + f64::from(crate::wtf_hash::string_hash(host).wrapping_add(u32::from(salt)) % 21) * 0.01
}

/// `RoundRtt`: ×множитель, потолок 3 с, округление до 50 мс (`TimeDelta::RoundToMultiple`:
/// в микросекундах, половина — вверх), затем целые мс.
pub(crate) fn round_rtt(host: Option<&str>, rtt_raw_ms: u32, salt: u8) -> u64 {
    const MAX_US: i64 = 3_000_000;
    const GRANULARITY_US: i64 = 50_000;
    let us = ((f64::from(rtt_raw_ms) * 1000.0 * random_multiplier(host, salt)) as i64).min(MAX_US);
    let shifted = us + GRANULARITY_US / 2;
    ((shifted - shifted % GRANULARITY_US) / 1000) as u64
}

/// `RoundMbps`: кбит/с × множитель, потолок 10 000, корзины по 50 (`std::round`), в Мбит/с.
pub(crate) fn round_mbps(host: Option<&str>, downlink_raw_kbps: u32, salt: u8) -> f64 {
    const BUCKET_KBPS: f64 = 50.0;
    const MAX_KBPS: f64 = 10.0 * 1000.0;
    let kbps = (f64::from(downlink_raw_kbps) * random_multiplier(host, salt)).min(MAX_KBPS);
    (kbps / BUCKET_KBPS).round() * BUCKET_KBPS / 1000.0
}

impl NetworkInformationMethods<Dom> for NetworkInformation {
    /// `EffectiveConnectionTypeToEnum` (Unknown и Offline — `4g`; в профиле их нет).
    fn effective_type<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> EffectiveConnectionType {
        match this.profile.connection.effective_type {
            EffectiveType::Slow2g => EffectiveConnectionType::Slow2g,
            EffectiveType::G2 => EffectiveConnectionType::V2g,
            EffectiveType::G3 => EffectiveConnectionType::V3g,
            EffectiveType::G4 => EffectiveConnectionType::V4g,
        }
    }
    fn rtt<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u64 {
        round_rtt(this.host(cx).as_deref(), this.profile.connection.rtt_raw_ms, derive::blink_salt(&this.profile))
    }
    fn downlink<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        round_mbps(this.host(cx).as_deref(), this.profile.connection.downlink_raw_kbps, derive::blink_salt(&this.profile))
    }
    fn save_data<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        this.profile.connection.save_data
    }
    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        events::event_handler(cx, &this.listeners, name)
    }
    fn set_event_handler<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        name: &'static str,
        value: Option<JsObject<'s>>,
    ) {
        events::set_event_handler(cx, &this.listeners, name, value);
    }
}

impl EventTargetMethods<Dom> for NetworkInformation {
    fn add_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<AddEventListenerOptionsOrBoolean<'s>>,
    ) {
        events::add_event_listener(cx, Target::NetInfo(this), type_, listener, options);
    }

    fn remove_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<BooleanOrEventListenerOptions>,
    ) {
        events::remove_event_listener(cx, Target::NetInfo(this), &type_, listener, options);
    }

    fn dispatch_event<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, event: Gc<'s, Event>) -> Fallible<bool> {
        events::dispatch_event(cx, Target::NetInfo(this), event)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiplier_range() {
        for salt in 1..=20 {
            let m = random_multiplier(Some("example.test"), salt);
            assert!((0.9..=1.1 + 1e-9).contains(&m), "{m}");
        }
    }

    #[test]
    fn no_host_has_no_noise() {
        assert_eq!(random_multiplier(None, 7), 1.0);
        assert_eq!(round_rtt(None, 120, 7), 100);
        assert_eq!(round_mbps(None, 1400, 7), 1.4);
    }

    #[test]
    fn rtt_rounding() {
        // Потолок и шаг не зависят от множителя на краях.
        assert_eq!(round_rtt(Some("a.test"), 0, 1), 0);
        assert_eq!(round_rtt(Some("a.test"), 100_000, 1), 3000);
        assert_eq!(round_rtt(Some("a.test"), 87, 3) % 50, 0);
    }

    #[test]
    fn mbps_rounding() {
        assert_eq!(round_mbps(Some("a.test"), 0, 1), 0.0);
        assert_eq!(round_mbps(Some("a.test"), 50_000, 1), 10.0);
        let v = round_mbps(Some("a.test"), 1450, 7) * 1000.0;
        assert!((v / 50.0 - (v / 50.0).round()).abs() < 1e-9);
    }
}
