//! Чистые расчёты места поверх `geom`: где в окне картинка, какой монитор, чьё изменение размера.

use std::time::{Duration, Instant};

use crate::geom::{Rect, Shape};

/// Наименьшая ширина клиентской области в точках 96 DPI.
const MIN_WIDTH: u32 = 120;
/// Больше по стороне окно X11 не бывает, сторона поверхности Wayland — тоже.
pub(crate) const MAX_SIDE: u32 = 32_767;
/// Дальше этого от середины картинка ради целого пикселя не сдвигается. Хватает масштабам, кратным пяти процентам: у них
/// целый пиксель — не реже чем через 20 точек.
const SHIFT_MAX: u32 = 10;
/// Раньше, чем «развёрнуто», может прийти сам размер развёрнутого окна: изменение до рабочей области не старше этого — не
/// выбор размера.
const FOLD_LAG: Duration = Duration::from_millis(500);

/// Правила размера: `frame` — сколько рамка добавляет по каждой оси, `work` — рабочая область.
pub(crate) fn shape(aspect: (u32, u32), frame: (u32, u32), work: Rect, dpi: u32) -> Shape {
    let min = (MIN_WIDTH.saturating_mul(dpi) / 96).saturating_add(frame.0);
    Shape::new(aspect, frame, work, (min, frame.1.saturating_add(1)), (MAX_SIDE, MAX_SIDE))
}

/// Место картинки с пропорциями `aspect` в окне `window`: всё окно, а если его размер навязан — наибольшее внутри.
/// Менеджеры считают сторону по подсказке пропорций сами и дробь отбрасывают, поэтому окно, у которого одна из сторон
/// отличается от точной меньше чем на пиксель, картинка занимает целиком, без чёрной линии с краю. Считают они в дробных
/// числах, и целая сторона бывает у них чуть меньше целой (916,99997 вместо 917): короче ровно на пиксель — то же самое.
pub(crate) fn picture(window: (u32, u32), aspect: (u32, u32)) -> Rect {
    let room = Rect::new(0, 0, window);
    let product = |a: u32, b: u32| u64::from(a) * u64::from(b);
    let (wide, high) = (product(window.0, aspect.1), product(window.1, aspect.0));
    let gap = wide.abs_diff(high);
    let cut = gap == u64::from(if wide > high { aspect.0 } else { aspect.1 });
    if cut || gap < u64::from(aspect.0.max(aspect.1)) {
        return room;
    }
    Shape::new(aspect, (0, 0), room, (1, 1), (u32::MAX, u32::MAX)).settle_in(room)
}

/// Клиентская область не шире `client`, высота которой и у менеджера не больше `room`. По подсказке пропорций он считает
/// высоту сам, по ширине; ширина узкой страницы, округлённая вверх, вытянула бы окно за край: у 1:100 лишние полточки
/// ширины — это 50 точек высоты.
pub(crate) fn upheld(client: (u32, u32), aspect: (u32, u32), room: u32) -> (u32, u32) {
    let (wide, high, room) = (u64::from(aspect.0.max(1)), u64::from(aspect.1.max(1)), u64::from(room));
    let most = u32::try_from(((room + 1) * wide - 1) / high).unwrap_or(u32::MAX).max(1);
    if client.0 <= most {
        return client;
    }
    let height = ((u64::from(most) * high + wide / 2) / wide).clamp(1, room.max(1));
    (most, u32::try_from(height).unwrap_or(u32::MAX))
}

/// Отступ картинки, который при масштабе `scale` (в долях 1/120) приходится на целый пиксель: ближайший к `middle`, но не
/// дальше `SHIFT_MAX`; нет такого — `middle`. `free` — наибольший отступ, `before` — что стоит перед полем. Всё — в
/// логических точках.
pub(crate) fn whole_offset(middle: u32, free: u32, before: u32, scale: u32) -> u32 {
    let whole = |at: &u32| ((u64::from(before) + u64::from(*at)) * u64::from(scale)).is_multiple_of(120);
    let near = |by| [middle.checked_sub(by), middle.checked_add(by).filter(|&at| at <= free)];
    (0..=SHIFT_MAX).flat_map(near).flatten().find(whole).unwrap_or(middle)
}

