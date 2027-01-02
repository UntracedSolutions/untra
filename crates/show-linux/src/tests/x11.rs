use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use super::fake_x11::Server;
use super::{CALM, QUICK, Socket, soon};
use crate::window::{Limits, Window};

fn open(want: (u32, u32), limits: Limits) -> (Window, Server) {
    open_on(want, limits, Server::start)
}

fn open_on(want: (u32, u32), limits: Limits, start: fn(UnixStream) -> Server) -> (Window, Server) {
    let socket = Socket::new();
    let places = socket.x11();
    let accepted = std::thread::spawn(move || start(socket.accept()));
    let window = Window::open_at(places, "t", want, Limits { open: CALM.open, ..limits }).expect("окно");
    (window, accepted.join().expect("сервер"))
}

#[test]
fn shows_last_picture_and_reports_it() {
    let (window, server) = open((320, 200), CALM);
    assert_eq!((window.size(), window.dpi(), window.closed()), ((320, 200), 96, false));
    window.time_paints();
    window.present(4, 4, vec![0; 3]); // неверная длина: пропуск, но номер занят
    let picture: Vec<u8> = (0..320 * 200u32).flat_map(|i| [i as u8, (i >> 8) as u8, 7, 255]).collect();
    window.present(320, 200, picture.clone());
    let mut paints = Vec::new();
    soon("картинка нарисована", || {
        paints.extend(window.painted());
        !paints.is_empty()
    });
    assert_eq!(paints.iter().map(|p| p.0).collect::<Vec<_>>(), [2]);
    assert!(server.lock().shown == Some(((320, 200), picture)));
    drop(window);
    soon("соединение закрыто", || server.lock().gone);
    assert!(server.lock().destroyed);
}

/// Картинка больше одного запроса собирается целиком и растягивается на всё окно.
#[test]
fn stretches_picture_to_window() {
    let (window, server) = open((640, 400), CALM);
    window.present(2, 2, [9, 8, 7, 255].repeat(4));
    soon("картинка в окне", || server.lock().shown.is_some());
    assert!(server.lock().shown == Some(((640, 400), [9, 8, 7, 255].repeat(640 * 400))));
}

/// Сервер выдаёт каждому соединению одни и те же номера, но у нового окна он не тот, что у закрытого.
#[test]
fn new_window_has_new_number() {
    let numbers = [(); 5].map(|()| open((320, 200), CALM).1.lock().window);
    assert!((1..5).all(|i| !numbers[..i].contains(&numbers[i])), "{numbers:?}");
}

#[test]
fn foreign_size_keeps_proportions_of_picture() {
    let (window, server) = open((320, 200), CALM);
    server.resize(1000, 400);
    soon("размер", || window.size() == (640, 400));
    server.resize(160, 500);
    soon("размер", || window.size() == (160, 100));
}

/// Картинка пришла, пока окно на сервере ещё 1x1: когда менеджер даст размер и покажет окно, она рисуется заново.
#[test]
fn picture_before_manager_is_drawn_again() {
    let (window, server) = open((320, 200), CALM);
    window.present(2, 2, vec![7; 16]);
    let full = Some(((320, 200), vec![7; 320 * 200 * 4]));
    soon("картинка нарисована", || server.lock().shown == full);
    server.lock().shown = None;
    server.resize(320, 200);
    server.expose();
    soon("картинка нарисована заново", || server.lock().shown == full);
}

/// Сервер сообщил размер, у которого менеджер отбросил дробь ширины или высоты: картинка занимает всё окно.
#[test]
fn side_cut_to_whole_pixel_is_filled() {
    for (aspect, (w, h)) in [((300, 400), (786, 1049)), ((1600, 500), (488, 152))] {
        let (window, server) = open(aspect, CALM);
        server.resize(w, h);
        soon("размер", || window.size() == (w.into(), h.into()));
        window.present(2, 2, vec![7; 16]);
        soon("картинка во всё окно", || {
            server.lock().shown.as_ref().is_some_and(|s| s.0 == (w.into(), h.into()))
        });
    }
}

/// Все прежние события сервера окно уже разобрало.
fn after_events(window: &Window, (w, h): (u32, u32)) {
    window.time_paints();
    // Первая картинка могла разойтись с событием, вторая нарисована уже после него.
    for number in 1..=2 {
        window.present(w, h, vec![number; (w * h * 4) as usize]);
        soon("картинка нарисована", || window.painted().iter().any(|p| p.0 == u64::from(number)));
    }
}

