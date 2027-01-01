//! Части отрисовки готовой раскладки из свежих стилей: стили сменились только для отрисовки
//! (`untra_style::StyleDifference::Paint`), геометрия годна. Раскладка и стили только читаются —
//! так кадр зрителя (`--show`) не заметен странице. Собранное равно тому, что взяла бы из этих
//! стилей новая раскладка.

use std::collections::HashMap;

use untra_style::{ComputedStyle, Pseudo, Styles};

use crate::background::Images;
use crate::form::{Control, Form};
use crate::generated::What;
use crate::paint::{self, Decor};
use crate::text_decoration::{InkSkip, Own, decorates};
use crate::{BoxEdges, CanvasBackground, Child, Color, Layout, LayoutTree, TextGeom, convert, top_layer};
use selectors::context::QuirksMode;
use untra_css::PropertyId as P;

/// Обновлённые части отрисовки: чего здесь нет, берётся из раскладки. Из свойств отрисовки текст
/// читает только `color` и цвет линий: шрифт, интервалы и `visibility` — уже раскладка.
pub struct Repaint {
    pub(crate) texts: HashMap<u32, Color>,
    pub(crate) generated: HashMap<u32, Vec<Color>>,
    /// Цвета линий `text-decoration` по элементу, которому они принадлежат.
    pub(crate) lines: HashMap<u32, Color>,
    pub(crate) decor: HashMap<u32, Option<Decor>>,
    pub(crate) images: HashMap<u32, Option<Images>>,
    pub(crate) opacity: HashMap<u32, f32>,
    pub(crate) effects: HashMap<u32, Box<paint::Effects>>,
    pub(crate) bars: HashMap<u32, paint::BarStyle>,
    pub(crate) window_bars: Option<paint::BarStyle>,
    pub(crate) canvas: Option<CanvasBackground>,
    pub(crate) dark_root: bool,
}

impl Repaint {
    /// Фон холста по свежим стилям ([`Layout::canvas_background`]).
    pub fn canvas_background(&self) -> Option<CanvasBackground> {
        self.canvas
    }

    /// Схема корня по свежим стилям ([`Layout::dark_root`]).
    pub fn dark_root(&self) -> bool {
        self.dark_root
    }
}

fn text_color(s: &ComputedStyle) -> Color {
    convert::color(s, P::Color)
}

impl Layout {
    /// Части отрисовки по стилям `styles`, пересчитанным после раскладки (`Styles::refresh`) с
    /// различием не больше `Paint`. `None` — стиля нет среди готовых или линии `text-decoration`
    /// сменились не только цветом, или у бокса своя полоса прокрутки.
    pub fn repaint<T: LayoutTree>(&self, tree: &T, styles: &Styles) -> Option<Repaint> {
        let mut changed = styles.changed().to_vec();
        changed.sort_unstable();
        changed.dedup();
        let mut out = Repaint {
            texts: HashMap::new(),
            generated: HashMap::new(),
            lines: HashMap::new(),
            decor: HashMap::new(),
            images: HashMap::new(),
            opacity: HashMap::new(),
            effects: HashMap::new(),
            bars: HashMap::new(),
            window_bars: None,
            canvas: None,
            dark_root: self.dark_root,
        };
        let quirks = tree.quirks_mode() == QuirksMode::Quirks;
        let root = tree.document_element();
        for el in changed {
            let own = styles.cached(el)?;
            if root == Some(el) {
                out.window_bars = self.window_bar_style.map(|b| b.recolored(own));
                out.dark_root = crate::paint::dark_root(own, styles);
            }
            // Части своей полосы наследуют стиль бокса.
            if self.own_bars.contains_key(&el) || self.window_own_bars.as_ref().is_some_and(|b| b.host() == el) {
                return None;
            }
            let fallback = tree.image_fallback(el).map(|f| crate::image_fallback::host(own, &f, quirks).style);
            let style = fallback.as_ref().unwrap_or(own);
            for c in tree.children(el) {
                if let Child::Text(id) = c
                    && let Some(t) = self.texts.get(&id)
                {
                    if !t.lines.is_empty() && InkSkip::of(&t.style) != InkSkip::of(style) {
                        return None;
                    }
                    out.texts.insert(id, text_color(style));
                }
            }
            if !self.repaint_lines(el, style, styles, &mut out.lines) {
                return None;
            }
            self.repaint_box(&mut out, el, style);
            let backdrop = top_layer::backdrop(el);
            if self.boxes.contains_key(&backdrop) {
                self.repaint_box(&mut out, backdrop, styles.cached_pseudo(el, Pseudo::Backdrop)?);
            }
            let Some(made) = self.generated.get(&el) else { continue };
            let own = match tree.control(el).filter(|c| !matches!(c, Control::NativeButton)) {
                // Один текст поля: подсказка — стилем `::placeholder`, прочее — поля.
                Some(c) => {
                    let mut missing = false;
                    let form = Form::new(c, style).with_placeholder(|| {
                        let s = styles.cached_pseudo(el, Pseudo::InputPlaceholder);
                        missing = s.is_none();
                        s.unwrap_or(style).clone()
                    });
                    if missing {
                        return None;
                    }
                    text_color(form.placeholder.as_ref().unwrap_or(style))
                }
                None => text_color(style),
            };
            let mut colors = Vec::with_capacity(made.len());
            for g in made {
                let Some(pseudo) = g.part.owner.pseudo() else {
                    colors.push(own);
                    continue;
                };
                let style = styles.cached_pseudo_box(el, pseudo)?;
                colors.push(text_color(style));
                match g.what {
                    What::Box(id) if !g.part.item => self.repaint_box(&mut out, id, style),
                    What::Box(id) => {
                        let Some(v) = self.pseudo_images.get(&id) else { continue };
                        // Стиль бокса картинки — как у `BoxTree::content_image`.
                        let style = ComputedStyle::inherit_from(style);
                        let mut images = Images::of(&style, true);
                        if let Some(i) = &mut images {
                            i.content_from(v, &style);
                        }
                        out.images.insert(id, images);
                    }
                    What::Text(_) => {}
                }
            }
            out.generated.insert(el, colors);
        }
        out.canvas = paint::canvas_background(tree, |el| styles.cached(el).cloned(), &self.boxes);
        // Холст был, а стиля его хозяина среди готовых нет.
        (out.canvas.is_some() == self.canvas.is_some()).then_some(out)
    }

