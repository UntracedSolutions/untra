//! Что прислал композитор. Здесь события только записываются; отвечает на них цикл окна.

use wayland_client::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_output, wl_pointer, wl_region, wl_registry, wl_seat, wl_shm, wl_shm_pool,
    wl_subcompositor, wl_subsurface, wl_surface,
};
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::wp::cursor_shape::v1::client::{wp_cursor_shape_device_v1, wp_cursor_shape_manager_v1};
use wayland_protocols::wp::fractional_scale::v1::client::{wp_fractional_scale_manager_v1, wp_fractional_scale_v1};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};
use wayland_protocols::xdg::decoration::zv1::client::{
    zxdg_decoration_manager_v1, zxdg_toplevel_decoration_v1 as decoration,
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

/// Чего ждали от `wl_callback`.
pub(super) enum Tick {
    Sync,
    /// Картинка с этим номером на экране.
    Shown(u64),
}

pub(super) struct Global {
    pub name: u32,
    pub interface: String,
    pub version: u32,
}

pub(super) struct Output {
    pub wl: wl_output::WlOutput,
    pub name: u32,
    pub mode: (u32, u32),
    pub scale: u32,
    /// Окно сейчас на нём.
    pub entered: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct States {
    /// Развёрнуто или на весь экран.
    pub large: bool,
    pub fullscreen: bool,
    /// Размер сейчас меняет пользователь. Сообщают не все композиторы.
    pub resizing: bool,
    pub active: bool,
    /// Окна не видно, картинки не нужны.
    pub suspended: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Abilities {
    pub menu: bool,
    pub maximize: bool,
    pub minimize: bool,
}

#[derive(Debug)]
pub(super) enum Mouse {
    Enter { serial: u32, at: (f64, f64) },
    Motion { at: (f64, f64) },
    Leave,
    Button { serial: u32, time: u32, code: u32, pressed: bool },
}

pub(super) struct Inbox {
    /// Ещё не разобранные глобальные объекты и имена исчезнувших.
    pub globals: Vec<Global>,
    pub gone: Vec<u32>,
    pub outputs: Vec<Output>,
    pub synced: bool,
    /// Номер `configure`, на который ещё не ответили, и то, что пришло с ним.
    pub configure: Option<u32>,
    pub size: (u32, u32),
    pub states: States,
    pub bounds: (u32, u32),
    /// Рамку рисует композитор.
    pub framed: bool,
    pub abilities: Abilities,
    pub close: bool,
    /// Масштаб: дробный в 1/120 и целый.
    pub fraction: Option<u32>,
    pub whole: Option<u32>,
    pub released: Vec<wl_buffer::WlBuffer>,
    pub shown: Option<u64>,
    pub has_pointer: bool,
    pub mouse: Vec<Mouse>,
}

impl Inbox {
    pub(super) fn new() -> Inbox {
        Inbox {
            globals: Vec::new(),
            gone: Vec::new(),
            outputs: Vec::new(),
            synced: false,
            configure: None,
            size: (0, 0),
            states: States::default(),
            bounds: (0, 0),
            framed: false,
            // Композитор, который о них не говорит, умеет всё.
            abilities: Abilities { menu: true, maximize: true, minimize: true },
            close: false,
            fraction: None,
            whole: None,
            released: Vec::new(),
            shown: None,
            has_pointer: false,
            mouse: Vec::new(),
        }
    }
}

/// Отрицательных сторон не бывает; пришли — как «неизвестно».
fn side(v: i32) -> u32 {
    u32::try_from(v).unwrap_or(0)
}

/// Массив чисел протокола.
fn numbers(bytes: &[u8]) -> impl Iterator<Item = u32> + '_ {
    bytes.as_chunks::<4>().0.iter().map(|&b| u32::from_ne_bytes(b))
}

impl Dispatch<wl_registry::WlRegistry, ()> for Inbox {
    fn event(
        inbox: &mut Inbox,
        _: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Inbox>,
    ) {
        match event {
            wl_registry::Event::Global { name, interface, version } => {
                inbox.globals.push(Global { name, interface, version });
            }
            wl_registry::Event::GlobalRemove { name } => inbox.gone.push(name),
            _ => {}
        }
    }
}

impl Dispatch<wl_callback::WlCallback, Tick> for Inbox {
    fn event(
        inbox: &mut Inbox,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        tick: &Tick,
        _: &Connection,
        _: &QueueHandle<Inbox>,
    ) {
        match tick {
            Tick::Sync => inbox.synced = true,
            Tick::Shown(number) => inbox.shown = Some(*number),
        }
    }
}

impl Dispatch<wl_output::WlOutput, ()> for Inbox {
    fn event(
        inbox: &mut Inbox,
        wl: &wl_output::WlOutput,
        event: wl_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Inbox>,
    ) {
        let Some(output) = inbox.outputs.iter_mut().find(|o| o.wl == *wl) else { return };
        match event {
            wl_output::Event::Mode { flags: WEnum::Value(flags), width, height, .. }
                if flags.contains(wl_output::Mode::Current) =>
            {
                output.mode = (side(width), side(height));
            }
            wl_output::Event::Scale { factor } => output.scale = side(factor).max(1),
            _ => {}
        }
    }
}

impl Dispatch<wl_surface::WlSurface, ()> for Inbox {
    fn event(
        inbox: &mut Inbox,
        _: &wl_surface::WlSurface,
        event: wl_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Inbox>,
    ) {
        let (output, entered) = match event {
            wl_surface::Event::Enter { output } => (output, true),
            wl_surface::Event::Leave { output } => (output, false),
            wl_surface::Event::PreferredBufferScale { factor } => {
                inbox.whole = Some(side(factor).max(1));
                return;
            }
            _ => return,
        };
        if let Some(output) = inbox.outputs.iter_mut().find(|o| o.wl == output) {
            output.entered = entered;
        }
    }
}

impl Dispatch<wl_buffer::WlBuffer, ()> for Inbox {
    fn event(
        inbox: &mut Inbox,
        wl: &wl_buffer::WlBuffer,
        _: wl_buffer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Inbox>,
    ) {
        inbox.released.push(wl.clone());
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for Inbox {
    fn event(
        _: &mut Inbox,
        base: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Inbox>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            base.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for Inbox {
    fn event(
        inbox: &mut Inbox,
        _: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Inbox>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            inbox.configure = Some(serial);
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for Inbox {
    fn event(
        inbox: &mut Inbox,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Inbox>,
    ) {
        match event {
            xdg_toplevel::Event::Configure { width, height, states } => {
                let has = |state: xdg_toplevel::State| numbers(&states).any(|s| s == u32::from(state));
                let fullscreen = has(xdg_toplevel::State::Fullscreen);
                inbox.size = (side(width), side(height));
                inbox.states = States {
                    large: fullscreen || has(xdg_toplevel::State::Maximized),
                    fullscreen,
                    resizing: has(xdg_toplevel::State::Resizing),
                    active: has(xdg_toplevel::State::Activated),
                    suspended: has(xdg_toplevel::State::Suspended),
                };
            }
            xdg_toplevel::Event::ConfigureBounds { width, height } => inbox.bounds = (side(width), side(height)),
            xdg_toplevel::Event::WmCapabilities { capabilities } => {
                let has = |c: xdg_toplevel::WmCapabilities| numbers(&capabilities).any(|v| v == u32::from(c));
                inbox.abilities = Abilities {
                    menu: has(xdg_toplevel::WmCapabilities::WindowMenu),
                    maximize: has(xdg_toplevel::WmCapabilities::Maximize),
                    minimize: has(xdg_toplevel::WmCapabilities::Minimize),
                };
            }
            xdg_toplevel::Event::Close => inbox.close = true,
            _ => {}
        }
    }
}

impl Dispatch<decoration::ZxdgToplevelDecorationV1, ()> for Inbox {
    fn event(
        inbox: &mut Inbox,
        _: &decoration::ZxdgToplevelDecorationV1,
        event: decoration::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Inbox>,
    ) {
        if let decoration::Event::Configure { mode } = event {
            inbox.framed = mode == WEnum::Value(decoration::Mode::ServerSide);
        }
    }
}

impl Dispatch<wp_fractional_scale_v1::WpFractionalScaleV1, ()> for Inbox {
    fn event(
        inbox: &mut Inbox,
        _: &wp_fractional_scale_v1::WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Inbox>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            inbox.fraction = Some(scale);
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for Inbox {
    fn event(
        inbox: &mut Inbox,
        _: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Inbox>,
    ) {
        if let wl_seat::Event::Capabilities { capabilities: WEnum::Value(has) } = event {
            inbox.has_pointer = has.contains(wl_seat::Capability::Pointer);
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for Inbox {
    fn event(
        inbox: &mut Inbox,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Inbox>,
    ) {
        let next = match event {
            wl_pointer::Event::Enter { serial, surface_x, surface_y, .. } => {
                Mouse::Enter { serial, at: (surface_x, surface_y) }
            }
            wl_pointer::Event::Motion { surface_x, surface_y, .. } => Mouse::Motion { at: (surface_x, surface_y) },
            wl_pointer::Event::Leave { .. } => Mouse::Leave,
            wl_pointer::Event::Button { serial, time, button, state } => {
                let pressed = state == WEnum::Value(wl_pointer::ButtonState::Pressed);
                Mouse::Button { serial, time, code: button, pressed }
            }
            _ => return,
        };
        // Из движений подряд важно последнее.
        if let (Mouse::Motion { .. }, Some(last @ Mouse::Motion { .. })) = (&next, inbox.mouse.last_mut()) {
            *last = next;
        } else {
            inbox.mouse.push(next);
        }
    }
}

delegate_noop!(Inbox: ignore wl_compositor::WlCompositor);
delegate_noop!(Inbox: ignore wl_region::WlRegion);
delegate_noop!(Inbox: ignore wl_shm::WlShm);
delegate_noop!(Inbox: ignore wl_shm_pool::WlShmPool);
delegate_noop!(Inbox: ignore wl_subcompositor::WlSubcompositor);
delegate_noop!(Inbox: ignore wl_subsurface::WlSubsurface);
delegate_noop!(Inbox: ignore wp_cursor_shape_device_v1::WpCursorShapeDeviceV1);
delegate_noop!(Inbox: ignore wp_cursor_shape_manager_v1::WpCursorShapeManagerV1);
delegate_noop!(Inbox: ignore wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1);
delegate_noop!(Inbox: ignore wp_viewport::WpViewport);
delegate_noop!(Inbox: ignore wp_viewporter::WpViewporter);
delegate_noop!(Inbox: ignore zxdg_decoration_manager_v1::ZxdgDecorationManagerV1);