/// Чёрные поля вокруг картинки `inner`.
pub(crate) fn fields(window: (u32, u32), inner: Rect) -> Vec<Rect> {
    let all = Rect::new(0, 0, window);
    let sides = [
        Rect { bottom: inner.top, ..all },
        Rect { top: inner.bottom, ..all },
        Rect { top: inner.top, bottom: inner.bottom, right: inner.left, ..all },
        Rect { top: inner.top, bottom: inner.bottom, left: inner.right, ..all },
    ];
    sides.into_iter().filter(|r| r.size().0 > 0 && r.size().1 > 0).collect()
}

fn overlap(a: Rect, b: Rect) -> Rect {
    Rect {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    }
}

/// Рабочая область монитора, на котором точка `at` (нет такого — первого). `desktop` — рабочая область стола: одна на
/// все мониторы, поэтому берётся её часть на этом мониторе.
pub(crate) fn work_area(monitors: &[Rect], desktop: Option<Rect>, at: (i32, i32)) -> Rect {
    let holds = |r: &&Rect| r.left <= at.0 && at.0 < r.right && r.top <= at.1 && at.1 < r.bottom;
    let monitor = monitors.iter().find(holds).or(monitors.first()).copied().unwrap_or_default();
    let work = desktop.map_or(monitor, |desktop| overlap(monitor, desktop));
    if work.size().0 > 0 && work.size().1 > 0 { work } else { monitor }
}

/// `Xft.dpi` из свойства `RESOURCE_MANAGER`. Нелепое значение — как отсутствующее.
pub(crate) fn xft_dpi(resources: &[u8]) -> Option<u32> {
    let mut lines = resources.split(|&b| b == b'\n');
    let value = lines.find_map(|line| line.strip_prefix(b"Xft.dpi:"))?;
    let dpi: f64 = std::str::from_utf8(value).ok()?.trim().parse().ok()?;
    (48.0..=960.0).contains(&dpi).then(|| dpi.round() as u32)
}

/// Желаемая клиентская область: её задают `open`, смена масштаба и чужое изменение размера обычного окна. Своё
/// изменение, «развернуть», «свернуть» и возврат к прежнему размеру её не трогают.
#[derive(Debug, Default)]
pub(crate) struct Track {
    pub wish: (u32, u32),
    pub folded: bool,
    /// Последний размер обычного окна.
    normal: (u32, u32),
    /// Окно попросило новый размер само, ответа ещё нет.
    own: bool,
    /// Об ответе скажет `answered`; иначе ответ — первый же новый размер.
    told: bool,
    before: Option<Before>,
}

/// Желаемая область и размер обычного окна до последнего чужого изменения и когда оно случилось.
type Before = ((u32, u32), (u32, u32), Instant);

impl Track {
    pub(crate) fn new(wish: (u32, u32), size: (u32, u32)) -> Track {
        Track { wish, normal: size, ..Track::default() }
    }

    /// Окно просит новый размер само. `told` — о том, что просьба разобрана, сообщит `answered`: размеров до этого
    /// бывает несколько или ни одного.
    pub(crate) fn ask(&mut self, size: (u32, u32), told: bool) {
        self.own |= told || size != self.normal;
        self.told = told;
    }

    /// Всё, что менеджер хотел сделать с окном по его просьбе, он сделал.
    pub(crate) fn answered(&mut self) {
        self.own = false;
    }

    pub(crate) fn waits(&self) -> bool {
        self.own
    }

    pub(crate) fn rescale(&mut self, to: u32, from: u32) {
        let side =
            |v: u32| (u64::from(v) * u64::from(to) / u64::from(from.max(1))).clamp(1, u64::from(MAX_SIDE)) as u32;
        self.wish = (side(self.wish.0), side(self.wish.1));
    }

    pub(crate) fn resized(&mut self, size: (u32, u32), now: Instant) {
        // Прежний размер — окно подвинули; просьба о новом ещё ждёт ответа.
        if self.folded || size == self.normal {
            return;
        }
        let own = self.own;
        self.own &= self.told;
        if !own {
            self.before = Some((self.wish, self.normal, now));
            self.wish = size;
        }
        self.normal = size;
    }