/// Менеджер подвинул окно раньше, чем дал ему размер: прежний размер наружу не выходит, желаемый не меняется.
#[test]
fn move_before_first_size_keeps_wish() {
    // По высоте окно не помещается: желаемая ширина 1000, настоящая — 540.
    let (window, server) = open((1000, 2000), CALM);
    server.resize(1, 1);
    server.manager_says(1, 1);
    after_events(&window, (540, 1080));
    server.resize(540, 1080);
    server.map();
    window.set_aspect(2, 1);
    soon("просьба о размере", || server.lock().sizes.last() == Some(&(1000, 500)));
    let sizes = window.sizes();
    // Новые пропорции внутри прежнего размера.
    assert!(sizes.iter().all(|size| [(540, 1080), (540, 270)].contains(size)), "{sizes:?}");
}

/// Менеджер показал окно, не дав ему размера: о прежнем сервер не сообщает, но теперь он настоящий.
#[test]
fn refused_size_is_the_real_one() {
    let (window, server) = open((320, 200), CALM);
    server.manager_says(1, 1);
    after_events(&window, (320, 200));
    assert!(window.sizes().iter().all(|&size| size == (320, 200)));
    server.map();
    soon("размер", || window.size() == (1, 1));
    server.resize(320, 200);
    soon("размер", || window.size() == (320, 200));
}

/// Менеджер дослал событие окна, у которого раньше был тот же номер: размер в нём не наш.
#[test]
fn size_is_taken_from_server_only() {
    let (window, server) = open((320, 200), CALM);
    server.resize(320, 200);
    server.manager_says(480, 300);
    after_events(&window, (320, 200));
    assert!(window.sizes().iter().all(|&size| size == (320, 200)));
    assert!(server.lock().shown.as_ref().is_some_and(|shown| shown.0 == (320, 200)));
}

#[test]
fn aspect_changes_height_at_wished_width() {
    let (window, server) = open((800, 400), CALM);
    window.set_aspect(0, 5);
    window.set_aspect(800, 600);
    soon("просьба о размере", || server.lock().sizes.last() == Some(&(800, 600)));
    server.resize(800, 600);
    soon("размер", || window.size() == (800, 600));
    // Те же пропорции другими числами — ничего.
    let asked = server.lock().sizes.len();
    window.set_aspect(4, 3);
    window.set_aspect(800, 400);
    soon("просьба о размере", || server.lock().sizes.last() == Some(&(800, 400)));
    assert_eq!(server.lock().sizes.len(), asked + 1);
}

const WIDE: (u32, u32) = (1280, 720);
/// Просьба окна 1280x720 после страницы 400x900: по высоте экрана.
const TALL: (u16, u16) = (480, 1080);

/// Окно 1280x720 у менеджера, который отвечает по порядку; открытие он уже разобрал.
fn managed() -> (Window, Server) {
    let (window, server) = open_on(WIDE, CALM, Server::start_managed);
    server.resize(1280, 720);
    server.map();
    caught_up(&server);
    (window, server)
}

fn caught_up(server: &Server) {
    soon("вопрос менеджеру", || !server.lock().asked.is_empty());
    server.catch_up();
}

fn turn(window: &Window, server: &Server, aspect: (u32, u32), wanted: (u32, u32)) {
    window.set_aspect(aspect.0, aspect.1);
    soon("просьба о размере", || server.lock().sizes.last() == Some(&wanted));
}

/// Как openbox: сначала окно подогнано под новые пропорции самим менеджером, потом исполнена просьба.
#[test]
fn two_answers_to_own_request_keep_wish() {
    let (window, server) = managed();
    turn(&window, &server, (400, 900), (480, 1080));
    server.resize(1280, 2880);
    server.resize(TALL.0, TALL.1);
    caught_up(&server);
    // Ширина прежняя, а не суженная высокой страницей.
    turn(&window, &server, (1600, 500), (1280, 400));
}

