//! Плоскости 3D-сцены в командах отрисовки. Плоскость — подряд идущие команды с одной матрицей до
//! корня сцены (в Chrome — слой cc или поверхность листа сцены, Blink
//! `CompositingReasonsFor3DSceneLeaf`, compositing_reason_finder.cc:182); порядок — [`super::scene`].

use std::ops::Range;
use std::sync::Once;

use untra_gfx::FilterOp;

use super::scene::{self, Plane};
use super::transform::Bracket;
use super::{Emitter, Frame, PaintBox, PaintClip, PaintItem, PaintSurface, PaintText, Step, decoration};
use crate::transform::SceneRole;
use crate::{Child, Layout, LayoutTree, PhysicalOffset, RectF, convert, counts};

/// Открытая 3D-сцена. Плоскость — команды одной скобки: матрицы бокса, чей корень 3D-контекста —
/// `root`. Открывает её [`Emitter::open_plane`], закрывает [`Emitter::close_plane`] вместе с самой
/// скобкой, поэтому скобки внутри неё парные по построению.
pub(super) struct Scene {
    root: u32,
    /// Группа, в которой сцена открыта ([`Emitter::frames`]).
    frame: usize,
    /// Начало команд сцены.
    start: usize,
    open: Option<OpenPlane>,
    planes: Vec<ClosedPlane>,
}

#[derive(Debug)]
struct ClosedPlane {
    /// Бокс матрицы.
    el: u32,
    /// Лист, чья это поверхность; у слоя самого `preserve-3d` — нет.
    leaf: Option<u32>,
    /// Команды вместе со скобкой матрицы.
    items: Range<usize>,
}

struct OpenPlane {
    el: u32,
    /// Лист, группа которого открыта на этой плоскости.
    leaf: Option<u32>,
    /// Место скобки среди открытых в группе.
    index: usize,
    start: usize,
}

impl Scene {
    /// Каждая команда от начала сцены до `end` — ровно в одной плоскости.
    fn covers(&self, end: usize) -> bool {
        let mut at = self.start;
        self.planes.iter().all(|p| std::mem::replace(&mut at, p.items.end) == p.items.start) && at == end
    }
}

impl Layout {
    /// Лист 3D-сцены: не `preserve-3d`, а родитель — `preserve-3d`, хотя бы и строчный; своё
    /// преобразование не нужно (Blink `CompositingReasonsFor3DSceneLeaf`, compositing_reason_finder.cc:182).
    pub(super) fn scene_leaf<T: LayoutTree>(&self, tree: &T, el: u32) -> bool {
        if self.transforms.is_empty() && self.inline_scenes.is_empty() {
            return false;
        }
        let preserves = |el| self.scene_role(el) != SceneRole::None || self.inline_scenes.contains(&el);
        !preserves(el) && self.element_parent(tree, el).is_some_and(preserves)
    }

    /// Область отрезка текста по высоте шрифта, как его прямоугольник в раскладке. Выход знаков за
    /// неё (Blink `ComputeTextInkOverflow`, ink_overflow.cc:441) не учтён: замеров знаков здесь нет.
    fn font_box(&self, t: &PaintText<'_>) -> Option<RectF> {
        let (node, made) = match t.node {
            Child::Text(id) => (self.texts.get(&id), None),
            Child::Element(el) => (None, Some(self.generated_texts(el))),
        };
        node.into_iter().chain(made.into_iter().flatten()).filter(|g| std::ptr::eq(&*g.style, t.style)).find_map(|g| {
            let run = g.runs.iter().find(|r| r.chars == [t.chars.start, t.chars.end])?;
            let line = g.frags.iter().find(|f| {
                let (top, left) = (f.offset.top, f.offset.left);
                top <= run.baseline && run.baseline <= top + f.size.height && left <= run.x && run.x <= left + f.size.width
            })?;
            let top = t.baseline - (run.baseline - line.offset.top);
            Some(RectF { x: t.x.to_f32(), y: top.to_f32(), width: t.width.to_f32(), height: line.size.height.to_f32() })
        })
    }
}

