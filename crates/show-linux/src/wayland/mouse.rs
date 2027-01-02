//! Указатель над окном: своя полоса заголовка, края и вид курсора. На странице ввод не отражается.

use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_pointer::WlPointer;
use wayland_client::protocol::wl_shm::Format;
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::{Shape, WpCursorShapeDeviceV1};
use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;

use super::inbox::Mouse;
use super::shm::Buffers;
use super::{Surface, Window, whole};
use crate::bar::{Button, Spot};
use crate::window::Fail;

/// Коды кнопок ядра.
const LEFT: u32 = 0x110;
const RIGHT: u32 = 0x111;
/// Второй щелчок не позже этого, мс.
const DOUBLE: u32 = 400;

/// Курсор для композитора, который сам форм не рисует: `X` — чёрное, `.` — белое.
const ARROW: [&str; 16] = [
    "X          ",
    "XX         ",
    "X.X        ",
    "X..X       ",
    "X...X      ",
    "X....X     ",
    "X.....X    ",
    "X......X   ",
    "X.......X  ",
    "X........X ",
    "X.....XXXXX",
    "X..X..X    ",
    "X.X X..X   ",
    "XX  X..X   ",
    "X    X..X  ",
    "     XXX   ",
];

pub(super) struct Pointer {
    wl: WlPointer,
    shapes: Option<WpCursorShapeDeviceV1>,
    arrow: Option<Surface>,
    /// Номер входа указателя в окно: без него курсор не сменить.
    entered: Option<u32>,
    at: (f64, f64),
    spot: Option<Spot>,
    pressed: Option<Button>,
    clicked: Option<u32>,
}

impl Pointer {
    pub(super) fn hot(&self) -> Option<Button> {
        match self.spot {
            Some(Spot::Button(button)) => Some(button),
            _ => None,
        }
    }

    pub(super) fn released(&mut self, buffer: &WlBuffer) {
        if let Some(arrow) = &mut self.arrow {
            arrow.buffers.released(buffer);
        }
    }
}

impl Window {
    /// Разбирает накопленное от указателя.
    pub(super) fn mouse(&mut self) -> Result<(), Fail> {
        if self.pointer.is_none() && self.link.inbox.has_pointer {
            if let Some(seat) = &self.seat {
                let wl = seat.get_pointer(&self.qh, ());
                let shapes = self.cursors.as_ref().map(|c| c.get_pointer(&wl, &self.qh, ()));
                self.pointer = Some(Pointer {
                    wl,
                    shapes,
                    arrow: None,
                    entered: None,
                    at: (0.0, 0.0),
                    spot: None,
                    pressed: None,
                    clicked: None,
                });
            }
        } else if !self.link.inbox.has_pointer
            && let Some(pointer) = self.pointer.take()
        {
            // Сам указатель освобождается с версии 3, раньше — только вместе с соединением.
            if let Some(shapes) = &pointer.shapes {
                shapes.destroy();
            }
            if wayland_client::Proxy::version(&pointer.wl) >= 3 {
                pointer.wl.release();
            }
            self.redraw_bar = self.bar > 0;
        }
        for event in std::mem::take(&mut self.link.inbox.mouse) {
            self.mouse_event(&event)?;
        }
        Ok(())
    }

    fn mouse_event(&mut self, event: &Mouse) -> Result<(), Fail> {
        let (look, height, bar) = (self.look(), self.size.window.1, self.bar);
        let Some(pointer) = &mut self.pointer else { return Ok(()) };
        let before = pointer.spot;
        match *event {
            Mouse::Enter { serial, at } => (pointer.entered, pointer.at) = (Some(serial), at),
            Mouse::Motion { at } => pointer.at = at,
            Mouse::Leave => (pointer.entered, pointer.pressed) = (None, None),
            Mouse::Button { serial, time, code, pressed } => {
                let spot = pointer.spot;
                // Отпускание первого щелчка счёт не сбрасывает.
                let twice = pressed && pointer.clicked.take().is_some_and(|last| time.wrapping_sub(last) < DOUBLE);
                let released = if pressed { None } else { pointer.pressed.take() };
                if let (Some(Spot::Button(button)), LEFT, true) = (spot, code, pressed) {
                    pointer.pressed = Some(button);
                }
                if let (Some(Spot::Bar), LEFT, true, false) = (spot, code, pressed, twice) {
                    pointer.clicked = Some(time);
                }
                self.click(spot, serial, code, pressed, twice, released);
                return Ok(());
            }
        }
        let over = pointer.entered.is_some();
        pointer.spot = over.then(|| if bar > 0 { look.spot(pointer.at, height) } else { Spot::Picture });
        let (now, entered) = (pointer.spot, matches!(event, Mouse::Enter { .. }));
        let hot = |spot: Option<Spot>| spot.filter(|s| matches!(s, Spot::Button(_)));
        self.redraw_bar |= hot(before) != hot(now);
        if over && (entered || cursor(before) != cursor(now)) {
            self.show_cursor(cursor(now))?;
        }
        Ok(())
    }

