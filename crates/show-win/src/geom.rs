//! Чистые функции: размер и место окна с пропорциями страницы, текст заголовка. Системных вызовов здесь нет: этот же
//! файл собирает `untra-show-linux`.

const MAX_TITLE: usize = 1024;

/// Прямоугольник экрана в физических пикселях: у мониторов левее и выше основного координаты отрицательные.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub(crate) fn new(left: i32, top: i32, (w, h): (u32, u32)) -> Rect {
        let far = |from: i32, side: u32| from.saturating_add(i32::try_from(side).unwrap_or(i32::MAX));
        Rect { left, top, right: far(left, w), bottom: far(top, h) }
    }

    pub(crate) fn size(&self) -> (u32, u32) {
        let side = |from: i32, to: i32| to.saturating_sub(from).max(0) as u32;
        (side(self.left, self.right), side(self.top, self.bottom))
    }

    fn center(&self, size: (u32, u32)) -> Rect {
        let own = self.size();
        let shift = |own: u32, side: u32| ((i64::from(own) - i64::from(side)) / 2) as i32;
        Rect::new(self.left.saturating_add(shift(own.0, size.0)), self.top.saturating_add(shift(own.1, size.1)), size)
    }
}

/// Правила размера окна при данных DPI и мониторе. Прямоугольники и размеры снаружи — вместе с рамкой, клиентская
/// область внутри всегда с пропорциями `aspect`: одна сторона задана, вторая округлена.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Shape {
    aspect: (u32, u32),
    /// Сколько рамка добавляет к клиентской области по каждой оси.
    frame: (u32, u32),
    work: Rect,
    /// Наименьшая и наибольшая клиентская область.
    floor: (u32, u32),
    ceil: (u32, u32),
}

impl Shape {
    /// `min` и `max` — пределы Windows для окна с рамкой. У вытянутых пропорций наименьшее окно выше рабочей области
    /// `work`; тогда пределом служит она: пропорции важнее наименьшего размера.
    pub(crate) fn new(aspect: (u32, u32), frame: (u32, u32), work: Rect, min: (u32, u32), max: (u32, u32)) -> Shape {
        let aspect = (aspect.0.max(1), aspect.1.max(1));
        let mut shape = Shape { aspect, frame, work, floor: (1, 1), ceil: (1, 1) };
        let room = shape.fit(shape.inner(work.size()));
        let floor = shape.cover(shape.inner(min));
        shape.floor = if exceeds(floor, room) { room } else { floor };
        let work = work.size();
        let ceil = shape.fit(shape.inner((max.0.max(work.0), max.1.max(work.1))));
        shape.ceil = if exceeds(shape.floor, ceil) { shape.floor } else { ceil };
        shape
    }

    /// Начальное место: `want` точек (96 на дюйм) при `dpi` один к одному, не помещается — меньше; по центру.
    pub(crate) fn initial(&self, want: (u32, u32), dpi: u32) -> Rect {
        self.work.center(self.roomy(self.wanted(want, dpi)))
    }

    /// Клиентская область, о которой просят в `open`, без оглядки на место.
    pub(crate) fn wanted(&self, want: (u32, u32), dpi: u32) -> (u32, u32) {
        self.scaled(want, dpi, 96)
    }

    /// Развёрнутое окно: наибольшее в рабочей области, по центру.
    pub(crate) fn maximized(&self) -> Rect {
        self.work.center(self.outer(self.fit(self.inner(self.work.size()))))
    }

    /// Окно с желаемой клиентской областью `wish`; пропорции другие — той же ширины, не помещается в рабочую область —
    /// меньше. Левый верхний угол остаётся как у `now`; сдвигается, только если выросшее окно ушло бы за правый или
    /// нижний край рабочей области.
    pub(crate) fn wished(&self, wish: (u32, u32), now: Rect) -> Rect {
        let size = self.roomy(if self.exact(wish) { wish } else { self.by_width(wish.0) });
        let slide = |at: i32, old: u32, new: u32, low: i32, high: i32| {
            let last = (i64::from(high) - i64::from(new)).max(i64::from(low)) as i32;
            if new > old { at.min(last) } else { at }
        };
        let (old, work) = (now.size(), self.work);
        let left = slide(now.left, old.0, size.0, work.left, work.right);
        Rect::new(left, slide(now.top, old.1, size.1, work.top, work.bottom), size)
    }

