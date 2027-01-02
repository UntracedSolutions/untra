//! Группы `mix-blend-mode` и `filter` в растре: режим и непрозрачность, порядок функций, отсечение,
//! сдвиг тени при масштабе, парность команд.

use untra_gfx::{Blend, DisplayList, FilterOp, Item, Pixels, RasterError, Rect, Rgba, rasterize};

const WHITE: Rgba = Rgba::new(255, 255, 255, 255);
const BLACK: Rgba = Rgba::new(0, 0, 0, 255);
const RED: Rgba = Rgba::new(255, 0, 0, 255);
const YELLOW: Rgba = Rgba::new(255, 255, 0, 255);
const CYAN: Rgba = Rgba::new(0, 255, 255, 255);

fn fill(x: f32, y: f32, w: f32, h: f32, color: Rgba) -> Item<'static> {
    Item::Fill { rect: Rect::new(x, y, w, h), color }
}

fn draw(items: Vec<Item<'_>>, scale: f32) -> Result<Pixels, RasterError> {
    rasterize(&DisplayList { items }, Rect::new(0.0, 0.0, 20.0, 20.0), scale, Some(WHITE))
}

fn px(p: &Pixels, x: u32, y: u32) -> Rgba {
    p.pixel(x, y).unwrap()
}

#[test]
fn blend_mixes_with_what_is_below() {
    let blend = |mode, a| {
        let items = vec![
            fill(0.0, 0.0, 10.0, 20.0, YELLOW),
            Item::PushBlend(Blend::from_css(mode).unwrap(), a),
            fill(0.0, 0.0, 20.0, 10.0, CYAN),
            Item::PopBlend,
        ];
        let p = draw(items, 1.0).unwrap();
        [px(&p, 5, 5), px(&p, 15, 5), px(&p, 5, 15)]
    };
    assert_eq!(blend("multiply", 1.0), [Rgba::new(0, 255, 0, 255), CYAN, YELLOW]);
    assert_eq!(blend("difference", 1.0), [Rgba::new(255, 0, 255, 255), RED, YELLOW]);
    assert_eq!(blend("multiply", 0.0), [YELLOW, WHITE, YELLOW]);
    assert!(Blend::from_css("normal").is_none());
}

#[test]
fn filter_functions_apply_in_order() {
    let run = |ops: &[FilterOp]| {
        let items = vec![Item::PushFilter(ops.into()), fill(2.0, 2.0, 4.0, 4.0, BLACK), Item::PopFilter];
        draw(items, 1.0).unwrap()
    };
    let shadow = FilterOp::DropShadow { offset: (6.0, 0.0), blur: 0.0, color: BLACK };
    let after = run(&[FilterOp::Invert(1.0), shadow]);
    let before = run(&[shadow, FilterOp::Invert(1.0)]);
    assert_eq!([px(&after, 3, 3), px(&after, 9, 3)], [WHITE, BLACK]);
    assert_eq!([px(&before, 3, 3), px(&before, 9, 3)], [WHITE, WHITE]);
    let plain = run(&[]);
    assert_eq!([px(&plain, 3, 3), px(&plain, 9, 3)], [BLACK, WHITE]);
}

/// Бесконечность и NaN: матрица цвета с ними не действует, а функции до и после неё — действуют;
/// тень с бесконечным полем убирает всю группу.
#[test]
fn non_finite_values_do_not_break_the_chain() {
    let run = |ops: &[FilterOp]| {
        let items = vec![Item::PushFilter(ops.into()), fill(2.0, 2.0, 4.0, 4.0, RED), Item::PopFilter];
        px(&draw(items, 2.0).unwrap(), 8, 8)
    };
    let shadow = |x, blur| FilterOp::DropShadow { offset: (x, 0.0), blur, color: BLACK };
    for v in [f32::INFINITY, f32::NEG_INFINITY, f32::NAN] {
        for op in [FilterOp::Brightness(v), FilterOp::Contrast(v), FilterOp::Saturate(v), FilterOp::HueRotate(v)] {
            assert_eq!(run(&[op]), RED, "{op:?}");
            assert_eq!(run(&[FilterOp::Invert(1.0), op]), CYAN, "{op:?}");
            assert_eq!(run(&[op, FilterOp::Invert(1.0)]), CYAN, "{op:?}");
        }
    }
    assert_eq!(run(&[FilterOp::Brightness(f32::MAX)]), RED);
    assert_eq!(run(&[FilterOp::Invert(1.0), shadow(f32::MAX, 0.0)]), CYAN);
    assert_eq!(run(&[FilterOp::Invert(1.0), shadow(1.0, f32::MAX)]), WHITE);
}

