//! Окно на настоящем композиторе, сокет — в `UNTRA_SHOW_TEST_WAYLAND`; экран снимает второе соединение.

use std::fs::File;
use std::os::fd::AsFd;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

use rustix::fs::{MemfdFlags, memfd_create};
use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_buffer, wl_output, wl_registry, wl_shm, wl_shm_pool};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, delegate_noop};
use wayland_protocols::ext::image_capture_source::v1::client::{
    ext_image_capture_source_v1, ext_output_image_capture_source_manager_v1 as sources,
};
use wayland_protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_frame_v1 as frame, ext_image_copy_capture_manager_v1 as manager,
    ext_image_copy_capture_session_v1 as session,
};

use super::{CALM, soon};
use crate::bar;
use crate::dial;
use crate::wayland::Place;
use crate::window::{Places, Window};

#[derive(Default)]
struct Shot {
    size: (u32, u32),
    described: bool,
    ready: Option<bool>,
}

struct Eye {
    queue: EventQueue<Shot>,
    globals: GlobalList,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Shot {
    fn event(
        _: &mut Shot,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Shot>,
    ) {
    }
}

impl Dispatch<session::ExtImageCopyCaptureSessionV1, ()> for Shot {
    fn event(
        shot: &mut Shot,
        _: &session::ExtImageCopyCaptureSessionV1,
        event: session::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Shot>,
    ) {
        match event {
            session::Event::BufferSize { width, height } => shot.size = (width, height),
            session::Event::Done => shot.described = true,
            _ => {}
        }
    }
}

impl Dispatch<frame::ExtImageCopyCaptureFrameV1, ()> for Shot {
    fn event(
        shot: &mut Shot,
        _: &frame::ExtImageCopyCaptureFrameV1,
        event: frame::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Shot>,
    ) {
        match event {
            frame::Event::Ready => shot.ready = Some(true),
            frame::Event::Failed { .. } => shot.ready = Some(false),
            _ => {}
        }
    }
}

delegate_noop!(Shot: ignore ext_image_capture_source_v1::ExtImageCaptureSourceV1);
delegate_noop!(Shot: ignore manager::ExtImageCopyCaptureManagerV1);
delegate_noop!(Shot: ignore sources::ExtOutputImageCaptureSourceManagerV1);
delegate_noop!(Shot: ignore wl_buffer::WlBuffer);
delegate_noop!(Shot: ignore wl_output::WlOutput);
delegate_noop!(Shot: ignore wl_shm::WlShm);
delegate_noop!(Shot: ignore wl_shm_pool::WlShmPool);

/// Снимок экрана: размер и точки «синий, зелёный, красный».
struct Picture {
    size: (usize, usize),
    px: Vec<[u8; 3]>,
}

impl Picture {
    fn at(&self, x: usize, y: usize) -> [u8; 3] {
        self.px[y * self.size.0 + x]
    }

    /// Где на экране картинка `bgra` целиком, до точки.
    fn find(&self, (w, h): (u32, u32), bgra: &[u8]) -> Option<(usize, usize)> {
        let (w, h) = (w as usize, h as usize);
        let wanted: Vec<[u8; 3]> = bgra.as_chunks::<4>().0.iter().map(|p| [p[0], p[1], p[2]]).collect();
        let rows = 0..=self.size.1.checked_sub(h)?;
        let columns = 0..=self.size.0.checked_sub(w)?;
        rows.flat_map(|y| columns.clone().map(move |x| (x, y)))
            .find(|&(x, y)| self.at(x, y) == wanted[0] && self.rows(x, y, w, &wanted))
    }

    /// Стоит ли картинка `bgra` ровно в `(x, y)`: до точки всё, что выше нижнего края экрана.
    fn stands(&self, (x, y): (usize, usize), w: u32, bgra: &[u8]) -> bool {
        let wanted: Vec<[u8; 3]> = bgra.as_chunks::<4>().0.iter().map(|p| [p[0], p[1], p[2]]).collect();
        let seen = (self.size.1 - y) * w as usize;
        self.rows(x, y, w as usize, &wanted[..seen.min(wanted.len())])
    }

    fn rows(&self, x: usize, y: usize, w: usize, wanted: &[[u8; 3]]) -> bool {
        wanted.chunks(w).enumerate().all(|(row, line)| self.px[(y + row) * self.size.0 + x..][..w] == *line)
    }
}

impl Eye {
    fn new(path: &Path) -> Eye {
        let conn = dial::wayland(path).expect("второе соединение");
        let (globals, queue) = registry_queue_init(&conn).expect("объекты композитора");
        Eye { queue, globals }
    }