    /// Любой другой размер (прилипание к краю, чужой `SetWindowPos`): с верными пропорциями — без изменений, иначе
    /// наибольший внутри него.
    pub(crate) fn settle(&self, size: (u32, u32)) -> (u32, u32) {
        let client = self.inner(size);
        self.outer(self.clamp(if self.exact(client) { client } else { self.fit(client) }))
    }

    /// То же с местом: изменённый размер — по центру предложенного прямоугольника.
    pub(crate) fn settle_in(&self, at: Rect) -> Rect {
        let size = self.settle(at.size());
        if size == at.size() { at } else { at.center(size) }
    }

    /// Протягивание края или угла, `edge` — `WMSZ_*` (1–8). Ведёт сторона, которую тянут, у угла — та, что даёт
    /// окно больше; противоположный край или угол на месте.
    pub(crate) fn drag(&self, edge: u32, to: Rect) -> Rect {
        let (w, h) = self.inner(to.size());
        let client = match edge {
            1 | 2 => self.by_width(w),
            3 | 6 => self.by_height(h),
            4 | 5 | 7 | 8 => self.cover((w, h)),
            _ => return to,
        };
        let size = self.outer(self.clamp(client));
        let near = |far: i32, side: u32| far.saturating_sub(i32::try_from(side).unwrap_or(i32::MAX));
        let left = if matches!(edge, 1 | 4 | 7) { near(to.right, size.0) } else { to.left };
        let top = if matches!(edge, 3..=5) { near(to.bottom, size.1) } else { to.top };
        Rect::new(left, top, size)
    }

    /// Размер окна с рамкой после перехода клиентской области `client` с `from` точек на дюйм на `to`.
    pub(crate) fn rescale(&self, client: (u32, u32), to: u32, from: u32) -> (u32, u32) {
        self.outer(self.clamp(self.scaled(client, to, from)))
    }

    /// Наименьшее окно с рамкой.
    pub(crate) fn min_size(&self) -> (u32, u32) {
        self.outer(self.floor)
    }

    /// Окно с рамкой для клиентской области `client`, уменьшенное до рабочей области.
    fn roomy(&self, client: (u32, u32)) -> (u32, u32) {
        let room = self.inner(self.work.size());
        let client = if exceeds(client, room) { self.fit(room) } else { client };
        self.outer(self.clamp(client))
    }

    /// Ведёт длинная сторона: ошибка округления короткой не растягивается на длинную.
    fn scaled(&self, (w, h): (u32, u32), to: u32, from: u32) -> (u32, u32) {
        if self.aspect.0 >= self.aspect.1 {
            self.by_width(ratio(w, to, from))
        } else {
            self.by_height(ratio(h, to, from))
        }
    }

    /// Пропорции верны с точностью до округления одной из сторон.
    fn exact(&self, client: (u32, u32)) -> bool {
        client.1 == self.by_width(client.0).1 || client.0 == self.by_height(client.1).0
    }

    fn by_width(&self, w: u32) -> (u32, u32) {
        (w.max(1), ratio(w, self.aspect.1, self.aspect.0))
    }

    fn by_height(&self, h: u32) -> (u32, u32) {
        (ratio(h, self.aspect.0, self.aspect.1), h.max(1))
    }

    /// Наибольшая область внутри `room`.
    fn fit(&self, room: (u32, u32)) -> (u32, u32) {
        let wide = self.by_width(room.0);
        if wide.1 <= room.1 { wide } else { self.by_height(room.1) }
    }

    /// Наименьшая область, накрывающая `need`.
    fn cover(&self, need: (u32, u32)) -> (u32, u32) {
        let wide = self.by_width(need.0);
        if wide.1 >= need.1 { wide } else { self.by_height(need.1) }
    }

    fn clamp(&self, client: (u32, u32)) -> (u32, u32) {
        if exceeds(self.floor, client) {
            self.floor
        } else if exceeds(client, self.ceil) {
            self.ceil
        } else {
            client
        }
    }

    fn inner(&self, size: (u32, u32)) -> (u32, u32) {
        (size.0.saturating_sub(self.frame.0).max(1), size.1.saturating_sub(self.frame.1).max(1))
    }

    fn outer(&self, client: (u32, u32)) -> (u32, u32) {
        (client.0.saturating_add(self.frame.0), client.1.saturating_add(self.frame.1))
    }
}

