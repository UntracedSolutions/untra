//! Окно на настоящем сервере X11 из `UNTRA_SHOW_TEST_X11`; что на экране, читается вторым соединением.

use std::time::Duration;

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ConfigureWindowAux, ConnectionExt, EventMask, ImageFormat,
};
use x11rb::rust_connection::RustConnection;

use super::{CALM, soon, within};
use crate::place;
use crate::window::{Places, Window};
use crate::x11::connect;

const RED: [u8; 4] = [0, 0, 255, 255];
const BLUE: [u8; 4] = [255, 0, 0, 255];

struct Eye {
    conn: RustConnection,
    root: u32,
}

impl Eye {
    fn new(name: &str) -> Eye {
        let (conn, screen) = connect(name, |stream| stream).expect("второе соединение");
        let root = conn.setup().roots[screen].root;
        Eye { conn, root }
    }

    fn atom(&self, name: &[u8]) -> u32 {
        self.conn.intern_atom(false, name).expect("запрос").reply().expect("атом").atom
    }

    /// Окно с этим заголовком, на любой глубине.
    fn find(&self, title: &str) -> Option<u32> {
        let name = self.atom(b"_NET_WM_NAME");
        let mut left = vec![self.root];
        while let Some(window) = left.pop() {
            let value = self.conn.get_property(false, window, name, AtomEnum::ANY, 0, 256).ok()?.reply();
            if value.is_ok_and(|v| v.value == title.as_bytes()) {
                return Some(window);
            }
            left.extend(self.conn.query_tree(window).ok()?.reply().map(|t| t.children).unwrap_or_default());
        }
        None
    }

    /// Менеджер в этот миг может переносить окно в рамку, и при обходе его не видно.
    fn wait(&self, title: &str) -> u32 {
        let mut found = None;
        soon("окно с этим заголовком", || {
            found = self.find(title);
            found.is_some()
        });
        found.expect("окно")
    }

    fn size(&self, window: u32) -> (u32, u32) {
        let at = self.conn.get_geometry(window).expect("запрос").reply().expect("размер");
        (at.width.into(), at.height.into())
    }

    /// Менеджер исполняет просьбы не сразу: размер готов, когда он перестал меняться.
    fn rest(&self, window: u32) -> (u32, u32) {
        let (mut last, mut calm) = (self.size(window), 0);
        while calm < 10 {
            std::thread::sleep(Duration::from_millis(30));
            let size = self.size(window);
            calm = if size == last { calm + 1 } else { 0 };
            last = size;
        }
        last
    }

    /// Размер, как его просит пользователь: через менеджера, если он есть.
    fn force(&self, window: u32, (w, h): (u32, u32)) {
        let size = ConfigureWindowAux::new().width(w).height(h);
        self.conn.configure_window(window, &size).expect("запрос").check().expect("размер");
    }

    /// Развернуть или вернуть; `false` — менеджер не умеет или его нет.
    fn maximize(&self, window: u32, on: bool) -> bool {
        let [state, wide, high] =
            [&b"_NET_WM_STATE"[..], b"_NET_WM_STATE_MAXIMIZED_HORZ", b"_NET_WM_STATE_MAXIMIZED_VERT"]
                .map(|name| self.atom(name));
        let supported = self.conn.get_property(false, self.root, self.atom(b"_NET_SUPPORTED"), AtomEnum::ANY, 0, 1024);
        let supported = supported.expect("запрос").reply().expect("свойство");
        if !supported.value32().is_some_and(|mut all| all.any(|atom| atom == wide)) {
            return false;
        }
        // Последнее число — просит пользователь, а не программа.
        let event = ClientMessageEvent::new(32, window, state, [on.into(), wide, high, 2, 0]);
        let mask = EventMask::SUBSTRUCTURE_NOTIFY | EventMask::SUBSTRUCTURE_REDIRECT;
        self.conn.send_event(false, self.root, mask, event).expect("запрос").check().expect("состояние");
        true
    }