impl Emitter<'_, '_> {
    /// Снаружи сцены остаются скобки, общие для всего её содержимого: `preserve-3d` — содержащий блок
    /// всех потомков, и цепочка каждого проходит через корень. Скрытая обратная сторона предка в них
    /// не входит — она действует только на содержимое самого предка.
    pub(super) fn begin_scene(&mut self, el: u32) {
        if !self.by_depth {
            return;
        }
        let clip = self.layout.boxes.get(&el).and_then(|g| g.clip_parent);
        let mut outer = self.chain(Some(el), clip);
        if let Some(own) = outer.iter().position(|b| self.is_plane(*b, el)) {
            outer.truncate(own);
        }
        self.set_brackets(&outer);
        self.surface_groups();
        self.scenes.push(Scene {
            root: el,
            frame: self.frames.len(),
            start: self.out.len(),
            open: None,
            planes: Vec::new(),
        });
    }

    /// Бокс не из строчных отрезков.
    fn is_block(&self, b: &PaintBox<'_>) -> bool {
        !self.layout.fragments.contains_key(&b.el)
    }

    /// Скобка `b` — матрица плоскости сцены с корнем `root`.
    fn is_plane(&self, b: Bracket, root: u32) -> bool {
        matches!(b, Bracket::Transform(el) if self.layout.context_root(el).0 == root)
    }

    /// Скобка `b` — трёхмерная матрица.
    pub(super) fn is_solid(&self, b: Bracket) -> bool {
        matches!(b, Bracket::Transform(el) if self.layout.is_solid(el))
    }