/// Менеджер дал не то, о чём просили, и не сразу.
#[test]
fn other_answers_keep_wish() {
    for answers in [&[][..], &[(470, 1057)], &[(1280, 1080), (900, 1080), (479, 1080), (470, 1057)]] {
        let (window, server) = managed();
        turn(&window, &server, (400, 900), (480, 1080));
        for &(w, h) in answers {
            server.resize(w, h);
            server.manager_says(w, h);
        }
        caught_up(&server);
        turn(&window, &server, (1600, 500), (1280, 400));
    }
}

/// Ответы на прежнюю просьбу пришли после новой.
#[test]
fn late_answers_keep_wish() {
    let (window, server) = managed();
    turn(&window, &server, (400, 900), (480, 1080));
    turn(&window, &server, (1, 1), (1080, 1080));
    server.resize(1280, 2880);
    server.resize(TALL.0, TALL.1);
    // Вопрос задан до второй просьбы: ответ на него ещё ничего не говорит о ней.
    caught_up(&server);
    server.resize(480, 480);
    server.resize(1080, 1080);
    caught_up(&server);
    turn(&window, &server, (1600, 500), (1280, 400));
}

/// Менеджер просьбу исполнил, следующий размер выбрал пользователь — даже если ответом был отказ.
#[test]
fn user_resize_after_answer_sets_wish() {
    for answer in [Some(TALL), None] {
        let (window, server) = managed();
        turn(&window, &server, (400, 900), (480, 1080));
        match answer {
            Some((w, h)) => server.resize(w, h),
            None => {
                let before = server.lock().measures;
                server.manager_says(1280, 720);
                // Иначе ответом на вопрос о размере стал бы уже выбор пользователя.
                soon("вопрос о размере", || server.lock().measures > before);
            }
        }
        caught_up(&server);
        server.resize(400, 900);
        soon("размер", || window.size() == (400, 900));
        turn(&window, &server, (1600, 500), (400, 125));
    }
}

/// Размер, который пришёл между просьбой и ответом, перекроет ответ: желаемым он не становится.
#[test]
fn user_resize_before_answer_is_overruled() {
    let (window, server) = managed();
    turn(&window, &server, (400, 900), (480, 1080));
    server.resize(300, 675);
    server.resize(TALL.0, TALL.1);
    caught_up(&server);
    turn(&window, &server, (1600, 500), (1280, 400));
}

/// Пропорции вернулись к прежним раньше, чем менеджер исполнил просьбу: размер ещё прежний, но просить его надо.
#[test]
fn turn_back_before_answer_is_asked() {
    for answers in [true, false] {
        let (window, server) = if answers { managed() } else { open(WIDE, CALM) };
        turn(&window, &server, (400, 900), (480, 1080));
        turn(&window, &server, (1280, 720), (1280, 720));
        for (w, h) in [TALL, (1280, 720)] {
            server.resize(w, h);
        }
        if answers {
            caught_up(&server);
            caught_up(&server);
        }
        turn(&window, &server, (1600, 500), (1280, 400));
    }
}

/// Менеджера нет, пропорции меняются быстрее, чем окно узнаёт о размере. Окно вправе увидеть только последние, поэтому
/// они в каждом круге новые: такой размер на сервере — только от них.
#[test]
fn quick_turns_without_manager_keep_wish() {
    let (window, server) = open_on(WIDE, CALM, Server::start_bare);
    for round in 0..10 {
        for (i, aspect) in [(400, 900), (1, 1), (400, 900), (1280, 720), (1, 2)].into_iter().enumerate() {
            window.set_aspect(aspect.0, aspect.1);
            std::thread::sleep(Duration::from_micros((i as u64 + round) % 5 * 300));
        }
        let (aspect, size) = if round % 2 == 0 { ((1600, 500), (1280, 400)) } else { ((2, 1), (1280, 640)) };
        window.set_aspect(aspect.0, aspect.1);
        soon("размер на сервере", || server.lock().real == Some(size));
        soon("размер", || window.size() == (size.0.into(), size.1.into()));
    }
}

/// Вопрос задан без менеджера, а ответ пришёл, когда уже есть менеджер, который на такие вопросы не отвечает.
fn open_late() -> (Window, Server) {
    let (window, server) = open_on(WIDE, CALM, Server::start_late);
    caught_up(&server);
    (window, server)
}