/// Желаемая клиентская область и всё, чтобы отличить её изменение пользователем от остальных. Её задают `open`, пользователь
/// (мышь, прилипание к краю) и смена DPI; уменьшение ради рабочей области, «развернуть» и «свернуть» не меняют.
#[derive(Debug, Default)]
pub(crate) struct Wish {
    pub client: (u32, u32),
    /// Окно свёрнуто или развёрнуто.
    pub folded: bool,
    /// Размер, к которому система вернёт свёрнутое, развёрнутое или прилипшее окно.
    pub back: Option<(u32, u32)>,
    /// Размер обычного окна, показанный последним: прилипшее окно из свёрнутого возвращается к нему, а не к `back`.
    pub shown: (u32, u32),
    /// Место, которое окно сейчас ставит себе само; снимается первым же запросом места, поэтому на вложенные не
    /// действует.
    pub own: Option<Rect>,
}

impl Wish {
    /// Ответ на запрос места `asked` для обычного (не свёрнутого и не развёрнутого) окна; `now` — размер сейчас.
    pub(crate) fn settle(&mut self, shape: &Shape, asked: Rect, now: (u32, u32)) -> Rect {
        let to = self.answer(shape, asked, now);
        self.shown = to.size();
        to
    }

    fn answer(&mut self, shape: &Shape, asked: Rect, now: (u32, u32)) -> Rect {
        let settled = shape.settle_in(asked);
        if self.own.take() == Some(asked) {
            return settled;
        }
        if self.back == Some(asked.size()) || self.folded && self.shown == asked.size() {
            // Из прилипшего — к размеру, который пользователь выбрал раньше; из свёрнутого и развёрнутого — к желаемому.
            if !self.folded {
                self.client = shape.inner(asked.size());
            }
            return if settled == asked { asked } else { shape.wished(self.client, asked) };
        }
        if asked.size() != now {
            self.client = shape.inner(settled.size());
        }
        settled
    }

    pub(crate) fn rescale(&mut self, to: u32, from: u32) {
        self.client = (ratio(self.client.0, to, from), ratio(self.client.1, to, from));
    }
}

/// Те же пропорции, пусть и другими числами.
pub(crate) fn same_aspect(a: (u32, u32), b: (u32, u32)) -> bool {
    u64::from(a.0) * u64::from(b.1) == u64::from(a.1) * u64::from(b.0)
}

fn exceeds(a: (u32, u32), b: (u32, u32)) -> bool {
    a.0 > b.0 || a.1 > b.1
}

/// `v * num / den` с округлением до ближайшего, не меньше 1.
fn ratio(v: u32, num: u32, den: u32) -> u32 {
    let den = u64::from(den.max(1));
    u32::try_from((u64::from(v) * u64::from(num) + den / 2) / den).unwrap_or(u32::MAX).max(1)
}

/// Заголовок не длиннее `MAX_TITLE` единиц UTF-16: его задаёт страница. Нули внутри выброшены, обрезка — по целому
/// символу, остаток строки не просматривается.
pub(crate) fn title(s: &str) -> String {
    let (mut out, mut len) = (String::new(), 0);
    for c in s.chars().filter(|&c| c != '\0') {
        len += c.len_utf16();
        if len > MAX_TITLE {
            break;
        }
        out.push(c);
    }
    out
}

/// [`title`] в UTF-16 с нулём в конце.
pub(crate) fn wide(s: &str) -> Vec<u16> {
    title(s).encode_utf16().chain([0]).collect()
}

#[cfg(test)]
mod tests {
    use super::{MAX_TITLE, Rect, Shape, Wish, same_aspect, wide};

    const VIEWS: [(u32, u32); 7] =
        [(1280, 720), (1920, 1080), (390, 844), (3000, 500), (1, 1), (799, 601), (333, 1000)];
    /// Рабочие области: обычная, слева и выше основного монитора, 4K, маленькая, стоящий боком монитор.
    const WORKS: [Rect; 5] = [
        Rect { left: 0, top: 0, right: 1920, bottom: 1040 },
        Rect { left: -2560, top: -1440, right: 0, bottom: -40 },
        Rect { left: 1920, top: -300, right: 5760, bottom: 1780 },
        Rect { left: 0, top: 40, right: 640, bottom: 480 },
        Rect { left: -1080, top: 0, right: 0, bottom: 1920 },
    ];

