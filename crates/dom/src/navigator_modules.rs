//! Объекты модулей на `Navigator` и `WorkerNavigator` (`[SameObject]`): `connection`, `geolocation`,
//! `mediaDevices`, `getBattery()` — каждый создаётся первым обращением и живёт, пока жив навигатор.

use crate::Window;
use crate::event_target::EventTargetImpl;
use crate::geolocation::Geolocation;
use crate::network_information::NetworkInformation;
use std::sync::Arc;
use untra_js::{Gc, Member, Scope, Trace};
use untra_profile::Profile;

/// Поля навигатора для объектов модулей.
#[derive(Trace)]
pub(crate) struct NavigatorModules {
    connection: Member<NetworkInformation>,
    /// `geolocation` — только у окна.
    geolocation: Member<Geolocation>,
    media_devices: Member<EventTargetImpl>,
    /// Промисы и объект `getBattery()` (у воркера метода нет).
    pub(crate) battery: Member<crate::battery::State>,
    /// Хост скрипта воркера (у окна — `None`).
    #[no_trace]
    worker_host: Option<String>,
}

impl NavigatorModules {
    pub(crate) fn new(worker_host: Option<String>) -> NavigatorModules {
        NavigatorModules {
            connection: Member::empty(),
            geolocation: Member::empty(),
            media_devices: Member::empty(),
            battery: Member::empty(),
            worker_host,
        }
    }

    /// `navigator.connection` (`NavigatorNetworkInformation`).
    pub(crate) fn connection<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        profile: &Arc<Profile>,
        window: Option<Gc<'s, Window>>,
    ) -> Gc<'s, NetworkInformation> {
        if let Some(c) = self.connection.get(cx) {
            return c;
        }
        let c = NetworkInformation::new(cx, profile.clone(), window, self.worker_host.clone());
        self.connection.set(cx, Some(c));
        c
    }

    /// `navigator.geolocation` (Blink `Geolocation::geolocation`).
    pub(crate) fn geolocation<'s>(&self, cx: &mut Scope<'s, '_>, window: Option<Gc<'s, Window>>) -> Gc<'s, Geolocation> {
        if let Some(g) = self.geolocation.get(cx) {
            return g;
        }
        let g = Geolocation::new(cx, window);
        self.geolocation.set(cx, Some(g));
        g
    }

    /// `geolocation`, если страница к нему обращалась.
    pub(crate) fn created_geolocation<'s>(&self, cx: &Scope<'s, '_>) -> Option<Gc<'s, Geolocation>> {
        self.geolocation.get(cx)
    }

    /// `navigator.mediaDevices` (`NavigatorUserMedia`).
    pub(crate) fn media_devices<'s>(&self, cx: &mut Scope<'s, '_>) -> Gc<'s, EventTargetImpl> {
        if let Some(d) = self.media_devices.get(cx) {
            return d;
        }
        let d = EventTargetImpl::new(cx, "MediaDevices");
        self.media_devices.set(cx, Some(d));
        d
    }
}