/// Тень со сдвигом, на который слой не создать, пропадает одна: содержимое, прочие функции и
/// внешняя группа остаются. Сдвиги складываются по цепочке и по вложенным группам.
#[test]
fn distant_shadow_keeps_the_content() {
    let shadow = |d: f32| FilterOp::DropShadow { offset: (d, d), blur: 0.0, color: BLACK };
    for d in [1e3, 2e4, 1e5, 1e7, f32::MAX, -1e5] {
        for groups in [vec![vec![shadow(d)]], vec![vec![shadow(d); 3]], vec![vec![shadow(d)]; 3]] {
            let mut items: Vec<Item<'_>> = groups.iter().map(|g| Item::PushFilter(g.as_slice().into())).collect();
            items.push(fill(2.0, 2.0, 4.0, 4.0, RED));
            items.extend(groups.iter().map(|_| Item::PopFilter));
            assert_eq!(px(&draw(items, 2.0).unwrap(), 8, 8), RED, "{d} {}", groups.len());
        }
    }
    let near = [shadow(1e7), FilterOp::DropShadow { offset: (4.0, 0.0), blur: 0.0, color: CYAN }];
    let items = vec![Item::PushFilter(near.as_slice().into()), fill(2.0, 2.0, 4.0, 4.0, RED), Item::PopFilter];
    assert_eq!(px(&draw(items, 2.0).unwrap(), 16, 8), CYAN);
}

/// Отсечение снаружи режет результат: вход за его краем даёт видимую тень.
#[test]
fn outer_clip_cuts_the_result() {
    let shadow = FilterOp::DropShadow { offset: (10.0, 0.0), blur: 0.0, color: RED };
    let items = vec![
        Item::PushClip(Rect::new(8.0, 0.0, 6.0, 20.0)),
        Item::PushFilter([shadow].as_slice().into()),
        fill(0.0, 0.0, 6.0, 20.0, BLACK),
        Item::PopFilter,
        Item::PopClip,
    ];
    let p = draw(items, 1.0).unwrap();
    assert_eq!([2, 9, 11, 13, 15].map(|x| px(&p, x, 5)), [WHITE, WHITE, RED, RED, WHITE]);
}

/// Сдвиг тени — целые пиксели устройства вниз: 1.6 × 2 = 3.2 → 3, −1.6 × 2 → −4.
#[test]
fn shadow_offset_is_floored_in_device_pixels() {
    let shadow = FilterOp::DropShadow { offset: (1.6, -1.6), blur: 0.0, color: RED };
    let items = vec![Item::PushFilter([shadow].as_slice().into()), fill(5.0, 5.0, 5.0, 5.0, BLACK), Item::PopFilter];
    let p = draw(items, 2.0).unwrap();
    assert_eq!([12, 13, 22, 23].map(|x| px(&p, x, 7)), [WHITE, RED, RED, WHITE]);
    assert_eq!([5, 6].map(|y| px(&p, 15, y)), [WHITE, RED]);
}

#[test]
fn unpaired_groups_are_errors() {
    let blend = || Item::PushBlend(Blend::from_css("screen").unwrap(), 1.0);
    let filter = || Item::PushFilter([FilterOp::Blur(1.0)].as_slice().into());
    for items in [
        vec![Item::PopBlend],
        vec![Item::PopFilter],
        vec![blend(), Item::PopFilter],
        vec![filter(), Item::PopOpacity],
        vec![blend(), filter(), Item::PopBlend],
    ] {
        assert_eq!(draw(items, 1.0).err(), Some(RasterError::Unbalanced));
    }
}

