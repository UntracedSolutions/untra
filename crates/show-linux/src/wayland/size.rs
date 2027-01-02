//! Размер окна Wayland: композитор предлагает, окно выбирает. Всё в логических точках и без обращений к серверу.

use crate::geom::{Rect, Shape};

/// Сколько своих размеров помнить.
const OWN_MAX: usize = 16;

/// Предложение композитора.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Offer {
    /// Окно целиком; ноль — «как хочешь».
    pub size: (u32, u32),
    /// Развёрнуто или на весь экран: размер обязателен.
    pub exact: bool,
    /// Размер меняет пользователь.
    pub resizing: bool,
}

#[derive(Debug)]
pub(super) struct Size {
    /// Окно целиком, вместе с полосой заголовка.
    pub window: (u32, u32),
    /// Желаемая область картинки: её задают `open` и пользователь.
    pub wish: (u32, u32),
    offer: Offer,
    /// Размеры, которые окно принимало с тех пор, как композитор назвал нынешний или новый; последний — нынешний.
    own: Vec<(u32, u32)>,
}

impl Size {
    pub(super) fn new(want: (u32, u32)) -> Size {
        Size { window: (1, 1), wish: want, offer: Offer::default(), own: Vec::new() }
    }

    /// Ответ на предложение; `bar` — высота полосы заголовка.
    pub(super) fn offered(&mut self, offer: Offer, shape: &Shape, bar: u32) {
        let before = std::mem::replace(&mut self.offer, offer);
        let named = offer.size.0 > 0 && offer.size.1 > 0;
        if offer.exact && named {
            self.window = (offer.size.0, offer.size.1.max(bar.saturating_add(1)));
            self.own.clear();
        } else if named
            && before.exact
            && offer.size == (self.wish.0, self.wish.1.saturating_add(bar))
            && shape.settle(offer.size) == offer.size
        {
            // Вернулось то, что выбрал пользователь: оно бывает и больше того, что окно выбрало бы само.
            self.window = offer.size;
            self.keep();
        } else if !named || before.exact && !offer.resizing {
            self.wished(shape);
            // Больше предложенного после «развернуть» не занимаем; это место выбрал не пользователь.
            if named && (self.window.0 > offer.size.0 || self.window.1 > offer.size.1) {
                self.window = shape.settle(offer.size);
            }
            self.keep();
        } else if offer.size == self.window {
            // Подтверждение, а не выбор.
            self.own = vec![self.window];
        } else if offer.resizing || offer.size != before.size && !self.own.contains(&offer.size) {
            self.window = shape.settle(offer.size);
            self.wish = (self.window.0, self.window.1.saturating_sub(bar).max(1));
            self.own = vec![self.window];
        }
        // Прежний размер приходит вместе с «активно» и «неактивно»: композитор повторяет своё предложение или то, что
        // последним узнал от окна, а окно с тех пор могло сменить размер само, и не раз.
    }

    fn keep(&mut self) {
        if self.own.last() != Some(&self.window) {
            if self.own.len() == OWN_MAX {
                self.own.remove(0);
            }
            self.own.push(self.window);
        }
    }

    /// Сменились пропорции, рамка или рабочая область.
    pub(super) fn reshape(&mut self, shape: &Shape) {
        if !self.offer.exact {
            self.wished(shape);
            self.keep();
        }
    }

    fn wished(&mut self, shape: &Shape) {
        self.window = shape.wished(self.wish, Rect::new(0, 0, self.window)).size();
    }
}

#[cfg(test)]
mod tests {
    use super::{Offer, Size};
    use crate::geom::{Rect, Shape};
    use crate::place::shape;

    const BAR: u32 = 32;
    const WIDE: (u32, u32) = (1280, 720);

    fn rules(aspect: (u32, u32)) -> Shape {
        shape(aspect, (0, BAR), Rect::new(0, 0, (1920, 1080)), 96)
    }

