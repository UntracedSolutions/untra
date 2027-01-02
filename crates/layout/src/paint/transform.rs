//! Преобразования в командах отрисовки: скобки `TransformBegin`/`TransformEnd` вперемежку с
//! отсечениями и дробный остаток начала бокса под матрицей (Blink
//! `FragmentPaintPropertyTreeBuilder`, paint_property_tree_builder.cc).

use super::{Emitter, PaintItem};
use crate::transform::{Accumulated, SceneRole};
use crate::{LayoutUnit, PhysicalOffset};

/// Открытая скобка команд.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Bracket {
    /// Отсечение полем отступа бокса.
    Clip(u32),
    /// Матрица бокса (вместе с матрицами контейнеров `preserve-3d` до корня 3D-контекста).
    Transform(u32),
    /// Обратная сторона бокса скрыта: содержимое не видно.
    Hidden(u32),
}

/// Матрица, под которой не видно ничего: площадь любого содержимого нулевая.
const NOTHING: [f64; 9] = [0.0; 9];

fn round(o: PhysicalOffset) -> PhysicalOffset {
    PhysicalOffset {
        left: LayoutUnit::from_int(o.left.round()),
        top: LayoutUnit::from_int(o.top.round()),
    }
}

fn point(o: PhysicalOffset) -> (f64, f64) {
    (o.left.to_f64(), o.top.to_f64())
}

/// Сколько скобок `chain` — по последнюю матрицу.
fn matrices(chain: &[Bracket]) -> usize {
    chain.iter().rposition(|b| !matches!(b, Bracket::Clip(_))).map_or(0, |i| i + 1)
}

/// Скобки снаружи группы смешивания, которую режет отсечение `clip` ([`Emitter::repeated_clip`]): оно
/// само и матрицы под ним — внутри группы.
pub(super) fn outside(chain: &[Bracket], clip: u32) -> Vec<Bracket> {
    let to = chain.iter().position(|b| *b == Bracket::Clip(clip)).unwrap_or(chain.len());
    chain[..matrices(&chain[..to])].to_vec()
}

impl Emitter<'_, '_> {
    /// Скобки содержимого под преобразованием `transform` и отсечением `clip`, от внешней.
    /// Отсечение бокса лежит в координатах его содержимого: внутри его матрицы, если она есть.
    pub(super) fn chain(&mut self, transform: Option<u32>, clip: Option<u32>) -> Vec<Bracket> {
        let l = self.layout;
        let mut chain = Vec::new();
        let (mut t, mut c) = (transform, clip);
        loop {
            let own = c.and_then(|p| Some((p, l.boxes.get(&p)?)));
            match (t, own) {
                (None, None) => break,
                (Some(el), own) if own.is_none_or(|(_, g)| g.transform != t) => {
                    if (transform == Some(el) || l.flattens(el)) && self.hidden(el) {
                        chain.push(Bracket::Hidden(el));
                    }
                    if let Some(&by) = l.escapes(el).iter().find(|&&by| self.hidden(by)) {
                        chain.push(Bracket::Hidden(by));
                    }
                    // Скрытая обратная сторона — своя плоскость, видимая без своей матрицы — контейнера.
                    let el = if self.hidden(el) { el } else { l.matrix_box(el) };
                    chain.push(Bracket::Transform(el));
                    let (root, parent) = l.context_root(el);
                    (t, c) = (parent, l.boxes.get(&root).and_then(|g| g.clip_parent));
                }
                (_, Some((p, g))) => {
                    chain.push(Bracket::Clip(p));
                    c = g.clip_parent;
                }
                (Some(_), None) => unreachable!("разобрано выше"),
            }
        }
        chain.reverse();
        chain
    }

    /// Скобки `chain`, общие для группы элемента `el` и всего её содержимого: по последнюю матрицу, а если
    /// потомки из-под отсечений не выходят (`clips`) — вместе с ними: отсечение режет готовый слой группы
    /// (`EffectCanUseCurrentClipAsOutputClip`, paint_property_tree_builder.cc:1996).
    /// Скрытая обратная сторона прячет группу целиком, вместе с трёхмерными потомками (cc
    /// `EffectTree::UpdateBackfaceVisibility`, property_tree.cc:1228).
    pub(super) fn shared(&self, el: u32, mut chain: Vec<Bracket>, clips: bool) -> Vec<Bracket> {
        // Матрица самого корня сцены входит в матрицы его детей: общей скобкой она действовала бы
        // дважды. У группы внутри сцены матрица корня — её собственная.
        if self.layout.scene_role(el) == SceneRole::Root
            && let Some(own) = chain.iter().rposition(|b| *b == Bracket::Transform(el))
        {
            chain.truncate(own);
        }
        if !clips {
            chain.truncate(matrices(&chain));
        }
        chain
    }

    fn hidden(&mut self, el: u32) -> bool {
        if let Some(&h) = self.hidden.get(&el) {
            return h;
        }
        let l = self.layout;
        let h = l.backface_hides(
            Some(el),
            |e| point(self.snapped(e)),
            |c| point(self.container(c)),
        );
        self.hidden.insert(el, h);
        h
    }