/// Содержимое группы фильтра под перспективой растрируется без матрицы и ложится билинейно, как у viz:
/// край внутри группы размыт на пиксель, а не обрезан по пикселям листа. Матрица сдвигает на 0,5 px,
/// перспектива — исчезающе малая.
#[test]
fn filter_under_perspective_is_a_flat_surface() {
    let run = |k: f64| {
        let items = vec![
            Item::PushTransform(Box::new([1.0, 0.0, 0.5, 0.0, 1.0, 0.0, k, 0.0, 1.0]), (0.0, 0.0)),
            Item::PushFilter([FilterOp::Opacity(1.0)].as_slice().into()),
            fill(10.0, 10.0, 40.0, 20.0, RED),
            fill(20.0, 10.0, 1.0, 20.0, BLACK),
            Item::PopFilter,
            Item::PopTransform,
        ];
        let p = rasterize(&DisplayList { items }, Rect::new(0.0, 0.0, 64.0, 64.0), 1.0, Some(WHITE)).unwrap();
        [19, 20, 21, 22].map(|x| px(&p, x, 20).r)
    };
    let near = |got: [u8; 4], want: [u8; 4]| assert!(got.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 2), "{got:?} {want:?}");
    near(run(1e-9), [255, 128, 128, 255]);
}

/// Картинка фильтра кончается точно на его области: у правого края повторяется последний пиксель, и
/// край — только доля покрытия, без второй доли от прозрачного соседа.
#[test]
fn filter_surface_edge_repeats_under_perspective() {
    let items = vec![
        Item::PushTransform(Box::new([1.0, 0.0, 0.5, 0.0, 1.0, 0.0, 1e-9, 0.0, 1.0]), (0.0, 0.0)),
        Item::PushFilter([FilterOp::Opacity(1.0)].as_slice().into()),
        fill(10.0, 10.0, 30.0, 20.0, BLACK),
        Item::PopFilter,
        Item::PopTransform,
    ];
    let p = rasterize(&DisplayList { items }, Rect::new(0.0, 0.0, 64.0, 64.0), 1.0, Some(WHITE)).unwrap();
    let got = [10, 40].map(|x| px(&p, x, 20).r);
    assert!(got.iter().all(|v| v.abs_diff(128) <= 2), "{got:?}");
}

/// Размытие и тень под перспективой, линия схода которой проходит по листу: слой берётся по
/// содержимому, а не по обратной проекции листа.
#[test]
fn filters_under_perspective_are_drawn() {
    let (s, c) = 40f64.to_radians().sin_cos();
    // Поворот вокруг вертикали x = 95 на 40°, наблюдатель в 400 px; линия схода — x = 572.
    let (x, y, k) = (95.0, 60.0, s / 400.0);
    let m = [c + x * k, 0.0, x * (1.0 - c) - x * x * k, y * k, 1.0, -y * x * k, k, 0.0, 1.0 - x * k];
    let shadow = |dy| FilterOp::DropShadow { offset: (0.0, dy), blur: 1.0, color: BLACK };
    let run = |groups: &[Vec<FilterOp>]| {
        let mut items = vec![Item::PushTransform(Box::new(m), (0.0, 0.0))];
        items.extend(groups.iter().map(|g| Item::PushFilter(g.as_slice().into())));
        items.push(fill(65.0, 40.0, 60.0, 40.0, RED));
        items.extend(groups.iter().map(|_| Item::PopFilter));
        items.push(Item::PopTransform);
        let p = rasterize(&DisplayList { items }, Rect::new(0.0, 0.0, 1200.0, 800.0), 1.0, Some(WHITE)).unwrap();
        [60, 100, 140].map(|y| px(&p, 95, y))
    };
    assert_eq!(run(&[vec![FilterOp::Blur(2.0)]]), [RED, WHITE, WHITE]);
    assert_eq!(run(&[vec![shadow(40.0)]]), [RED, BLACK, WHITE]);
    assert_eq!(run(&[vec![shadow(80.0)], vec![shadow(40.0)]]), [RED, BLACK, BLACK]);
}