#[test]
fn silent_manager_is_not_asked_again() {
    let (window, server) = open_late();
    turn(&window, &server, (400, 900), (480, 1080));
    soon("вопрос", || !server.lock().asked.is_empty());
    let looks = server.lock().looks;
    turn(&window, &server, (1, 1), (1080, 1080));
    // Вторая просьба ещё застала окно без менеджера.
    soon("есть ли менеджер", || server.lock().looks > looks);
    server.silent_manager_starts();
    caught_up(&server);
    server.resize(800, 800);
    soon("размер", || window.size() == (800, 800));
    turn(&window, &server, (1600, 500), (800, 250));
}

/// Тот же менеджер, а окно о размере больше не просит: прежняя просьба закрыта вместе с вопросом.
#[test]
fn silent_manager_closes_old_request() {
    let (window, server) = open_late();
    turn(&window, &server, (1600, 500), (1280, 400));
    soon("вопрос", || !server.lock().asked.is_empty());
    server.silent_manager_starts();
    let asked = server.lock().sizes.len();
    // Рамка справа и снизу: место и размер окна подходят и с ней.
    let main = server.lock().window;
    server.set(main, b"_NET_FRAME_EXTENTS", &[0, 1, 0, 1]);
    server.resize(800, 250);
    soon("размер", || window.size() == (800, 250));
    assert_eq!(server.lock().sizes.len(), asked);
    turn(&window, &server, (1, 1), (800, 800));
}

/// Менеджер записал `_NET_SUPPORTED` ещё раз и ответил на оба вопроса: первый ответ — не о новом.
#[test]
fn answer_to_old_question_is_ignored() {
    let (window, server) = managed();
    turn(&window, &server, (400, 900), (480, 1080));
    soon("вопрос менеджеру", || server.lock().asked.len() == 1);
    let request = server.lock().atom(b"_NET_REQUEST_FRAME_EXTENTS");
    server.set(super::fake_x11::ROOT, b"_NET_SUPPORTED", &[request]);
    soon("второй вопрос", || server.lock().asked.len() == 2);
    server.catch_up();
    server.resize(300, 675);
    server.resize(TALL.0, TALL.1);
    server.catch_up();
    turn(&window, &server, (1600, 500), (1280, 400));
}

/// Развёрнуто, пропорции сменились, возврат к прежнему размеру: в любом порядке событий это не выбор.
#[test]
fn maximize_turn_and_restore_keep_wish() {
    for size_first in [false, true] {
        let (window, server) = managed();
        let main = server.lock().window;
        let large = {
            let mut seen = server.lock();
            [seen.atom(b"_NET_WM_STATE_MAXIMIZED_HORZ"), seen.atom(b"_NET_WM_STATE_MAXIMIZED_VERT")]
        };
        let fold = |states: &[u32], (w, h): (u16, u16)| {
            if size_first {
                server.resize(w, h);
            }
            server.set(main, b"_NET_WM_STATE", states);
            if !size_first {
                server.resize(w, h);
            }
        };
        turn(&window, &server, (400, 900), (480, 1080));
        server.resize(TALL.0, TALL.1);
        caught_up(&server);
        let states = server.lock().states;
        fold(&large, (1920, 1080));
        // По размеру картинки не видно: в развёрнутом окне она та же.
        soon("развёрнуто", || server.lock().states > states);
        let asked = server.lock().sizes.len();
        window.set_aspect(1600, 500);
        soon("вписано", || window.size() == (1920, 600));
        assert_eq!(server.lock().sizes.len(), asked, "развёрнутому окну размер не просят");
        // Менеджер вернул прежний размер, уже подогнав его под новые пропорции.
        fold(&[], (480, 150));
        soon("просьба о размере", || server.lock().sizes.last() == Some(&(1280, 400)));
        server.resize(1280, 400);
        caught_up(&server);
        turn(&window, &server, (1, 2), (540, 1080));
        server.resize(540, 1080);
        caught_up(&server);
        turn(&window, &server, (1600, 500), (1280, 400));
    }
}