    fn look(&mut self) -> Picture {
        let qh = self.queue.handle();
        let output: wl_output::WlOutput = self.globals.bind(&qh, 1..=1, ()).expect("экран");
        let shm: wl_shm::WlShm = self.globals.bind(&qh, 1..=1, ()).expect("общая память");
        let sources: sources::ExtOutputImageCaptureSourceManagerV1 =
            self.globals.bind(&qh, 1..=1, ()).expect("источник снимка");
        let manager: manager::ExtImageCopyCaptureManagerV1 = self.globals.bind(&qh, 1..=1, ()).expect("снимок");
        let source = sources.create_source(&output, &qh, ());
        let session = manager.create_session(&source, manager::Options::empty(), &qh, ());
        let mut shot = Shot::default();
        while !shot.described {
            self.queue.blocking_dispatch(&mut shot).expect("описание снимка");
        }
        let (w, h) = shot.size;
        let bytes = w * h * 4;
        let file = File::from(memfd_create("shot", MemfdFlags::CLOEXEC).expect("память"));
        file.set_len(bytes.into()).expect("размер памяти");
        let pool = shm.create_pool(file.as_fd(), bytes as i32, &qh, ());
        let buffer = pool.create_buffer(0, w as i32, h as i32, w as i32 * 4, wl_shm::Format::Xrgb8888, &qh, ());
        let frame = session.create_frame(&qh, ());
        frame.attach_buffer(&buffer);
        frame.damage_buffer(0, 0, w as i32, h as i32);
        frame.capture();
        while shot.ready.is_none() {
            self.queue.blocking_dispatch(&mut shot).expect("снимок");
        }
        assert_eq!(shot.ready, Some(true), "композитор отказал в снимке");
        let mut raw = vec![0; bytes as usize];
        file.read_exact_at(&mut raw, 0).expect("точки");
        frame.destroy();
        session.destroy();
        source.destroy();
        buffer.destroy();
        pool.destroy();
        let px = raw.as_chunks::<4>().0.iter().map(|p| [p[0], p[1], p[2]]).collect();
        Picture { size: (w as usize, h as usize), px }
    }
}

/// Каждая точка отличается от соседних, чёрных нет; при другом `seed` другая вся картинка.
fn gradient(w: u32, h: u32, seed: u32) -> Vec<u8> {
    (0..w * h).flat_map(|i| [(i % w + seed) as u8, (i / w) as u8, (i % 251) as u8 | 1, 255]).collect()
}

fn check(path: &Path, ask_frame: bool) {
    let mut eye = Eye::new(path);
    let places = Places { wayland: Some(Place { socket: path.into(), ask_frame }), x11: None };
    let window = Window::open_at(places, "t", (640, 400), CALM).expect("окно");
    window.time_paints();
    // Масштаб композитор может сообщить чуть позже показа.
    let (w, h) = window.size();
    println!("окно {w}x{h}, {} точек на дюйм, своя полоса: {:?}", window.dpi(), window.caption());
    assert_eq!((w, h), (640 * window.dpi() / 96, 400 * window.dpi() / 96));
    if !ask_frame {
        assert!(window.caption().is_some(), "рамку не просили, а своей полосы нет");
    }

    let picture = gradient(w, h, 0);
    window.present(w, h, picture.clone());
    soon("время картинки", || window.painted().iter().any(|p| p.0 == 1));
    let mut place = None;
    soon("картинка до точки", || {
        place = eye.look().find((w, h), &picture);
        place.is_some()
    });
    let (x, y) = place.expect("место найдено");
    println!("картинка на экране в {x},{y}");
    if let Some((_, high)) = window.caption() {
        // Над картинкой — своя полоса с текстом.
        assert_eq!(high, bar::pixels(bar::HEIGHT, window.dpi() * 5 / 4));
        let before = eye.look();
        assert_ne!(before.at(x + w as usize / 2, y - high as usize / 2), [0; 3]);
        window.set_caption(40, 8, vec![255; 320]);
        soon("текст в полосе", || {
            let now = eye.look();
            let changed = |x: usize, y: usize| now.at(x, y) != before.at(x, y);
            (y - high as usize..y).any(|y| (x..x + w as usize / 2).filter(|&x| changed(x, y)).count() == 40)
        });
    }

    // Растянутая композитором: однотонная картинка закрывает всю область.
    window.present(8, 5, [10, 200, 90, 255].repeat(40));
    soon("растянутая картинка", || {
        let now = eye.look();
        let (w, h) = (w as usize, h as usize);
        [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1), (w / 2, h / 2)]
            .iter()
            .all(|&(dx, dy)| now.at(x + dx, y + dy) == [10, 200, 90])
    });

    // Ширина и верхний левый угол прежние: высокое окно уходит за низ экрана, широкое видно целиком.
    let mut reshape = |seed: u32, wide: u32, high: u32| {
        window.set_aspect(wide, high);
        soon("новые пропорции", || {
            let (w, h) = window.size();
            (w * high).abs_diff(h * wide) < wide.max(high)
        });
        let (w, h) = window.size();
        let picture = gradient(w, h, seed);
        window.present(w, h, picture.clone());
        soon("картинка новых пропорций до точки", || {
            eye.look().stands((x, y), w, &picture)
        });
        ((w, h), picture)
    };
    reshape(1, 3, 4);
    let ((w, h), picture) = reshape(2, 2, 1);
    assert_eq!(eye.look().find((w, h), &picture), Some((x, y)), "широкая картинка видна целиком");
    let start = std::time::Instant::now();
    drop(window);
    assert!(start.elapsed() < std::time::Duration::from_secs(1));
    soon("окна нет", || eye.look().find((w, h), &picture).is_none());
}