    /// С этого вызова сервер сообщает о каждом новом размере окна.
    fn watch(&self, window: u32) {
        let look = ChangeWindowAttributesAux::new().event_mask(EventMask::STRUCTURE_NOTIFY);
        self.conn.change_window_attributes(window, &look).expect("запрос").check().expect("события окна");
    }

    /// Размеры, которые окно получало от сервера; присланное другими клиентами — не размер.
    fn given(&self, window: u32) -> Vec<(u32, u32)> {
        // Ответ приходит после всех событий, случившихся до него.
        let mut given = vec![self.size(window)];
        while let Some(event) = self.conn.poll_for_event().expect("события") {
            match event {
                Event::ConfigureNotify(e) if e.window == window && e.response_type & 0x80 == 0 => {
                    given.push((e.width.into(), e.height.into()));
                }
                _ => {}
            }
        }
        given
    }

    /// Точка окна, как она видна на экране.
    fn pixel(&self, window: u32, x: u32, y: u32) -> Option<[u8; 3]> {
        let (x, y) = (x as i16, y as i16);
        let at = self.conn.translate_coordinates(window, self.root, x, y).ok()?.reply().ok()?;
        let image = self.conn.get_image(ImageFormat::Z_PIXMAP, self.root, at.dst_x, at.dst_y, 1, 1, u32::MAX);
        image.ok()?.reply().ok()?.data.first_chunk::<3>().copied()
    }

    /// Точки экрана под окном: синий, зелёный, красный.
    fn screen(&self, window: u32) -> Option<Vec<u8>> {
        let (w, h) = self.size(window);
        let at = self.conn.translate_coordinates(window, self.root, 0, 0).ok()?.reply().ok()?;
        let (w, h) = (w as u16, h as u16);
        let image = self.conn.get_image(ImageFormat::Z_PIXMAP, self.root, at.dst_x, at.dst_y, w, h, u32::MAX);
        Some(image.ok()?.reply().ok()?.data.as_chunks::<4>().0.iter().flat_map(|px| [px[0], px[1], px[2]]).collect())
    }

    /// Картинка из красной и синей половин занимает место от (`left`, `top`) до (`right`, `bottom`), вокруг — чёрное.
    fn shows(&self, window: u32, [left, top, right, bottom]: [u32; 4]) -> bool {
        let (w, h) = self.size(window);
        let inside = [(left, top, RED), (left, bottom - 1, RED), (right - 1, top, BLUE), (right - 1, bottom - 1, BLUE)];
        let inside = inside.iter().all(|&(x, y, px)| self.pixel(window, x, y).as_ref() == px.first_chunk());
        let black = |x, y| self.pixel(window, x, y) == Some([0; 3]);
        let sides = (left == 0 || black(left - 1, h / 2)) && (right == w || black(right, h / 2));
        inside && sides && (top == 0 || black(w / 2, top - 1)) && (bottom == h || black(w / 2, bottom))
    }
}

/// Каждая точка отличается от соседних.
fn gradient(w: u32, h: u32) -> Vec<u8> {
    (0..w * h).flat_map(|i| [(i % w) as u8, (i / w) as u8, (i % 251) as u8, 255]).collect()
}

fn halves(w: u32, h: u32) -> Vec<u8> {
    (0..h).flat_map(|_| (0..w).flat_map(|x| if x < w / 2 { RED } else { BLUE })).collect()
}