    /// Рамка и наименьшее окно Windows 10/11 при 96 DPI — 16x39 и 136x39, дальше по масштабу.
    fn shape(aspect: (u32, u32), work: Rect, dpi: u32) -> Shape {
        let px = |v: u32| v * dpi / 96;
        Shape::new(aspect, (px(16), px(39)), work, (px(136), px(39)), (7000, 4000))
    }

    fn all(mut check: impl FnMut(Shape, (u32, u32), Rect, u32)) {
        for view in VIEWS {
            for work in WORKS {
                for dpi in [96, 144, 192] {
                    check(shape(view, work, dpi), view, work, dpi);
                }
            }
        }
    }

    /// Одна из сторон клиентской области отличается от точной не больше чем на пиксель.
    fn assert_aspect(s: &Shape, size: (u32, u32)) {
        let (w, h) = (f64::from(size.0 - s.frame.0), f64::from(size.1 - s.frame.1));
        let (aw, ah) = (f64::from(s.aspect.0), f64::from(s.aspect.1));
        assert!((h - w * ah / aw).abs() <= 1.0 || (w - h * aw / ah).abs() <= 1.0, "{size:?} {s:?}");
    }

    fn assert_inside(r: Rect, work: Rect) {
        let inside = r.left >= work.left && r.top >= work.top && r.right <= work.right && r.bottom <= work.bottom;
        assert!(inside, "{r:?} не в {work:?}");
    }

    #[test]
    fn initial_is_one_to_one_or_shrunk_to_work_area() {
        let work = WORKS[0];
        assert_eq!(shape((1280, 720), work, 96).initial((1280, 720), 96), Rect::new(312, 140, (1296, 759)));
        // Больше 80 % рабочей области — тоже один к одному.
        assert_eq!(shape((1880, 990), work, 96).initial((1880, 990), 96).size(), (1896, 1029));
        // 1920x1080 с рамкой не помещается: по высоте остаётся 1040 - 39.
        assert_eq!(shape((1920, 1080), work, 96).initial((1920, 1080), 96).size(), (1780 + 16, 1001 + 39));
        assert_eq!(shape((1280, 720), WORKS[2], 144).initial((1280, 720), 144).size(), (1920 + 24, 1080 + 58));
        assert_eq!(shape((1280, 720), WORKS[2], 192).initial((1280, 720), 192).size(), (2560 + 32, 1440 + 78));
        all(|s, view, work, dpi| {
            let r = s.initial(view, dpi);
            assert_aspect(&s, r.size());
            assert_inside(r, work);
        });
    }

    #[test]
    fn maximized_is_largest_and_centered() {
        let s = shape((1280, 720), WORKS[0], 96);
        assert_eq!(s.maximized(), Rect::new(62, 0, (1780 + 16, 1040)));
        let s = shape((390, 844), WORKS[1], 96);
        assert_eq!(s.maximized(), Rect::new(-1603, -1440, (629 + 16, 1400)));
        all(|s, _, work, _| {
            let (r, room) = (s.maximized(), work.size());
            assert_aspect(&s, r.size());
            assert_inside(r, work);
            assert!(r.size().0 == room.0 || r.size().1 == room.1, "{r:?} {work:?}");
            assert!((r.left - work.left).abs_diff(work.right - r.right) <= 1);
            assert!((r.top - work.top).abs_diff(work.bottom - r.bottom) <= 1);
        });
    }

    #[test]
    fn wished_keeps_width() {
        let (now, wish) = (Rect::new(100, 100, (816, 639)), (800, 600));
        assert_eq!(shape((800, 400), WORKS[0], 96).wished(wish, now), Rect::new(100, 100, (816, 439)));
        // Подросло за низ рабочей области — поднимается ровно до неё.
        assert_eq!(shape((800, 960), WORKS[0], 96).wished(wish, now), Rect::new(100, 41, (816, 999)));
        // Не помещается — меньше обе стороны.
        assert_eq!(shape((390, 844), WORKS[0], 96).wished(wish, now), Rect::new(100, 0, (463 + 16, 1040)));
        // Расширилось за правый край — сдвигается влево.
        let narrow = Rect::new(1400, 0, (479, 1040));
        assert_eq!(shape((800, 400), WORKS[0], 96).wished(wish, narrow), Rect::new(1104, 0, (816, 439)));
        // Окно, которое пользователь сам увёл за край, на место не тянется.
        let low = Rect::new(-300, 900, (816, 639));
        assert_eq!(shape((800, 400), WORKS[0], 96).wished(wish, low), Rect::new(-300, 900, (816, 439)));
        all(|s, _, work, _| {
            for size in [(1, 1), (300, 900), (1600, 200), (9000, 9000)] {
                let r = s.wished(s.inner(size), Rect::new(work.left, work.top, size));
                assert_aspect(&s, r.size());
                assert_inside(r, work);
            }
        });
    }

