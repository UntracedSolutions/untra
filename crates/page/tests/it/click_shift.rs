#![forbid(unsafe_code)]
//! Щелчок по ссылке снимка, когда страница перестраивается под указателем (ADR 016 п. 5): нажатие
//! получает цель или никто. Страница — `harness/pages/s-click-shift.html`, профиль windows-x64,
//! виртуальные часы, режимы `Human` и `Fast`.

use std::sync::Arc;
use std::time::Duration;
use untra_input::{Actor, Button, ClickKind, Mode};
use untra_page::{LoadOptions, Page, RefNode, RunLimits, RunOutcome};

const PAGE: &str = include_str!("../../../../harness/pages/s-click-shift.html");
const MODES: [Mode; 2] = [Mode::Human, Mode::Fast];
const SEEDS: [u64; 4] = [1, 7, 23, 101];
/// Моменты перестройки до нажатия.
const BEFORE: [&str; 6] = ["snapshot", "move", "near", "pointerover", "dwell", "uncover"];

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn ref_of(nodes: &[RefNode], id: &str) -> Option<u32> {
    nodes.iter().find_map(|n| match n {
        RefNode::Element { ref_id, attrs, children, .. } => {
            if attrs.iter().any(|(k, v)| k == "id" && v == id) { Some(*ref_id) } else { ref_of(children, id) }
        }
        _ => None,
    })
}

fn open(mode: Mode, seed: u64) -> (Page, Actor, u32) {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(PAGE.as_bytes(), opts).expect("загрузка");
    assert_eq!(p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) }), RunOutcome::Idle);
    let target = ref_of(&p.snapshot_refs().nodes, "target").expect("ссылка");
    let mut a = p.actor(seed).expect("сессия");
    a.mode = mode;
    (p, a, target)
}

/// Исход щелчка при перестройке `what` в момент `when`: ответ вызывающему (номер ссылки — `N`) и
/// число событий: нажатия и `click` соседа, нажатия и `click` цели, все нажатия, `click` предка.
fn run(mode: Mode, seed: u64, when: &str, what: &str) -> (Result<(), String>, String) {
    let (mut p, mut a, target) = open(mode, seed);
    ev(&mut p, &format!("arm('{when}', '{what}')"));
    let r = p.click(&mut a, target, Button::Left, ClickKind::Single);
    assert_eq!(ev(&mut p, "fired > 0"), "true", "{when} {what}: перестройки не было");
    let counts = ev(
        &mut p,
        "[count('neighbour', 'pointerdown', 'mousedown'), count('neighbour', 'click'), count('target', 'pointerdown', 'mousedown'),\
         count('target', 'click'), presses(), count('row', 'click')].join()",
    );
    (r.map(|_| ()).map_err(|e| e.replace(&format!("node {target}"), "node N")), counts)
}

fn check(whens: &[&str], what: &str, want: &Result<(), String>, counts: &str) {
    let mut bad = Vec::new();
    for mode in MODES {
        for seed in SEEDS {
            for when in whens {
                let got = run(mode, seed, when, what);
                if got.0 != *want || got.1 != counts {
                    bad.push(format!("{mode:?} {seed} {when}: {got:?}"));
                }
            }
        }
    }
    assert!(bad.is_empty(), "{what}: ждали {want:?} {counts}\n{}", bad.join("\n"));
}

/// Цель ушла до нажатия, на её месте сосед: указатель идёт к новому месту, сосед нажатия не видит.
#[test]
fn target_shifted_before_press() {
    check(&BEFORE, "shift", &Ok(()), "0,0,2,1,2,0");
}

#[test]
fn neighbour_inserted_before_press() {
    check(&BEFORE, "insert", &Ok(()), "0,0,2,1,2,0");
}

/// Цель перекрыта до нажатия: ошибка с перекрывшим элементом, нажатия нет ни у кого.
#[test]
fn target_covered_before_press() {
    check(&BEFORE, "cover", &Err("node N is covered: button#neighbour".into()), "0,0,0,0,0,0");
}

/// Прежнее место цели закрыто, но она изменилась и открыта рядом: указатель идёт туда.
#[test]
fn target_expanded_under_a_cover() {
    check(&BEFORE, "expand", &Ok(()), "0,0,2,1,2,0");
}