    /// Новый цвет линий элемента `el` со свежим стилем `style` — в `out`; `false` — сменилось
    /// больше: набор линий, их вид, `skip-ink` сгенерированного текста или линии псевдоэлемента,
    /// чью запись раскладка от записи элемента не отличает.
    fn repaint_lines(&self, el: u32, style: &ComputedStyle, styles: &Styles, out: &mut HashMap<u32, Color>) -> bool {
        if !self.boxes.contains_key(&el) {
            return true;
        }
        match (self.decorating.get(&el), Own::of(style)) {
            (None, None) => {}
            (Some(old), Some(new)) if old.same_shape(&new) => {
                if old.color != new.color {
                    out.insert(el, new.color);
                }
            }
            _ => return false,
        }
        let pseudo = || [Pseudo::Marker, Pseudo::Before, Pseudo::After].into_iter().filter_map(|p| styles.cached_pseudo_box(el, p));
        if self.decorating_pseudo.contains(&el) || pseudo().any(|s| decorates(s)) {
            return false;
        }
        let skip = InkSkip::of(style);
        let lined = |t: &TextGeom| !t.lines.is_empty() && InkSkip::of(&t.style) != skip;
        let texts = || self.generated_texts(el);
        !texts().any(lined) && (texts().all(|t| t.lines.is_empty()) || pseudo().all(|s| InkSkip::of(s) == skip))
    }

    /// Свежие части отрисовки бокса `el` (или псевдоэлемента) со стилем `style`.
    fn repaint_box(&self, out: &mut Repaint, el: u32, style: &ComputedStyle) {
        if !self.boxes.contains_key(&el) {
            return;
        }
        let widths = self.decor.get(&el).map_or(BoxEdges::default(), |d| d.border.widths());
        out.decor.insert(el, Decor::of(style, widths, self.is_inline_box(el)));
        if let Some(b) = self.bar_styles.get(&el) {
            out.bars.insert(el, b.recolored(style));
        }
        let replaced = self.images.get(&el).is_some_and(|i| i.content.is_some());
        out.images.insert(el, Images::of(style, replaced));
        if self.opacity.contains_key(&el) {
            out.opacity.insert(el, convert::opacity(style));
        }
        if self.effects.contains_key(&el)
            && let Some(e) = paint::Effects::of(style)
        {
            out.effects.insert(el, e);
        }
    }
}