    /// Окно без Windows: те же шаги, что в `win.rs`.
    struct Sim {
        wish: Wish,
        shape: Shape,
        at: Rect,
    }

    impl Sim {
        fn open(view: (u32, u32)) -> Sim {
            let shape = shape(view, WORKS[0], 96);
            let at = shape.initial(view, 96);
            let wish = Wish { client: shape.wanted(view, 96), shown: at.size(), ..Default::default() };
            Sim { wish, shape, at }
        }

        fn ask(&mut self, asked: Rect) {
            self.at = self.wish.settle(&self.shape, asked, self.at.size());
        }

        /// `set_aspect`; у развёрнутого окна меняется только место в развёрнутом виде.
        fn turn(&mut self, view: (u32, u32)) {
            self.shape = shape(view, WORKS[0], 96);
            if self.wish.folded {
                self.at = self.shape.maximized();
                return;
            }
            let to = self.shape.wished(self.wish.client, self.at);
            self.wish.own = Some(to);
            self.ask(to);
            assert_eq!((self.at, self.wish.own), (to, None));
        }

        fn maximize(&mut self) {
            (self.wish.folded, self.wish.back) = (true, Some(self.at.size()));
            self.at = self.shape.maximized();
        }

        fn restore(&mut self, to: Rect) {
            self.ask(to);
            self.wish.folded = false;
        }
    }

    const WIDE: (u32, u32) = (1280, 720);
    const TALL: (u32, u32) = (390, 844);

    #[test]
    fn wide_tall_wide_returns_same_size() {
        let mut sim = Sim::open(WIDE);
        let first = sim.at.size();
        for _ in 0..3 {
            sim.turn(TALL);
            assert_eq!(sim.at.size(), (463 + 16, 1040));
            sim.turn(WIDE);
            assert_eq!(sim.at.size(), first);
        }
        // Начальное окно не поместилось: просили всё равно 1000 в ширину.
        let mut sim = Sim::open((1000, 3000));
        assert_eq!(sim.at.size().0, 334 + 16);
        sim.turn((1000, 500));
        assert_eq!(sim.at.size(), (1016, 539));
    }

    #[test]
    fn owner_resize_sets_wish() {
        let mut sim = Sim::open(WIDE);
        sim.ask(sim.shape.drag(2, Rect::new(312, 140, (816, 759))));
        let own = sim.at.size();
        assert_eq!(own, (816, 489));
        sim.turn(TALL);
        sim.turn(WIDE);
        assert_eq!(sim.at.size(), own);
        // Пользователь тянет уже уменьшенное высокое окно: берётся его ширина.
        sim.turn(TALL);
        sim.ask(sim.shape.drag(2, Rect::new(0, 0, (316, 1040))));
        sim.turn(WIDE);
        assert_eq!(sim.at.size(), (316, 169 + 39));
        // Прилипание к краю.
        sim.ask(Rect::new(0, 0, (960, 1040)));
        sim.turn(TALL);
        sim.turn(WIDE);
        assert_eq!(sim.at.size(), (960, 570));
    }

    #[test]
    fn move_without_resize_keeps_wish() {
        let mut sim = Sim::open(WIDE);
        let first = sim.at.size();
        sim.turn(TALL);
        sim.ask(Rect::new(500, 0, sim.at.size()));
        sim.turn(WIDE);
        assert_eq!(sim.at.size(), first);
    }

    #[test]
    fn maximize_and_restore_keep_wish() {
        let mut sim = Sim::open(WIDE);
        let first = sim.at.size();
        // Уменьшенное высокое окно развернули и вернули.
        sim.turn(TALL);
        let tall = sim.at;
        sim.maximize();
        sim.restore(tall);
        assert_eq!(sim.at, tall);
        sim.turn(WIDE);
        assert_eq!(sim.at.size(), first);
        // Пропорции сменились, пока окно развёрнуто: возврат — сразу к желаемой ширине.
        sim.turn(TALL);
        let tall = sim.at;
        sim.maximize();
        sim.turn(WIDE);
        sim.restore(tall);
        assert_eq!(sim.at.size(), first);
        // Из развёрнутого — к краю экрана: это уже размер пользователя.
        sim.maximize();
        sim.restore(Rect::new(0, 0, (960, 1040)));
        sim.turn(TALL);
        sim.turn(WIDE);
        assert_eq!(sim.at.size(), (960, 570));
    }