    fn offer(w: u32, h: u32) -> Offer {
        Offer { size: (w, h), ..Offer::default() }
    }

    fn exact(w: u32, h: u32) -> Offer {
        Offer { size: (w, h), exact: true, ..Offer::default() }
    }

    fn resizing(w: u32, h: u32) -> Offer {
        Offer { size: (w, h), resizing: true, ..Offer::default() }
    }

    /// Окно, которому дали `WIDE`, а оно после этого дважды сменило размер само: прежний свой и нынешний.
    fn twice_reshaped() -> (Size, Shape, (u32, u32), (u32, u32)) {
        let mut size = Size::new(WIDE);
        size.offered(offer(1280, 752), &rules(WIDE), BAR);
        size.reshape(&rules((1, 2)));
        let first = size.window;
        let shape = rules((4, 3));
        size.reshape(&shape);
        let second = size.window;
        assert!(first != second && first != (1280, 752) && second != (1280, 752));
        assert_eq!(size.wish, WIDE);
        (size, shape, first, second)
    }

    /// Композитор повторил размер, который узнал от окна, а окно его уже сменило.
    #[test]
    fn late_own_size_is_not_a_choice() {
        let (mut size, shape, first, second) = twice_reshaped();
        for late in [first, (1280, 752), first, second, second] {
            size.offered(offer(late.0, late.1), &shape, BAR);
            assert_eq!((size.window, size.wish), (second, WIDE), "{late:?}");
        }
    }

    #[test]
    fn own_size_after_confirmation_is_a_choice() {
        let (mut size, shape, first, second) = twice_reshaped();
        size.offered(offer(second.0, second.1), &shape, BAR);
        size.offered(offer(first.0, first.1), &shape, BAR);
        assert_eq!(size.window, shape.settle(first));
        assert_eq!(size.wish, (size.window.0, size.window.1 - BAR));
    }

    #[test]
    fn new_size_after_own_ones_is_a_choice() {
        let (mut size, shape, ..) = twice_reshaped();
        size.offered(offer(600, 1000), &shape, BAR);
        assert_eq!((size.window, size.wish), ((600, 482), (600, 450)));
    }

    /// Тянет пользователь: и прежнее предложение, и прежний свой размер — его выбор.
    #[test]
    fn resizing_to_old_size_is_a_choice() {
        for old_offer in [false, true] {
            let (mut size, shape, first, _) = twice_reshaped();
            let to = if old_offer { (1280, 752) } else { first };
            size.offered(resizing(to.0, to.1), &shape, BAR);
            assert_eq!(size.window, shape.settle(to));
            assert_eq!(size.wish, (size.window.0, size.window.1 - BAR));
        }
        // Взялись за край и отпустили: размер нынешний, выбора не было.
        let (mut size, shape, _, second) = twice_reshaped();
        size.offered(resizing(second.0, second.1), &shape, BAR);
        assert_eq!((size.window, size.wish), (second, WIDE));
    }

    /// Композитор не говорит, что окно тянут, а один из размеров совпал с прежним своим.
    #[test]
    fn silent_drag_through_own_size_ends_at_last_one() {
        for place in 0..4 {
            let (mut size, shape, first, _) = twice_reshaped();
            let mut drag = vec![(900, 707), (800, 632), (700, 557)];
            drag.insert(place, first);
            for &(w, h) in &drag {
                size.offered(offer(w, h), &shape, BAR);
            }
            // Последний — прежний свой, но до него были новые, и он тоже выбор.
            let last = shape.settle(drag[3]);
            assert_eq!((size.window, size.wish), (last, (last.0, last.1 - BAR)), "{place}");
        }
    }

    #[test]
    fn own_sizes_are_few() {
        let mut size = Size::new(WIDE);
        size.offered(offer(1280, 752), &rules(WIDE), BAR);
        for side in 100..300 {
            size.reshape(&rules((side, 100)));
        }
        assert_eq!((size.own.len(), size.own.last()), (super::OWN_MAX, Some(&size.window)));
    }