    /// `filled` — последний размер уже заполнил рабочую область, как положено новому состоянию.
    pub(crate) fn fold(&mut self, folded: bool, filled: bool, now: Instant) {
        if folded && !self.folded {
            self.own = false;
            if let Some((wish, normal, when)) = self.before.take()
                && filled
                && now.saturating_duration_since(when) < FOLD_LAG
            {
                (self.wish, self.normal) = (wish, normal);
            }
        }
        self.folded = folded;
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{MAX_SIDE, SHIFT_MAX, Track, fields, picture, shape, upheld, whole_offset, work_area, xft_dpi};
    use crate::geom::Rect;

    #[test]
    fn picture_fills_window_of_same_aspect() {
        for (window, aspect) in [((1280, 720), (1280, 720)), ((463, 1002), (390, 844)), ((801, 451), (16, 9))] {
            assert_eq!(picture(window, aspect), Rect::new(0, 0, window));
            assert!(fields(window, picture(window, aspect)).is_empty());
        }
    }

    /// Размеры, которые openbox ставит вместо 488x153, 485x152 и 488x275, и узкие окна, где отброшена дробь ширины:
    /// точная — 786,75 и 484,72.
    #[test]
    fn side_cut_to_whole_pixel_leaves_no_fields() {
        let low = [((488, 152), (1600, 500)), ((485, 151), (1600, 500)), ((488, 274), (1280, 720))];
        let narrow = [((786, 1049), (300, 400)), ((484, 1049), (390, 844))];
        for (window, aspect) in low.into_iter().chain(narrow) {
            assert_eq!(picture(window, aspect), Rect::new(0, 0, window));
        }
        // Целая сторона, которую деление в дробных числах сделало чуть меньше.
        for (window, aspect) in [((945, 916), (945, 917)), ((640, 479), (4, 3)), ((479, 640), (3, 4))] {
            assert_eq!(picture(window, aspect), Rect::new(0, 0, window));
        }
        // Лишний пиксель или два недостающих — уже чужой размер.
        assert_eq!(picture((640, 481), (4, 3)).size(), (640, 480));
        assert_eq!(picture((640, 478), (4, 3)).size(), (637, 478));
        assert_eq!(picture((481, 640), (3, 4)).size(), (480, 640));
    }

    /// Сторона, посчитанная менеджером по подсказке: деление в числах одинарной точности, дробь отброшена.
    #[test]
    fn side_counted_by_manager_leaves_no_fields() {
        for aspect in [(945, 917), (1280, 720), (1600, 500), (390, 844), (300, 400)] {
            let ratio = aspect.0 as f32 / aspect.1 as f32;
            for side in 120..2000 {
                let sizes = [(side, (side as f32 / ratio) as u32), ((side as f32 * ratio) as u32, side)];
                for window in sizes.into_iter().filter(|&(w, h)| w > 0 && h > 0) {
                    assert_eq!(picture(window, aspect), Rect::new(0, 0, window), "{aspect:?}");
                }
            }
        }
    }

    #[test]
    fn manager_does_not_stretch_window_over_work_area() {
        assert_eq!(upheld((11, 1055), (100, 10000), 1055), (10, 1000));
        assert_eq!(upheld((488, 1055), (390, 844), 1055), (487, 1054));
        for aspect in [(100, 10000), (3, 400), (77, 6000), (390, 844), (300, 400), (1280, 720), (10000, 100)] {
            for room in 200..1500 {
                let work = Rect::new(0, 0, (1920, room));
                let asked = shape(aspect, (0, 0), work, 96).maximized().size();
                let (w, h) = upheld(asked, aspect, room);
                let given = (w as f32 / (aspect.0 as f32 / aspect.1 as f32)) as u32;
                assert!(h <= room && given <= room, "{aspect:?} {room}: {w}x{h}, у менеджера {given}");
                // Теряется не больше точки ширины, а у помещающегося окна — ничего.
                assert!(w == asked.0 || w + 1 == asked.0, "{aspect:?} {room}: {asked:?} {w}");
            }
        }
        assert_eq!(upheld((1280, 720), (1280, 720), 1080), (1280, 720));
    }

    #[test]
    fn forced_size_leaves_centred_fields() {
        let inner = picture((1000, 1000), (2, 1));
        assert_eq!(inner, Rect::new(0, 250, (1000, 500)));
        assert_eq!(
            fields((1000, 1000), inner),
            [Rect::new(0, 0, (1000, 250)), Rect { left: 0, top: 750, right: 1000, bottom: 1000 }]
        );
        let inner = picture((1000, 400), (1, 2));
        assert_eq!(inner, Rect::new(400, 0, (200, 400)));
        assert_eq!(fields((1000, 400), inner).len(), 2);
    }

    #[test]
    fn offset_lands_on_nearest_whole_pixel() {
        // Масштаб в долях 1/120 и через сколько точек встречается целый пиксель.
        let steps = [(120, 1), (126, 20), (132, 10), (144, 5), (150, 4), (160, 3), (180, 2), (210, 4), (240, 1)];
        for (scale, step) in steps {
            for free in (0..90).chain([1919, 1920, MAX_SIDE]) {
                for before in [0, 32] {
                    let (middle, at) = (free / 2, whole_offset(free / 2, free, before, scale));
                    assert!(at <= free);
                    let whole = |at: u32| (before + at).is_multiple_of(step);
                    let best = (0..=free).filter(|&at| whole(at)).map(|at| at.abs_diff(middle)).min();
                    match best.filter(|&by| by <= SHIFT_MAX) {
                        Some(by) => assert!(whole(at) && at.abs_diff(middle) == by, "{scale} {free} {before}: {at}"),
                        None => assert_eq!(at, middle, "{scale} {free} {before}"),
                    }
                }
            }
        }
        // Целый пиксель — только через 120 точек: рядом нет — середина, есть — он.
        assert_eq!([40, 115, 128, 131].map(|middle| whole_offset(middle, 500, 0, 121)), [40, 120, 120, 131]);
    }

    #[test]
    fn picture_never_leaves_window() {
        for window in [(1, 1), (1, 900), (900, 1), (7, 5), (32_767, 32_767)] {
            for aspect in [(1, 1), (1, 5000), (5000, 1), (u32::MAX, 1), (390, 844)] {
                let r = picture(window, aspect);
                assert!(r.left >= 0 && r.top >= 0 && r.size().0 > 0 && r.size().1 > 0, "{window:?} {aspect:?} {r:?}");
                assert!(r.right <= window.0 as i32 && r.bottom <= window.1 as i32, "{window:?} {aspect:?} {r:?}");
                let area = |r: &Rect| u64::from(r.size().0) * u64::from(r.size().1);
                let black: u64 = fields(window, r).iter().map(area).sum();
                assert_eq!(black + area(&r), u64::from(window.0) * u64::from(window.1));
            }
        }
    }

    #[test]
    fn work_area_is_cut_to_monitor_under_cursor() {
        let monitors = [Rect::new(0, 0, (1920, 1080)), Rect::new(1920, 0, (2560, 1440))];
        let desktop = Some(Rect { left: 0, top: 30, right: 4480, bottom: 1400 });
        assert_eq!(work_area(&monitors, desktop, (5, 5)), Rect { left: 0, top: 30, right: 1920, bottom: 1080 });
        assert_eq!(work_area(&monitors, desktop, (1920, 5)), Rect { left: 1920, top: 30, right: 4480, bottom: 1400 });
        assert_eq!(work_area(&monitors, None, (-9, 0)), monitors[0]);
        // Рабочая область не задевает монитор — берётся он весь.
        assert_eq!(work_area(&monitors, Some(Rect::new(0, 0, (0, 0))), (5, 5)), monitors[0]);
        assert_eq!(work_area(&[], None, (0, 0)), Rect::default());
    }

    #[test]
    fn dpi_comes_from_resources() {
        assert_eq!(xft_dpi(b"Xcursor.size:\t24\nXft.dpi:\t144\nXft.rgba:\tnone\n"), Some(144));
        assert_eq!(xft_dpi(b"Xft.dpi: 95.6"), Some(96));
        for bad in
            [&b""[..], b"Xft.dpi:\t0\n", b"Xft.dpi:\tnan", b"Xft.dpi:\t99999", b"*Xft.dpi:\t144", b"Xft.dpi:\xff"]
        {
            assert_eq!(xft_dpi(bad), None);
        }
    }

    #[test]
    fn degenerate_shapes_do_not_panic() {
        for dpi in [0, 96, u32::MAX] {
            shape((0, 0), (u32::MAX, u32::MAX), Rect::default(), dpi).initial((u32::MAX, 0), dpi);
        }
    }

    const WIDE: (u32, u32) = (1280, 720);
    const TALL: (u32, u32) = (463, 1002);

    #[test]
    fn own_resize_keeps_wish_and_foreign_sets_it() {
        let now = Instant::now();
        let mut track = Track::new(WIDE, WIDE);
        track.ask(TALL, false);
        // Оконный менеджер округлил по-своему.
        track.resized((464, 1002), now);
        assert_eq!(track.wish, WIDE);
        track.resized((300, 650), now);
        assert_eq!(track.wish, (300, 650));
        // Просьба о нынешнем размере ответа не даст, следующее изменение — чужое.
        track.ask((300, 650), false);
        track.resized((400, 866), now);
        assert_eq!(track.wish, (400, 866));
        // Но не тогда, когда прежняя просьба ещё без ответа.
        track.ask(TALL, false);
        track.ask((400, 866), false);
        track.resized(TALL, now);
        assert_eq!(track.wish, (400, 866));
    }

    /// Об ответе сообщают отдельно: до этого любой размер — не выбор, после — выбор, даже если в просьбе отказано.
    #[test]
    fn every_size_before_told_answer_is_own() {
        let now = Instant::now();
        for answers in [&[][..], &[TALL], &[(1280, 2770), TALL], &[TALL, WIDE, (400, 866)]] {
            let mut track = Track::new(WIDE, WIDE);
            track.ask(TALL, true);
            for &size in answers {
                track.resized(size, now);
            }
            assert_eq!((track.wish, track.waits()), (WIDE, true));
            track.answered();
            track.resized((300, 650), now);
            assert_eq!(track.wish, (300, 650));
        }
    }

    #[test]
    fn move_before_first_size_is_not_an_answer() {
        let now = Instant::now();
        let mut track = Track::new(WIDE, (1, 1));
        track.ask(TALL, false);
        track.resized((1, 1), now);
        track.resized(TALL, now);
        assert_eq!(track.wish, WIDE);
        track.resized((300, 650), now);
        assert_eq!(track.wish, (300, 650));
    }

    #[test]
    fn maximize_and_restore_keep_wish_in_any_event_order() {
        let now = Instant::now();
        for size_first in [false, true] {
            let mut track = Track::new(WIDE, WIDE);
            track.ask(TALL, false);
            track.resized(TALL, now);
            if size_first {
                track.resized((1920, 1040), now);
                track.fold(true, true, now);
            } else {
                track.fold(true, false, now);
                track.resized((1920, 1040), now);
            }
            assert_eq!(track.wish, WIDE, "{size_first}");
            track.fold(false, false, now);
            track.resized(TALL, now);
            assert_eq!(track.wish, WIDE, "{size_first}");
        }
        // Размер выбран давно — разворачивание его не отменяет.
        let mut track = Track::new(WIDE, WIDE);
        track.resized((800, 450), now);
        track.fold(true, true, now + Duration::from_secs(5));
        assert_eq!(track.wish, (800, 450));
    }

    /// Размер выбран перед самым разворачиванием: выбор — он, а не размер развёрнутого окна.
    #[test]
    fn size_chosen_just_before_maximize_is_kept() {
        let now = Instant::now();
        for size_first in [false, true] {
            let mut track = Track::new(WIDE, WIDE);
            track.resized((700, 394), now);
            if size_first {
                track.resized((1920, 1040), now);
            }
            track.fold(true, size_first, now);
            track.resized((1920, 1040), now);
            assert_eq!(track.wish, (700, 394), "{size_first}");
            track.fold(false, false, now);
            track.resized((700, 394), now);
            assert_eq!(track.wish, (700, 394), "{size_first}");
        }
    }
}