/// Открыта только узкая полоса цели: куда бы ни пришлась первая точка, нажатие — в полосе.
#[test]
fn press_goes_to_the_open_part() {
    for what in ["leave_top", "leave_right"] {
        check(&BEFORE, what, &Ok(()), "0,0,2,1,2,0");
    }
}

/// Вместо цели новый такой же узел: ссылка к нему не переходит, нажатия нет.
#[test]
fn target_replaced_before_press() {
    check(&BEFORE, "replace", &Err("node N is not in the document".into()), "0,0,0,0,0,0");
}

/// Перестройка в самом нажатии: нажатие у цели, отпускание у соседа, `click` — у общего предка
/// (Blink `MouseEventManager::DispatchMouseClickIfNeeded`).
#[test]
fn change_inside_the_press() {
    for what in ["shift", "insert", "cover"] {
        check(&["pointerdown", "mousedown"], what, &Ok(()), "0,0,2,0,2,1");
    }
}

/// Второе нажатие двойного щелчка проверяется так же: после первого на месте цели сосед.
#[test]
fn second_press_of_a_double_click() {
    let mut bad = Vec::new();
    for mode in MODES {
        for (what, why) in [
            ("shift", "node N (clicks already delivered: 1): target moved"),
            ("insert", "node N (clicks already delivered: 1): target moved"),
            ("leave", "node N (clicks already delivered: 1): target left the viewport"),
            ("cover", "node N (clicks already delivered: 1) is covered: button#neighbour"),
            ("replace", "node N (clicks already delivered: 1) is not in the document"),
        ] {
            let (mut p, mut a, target) = open(mode, 7);
            ev(&mut p, &format!("arm('click', '{what}')"));
            let r = p.click(&mut a, target, Button::Left, ClickKind::Double);
            let e = r.err().unwrap_or_default().replace(&format!("node {target}"), "node N");
            let counts = ev(&mut p, "[presses(), count('target', 'pointerdown', 'mousedown'), count('target', 'click')].join()");
            if e != why || counts != "2,2,1" {
                bad.push(format!("{mode:?} {what}: {e:?} {counts}"));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// Отказ на втором нажатии: первое страница видела, и быстрый повтор продолжает счёт — `detail` 2.
#[test]
fn retry_after_a_refused_second_press() {
    for mode in MODES {
        for seed in SEEDS {
            let (mut p, mut a, target) = open(mode, seed);
            // Цель в пределах радиуса двойного щелчка: повтор приходится рядом с первым нажатием.
            ev(&mut p, "target.style.cssText = 'width:2px; height:2px; border:0; padding:0'");
            ev(&mut p, "var detail = []; addEventListener('click', e => detail.push(e.detail))");
            ev(&mut p, "arm('click', 'cover')");
            p.click(&mut a, target, Button::Left, ClickKind::Double).expect_err("отказ");
            ev(&mut p, "neighbour.remove()");
            a.mode = Mode::Fast;
            p.click(&mut a, target, Button::Left, ClickKind::Single).expect("щелчок");
            assert_eq!(ev(&mut p, "detail.join()"), "1,2", "{mode:?} {seed}");
        }
    }
}

/// Перестройка раньше первого движения: страница указателя в конце пути не видела, он там же, где
/// был, — новый путь начинается оттуда, счёт нажатий идёт от прежнего щелчка.
#[test]
fn change_before_the_first_move() {
    const MOVES: &str = "var moves = []; addEventListener('mousemove', e => moves.push([e.clientX, e.clientY]), true)";
    for mode in MODES {
        for seed in SEEDS {
            for what in ["replace", "leave"] {
                let (mut p, mut a, target) = open(mode, seed);
                let from = a.pointer();
                ev(&mut p, MOVES);
                ev(&mut p, &format!("arm('keydown', '{what}')"));
                p.click_with_modifier(&mut a, target, "Control").expect_err("отказ");
                assert_eq!(ev(&mut p, "[fired, moves.length, presses()].join()"), "1,0,0", "{mode:?} {seed} {what}");
                assert_eq!(a.pointer(), from, "{mode:?} {seed} {what}");
            }

            {
                let (mut p, mut a, target) = open(mode, seed);
                let from = a.pointer();
                ev(&mut p, MOVES);
                ev(&mut p, "arm('keydown', 'shift')");
                p.click_with_modifier(&mut a, target, "Control").expect("щелчок");
                assert_eq!(ev(&mut p, "[fired, count('target', 'click'), presses()].join()"), "1,1,2", "{mode:?} {seed}");
                if mode == Mode::Human {
                    let gap = ev(&mut p, &format!("Math.hypot(moves[0][0] - {}, moves[0][1] - {}) < 8", from.x, from.y));
                    assert_eq!(gap, "true", "{seed}: {from:?} {}", ev(&mut p, "moves[0].join()"));
                }
            }

            // Цель в пределах радиуса двойного щелчка: повтор приходится рядом с прежним нажатием.
            let (mut p, mut a, target) = open(mode, seed);
            ev(&mut p, "neighbour.remove(); target.style.cssText = 'width:2px; height:2px; border:0; padding:0'");
            ev(&mut p, "var detail = []; addEventListener('click', e => detail.push(e.detail))");
            a.mode = Mode::Fast;
            p.click(&mut a, target, Button::Left, ClickKind::Single).expect("щелчок");
            a.mode = mode;
            ev(&mut p, "arm('keydown', 'leave')");
            p.click_with_modifier(&mut a, target, "Control").expect_err("отказ");
            ev(&mut p, "row.style.left = ''");
            a.mode = Mode::Fast;
            p.click(&mut a, target, Button::Left, ClickKind::Single).expect("щелчок");
            assert_eq!(ev(&mut p, "detail.join()"), "1,2", "{mode:?} {seed}");
        }
    }
}

/// Наведение при частичном перекрытии: движения те же, что без перекрытия, ни одного сверх; конец
/// пути закрыт — ошибка, открыт — успех.
#[test]
fn hover_over_a_partial_cover() {
    let hover = |mode, seed, before: &str| {
        let (mut p, mut a, target) = open(mode, seed);
        ev(&mut p, "var moves = []; addEventListener('mousemove', e => moves.push([e.clientX, e.clientY].join()), true)");
        ev(&mut p, before);
        let r = p.hover(&mut a, target).map(|_| ()).map_err(|e| e.replace(&format!("node {target}"), "node N"));
        let moves = ev(&mut p, "moves.join(' ')");
        (r, moves, ev(&mut p, "const q = moves.at(-1).split(','); document.elementFromPoint(q[0], q[1]).id"))
    };
    let (mut open_ends, mut closed_ends) = (0, 0);
    for mode in MODES {
        for seed in SEEDS {
            let (free, path, _) = hover(mode, seed, "neighbour.remove()");
            free.expect("наведение");
            for what in ["leave_top", "leave_half"] {
                let (got, moves, top) = hover(mode, seed, &format!("arm('snapshot', '{what}')"));
                assert_eq!(moves, path, "{mode:?} {seed} {what}");
                if top == "target" {
                    open_ends += 1;
                    assert_eq!(got, Ok(()), "{mode:?} {seed} {what}");
                } else {
                    closed_ends += 1;
                    assert_eq!(got, Err("node N is covered: button#neighbour".into()), "{mode:?} {seed} {what}");
                }
            }
        }
    }
    assert!(open_ends > 0 && closed_ends > 0, "{open_ends} {closed_ends}");
}

/// После отказа указатель сессии там, где его видела страница: следующее движение идёт оттуда, и
/// щелчок по открывшейся цели доходит с `detail` 1.
#[test]
fn click_after_refusal() {
    for mode in MODES {
        for what in ["cover", "replace"] {
            let (mut p, mut a, target) = open(mode, 7);
            ev(&mut p, "var last, detail; addEventListener('pointermove', e => last = [e.clientX, e.clientY].join()); addEventListener('click', e => detail = e.detail)");
            ev(&mut p, &format!("arm('move', '{what}')"));
            p.click(&mut a, target, Button::Left, ClickKind::Single).expect_err("отказ");
            let at = a.pointer();
            assert_eq!(ev(&mut p, "last"), format!("{},{}", at.x, at.y), "{mode:?} {what}");
            if what == "cover" {
                ev(&mut p, "neighbour.remove()");
                p.click(&mut a, target, Button::Left, ClickKind::Single).expect("щелчок");
                assert_eq!(ev(&mut p, "[count('target', 'click'), presses(), detail].join()"), "1,2,1");
            }
        }
    }
}