/// Размер навязали и сразу развернули окно: после возврата желаемым остаётся навязанный, в каком бы порядке ни пришли
/// состояние и размер развёрнутого окна. Менеджер, который хранит пропорции, заполняет только одну сторону.
#[test]
fn size_forced_just_before_maximize_is_kept() {
    for large in [(1920, 1080), (1440, 1080), (1920, 540)] {
        // Размер приходит раньше состояния или позже — и в ту, и в другую сторону.
        for (size_first, back_first) in [(false, false), (false, true), (true, false), (true, true)] {
            let (window, server) = managed();
            let (main, states, both) = {
                let mut seen = server.lock();
                let both = [seen.atom(b"_NET_WM_STATE_MAXIMIZED_HORZ"), seen.atom(b"_NET_WM_STATE_MAXIMIZED_VERT")];
                (seen.window, seen.states, both)
            };
            server.resize(700, 394);
            if size_first {
                server.resize(large.0, large.1);
            }
            server.set(main, b"_NET_WM_STATE", &both);
            if !size_first {
                server.resize(large.0, large.1);
            }
            // Иначе окно прочтёт уже снятое состояние и разворота не увидит.
            soon("развёрнуто", || server.lock().states > states);
            if back_first {
                server.resize(700, 394);
            }
            server.set(main, b"_NET_WM_STATE", &[]);
            if !back_first {
                server.resize(700, 394);
            }
            soon("возврат", || server.lock().states == states + 2 && window.size() == (700, 394));
            turn(&window, &server, (1600, 500), (700, 219));
        }
    }
}

/// Высоту менеджер считает по ширине сам: узкой странице ширина округляется вниз, и наименьший размер — не больше.
#[test]
fn tall_page_is_not_stretched_over_work_area() {
    let (window, server) = managed();
    // Наименьший размер в `WM_NORMAL_HINTS`.
    let least = || {
        let seen = server.lock();
        (seen.hints[5], seen.hints[6])
    };
    turn(&window, &server, (100, 10000), (10, 1000));
    assert_eq!(least(), (10, 1000));
    turn(&window, &server, (100, 1000), (108, 1080));
    assert_eq!(least(), (108, 1080));
    let main = server.lock().window;
    server.set(main, b"_NET_FRAME_EXTENTS", &[1, 1, 24, 1]);
    soon("просьба о размере", || server.lock().sizes.last() == Some(&(105, 1050)));
    assert_eq!(least(), (105, 1050));
}

/// Менеджер сменился, не ответив прежнему вопросу: выбор пользователя снова виден.
#[test]
fn new_manager_is_asked_again() {
    let (window, server) = managed();
    turn(&window, &server, (400, 900), (480, 1080));
    soon("вопрос менеджеру", || !server.lock().asked.is_empty());
    server.lock().asked.clear();
    let (root, request) = (super::fake_x11::ROOT, server.lock().atom(b"_NET_REQUEST_FRAME_EXTENTS"));
    server.set(root, b"_NET_SUPPORTED", &[request]);
    caught_up(&server);
    server.resize(400, 900);
    soon("размер", || window.size() == (400, 900));
    turn(&window, &server, (1600, 500), (400, 125));
}

#[test]
fn closing_by_user_closes() {
    let (window, server) = open((320, 200), CALM);
    server.ask_to_close();
    soon("окно закрыто", || window.closed());
    assert_eq!(window.size(), (0, 0));
    // После закрытия методы ничего не делают.
    window.present(1, 1, vec![0; 4]);
    window.set_title("x");
    window.set_aspect(1, 2);
}

#[test]
fn broken_connection_closes() {
    let (window, server) = open((320, 200), CALM);
    window.present(320, 200, vec![0; 320 * 200 * 4]);
    server.hang_up();
    soon("окно закрыто", || window.closed());
}

/// Сервер перестал читать: методы и `Drop` не ждут его, поток окна не остаётся.
#[test]
fn stuck_server_does_not_hold_caller() {
    let (window, server) = open((320, 200), QUICK);
    server.stuck.store(true, std::sync::atomic::Ordering::Relaxed);
    for _ in 0..50 {
        let start = Instant::now();
        window.present(1000, 1000, vec![1; 4_000_000]);
        window.set_title("t");
        window.set_aspect(3, 2);
        assert!(window.size().0 > 0 && !window.closed());
        assert!(start.elapsed() < Duration::from_secs(1));
    }
    let start = Instant::now();
    drop(window);
    assert!(start.elapsed() < QUICK.close + Duration::from_secs(2));
    server.stuck.store(false, std::sync::atomic::Ordering::Relaxed);
    soon("соединение закрыто", || server.lock().gone);
}