    #[test]
    fn free_choice_gives_wish() {
        let mut size = Size::new(WIDE);
        size.offered(offer(0, 0), &rules(WIDE), BAR);
        assert_eq!(size.window, (1280, 752));
        let mut large = Size::new((3840, 2160));
        large.offered(offer(0, 0), &rules(WIDE), BAR);
        assert!(large.window.1 <= 1080 && large.window.0 <= 1920);
        assert_eq!(large.wish, (3840, 2160));
    }

    #[test]
    fn user_size_keeps_aspect_and_becomes_wish() {
        let mut size = Size::new(WIDE);
        size.offered(offer(0, 0), &rules(WIDE), BAR);
        size.offered(offer(800, 1000), &rules(WIDE), BAR);
        assert_eq!((size.window, size.wish), ((800, 482), (800, 450)));
    }

    /// Окно меньше желаемого из-за рабочей области; композитор этот размер подтверждает.
    #[test]
    fn confirmed_size_is_not_a_choice() {
        let mut size = Size::new((3840, 2160));
        size.offered(offer(0, 0), &rules(WIDE), BAR);
        let window = size.window;
        size.offered(offer(window.0, window.1), &rules(WIDE), BAR);
        assert_eq!((size.window, size.wish), (window, (3840, 2160)));
    }

    #[test]
    fn repeated_offer_does_not_undo_own_size() {
        // Размер назвал композитор или, по его «как хочешь», само окно.
        for start in [offer(1280, 752), offer(0, 0)] {
            let mut size = Size::new(WIDE);
            size.offered(start, &rules(WIDE), BAR);
            size.reshape(&rules((1, 2)));
            let own = size.window;
            assert_ne!(own, (1280, 752));
            size.offered(offer(1280, 752), &rules((1, 2)), BAR);
            assert_eq!((size.window, size.wish), (own, WIDE));
        }
    }

    #[test]
    fn maximize_is_exact_and_restore_returns_wish() {
        let mut size = Size::new(WIDE);
        size.offered(offer(0, 0), &rules(WIDE), BAR);
        size.offered(exact(1920, 1080), &rules(WIDE), BAR);
        assert_eq!(size.window, (1920, 1080));
        // Пропорции сменились у развёрнутого: размер обязателен, новый — после возврата.
        size.reshape(&rules((1, 1)));
        assert_eq!(size.window, (1920, 1080));
        size.offered(offer(1280, 752), &rules((1, 1)), BAR);
        assert_eq!((size.window, size.wish), ((720, 752), WIDE));
    }

    /// Размер, выбранный пользователем, больше места, которое окно взяло бы само.
    #[test]
    fn restore_returns_chosen_size_over_own_room() {
        let tight = |aspect| shape(aspect, (0, 0), Rect::new(0, 0, (1920, 1048)), 96);
        let mut size = Size::new(WIDE);
        size.offered(offer(0, 0), &tight(WIDE), 0);
        for back in [WIDE, (1, 1)] {
            size.offered(offer(1900, 1069), &tight(WIDE), 0);
            assert_eq!((size.window, size.wish), ((1900, 1069), (1900, 1069)));
            size.offered(exact(1920, 1080), &tight(WIDE), 0);
            size.offered(offer(1900, 1069), &tight(back), 0);
            // Пропорции сменились у развёрнутого: новый размер окно выбирает само.
            assert_eq!(size.window, if back == WIDE { (1900, 1069) } else { (1048, 1048) });
            size.offered(offer(800, 450), &tight(WIDE), 0);
        }
    }

    #[test]
    fn exact_offer_smaller_than_bar_still_has_picture() {
        let mut size = Size::new(WIDE);
        size.offered(exact(10, 5), &rules(WIDE), BAR);
        assert_eq!(size.window, (10, 33));
    }
}