    /// Начало рамки `el` в координатах команд без сдвига [`shift_in`](Self::shift_in).
    fn origin(&self, el: u32) -> PhysicalOffset {
        let l = self.layout;
        l.boxes.get(&el).map_or_else(PhysicalOffset::default, |g| {
            g.rect.offset + l.container_shift(self.state, g.scroll_parent, g.sticky)
        })
    }

    /// Начало контейнера с `perspective`.
    fn container(&self, el: u32) -> PhysicalOffset {
        let outer = self.layout.boxes.get(&el).and_then(|g| g.transform);
        self.origin(el) + self.shift_in(outer)
    }

    /// Начало рамки `el`, вокруг которого действует его матрица: у бокса с преобразованием
    /// округлено до целого пикселя (`UpdateForPaintOffsetTranslation`,
    /// paint_property_tree_builder.cc:746).
    fn snapped(&self, el: u32) -> PhysicalOffset {
        let Some((parent, snaps, _)) = self.layout.transform_origin_rule(el) else {
            return self.origin(el);
        };
        let o = self.origin(el) + self.shift_in(parent);
        if snaps { round(o) } else { o }
    }

    /// Начало координат поверхности листа сцены `el`: его рамка с округлением
    /// (`UpdateForPaintOffsetTranslation`), своя матрица для этого не нужна.
    pub(super) fn leaf_origin(&self, el: u32) -> (f32, f32) {
        let outer = self.layout.boxes.get(&el).and_then(|g| g.transform);
        let own = self.layout.transform_origin_rule(el).is_some();
        let o = round(if own { self.snapped(el) } else { self.origin(el) + self.shift_in(outer) });
        (o.left.to_f32(), o.top.to_f32())
    }

    /// Сдвиг команд содержимого под преобразованием `t` от его места по раскладке: остаток от
    /// округления начала бокса сохраняется, только если матрица — перенос (по оси — масштаб 1),
    /// иначе отбрасывается (`CanPropagateSubpixelAccumulation`,
    /// paint_property_tree_builder.cc:713).
    #[inline]
    pub(super) fn shift_in(&self, t: Option<u32>) -> PhysicalOffset {
        t.map_or_else(PhysicalOffset::default, |el| self.shift_under(el))
    }

    fn shift_under(&self, el: u32) -> PhysicalOffset {
        if let Some(&d) = self.shifts.borrow().get(&el) {
            return d;
        }
        let Some((parent, snaps, keeps)) = self.layout.transform_origin_rule(el) else {
            return PhysicalOffset::default();
        };
        let mut d = self.shift_in(parent);
        if snaps {
            let dropped = self.snapped(el) - self.origin(el);
            if !keeps[0] {
                d.left = dropped.left;
            }
            if !keeps[1] {
                d.top = dropped.top;
            }
        }
        self.shifts.borrow_mut().insert(el, d);
        d
    }

    /// Открывающая команда матрицы бокса `el`.
    pub(super) fn begin_transform(&mut self, el: u32) {
        let matrix = self.accumulated(el).map_or(NOTHING, |a| a.plane().rows());
        let origin = self.snapped(el);
        self.push_transform(el, matrix, (origin.left.to_f32(), origin.top.to_f32()));
    }

    /// Открывающая команда, под матрицей `el` возвращающая к координатам снаружи. Как в cc,
    /// обращается матрица 4×4, а сводятся обе порознь: под поворотом из плоскости экрана содержимое
    /// не возвращается на место (`rotateY(a)` сжимает его в cos² a раз), под вырожденной остаётся в
    /// координатах `el`. На скрытой обратной стороне содержимого не видно.
    pub(super) fn begin_untransformed(&mut self, el: u32) {
        let outer = self.accumulated(el).filter(|_| !self.hidden(el));
        self.push_transform(el, outer.map_or(NOTHING, |a| a.screen_plane().rows()), (0.0, 0.0));
    }

    fn accumulated(&self, el: u32) -> Option<Accumulated> {
        let (origin, container) = (|e| point(self.snapped(e)), |c| point(self.container(c)));
        self.layout.accumulated(el, origin, container)
    }

    /// Матрица 4×4 бокса `el` до корня сцены.
    pub(super) fn matrix(&self, el: u32) -> [[f64; 4]; 4] {
        self.accumulated(el).map_or([[0.0; 4]; 4], |a| a.full())
    }

    pub(super) fn begin_hidden(&mut self, el: u32) {
        self.push_transform(el, NOTHING, (0.0, 0.0));
    }

    fn push_transform(&mut self, el: u32, matrix: [f64; 9], origin: (f32, f32)) {
        let fixed = self
            .layout
            .boxes
            .get(&el)
            .is_some_and(|g| !g.window_scrolled);
        self.out.push(PaintItem::TransformBegin {
            el,
            matrix: Box::new(matrix),
            origin,
            surface: None,
            fixed,
        });
    }
}