    /// `released` — кнопка, которую нажимали перед этим отпусканием.
    fn click(
        &mut self,
        spot: Option<Spot>,
        serial: u32,
        code: u32,
        pressed: bool,
        twice: bool,
        released: Option<Button>,
    ) {
        let (Some(seat), can) = (&self.seat, self.link.inbox.abilities) else { return };
        match (spot, code, pressed) {
            (Some(Spot::Edge(edge)), LEFT, true) => {
                if let Ok(edge) = ResizeEdge::try_from(edge) {
                    self.top.resize(seat, serial, edge);
                }
            }
            (Some(Spot::Bar), LEFT, true) if twice && can.maximize => self.maximize(),
            (Some(Spot::Bar), LEFT, true) => self.top._move(seat, serial),
            (Some(Spot::Bar), RIGHT, true) if can.menu => {
                let at = self.pointer.as_ref().map_or((0.0, 0.0), |p| p.at);
                self.top.show_window_menu(seat, serial, at.0 as i32, at.1 as i32);
            }
            (Some(Spot::Button(button)), LEFT, false) if released == Some(button) => match button {
                Button::Minimize => self.top.set_minimized(),
                Button::Maximize => self.maximize(),
                Button::Close => self.link.inbox.close = true,
            },
            _ => {}
        }
    }

    fn maximize(&self) {
        if self.states.large {
            self.top.unset_maximized();
        } else {
            self.top.set_maximized();
        }
    }

    fn show_cursor(&mut self, shape: Shape) -> Result<(), Fail> {
        let Some(pointer) = &mut self.pointer else { return Ok(()) };
        let Some(serial) = pointer.entered else { return Ok(()) };
        if let Some(shapes) = &pointer.shapes {
            shapes.set_shape(serial, shape);
            return Ok(());
        }
        let arrow = match &mut pointer.arrow {
            Some(arrow) => arrow,
            none => {
                let wl = self.compositor.create_surface(&self.qh, ());
                let mut arrow = Surface { wl, viewport: None, buffers: Buffers::new(Format::Argb8888) };
                // Целый масштаб: дробный курсору не нужен.
                let times = if wayland_client::Proxy::version(&arrow.wl) < 3 { 1 } else { self.scale.div_ceil(120) };
                let (size, bgra) = draw_arrow(times);
                if let Some(buffer) = arrow.buffers.fill(&self.shm, &self.qh, size, &bgra)? {
                    if times > 1 {
                        arrow.wl.set_buffer_scale(whole(times));
                    }
                    arrow.attach(&buffer);
                    arrow.wl.commit();
                }
                none.insert(arrow)
            }
        };
        pointer.wl.set_cursor(serial, Some(&arrow.wl), 0, 0);
        Ok(())
    }
}

fn cursor(spot: Option<Spot>) -> Shape {
    let Some(Spot::Edge(edge)) = spot else { return Shape::Default };
    match edge {
        1 | 2 => Shape::NsResize,
        4 | 8 => Shape::EwResize,
        5 | 10 => Shape::NwseResize,
        _ => Shape::NeswResize,
    }
}

fn draw_arrow(times: u32) -> ((u32, u32), Vec<u8>) {
    let many = times as usize;
    let size = (ARROW[0].len() as u32 * times, ARROW.len() as u32 * times);
    let mut bgra = Vec::new();
    for row in ARROW {
        for _ in 0..many {
            for dot in row.bytes() {
                let px: [u8; 4] = match dot {
                    b'X' => [0, 0, 0, 255],
                    b'.' => [255; 4],
                    _ => [0; 4],
                };
                bgra.extend_from_slice(&px.repeat(many));
            }
        }
    }
    (size, bgra)
}