#[test]
fn real_server_shows_picture() {
    let Ok(name) = std::env::var("UNTRA_SHOW_TEST_X11") else {
        println!("UNTRA_SHOW_TEST_X11 не задан: настоящее окно X11 не проверялось");
        return;
    };
    let eye = Eye::new(&name);
    let focus = || eye.conn.get_input_focus().expect("запрос").reply().expect("фокус").focus;
    let before = focus();
    let title = format!("окно {}", std::process::id());
    let window = Window::open_at(Places { wayland: None, x11: Some(name) }, &title, (640, 400), CALM).expect("окно");
    window.time_paints();
    // Первая картинка уходит сразу после `open`: менеджер мог ещё не дать окну размер.
    let (w, h) = (640 * window.dpi() / 96, 400 * window.dpi() / 96);
    let picture = gradient(w, h);
    window.present(w, h, picture.clone());
    let id = eye.wait(&title);
    // Просьбу о размере сервер отдаёт оконному менеджеру, и тот исполняет её, когда дойдёт очередь.
    let waited = within(Duration::from_secs(2), "размер на сервере", || eye.size(id) == (w, h));
    println!("окно {w}x{h}, {} точек на дюйм, размер на сервере через {} мс", window.dpi(), waited.as_millis());
    soon("размер окна", || window.size() == (w, h));
    eye.watch(id);
    let first = window.sizes();
    assert!(first.iter().all(|&size| size == (w, h)), "до ответа менеджера и после него: {first:?}");

    // Один к одному: экран совпадает с картинкой до точки.
    soon("время картинки", || window.painted().iter().any(|p| p.0 == 1));
    let expected: Vec<u8> = picture.as_chunks::<4>().0.iter().flat_map(|px| [px[0], px[1], px[2]]).collect();
    soon("картинка до точки", || eye.screen(id).as_ref() == Some(&expected));
    // Растянуто сервером.
    window.present(64, 40, halves(64, 40));
    soon("вторая картинка", || window.painted().iter().any(|p| p.0 == 2));
    soon("растянутая картинка", || eye.shows(id, [0, 0, w, h]));
    assert_eq!(focus(), before, "окно забрало фокус");

    // Размер навязан в обход подсказок: картинка вписана, поля чёрные; без новых картинок.
    eye.force(id, (w, h + 200));
    std::thread::sleep(Duration::from_millis(300));
    println!("просили {w}x{}, стало {:?}, картинка {:?}", h + 200, eye.size(id), window.size());
    soon("вписанная картинка", || {
        let ((w, h), (pw, ph)) = (eye.size(id), window.size());
        let (left, top) = ((w - pw) / 2, (h - ph) / 2);
        eye.shows(id, [left, top, left + pw, top + ph])
    });

    // У вторых пропорций высота дробная: окно её округляет вверх, менеджер вправе отбросить дробь.
    for (aw, ah) in [(300, 400), (6400, 1997)] {
        window.set_aspect(aw, ah);
        std::thread::sleep(Duration::from_millis(300));
        println!("пропорции {aw}:{ah}, окно {:?}, картинка {:?}", eye.size(id), window.size());
        soon("новые пропорции", || {
            let (w, h) = window.size();
            // Одна из сторон отличается от точной меньше чем на пиксель, и чёрных полей нет.
            (w * ah).abs_diff(h * aw) < aw.max(ah) && eye.size(id) == (w, h)
        });
    }
    // За всё время наружу не вышло размера, которого окно не просило и не получало.
    let sizes = window.sizes();
    let mut known = eye.given(id);
    known.push((w, h));
    println!("размеры окна {known:?}, картинки {sizes:?}");
    let aspects = [(w, h), (300, 400), (6400, 1997)];
    let fits =
        |size| known.iter().any(|&known| aspects.iter().any(|&aspect| place::picture(known, aspect).size() == size));
    assert!(sizes.iter().all(|&size| fits(size)));
    window.set_title("другой");
    soon("новый заголовок", || eye.find("другой") == Some(id));
    drop(window);
    soon("окна нет", || eye.find("другой").is_none());
}