    /// После команды, закрывшей трёхмерную матрицу `b`: вне сцены её содержимое — свой слой cc (Blink
    /// `CompositingReason::k3DTransform`). Масштаб и перенос от рисования прямо под матрицей не
    /// отличаются; слои вокруг вложенной трёхмерной матрицы не разделены.
    pub(super) fn end_layer(&mut self, b: Bracket) {
        let start = self.solids.pop().expect("открытая трёхмерная матрица");
        let Bracket::Transform(el) = b else { return };
        if !self.scenes.is_empty() || is_scale_or_translation(&self.matrix(el)) {
            return;
        }
        let end = self.out.len();
        let items = &self.out[start + 1..end - 1];
        let solid = |i: &PaintItem<'_>| match i {
            PaintItem::TransformBegin { el, surface, .. } => surface.is_some() || self.layout.is_solid(*el),
            _ => false,
        };
        if items.iter().any(solid) {
            return;
        }
        let plane = ClosedPlane { el, leaf: None, items: start..end };
        let new = self.plane(&plane, items).and_then(|(_, s)| s);
        if let PaintItem::TransformBegin { surface, .. } = &mut self.out[start] {
            *surface = new.map(Box::new);
        }
    }

    /// Последняя команда — матрица `el`, поворачивающая его группу в плоскости экрана.
    pub(super) fn is_turned(&self, el: u32, base: &[Bracket]) -> bool {
        self.by_depth
            && self.scenes.is_empty()
            && base.last() == Some(&Bracket::Transform(el))
            && matches!(self.out.last(), Some(PaintItem::TransformBegin { el: at, .. }) if *at == el)
            && !self.layout.is_solid(el)
            && !is_scale_or_translation(&self.matrix(el))
    }

    /// Группа смешивания `el` под своей матрицей с команды `start` — узел cc: её поверхность лежит в
    /// координатах `el` и кладётся матрицей (`PropertyTreeManager::PopulateCcEffectNode`,
    /// property_tree_manager.cc, `transform_id`).
    pub(super) fn turned_group(&mut self, el: u32, start: usize) {
        let plane = ClosedPlane { el, leaf: Some(el), items: start..self.out.len() };
        let new = self.plane(&plane, &self.out[start + 1..]).and_then(|(_, s)| s);
        if let PaintItem::TransformBegin { surface, .. } = &mut self.out[start] {
            *surface = new.map(Box::new);
        }
    }

    /// Перед командой скобки `b`: матрица грани открывает плоскость.
    pub(super) fn open_plane(&mut self, b: Bracket) {
        let Some(s) = self.scenes.last() else { return };
        if let Bracket::Transform(el) = b
            && s.open.is_none()
            && s.frame == self.frames.len()
            && self.is_plane(b, s.root)
        {
            let index = self.frames.last().expect("внешняя группа").open.len();
            let start = self.out.len();
            self.scenes.last_mut().expect("открытая сцена").open = Some(OpenPlane { el, leaf: None, index, start });
        }
    }

    /// После команды, закрывшей скобку номер `index` текущей группы.
    pub(super) fn close_plane(&mut self, index: usize) {
        let end = self.out.len();
        if let Some(s) = self.scenes.last_mut()
            && s.frame == self.frames.len()
            && let Some(p) = s.open.take_if(|p| p.index == index)
        {
            // Лист без своей группы открывает плоскость своей матрицей.
            let own = (self.layout.scene_role(p.el) == SceneRole::None).then_some(p.el);
            s.planes.push(ClosedPlane { el: p.el, leaf: p.leaf.or(own), items: p.start..end });
        }
    }

    /// Граница плоскостей у группы листа сцены: группа — отдельная поверхность cc, даже если матрица
    /// та же, что у соседей (Blink `RenderSurfaceReason::k3dTransformFlattening`).
    pub(super) fn split_plane(&mut self) {
        let scene = self.scenes.last().filter(|s| s.frame == self.frames.len());
        if let Some(index) = scene.and_then(|s| s.open.as_ref()).map(|p| p.index) {
            self.close_from(index);
            self.frames.last_mut().expect("внешняя группа").at = None;
        }
    }

    /// Группа листа `el` начинается на открытой плоскости.
    pub(super) fn plane_leaf(&mut self, el: u32) {
        if let Some(s) = self.scenes.last_mut()
            && s.frame == self.frames.len()
            && let Some(p) = &mut s.open
        {
            p.leaf = Some(el);
        }
    }

    pub(super) fn end_scene(&mut self) {
        if !self.by_depth {
            return;
        }
        self.split_plane();
        let s = self.scenes.pop().expect("открытая сцена");
        let planes: Option<Vec<(Plane, Option<PaintSurface>)>> = s
            .planes
            .iter()
            .map(|p| {
                // Первая и последняя команды — скобки самой матрицы плоскости.
                self.plane(p, &self.out[p.items.start + 1..p.items.end - 1])
            })
            .collect();
        let Some(planes) = planes.filter(|_| s.covers(self.out.len())) else {
            // Страховка: сцена остаётся в порядке документа.
            debug_assert!(false, "команды сцены {} вне плоскостей: {:?}", s.root, s.planes);
            // Раз на процесс: сцена рисуется каждый кадр.
            static REPORT: Once = Once::new();
            REPORT.call_once(|| eprintln!("untra: 3D scene planes are broken: painted in document order"));
            return;
        };
        let (planes, surfaces): (Vec<_>, Vec<_>) = planes.into_iter().unzip();
        for (p, new) in s.planes.iter().zip(surfaces) {
            if let PaintItem::TransformBegin { surface, .. } = &mut self.out[p.items.start] {
                *surface = new.map(Box::new);
            }
        }
        if planes.len() < 2 {
            return;
        }
        counts::add(|c| c.planes += planes.len() as u64);
        let mut runs: Vec<Vec<PaintItem<'_>>> =
            s.planes.iter().rev().map(|p| self.out.split_off(p.items.start)).collect();
        runs.reverse();
        let fixed = self.layout.boxes.get(&s.root).is_some_and(|g| !g.window_scrolled);
        for piece in scene::order(&planes) {
            match piece.part {
                None => self.out.append(&mut runs[piece.plane]),
                Some(points) => {
                    self.out.push(PaintItem::ClipPolygon { points, fixed });
                    self.out.extend_from_slice(&runs[piece.plane]);
                    self.out.push(PaintItem::ClipEnd);
                }
            }
        }
    }

    /// Плоскость `p` с командами `items` для разбиения сцены и её поверхность; у пустой и у видимой с
    /// ребра поверхности нет. `None` — скобки непарные.
    fn plane(&self, p: &ClosedPlane, items: &[PaintItem<'_>]) -> Option<(Plane, Option<PaintSurface>)> {
        let matrix = self.matrix(p.el);
        let lines = |t: &PaintText<'_>| self.text.map_or_else(RectF::default, |(f, scale)| decoration::bounds(t, f, scale));
        let drawn = extent(items, &text, &lines, &|_| false)?;
        if drawn.width <= 0.0 || drawn.height <= 0.0 {
            return Some((Plane { rect: drawn, matrix, origin: (0.0, 0.0) }, None));
        }
        // Невидимые боксы слой тоже расширяют: их области для проверки попадания входят в границы
        // куска (Blink `PaintChunker::UnionBounds`, paint_chunker.cc:339).
        let bare = |b: &PaintBox<'_>| self.is_block(b);
        let reach = extent(items, &text, &lines, &bare)?;
        let font_box = |t: &PaintText<'_>| self.layout.font_box(t).unwrap_or_else(|| text(t));
        let rect = extent(items, &font_box, &lines, &bare)?;
        let scale = plane_scale(&matrix);
        let origin = p.leaf.map_or((rect.x, rect.y), |leaf| self.leaf_origin(leaf));
        // Начало `content_rect` — целое в пикселях поверхности.
        let start = |v: f32, k: f32| if k > 0.0 { (v * k).floor() / k } else { 0.0 };
        let (kx, ky) = scale.unwrap_or((1.0, 1.0));
        let offset = (start(rect.x - origin.0, kx), start(rect.y - origin.1, ky));
        let scale = scale.map(|(x, y)| (x, y, is_scale_or_translation(&matrix)));
        let layer = p.leaf.is_none() && !self.is_leaves_only(p.el, items);
        let surface = PaintSurface { scale, origin, rect, reach, layer };
        Some((Plane { rect: reach, matrix, origin: offset }, Some(surface)))
    }

    /// На плоскости `preserve-3d` `el` нарисованы только листья без своего контекста: каждый — поверхность
    /// viz, как и лист-контекст (`CompositingReasonsFor3DSceneLeaf`, compositing_reason_finder.cc:182).
    fn is_leaves_only(&self, el: u32, items: &[PaintItem<'_>]) -> bool {
        let mut leaves = false;
        for item in items {
            match item {
                PaintItem::Box(b) if b.el == el => {
                    if b.background.is_some() || b.border.widths() != crate::BoxEdges::default() || !b.shadows.is_empty() {
                        return false;
                    }
                }
                PaintItem::Images(i) if i.el == el => return false,
                PaintItem::Box(_) | PaintItem::Images(_) => leaves = true,
                _ => {}
            }
        }
        leaves && self.layout.scene_role(el) != SceneRole::None
    }

    /// Группы вокруг сцены, строчного листа или трёхмерной матрицы — поверхности viz: их слои в слой
    /// группы не свести (Blink `Layerizer::DecompositeEffect`, paint_artifact_compositor.cc:765).
    pub(super) fn surface_groups(&mut self) {
        for frame in &mut self.frames {
            frame.layered = true;
            frame.keep(&mut self.out);
        }
    }

    /// Скруглённое отсечение между группой смешивания `el` и группой вокруг неё, которое ляжет и на слои
    /// `el`, и на её поверхность, если `el` не свести в слой соседей: Blink переносит смешивание на эффект
    /// этого отсечения (`PropertyTreeManager::SynthesizeCcEffectsForClipsIfNeeded`,
    /// property_tree_manager.cc:1012), а его маску cc берёт и для слоя, и для поверхности
    /// (`GetMaskFilterInfoPair`, draw_property_utils.cc:710). Смешивание несёт внешнее из отсечений: дважды
    /// ложится оно, если внутри него сразу слои `el` или поверхность эллиптического отсечения; у круглого
    /// внутри круглого маски слоя и поверхности разные — по разу. Эллиптическое (не `ShaderBasedRRect`) или
    /// повёрнутое внешнее — маска отдельным слоем: один раз; под матрицей, поворачивающей оси, — тоже. Матрицы
    /// между отсечением и `el` остаются внутри группы ([`super::transform::outside`]); у листа сцены (`leaf`) и
    /// внутри сцены матрица — плоскость, и отсечение снаружи неё не повторяется.
    pub(super) fn repeated_clip(&self, el: u32, leaf: bool) -> Option<PaintClip> {
        let l = self.layout;
        let g = l.boxes.get(&el)?;
        let outer = self.frames.last().and_then(|f| f.clip);
        if g.transform == Some(el) && (leaf || l.context_root(el).0 != el) {
            return None;
        }
        let fixed = !self.scenes.is_empty();
        let (mut found, mut inside) = (None, None);
        let mut next = g.clip_parent;
        while let Some(p) = next.filter(|_| next != outer) {
            let pg = l.boxes.get(&p).filter(|pg| !fixed || pg.transform == g.transform)?;
            if let Some(r) = l.rounded_clip(p, pg, PhysicalOffset::default()) {
                inside = found.replace((p, r.is_circular())).map(|(_, circular)| circular);
            }
            next = pg.clip_parent;
        }
        let (p, circular) = found?;
        if !circular || inside == Some(true) || !self.is_axis_aligned(g.transform) {
            return None;
        }
        self.clip(p)
    }

    /// Группа смешивания с команды `at` закрыта, и отсечение на ней не повторилось: отсечения вокруг всего
    /// её содержимого — снаружи слоя, как у остальных групп ([`Emitter::shared`]).
    pub(super) fn lift_clips(&mut self, mut at: usize) {
        let mut end = self.out.len() - 1;
        while matches!(self.out[at + 1], PaintItem::ClipBegin(_)) && is_pair(&self.out[at + 1..end]) {
            self.out.swap(at, at + 1);
            self.out.swap(end - 1, end);
            (at, end) = (at + 1, end - 1);
        }
    }

    /// Стороны бокса под преобразованием `t` и всеми внешними остаются вдоль осей экрана.
    fn is_axis_aligned(&self, mut t: Option<u32>) -> bool {
        while let Some(el) = t {
            let m = self.matrix(el);
            let zero = |r: usize, c: usize| m[r][c].abs() < 1e-9;
            let aligned = zero(0, 1) && zero(1, 0) || zero(0, 0) && zero(1, 1);
            if !(aligned && zero(3, 0) && zero(3, 1)) {
                return false;
            }
            t = self.layout.context_root(el).1;
        }
        true
    }
}

impl Layout {
    /// Группы, потомок которых (`absolute`, `fixed`) лежит вне их отсечения: у такого эффекта Blink отсечения
    /// нет, оно действует на содержимое внутри (`EffectCanUseCurrentClipAsOutputClip`,
    /// paint_property_tree_builder.cc:1996).
    pub(super) fn escaped_groups(&self, steps: &[Step]) -> Vec<u32> {
        let clip = |el: &u32| self.boxes.get(el).and_then(|g| g.clip_parent);
        let (mut open, mut found) = (Vec::new(), Vec::new());
        for s in steps {
            match s {
                Step::Group { el, .. } => open.push((*el, clip(el))),
                Step::End(_) => drop(open.pop()),
                Step::Box(b) => {
                    let own = clip(b);
                    for &(el, c) in &open {
                        let inside = |c| own == Some(c) || std::iter::successors(own, clip).any(|p| p == c);
                        if c.is_some_and(|c| !inside(c)) && !found.contains(&el) {
                            found.push(el);
                        }
                    }
                }
                _ => {}
            }
        }
        found
    }
}

impl Frame<'_> {
    /// Группа остаётся узлом cc: непрозрачность — у поверхности, смешивание — вместе с отсечением.
    pub(super) fn keep(&mut self, out: &mut [PaintItem<'_>]) {
        self.kept = true;
        if let Some(at) = self.opacity_at.take()
            && let PaintItem::OpacityBegin { opacity, surface, .. } | PaintItem::BlendBegin { opacity, surface, .. } =
                &mut out[at]
        {
            *opacity = surface_opacity(*opacity);
            *surface = true;
        }
        if let Some((at, twice)) = self.repeated.take()
            && let PaintItem::BlendBegin { clip, .. } = &mut out[at]
        {
            *clip = Some(twice);
        }
    }
}

/// Первая команда `items` открывает отсечение, а закрывает его последняя.
fn is_pair(items: &[PaintItem<'_>]) -> bool {
    let mut depth = 0;
    let closed = items.iter().position(|i| {
        match i {
            PaintItem::ClipBegin(_) | PaintItem::ClipPolygon { .. } => depth += 1,
            PaintItem::ClipEnd => depth -= 1,
            _ => {}
        }
        depth == 0
    });
    closed.is_some_and(|at| at + 1 == items.len())
}

/// Непрозрачность поверхности: альфа — целая из 255 с отбрасыванием дроби (viz
/// `SoftwareRenderer::DoDrawQuad`, software_renderer.cc:395).
pub(super) fn surface_opacity(a: f32) -> f32 {
    (a * 255.0).trunc() / 255.0
}

/// Масштаб матрицы по осям (`gfx::TryComputeTransform2dScaleComponents`, transform_util.cc:140); с
/// наклоном к точке схода его нет, а плоскость поперёк взгляда лишь делится на `w`.
fn plane_scale(m: &[[f64; 4]; 4]) -> Option<(f32, f32)> {
    let w = m[3][3];
    if m[3][0] != 0.0 || m[3][1] != 0.0 || !w.is_normal() {
        return None;
    }
    let length = |c: usize| {
        let k = m[0][c].hypot(m[1][c]).hypot(m[2][c]) / w.abs();
        let k = k as f32;
        // Длина столбца матрицы поворота — единица и после округления.
        if (k - 1.0).abs() < 1e-5 { 1.0 } else { k }
    };
    Some((length(0), length(1)))
}

/// `gfx::Matrix44::IsScaleOrTranslation` (matrix44.h:86).
fn is_scale_or_translation(m: &[[f64; 4]; 4]) -> bool {
    m[3] == [0.0, 0.0, 0.0, 1.0] && (0..3).all(|r| (0..3).all(|c| r == c || m[r][c] == 0.0))
}

/// Область, в которой рисуют команды `items`: отрезок текста занимает `text` и линии `lines`, бокс без фона и рамки —
/// свою рамку, если так решил `bare`; `None` — скобки непарные.
fn extent(
    items: &[PaintItem<'_>],
    text: &dyn Fn(&PaintText<'_>) -> RectF,
    lines: &dyn Fn(&PaintText<'_>) -> RectF,
    bare: &dyn Fn(&PaintBox<'_>) -> bool,
) -> Option<RectF> {
    let mut open: Vec<(RectF, &PaintItem<'_>)> = Vec::new();
    let mut area = RectF::default();
    for item in items {
        match item {
            PaintItem::Box(b) => {
                let r = RectF::from(b.border_box);
                if b.background.is_some() || b.border.widths() != crate::BoxEdges::default() || bare(b) {
                    area = area.union(r);
                }
                area = b.shadows.iter().fold(area, |a, s| a.union(s.extent(r)));
            }
            PaintItem::Images(i) => area = area.union(i.border_box.into()),
            PaintItem::Canvas { rect, .. } => area = area.union((*rect).into()),
            PaintItem::Scrollbars(b) => area = area.union(b.border_box.into()),
            PaintItem::Text(t) => {
                // Тени — и у линий (`InkOverflow::ComputeTextInkOverflow`).
                let r = text(t).union(lines(t));
                area = t.shadows().iter().fold(area.union(r), |a, s| a.union(s.extent(r)));
            }
            PaintItem::ClipBegin(_)
            | PaintItem::ClipPolygon { .. }
            | PaintItem::OpacityBegin { .. }
            | PaintItem::BlendBegin { .. }
            | PaintItem::FilterBegin { .. }
            | PaintItem::TransformBegin { .. }
            | PaintItem::MaskBegin { .. } => open.push((std::mem::take(&mut area), item)),
            PaintItem::ClipEnd
            | PaintItem::OpacityEnd
            | PaintItem::BlendEnd
            | PaintItem::FilterEnd
            | PaintItem::TransformEnd
            | PaintItem::MaskEnd(_) => {
                let (outside, begin) = open.pop()?;
                area = outside.union(through(begin, area));
            }
        }
    }
    let (x, y) = (area.x.floor(), area.y.floor());
    // Дальше 2²⁴ шаг `f32` больше пикселя (в Chrome границы слоя целые, `gfx::Rect`): конец — с запасом, за ним
    // прозрачно.
    let size = |from: f32, to: f32| if to - from < 16_777_216.0 { to - from } else { to - from + 8.0 };
    open.is_empty().then(|| RectF {
        x,
        y,
        width: size(x, (area.x + area.width).ceil()),
        height: size(y, (area.y + area.height).ceil()),
    })
}

/// Область `r` содержимого скобки `begin` — снаружи неё.
fn through(begin: &PaintItem<'_>, r: RectF) -> RectF {
    match begin {
        PaintItem::ClipBegin(c) => intersect(r, c.rect.into()),
        PaintItem::ClipPolygon { points, .. } => intersect(r, scene::bounding(points.iter().copied())),
        PaintItem::TransformBegin { matrix, .. } => scene::map_plane(matrix, r),
        PaintItem::FilterBegin { filter, .. } => filter.iter().fold(r, |r, op| match *op {
            FilterOp::Blur(deviation) => grow(r, 3.0 * deviation),
            FilterOp::DropShadow { offset: (dx, dy), blur, .. } => {
                r.union(grow(RectF { x: r.x + dx, y: r.y + dy, ..r }, 3.0 * blur))
            }
            _ => r,
        }),
        _ => r,
    }
}

fn grow(r: RectF, by: f32) -> RectF {
    if r.width <= 0.0 || r.height <= 0.0 {
        return r;
    }
    RectF { x: r.x - by, y: r.y - by, width: r.width + 2.0 * by, height: r.height + 2.0 * by }
}

fn intersect(a: RectF, b: RectF) -> RectF {
    let (x, y) = (a.x.max(b.x), a.y.max(b.y));
    RectF {
        x,
        y,
        width: ((a.x + a.width).min(b.x + b.width) - x).max(0.0),
        height: ((a.y + a.height).min(b.y + b.height) - y).max(0.0),
    }
}

/// Область отрезка текста с запасом на выносные элементы: край разреза проходит не по ней.
fn text(t: &PaintText<'_>) -> RectF {
    let em = convert::font_size(t.style);
    let (x, baseline) = (t.x.to_f32(), t.baseline.to_f32());
    RectF {
        x: x - em / 2.0,
        y: baseline - 1.5 * em,
        width: t.width.to_f32() + em,
        height: 2.0 * em,
    }
}

#[cfg(test)]
mod tests {
    use super::{extent, is_scale_or_translation, plane_scale};
    use crate::paint::PaintItem;
    use crate::{Color, LayoutUnit, PhysicalOffset, PhysicalRect, PhysicalSize, RectF};

    /// Область длиннее 2²⁴ кончается не раньше содержимого, хотя её длина в `f32` округлена вниз; короткая — точно
    /// по нему.
    #[test]
    fn far_start_does_not_cut_the_end() {
        let fill = |top: i32, height: i32| PaintItem::Canvas {
            rect: PhysicalRect {
                offset: PhysicalOffset { left: LayoutUnit::ZERO, top: LayoutUnit::from_int(top) },
                size: PhysicalSize { width: LayoutUnit::from_int(10), height: LayoutUnit::from_int(height) },
            },
            color: Color { r: 0.0, g: 0.0, b: 0.0, a: 1.0 },
        };
        let end = |items: &[PaintItem<'_>]| {
            let r = extent(items, &|_| RectF::default(), &|_| RectF::default(), &|_| false).unwrap();
            f64::from(r.y) + f64::from(r.height)
        };
        let near = fill(0, 39);
        assert_eq!(end(std::slice::from_ref(&near)), 39.0);
        // 33554469 между соседними `f32` 33554468 и 33554472.
        assert!(end(&[fill(-33_554_430, 10), near]) >= 39.0);
    }

    /// Плоскость поперёк взгляда делится на `w`; масштаба нет лишь с наклоном к точке схода.
    #[test]
    fn plane_scale_divides_by_w() {
        let mut m = [[2.0, 0.0, 0.0, 7.0], [0.0, 3.0, 0.0, 9.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];
        assert_eq!(plane_scale(&m), Some((2.0, 3.0)));
        m[3][3] = 0.5;
        assert_eq!(plane_scale(&m), Some((4.0, 6.0)));
        m[3][3] = -0.5;
        assert_eq!(plane_scale(&m), Some((4.0, 6.0)));
        // Столбец `z` на масштаб осей не влияет.
        m[3][2] = -0.01;
        assert_eq!(plane_scale(&m), Some((4.0, 6.0)));
        m[3][3] = 0.0;
        assert_eq!(plane_scale(&m), None);
        for c in [0, 1] {
            let mut tilted = m;
            tilted[3] = [0.0, 0.0, 0.0, 1.0];
            tilted[3][c] = 0.001;
            assert_eq!(plane_scale(&tilted), None);
        }
    }

    /// Перспектива и поворот вокруг оси экрана видны только в матрице 4×4.
    #[test]
    fn perspective_and_turn_are_not_a_translation() {
        let shift = [[2.0, 0.0, 0.0, 0.5], [0.0, -1.0, 0.0, 9.0], [0.0, 0.0, 3.0, 4.0], [0.0, 0.0, 0.0, 1.0]];
        assert!(is_scale_or_translation(&shift));
        for (r, c, v) in [(3, 2, -0.0025), (3, 3, 0.9), (2, 0, -0.5), (0, 2, 0.5), (0, 1, 0.1)] {
            let mut m = shift;
            m[r][c] = v;
            assert!(!is_scale_or_translation(&m), "{r},{c}");
        }
    }
}