    #[test]
    fn unsnap_after_turn_keeps_old_width() {
        let mut sim = Sim::open(WIDE);
        let before = sim.at;
        sim.ask(Rect::new(0, 0, (960, 1040)));
        sim.wish.back = Some(before.size());
        sim.turn(TALL);
        sim.ask(before);
        assert_eq!(sim.at.size(), (463 + 16, 1040));
        sim.turn(WIDE);
        assert_eq!(sim.at.size(), before.size());
    }

    #[test]
    fn minimized_snapped_window_keeps_wish() {
        let mut sim = Sim::open(WIDE);
        let before = sim.at.size();
        sim.ask(Rect::new(0, 0, (960, 1040)));
        let snapped = sim.at.size();
        sim.wish.back = Some(before);
        sim.turn(TALL);
        // Свёрнуто и восстановлено: система возвращает к размеру у края, а не к `back`.
        let tall = sim.at;
        sim.wish.folded = true;
        sim.at = Rect::new(-32_000, -32_000, (160, 28));
        sim.restore(tall);
        assert_eq!(sim.at, tall);
        sim.turn(WIDE);
        assert_eq!(sim.at.size(), snapped);
    }

    #[test]
    fn own_place_does_not_cover_nested_request() {
        let mut sim = Sim::open(WIDE);
        sim.wish.own = Some(sim.at);
        sim.ask(Rect::new(0, 0, (816, 489)));
        assert_eq!((sim.wish.client, sim.wish.own), ((800, 450), None));
    }

    #[test]
    fn wish_follows_dpi() {
        let mut wish = Wish { client: WIDE, ..Default::default() };
        wish.rescale(144, 96);
        assert_eq!(wish.client, (1920, 1080));
        wish.rescale(96, 144);
        assert_eq!(wish.client, WIDE);
    }

    #[test]
    fn drag_keeps_opposite_side() {
        let s = shape((800, 400), WORKS[0], 96);
        let to = Rect::new(100, 100, (616, 539)); // клиентская 600x500
        assert_eq!(s.drag(2, to), Rect::new(100, 100, (616, 339)));
        assert_eq!(s.drag(6, to), Rect::new(100, 100, (1016, 539)));
        assert_eq!(s.drag(4, to), Rect { left: 716 - 1016, top: 100, right: 716, bottom: 639 });
        assert_eq!(s.drag(0, to), to);
        all(|s, _, work, _| {
            for size in [(0, 0), (1, 700), (700, 1), (640, 480), (517, 911), (60_000, 60_000)] {
                let to = Rect::new(work.left - 50, work.top + 70, size);
                for edge in 1..=8 {
                    let r = s.drag(edge, to);
                    assert_aspect(&s, r.size());
                    let left_moves = [1, 4, 7].contains(&edge);
                    let top_moves = [3, 4, 5].contains(&edge);
                    assert!(if left_moves { r.right == to.right } else { r.left == to.left }, "{edge} {r:?}");
                    assert!(if top_moves { r.bottom == to.bottom } else { r.top == to.top }, "{edge} {r:?}");
                    // Последующий WM_WINDOWPOSCHANGING ничего не меняет.
                    assert_eq!(s.settle_in(r), r);
                }
            }
        });
    }

    #[test]
    fn dragged_side_leads() {
        for (edge, size) in
            [(1, (1216, 50)), (2, (1216, 50)), (3, (50, 639)), (6, (50, 639)), (8, (1216, 50)), (8, (50, 639))]
        {
            let r = shape((800, 400), WORKS[0], 96).drag(edge, Rect::new(0, 0, size));
            assert_eq!(r.size(), (1216, 639), "{edge}");
        }
    }