/// Высокая страница сужает окно до рабочей области, но желаемой ширины не меняет: её меняет только пользователь.
#[test]
fn real_server_keeps_width_after_tall_page() {
    let Ok(name) = std::env::var("UNTRA_SHOW_TEST_X11") else {
        println!("UNTRA_SHOW_TEST_X11 не задан: настоящее окно X11 не проверялось");
        return;
    };
    const WIDE: (u32, u32) = (1280, 720);
    const TALL: (u32, u32) = (400, 900);
    let eye = Eye::new(&name);
    let title = format!("ширина {}", std::process::id());
    let window = Window::open_at(Places { wayland: None, x11: Some(name) }, &title, WIDE, CALM).expect("окно");
    let id = eye.wait(&title);
    let rest = || eye.rest(id);
    let turn = |(w, h)| {
        window.set_aspect(w, h);
        rest()
    };
    // Дробь менеджер отбрасывает сам.
    let near = |a: (u32, u32), b: (u32, u32)| a.0.abs_diff(b.0) <= 1 && a.1.abs_diff(b.1) <= 1;
    let first = rest();
    for round in 0..3 {
        let (tall, back) = (turn(TALL), turn(WIDE));
        println!("{round}: {first:?}, высокая {tall:?}, снова {back:?}");
        assert!(tall.0 < first.0 && near(back, first), "{round}: {first:?} {tall:?} {back:?}");
    }
    // Без остановок: новые пропорции раньше ответа на прежние.
    for (i, aspect) in [TALL, (1, 1), TALL, (1600, 500), TALL].into_iter().cycle().take(20).enumerate() {
        window.set_aspect(aspect.0, aspect.1);
        std::thread::sleep(Duration::from_millis(i as u64 % 4 * 3));
    }
    let back = turn(WIDE);
    assert!(near(back, first), "подряд: {first:?} {back:?}");
    // Развёрнуто, пропорции сменились, возврат.
    turn(TALL);
    if eye.maximize(id, true) {
        let large = rest();
        window.set_aspect(WIDE.0, WIDE.1);
        rest();
        eye.maximize(id, false);
        let back = rest();
        println!("развёрнуто {large:?}, возврат {back:?}");
        assert!(large.0 > first.0 && near(back, first), "возврат: {first:?} {large:?} {back:?}");
    }
    // Выбор пользователя запоминается.
    turn(WIDE);
    eye.force(id, (640, 360));
    let chosen = rest();
    let (tall, back) = (turn(TALL), turn(WIDE));
    println!("выбрано {chosen:?}, высокая {tall:?}, снова {back:?}");
    assert!(near(chosen, (640, 360)) && near(back, chosen), "выбор: {chosen:?} {tall:?} {back:?}");
}

/// Картинка один к одному: менеджер, считающий высоту сам, получает не 917, а 916,99997.
#[test]
fn real_server_leaves_no_line_beside_picture() {
    let Ok(name) = std::env::var("UNTRA_SHOW_TEST_X11") else {
        println!("UNTRA_SHOW_TEST_X11 не задан: настоящее окно X11 не проверялось");
        return;
    };
    let eye = Eye::new(&name);
    let title = format!("край {}", std::process::id());
    let window = Window::open_at(Places { wayland: None, x11: Some(name) }, &title, (945, 917), CALM).expect("окно");
    let id = eye.wait(&title);
    let size = eye.rest(id);
    println!("окно {size:?}, картинка {:?}", window.size());
    assert_eq!(window.size(), size);
}