/// Рамку рисует композитор. Если при дробном масштабе она кончается на дробном пикселе (у labwc при 1,25 — 26 точек),
/// размер картинки расходится с экраном на пиксель: место окна нам не сообщают.
#[test]
fn real_compositor_keeps_every_pixel_under_its_frame() {
    keeps_every_pixel(true);
}

#[test]
fn real_compositor_keeps_every_pixel_under_own_bar() {
    keeps_every_pixel(false);
}

/// Картинка в полях и без них совпадает с экраном до точки. Развернёт ли окно композитор, решает его настройка.
fn keeps_every_pixel(ask_frame: bool) {
    let Some(path) = std::env::var_os("UNTRA_SHOW_TEST_WAYLAND").map(PathBuf::from) else {
        println!("UNTRA_SHOW_TEST_WAYLAND не задан: настоящее окно Wayland не проверялось");
        return;
    };
    let mut eye = Eye::new(&path);
    let places = Places { wayland: Some(Place { socket: path.clone(), ask_frame }), x11: None };
    let window = Window::open_at(places, "t", (640, 400), CALM).expect("окно");
    std::thread::sleep(std::time::Duration::from_millis(300));
    let large = window.size().0 > 640 * window.dpi() / 96;
    println!("развёрнуто: {large}, своя полоса: {}", window.caption().is_some());
    let wide = [(1600, 501), (1283, 401), (640, 400)];
    let tall = [(391, 844), (1, 1), (399, 901), (1279, 721), (777, 778)];
    // Низ высокого обычного окна уходит за экран.
    for (i, &(w, h)) in wide.iter().chain(tall.iter().filter(|_| large)).enumerate() {
        window.set_aspect(w, h);
        std::thread::sleep(std::time::Duration::from_millis(100));
        let size = window.size();
        let picture = gradient(size.0, size.1, i as u32 * 7);
        window.present(size.0, size.1, picture.clone());
        let mut place = None;
        soon(&format!("картинка {w}:{h} ({size:?}) до точки"), || {
            place = eye.look().find(size, &picture);
            place.is_some()
        });
        println!("{w}:{h}: {size:?} в {place:?}");
    }
}

/// Окно во всю доступную высоту, затем узкие страницы: под рамкой композитора и под своей полосой за нижний край экрана
/// не уходит ни строки. Окно, открытое невысоким, композитор при росте вверх не двигает, а само оно этого не может:
/// сколько строк ушло, тест печатает.
#[test]
fn real_compositor_keeps_tall_page_within_screen() {
    let Some(path) = std::env::var_os("UNTRA_SHOW_TEST_WAYLAND").map(PathBuf::from) else {
        println!("UNTRA_SHOW_TEST_WAYLAND не задан: настоящее окно Wayland не проверялось");
        return;
    };
    let mut eye = Eye::new(&path);
    for (ask_frame, want) in
        [true, false].into_iter().flat_map(|ask| [(4000, 2250), (100, 10000), (1280, 720)].map(|want| (ask, want)))
    {
        let places = Places { wayland: Some(Place { socket: path.clone(), ask_frame }), x11: None };
        let window = Window::open_at(places, "t", want, CALM).expect("окно");
        for (wide, high) in [(100, 10000), (390, 844)] {
            window.set_aspect(wide, high);
            soon("новые пропорции", || {
                let (w, h) = window.size();
                (w * high).abs_diff(h * wide) < wide.max(high) * 2
            });
            std::thread::sleep(std::time::Duration::from_millis(300));
            let (w, h) = window.size();
            let picture = gradient(w, h, 7);
            window.present(w, h, picture.clone());
            let (mut lost, mut screen) = (None, 0);
            soon(&format!("верх картинки {w}x{h} на экране"), || {
                let now = eye.look();
                screen = now.size.1;
                let part = |cut: &u32| now.find((w, h - cut), &picture[..(w * (h - cut) * 4) as usize]).is_some();
                lost = (0..h / 2).find(part);
                lost.is_some()
            });
            println!(
                "{wide}:{high} после {want:?}, рамка композитора: {ask_frame}: {w}x{h} из {screen}, за краем {lost:?}"
            );
            // Ширину окно держит: после узкой страницы широкая невысока.
            let high_enough = want != (100, 10000) || wide == 100;
            assert_eq!((h as usize <= screen, h as usize > screen / 2), (true, high_enough));
            assert!(lost == Some(0) || want == (1280, 720));
        }
    }
}

#[test]
fn real_compositor_shows_picture() {
    let Some(path) = std::env::var_os("UNTRA_SHOW_TEST_WAYLAND").map(PathBuf::from) else {
        println!("UNTRA_SHOW_TEST_WAYLAND не задан: настоящее окно Wayland не проверялось");
        return;
    };
    // Сначала как обычно, потом без просьбы о рамке: тогда полосу рисует само окно.
    for ask_frame in [true, false] {
        check(&path, ask_frame);
    }
}