    #[test]
    fn settle_fits_inside_proposed_size() {
        let s = shape((1280, 720), WORKS[0], 96);
        // Половина экрана: по ширине впритык, по высоте по центру.
        assert_eq!(s.settle_in(Rect::new(0, 0, (960, 1040))), Rect::new(0, 235, (960, 570)));
        assert_eq!(s.settle((700, 300)), (464 + 16, 300));
        all(|s, view, work, dpi| {
            for size in [(700, 300), (960, 1040), (1920, 520), (5000, 3000)] {
                let once = s.settle(size);
                assert_aspect(&s, once);
                assert_eq!(s.settle(once), once);
                let min = s.min_size();
                assert!(once.0 <= size.0.max(min.0) && once.1 <= size.1.max(min.1), "{size:?} -> {once:?}");
            }
            // Готовые места WM_WINDOWPOSCHANGING не трогает.
            for r in
                [s.initial(view, dpi), s.maximized(), s.wished((500, 500), Rect::new(work.left, work.top, (500, 500)))]
            {
                assert_eq!(s.settle_in(r), r);
            }
        });
    }

    #[test]
    fn limits_keep_proportions() {
        assert_eq!(shape((1280, 720), WORKS[0], 96).min_size(), (136, 68 + 39));
        assert_eq!(shape((3000, 500), WORKS[0], 96).min_size(), (136, 20 + 39));
        assert_eq!(shape((1280, 720), WORKS[0], 192).min_size(), (272, 135 + 78));
        assert_eq!(shape((1280, 720), WORKS[0], 96).settle((1, 1)), (136, 68 + 39));
        // Окно Windows наименьшей ширины было бы выше экрана — пределом служит рабочая область.
        let s = shape((10, 1000), WORKS[0], 96);
        assert_eq!(s.min_size(), (10 + 16, 1040));
        assert_eq!(s.settle((1, 1)), s.min_size());
        all(|s, _, work, _| {
            assert_aspect(&s, s.min_size());
            assert_inside(Rect::new(work.left, work.top, s.min_size()), work);
        });
    }

    #[test]
    fn dpi_change_round_trips() {
        let work = WORKS[2];
        let (low, high) = (shape((1280, 720), work, 96), shape((1280, 720), work, 144));
        assert_eq!(high.rescale((1280, 720), 144, 96), (1920 + 24, 1080 + 58));
        assert_eq!(low.rescale((1920, 1080), 96, 144), (1296, 759));
        all(|s, view, work, dpi| {
            let start = shape(view, work, 96);
            let size = start.wished((401, 261), Rect::new(work.left, work.top, (417, 300))).size();
            let client = start.inner(size);
            let there = s.rescale(client, dpi, 96);
            assert_aspect(&s, there);
            assert_eq!(s.settle(there), there);
            assert_eq!(start.rescale(s.inner(there), 96, dpi), size);
        });
    }

    #[test]
    fn degenerate_sizes_do_not_panic() {
        let extreme = [(0, 0), (1, u32::MAX), (u32::MAX, 1), (u32::MAX, u32::MAX)];
        let works =
            [Rect::default(), Rect { left: i32::MIN, top: i32::MIN, right: i32::MAX, bottom: i32::MAX }, WORKS[0]];
        for view in extreme {
            for work in works {
                let s = Shape::new(view, (16, 39), work, (136, 39), (0, 0));
                for size in extreme {
                    for dpi in [0, 96, u32::MAX] {
                        s.initial(size, dpi);
                        s.rescale(size, dpi, dpi);
                    }
                    for left in [i32::MIN, 0, i32::MAX] {
                        let at = Rect::new(left, left, size);
                        s.wished(size, at);
                        s.settle_in(at);
                        for edge in 1..=8 {
                            s.drag(edge, at);
                        }
                    }
                }
                s.maximized();
            }
        }
    }

    #[test]
    fn aspect_is_compared_by_ratio() {
        assert!(same_aspect((800, 600), (400, 300)));
        assert!(!same_aspect((800, 600), (800, 601)));
        assert!(same_aspect((u32::MAX, u32::MAX), (1, 1)));
    }

    #[test]
    fn title_is_cut_on_whole_characters() {
        assert_eq!(wide("a\0б"), [0x61, 0x431, 0]);
        assert_eq!(wide(&"x".repeat(5000)).len(), MAX_TITLE + 1);
        // Пара не помещается в последнюю единицу — отбрасывается целиком.
        let odd = wide(&format!("x{}", "😀".repeat(600)));
        assert_eq!(odd.len(), MAX_TITLE);
        assert!(String::from_utf16(&odd).is_ok());
        assert_eq!(wide(&"😀".repeat(600)).len(), MAX_TITLE + 1);
    }
}