/// Узкая высокая страница: окно вместе с рамкой целиком на экране, и картинка занимает его всё.
#[test]
fn real_server_keeps_tall_page_on_screen() {
    let Ok(name) = std::env::var("UNTRA_SHOW_TEST_X11") else {
        println!("UNTRA_SHOW_TEST_X11 не задан: настоящее окно X11 не проверялось");
        return;
    };
    let eye = Eye::new(&name);
    let title = format!("высокая {}", std::process::id());
    let window = Window::open_at(Places { wayland: None, x11: Some(name) }, &title, (1280, 720), CALM).expect("окно");
    let id = eye.wait(&title);
    let (mut last, screen) = (eye.rest(id), eye.size(eye.root).1);
    for (w, h) in [(100, 10000), (3, 400), (77, 6000), (390, 844)] {
        window.set_aspect(w, h);
        soon("новые пропорции", || eye.size(id) != last);
        last = eye.rest(id);
        let at = eye.conn.translate_coordinates(id, eye.root, 0, 0).expect("запрос").reply().expect("место");
        let bottom = i64::from(at.dst_y) + i64::from(last.1);
        println!("высокая {w}:{h}: окно {last:?}, низ {bottom} из {screen}, картинка {:?}", window.size());
        assert!(bottom <= i64::from(screen) && last.1 > screen / 2);
        assert_eq!(window.size(), last);
    }
}

/// Размер навязали и тут же развернули окно: возвращается оно к навязанному, и желаемая ширина — его.
#[test]
fn real_server_returns_forced_size_after_maximize() {
    let Ok(name) = std::env::var("UNTRA_SHOW_TEST_X11") else {
        println!("UNTRA_SHOW_TEST_X11 не задан: настоящее окно X11 не проверялось");
        return;
    };
    let eye = Eye::new(&name);
    let title = format!("возврат {}", std::process::id());
    let window = Window::open_at(Places { wayland: None, x11: Some(name) }, &title, (900, 870), CALM).expect("окно");
    let id = eye.wait(&title);
    let after = |what: &str, done: &dyn Fn((u32, u32)) -> bool| {
        soon(what, || done(eye.size(id)));
        eye.rest(id)
    };
    let first = eye.rest(id);
    eye.force(id, (700, 300));
    let forced = after("навязано", &|size| size != first);
    // Второй раз тот же размер — уже без паузы перед разворачиванием.
    eye.force(id, first);
    after("прежний размер", &|size| size != forced);
    eye.force(id, (700, 300));
    if eye.maximize(id, true) {
        let large = after("развёрнуто", &|size| size.0 > first.0);
        eye.maximize(id, false);
        let back = after("возврат", &|size| size != large);
        window.set_aspect(2, 1);
        let turned = after("новые пропорции", &|size| size != back);
        println!("было {first:?}, навязано {forced:?}, развёрнуто {large:?}, возврат {back:?}, 2:1 {turned:?}");
        assert_eq!((back, turned.0), (forced, forced.0));
    }
}

/// Сервер убил соединение окна, как `xkill`, или его закрыли сами; следующее окно открывается тут же, пока менеджер
/// ещё убирает прежнее.
#[test]
fn real_server_kills_client() {
    let Ok(name) = std::env::var("UNTRA_SHOW_TEST_X11") else {
        println!("UNTRA_SHOW_TEST_X11 не задан: настоящее окно X11 не проверялось");
        return;
    };
    let eye = Eye::new(&name);
    let open = |title: &str, want| {
        Window::open_at(Places { wayland: None, x11: Some(name.clone()) }, title, want, CALM).expect("окно")
    };
    for round in 0..10 {
        let title = format!("жертва {} {round}", std::process::id());
        let window = open(&title, (320, 200));
        let id = eye.wait(&title);
        if round % 2 == 0 {
            eye.conn.kill_client(id).expect("запрос").check().expect("закрытие");
            soon("окно закрыто", || window.closed());
        }
        drop(window);
        let title = format!("следующее {title}");
        let next = open(&title, (640, 400));
        let size = (640 * next.dpi() / 96, 400 * next.dpi() / 96);
        let id = eye.wait(&title);
        within(Duration::from_secs(2), "размер на сервере", || eye.size(id) == size);
        // Менеджер закончил и с прежним окном, и с этим.
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(eye.size(id), size);
        let sizes = next.sizes();
        assert!(sizes.iter().all(|&s| s == size), "{round}: {sizes:?}");
    }
}
