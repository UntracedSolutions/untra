use std::io::Read;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use super::fake_wayland::{BASIC, Request, Server};
use super::{CALM, QUICK, Socket, refused, soon};
use crate::window::{Limits, Window};

const MAXIMIZED: u32 = 1;
const FULLSCREEN: u32 = 2;
const RESIZING: u32 = 3;
const ACTIVATED: u32 = 4;
const SUSPENDED: u32 = 9;
/// Высота своей полосы.
const BAR: u32 = 32;

fn modern() -> Vec<(&'static str, u32)> {
    let mut all = BASIC.to_vec();
    all.extend([("wp_viewporter", 1), ("wp_fractional_scale_manager_v1", 1), ("wl_seat", 5)]);
    all.push(("zxdg_decoration_manager_v1", 1));
    all
}

fn open(want: (u32, u32), globals: Vec<(&'static str, u32)>, limits: Limits) -> (Window, Server) {
    let socket = Socket::new();
    let places = socket.wayland();
    let accepted = std::thread::spawn(move || Server::start(socket.accept(), globals));
    let window = Window::open_at(places, "t", want, Limits { open: CALM.open, ..limits }).expect("окно");
    (window, accepted.join().expect("сервер"))
}

fn geometry(server: &Server) -> Option<(i32, i32)> {
    server.lock().last("xdg_surface", 3).map(|r| (r.arg(2), r.arg(3)))
}

fn solid(w: u32, h: u32) -> Vec<u8> {
    vec![9; (w * h * 4) as usize]
}

#[test]
fn silent_and_broken_compositors_are_errors() {
    let socket = Socket::new();
    let start = Instant::now();
    assert!(refused(socket.wayland(), QUICK).contains("Wayland display /"));
    assert!(start.elapsed() >= QUICK.open);

    let socket = Socket::new();
    let places = socket.wayland();
    let server = std::thread::spawn(move || drop(socket.accept()));
    assert!(refused(places, CALM).contains("Wayland display /"));
    server.join().expect("сервер");
}

/// Композитор без нужного — окно открывается в X11.
#[test]
fn poor_compositor_falls_back_to_x11() {
    let (wayland, x11) = (Socket::new(), Socket::new());
    let places = crate::window::Places { x11: x11.x11().x11, ..wayland.wayland() };
    let poor = std::thread::spawn(move || Server::start(wayland.accept(), vec![]));
    let rich = std::thread::spawn(move || super::fake_x11::Server::start(x11.accept()));
    let window = Window::open_at(places, "t", (320, 200), CALM).expect("окно");
    assert_eq!(window.size(), (320, 200));
    poor.join().expect("сервер");
    assert!(rich.join().expect("сервер").lock().window != 0);
}

/// Композитор принял соединение и молчит: до рабочего X11 очередь доходит в срок.
#[test]
fn silent_compositor_leaves_time_for_x11() {
    let (wayland, x11) = (Socket::new(), Socket::new());
    let places = crate::window::Places { x11: x11.x11().x11, ..wayland.wayland() };
    let rich = std::thread::spawn(move || super::fake_x11::Server::start(x11.accept()));
    let limits = Limits { open: Duration::from_secs(6), ..CALM };
    let window = Window::open_at(places, "t", (320, 200), limits).expect("окно");
    assert_eq!(window.size(), (320, 200));
    rich.join().expect("сервер");
    let mut silent = wayland.accept();
    silent.set_read_timeout(Some(CALM.open)).expect("срок чтения");
    silent.read_to_end(&mut Vec::new()).expect("соединение закрыто");
}

/// Размер развёрнутого окна навязан, но не любой: память под него заводим мы.
#[test]
fn absurd_size_is_cut() {
    for globals in [modern(), BASIC.to_vec()] {
        let (window, server) = open((320, 200), globals, CALM);
        window.time_paints();
        server.configure((i32::MAX as u32, i32::MAX as u32), &[MAXIMIZED]);
        soon("размер", || geometry(&server) == Some((32_767, 32_767)));
        // Растянуть её самим — гигабайты; окно пропускает такую и живёт дальше.
        window.present(320, 200, solid(320, 200));
        server.configure((i32::MAX as u32, 600), &[MAXIMIZED]);
        soon("размер", || geometry(&server) == Some((32_767, 600)));
        server.configure((352, 232), &[ACTIVATED]);
        soon("размер", || window.size() == (320, 200));
        window.present(320, 200, solid(320, 200));
        soon("картинка показана", || window.painted().iter().any(|p| p.0 == 2));
    }
}

#[test]
fn shows_last_picture_and_reports_it() {
    for globals in [modern(), BASIC.to_vec()] {
        let (window, server) = open((320, 200), globals, CALM);
        assert_eq!((window.size(), window.dpi(), window.closed()), ((320, 200), 96, false));
        assert_eq!(geometry(&server), Some((320, 200 + BAR as i32)));
        assert!(window.caption().is_some_and(|room| room.0 > 100 && room.1 == BAR));
        window.set_caption(2, 2, vec![255; 4]);
        window.set_caption(2, 2, vec![255; 3]);
        window.time_paints();
        window.present(4, 4, vec![0; 3]);
        window.present(320, 200, solid(320, 200));
        let mut paints = Vec::new();
        soon("картинка показана", || {
            paints.extend(window.painted());
            !paints.is_empty()
        });
        assert_eq!(paints.iter().map(|p| p.0).collect::<Vec<_>>(), [2]);
        drop(window);
        soon("соединение закрыто", || server.lock().gone);
    }
}

/// Пока композитор не показал картинку, следующие не уходят; потом уходит только последняя.
#[test]
fn slow_compositor_gets_last_picture_only() {
    let (window, server) = open((64, 64), modern(), CALM);
    window.time_paints();
    server.hold.store(true, Ordering::Relaxed);
    window.present(64, 64, solid(64, 64));
    soon("первая отдана", || server.lock().count("wl_surface", 3) == 1);
    for _ in 0..20 {
        window.present(64, 64, solid(64, 64));
    }
    window.set_title("метка");
    soon("всё принято", || server.lock().count("xdg_toplevel", 2) == 2);
    assert_eq!(server.lock().count("wl_surface", 3), 1);
    server.hold.store(false, Ordering::Relaxed);
    server.show();
    let mut numbers = Vec::new();
    soon("последняя показана", || {
        numbers.extend(window.painted().iter().map(|p| p.0));
        numbers.contains(&21)
    });
    assert_eq!(numbers, [1, 21]);
}

#[test]
fn sizes_follow_compositor_and_keep_proportions() {
    let (window, server) = open((800, 400), modern(), CALM);
    server.configure((600, 900), &[ACTIVATED]);
    soon("размер", || window.size() == (600, 300));
    soon("окно", || geometry(&server) == Some((600, 300 + BAR as i32)));
    // Развёрнуто: окно занимает всё, картинка вписана.
    server.configure((1920, 1080), &[MAXIMIZED, ACTIVATED]);
    soon("развёрнуто", || geometry(&server) == Some((1920, 1080)));
    soon("размер", || window.size() == (1920, 960));
    window.set_aspect(0, 7);
    window.set_aspect(1, 1);
    soon("размер", || window.size() == (1048, 1048));
    // Возврат: окно с новыми пропорциями не выходит за предложенное.
    server.configure((600, 332), &[ACTIVATED]);
    soon("размер", || window.size() == (300, 300));
    server.configure((600, 332), &[SUSPENDED]);
    soon("не видно", || window.size() == (0, 0));
    server.configure((600, 332), &[]);
    soon("видно", || window.size() == (300, 300));
}

/// Рамку рисует композитор, а толщину её не сообщает: сам размер окно выбирает с запасом под неё, навязанный не урезает.
#[test]
fn own_choice_leaves_room_for_compositor_frame() {
    let (window, server) = open((1280, 720), modern(), CALM);
    server.event("zxdg_toplevel_decoration_v1", 0, &[2]);
    server.event("xdg_toplevel", 2, &[1920, 1080]);
    server.configure((0, 0), &[ACTIVATED]);
    let shows = |what: &str, size| soon(what, || geometry(&server) == Some(size));
    shows("без полосы", (1280, 720));
    window.set_aspect(100, 10000);
    shows("высокая страница", (10, 1080 - BAR as i32));
    let least = server.lock().last("xdg_toplevel", 8).map(|r| (r.arg(0), r.arg(1)));
    assert_eq!(least, Some((10, 1080 - BAR as i32)));
    // Прилипание, растягивание, развёрнуто и весь экран — как предложено; возврат — к выбранному.
    server.configure((400, 1080), &[ACTIVATED]);
    shows("прилипание", (11, 1080));
    server.configure((900, 1070), &[ACTIVATED, RESIZING]);
    shows("растягивание", (11, 1070));
    for (what, state) in [("развёрнуто", MAXIMIZED), ("весь экран", FULLSCREEN)] {
        server.configure((1920, 1080), &[ACTIVATED, state]);
        shows(what, (1920, 1080));
        server.configure((11, 1070), &[ACTIVATED]);
        shows("возврат", (11, 1070));
    }
    window.set_aspect(1, 100);
    window.set_aspect(1, 200);
    shows("снова сама", (5, 1080 - BAR as i32));
}

#[test]
fn fractional_scale_gives_pixels() {
    let (window, server) = open((640, 360), modern(), CALM);
    server.event("wp_fractional_scale_v1", 0, &[180]);
    soon("масштаб", || (window.dpi(), window.size()) == (144, (960, 540)));
    window.present(960, 540, solid(960, 540));
    soon("картинка", || {
        server.lock().last("wl_shm_pool", 0).is_some_and(|r| (r.arg(2), r.arg(3)) == (960, 540))
    });
    assert!(server.lock().log.iter().any(|r| r.interface == "wp_viewport" && r.opcode == 2 && r.arg(0) == 640));
}

/// Картинка с полями начинается с целого пикселя и занимает столько пикселей, сколько говорит `size`.
#[test]
fn picture_in_fields_lies_on_whole_pixels() {
    // Место и размер картинки, посланные вместе с размером окна `window` или после него, в логических точках.
    let placed = |server: &Server, window: (u32, u32)| {
        let seen = server.lock();
        let size = |r: &Request| (r.arg(2) as u32, r.arg(3) as u32);
        let from = seen.log.iter().rposition(|r| r.interface == "xdg_surface" && r.opcode == 3 && size(r) == window)?;
        let at = from + seen.log[from..].iter().position(|r| r.interface == "wl_subsurface" && r.opcode == 1)?;
        let to = seen.log[at..].iter().find(|r| r.interface == "wp_viewport" && r.opcode == 2)?;
        let pair = |r: &Request| (r.arg(0) as u32, r.arg(1) as u32);
        Some((pair(&seen.log[at]), pair(to)))
    };
    let (window, server) = open((640, 360), modern(), CALM);
    // У 121 целый пиксель — только через 120 точек: рядом с ним картинка встаёт на него, иначе остаётся посередине.
    let rare = |middle: u32| Some((middle + 60) / 120 * 120).filter(|at| at.abs_diff(middle) <= 10).unwrap_or(middle);
    for scale in [150, 180, 210, 132, 160, 240, 121] {
        server.event("wp_fractional_scale_v1", 0, &[scale]);
        soon("масштаб", || window.dpi() == (scale * 4 + 2) / 5);
        // Те же размеры окна уже были при прежнем масштабе.
        server.lock().log.clear();
        for aspect in [(391, 844), (1600, 501), (1, 1)] {
            window.set_aspect(aspect.0, aspect.1);
            for size in [(1279, 721), (1280, 720), (1281, 719), (1283, 863)] {
                server.configure(size, &[MAXIMIZED, ACTIVATED]);
                let mut found = None;
                soon("место картинки", || {
                    found = placed(&server, size);
                    // Пропорции могли ещё не дойти.
                    found.is_some_and(|(_, (w, h))| (w * aspect.1).abs_diff(h * aspect.0) < aspect.0.max(aspect.1))
                });
                let ((x, y), (w, h)) = found.expect("место");
                let pixel = |v: u32| (v * scale + 60) / 120;
                let seen = (pixel(x + w) - pixel(x), pixel(y + h) - pixel(y));
                soon("размер", || window.size() == seen);
                let what = format!("{scale} {aspect:?} {size:?}: {x},{y} {w}x{h}");
                let middle = ((size.0 - w) / 2, BAR + (size.1 - BAR - h) / 2);
                let shift = (x.abs_diff(middle.0), y.abs_diff(middle.1));
                if scale == 121 {
                    assert_eq!((x, y), (rare(middle.0), rare(middle.1)), "{what}");
                } else if scale.is_multiple_of(120) {
                    assert_eq!(shift, (0, 0), "{what}");
                } else {
                    assert!((x * scale).is_multiple_of(120) && shift.0 <= 5 && shift.1 <= 5, "{what}");
                    // Без полей сверху и снизу двигать нечего: место задаёт полоса.
                    assert!((y * scale).is_multiple_of(120) || size.1 - BAR - h < 10, "{what}");
                }
            }
        }
    }
}

/// Растянутая картинка уходит с каймой, и показывается то, что внутри неё; один к одному — без каймы.
#[test]
fn stretched_picture_has_edge_outside_view() {
    let (window, server) = open((640, 360), modern(), CALM);
    let sent = |size: (i32, i32), view: [i32; 4]| {
        soon("картинка", || {
            let seen = server.lock();
            let buffer = seen.last("wl_shm_pool", 0).is_some_and(|r| (r.arg(2), r.arg(3)) == size);
            buffer && seen.last("wp_viewport", 1).is_some_and(|r| [0, 1, 2, 3].map(|i| r.arg(i)) == view)
        });
    };
    window.present(64, 36, solid(64, 36));
    sent((66, 38), [256, 256, 64 * 256, 36 * 256]);
    window.present(640, 360, solid(640, 360));
    sent((640, 360), [-256; 4]);
}

/// Без `wp_viewporter` картинку растягиваем сами, масштаб целый.
#[test]
fn whole_scale_without_viewporter() {
    let (window, server) = open((320, 200), BASIC.to_vec(), CALM);
    server.event("wl_output", 3, &[2]);
    soon("масштаб", || (window.dpi(), window.size()) == (192, (640, 400)));
    window.present(64, 40, solid(64, 40));
    soon("картинка", || {
        server.lock().last("wl_shm_pool", 0).is_some_and(|r| (r.arg(2), r.arg(3)) == (640, 400))
    });
}

/// Своя полоса: кнопки, перетаскивание, края.
#[test]
fn own_bar_works_with_pointer() {
    let (window, server) = open((400, 300), modern(), CALM);
    soon("указатель", || server.lock().count("wl_seat", 0) == 1);
    let fixed = |v: u32| v * 256;
    let surface = server.lock().last("xdg_wm_base", 2).map(|r| r.arg(1) as u32).expect("поверхность");
    let to = |x: u32, y: u32| server.event("wl_pointer", 2, &[0, fixed(x), fixed(y)]);
    let button = |time: u32, state: u32| server.event("wl_pointer", 3, &[5, time, 0x110, state]);
    let click = |time: u32| [1, 0].map(|state| button(time, state));
    let asked = |opcode: u32| soon("запрос окна", || server.lock().count("xdg_toplevel", opcode) > 0);
    server.event("wl_pointer", 0, &[3, surface, fixed(200), fixed(100)]);
    // На картинке щелчок ничего не значит.
    click(1000);
    to(200, 16);
    click(2000);
    asked(5);
    click(2100);
    asked(9);
    to(399, 200);
    click(3000);
    asked(6);
    assert_eq!(server.lock().last("xdg_toplevel", 6).map(|r| r.arg(2)), Some(8));
    to(310, 16);
    click(4000);
    asked(13);
    assert_eq!(server.lock().count("xdg_toplevel", 5), 1);
    // Нажали на кнопке, отпустили мимо — ничего.
    to(385, 16);
    button(5000, 1);
    to(200, 100);
    button(5001, 0);
    // Масштаб пришёл после щелчка: раз он виден, щелчок уже разобран.
    server.event("wp_fractional_scale_v1", 0, &[180]);
    soon("масштаб", || window.dpi() == 144);
    assert!(!window.closed());
    to(385, 16);
    click(6000);
    soon("окно закрыто", || window.closed());
}

#[test]
fn closing_by_user_and_broken_connection_close() {
    let (window, server) = open((320, 200), modern(), CALM);
    server.event("xdg_toplevel", 1, &[]);
    soon("окно закрыто", || window.closed());
    assert_eq!((window.size(), window.caption()), ((0, 0), None));

    let (window, server) = open((320, 200), modern(), CALM);
    window.present(320, 200, solid(320, 200));
    server.hang_up();
    soon("окно закрыто", || window.closed());
}

/// Композитор перестал читать: методы и `Drop` не ждут его, соединение не рвётся от переполнения.
#[test]
fn stuck_compositor_does_not_hold_caller() {
    let (window, server) = open((320, 200), modern(), QUICK);
    server.stuck.store(true, Ordering::Relaxed);
    for i in 0..3000 {
        let start = Instant::now();
        window.set_title(&format!("{i} {}", "ж".repeat(1000)));
        window.present(64, 64, solid(64, 64));
        assert!(start.elapsed() < Duration::from_secs(1));
    }
    assert!(!window.closed());
    let start = Instant::now();
    drop(window);
    assert!(start.elapsed() < QUICK.close + Duration::from_secs(2));
    server.stuck.store(false, Ordering::Relaxed);
    soon("соединение закрыто", || server.lock().gone);
}
