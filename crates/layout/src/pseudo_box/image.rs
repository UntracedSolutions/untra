//! Изображения в `content` псевдоэлементов (CSS Content 3 §1.1, `<image>`). Поведение — по Blink
//! 157 (`style/content_data.cc` `ImageContentData::CreateLayoutObject`,
//! `layout/layout_object.cc` `SetPseudoElementStyle`, `layout/layout_image.cc`
//! `UpdateNaturalSizeIfNeeded`; файлы под LGPL — код свой, ADR 010): на каждое изображение —
//! анонимный замещаемый бокс (`LayoutImage::CreateAnonymous`) в детях бокса псевдоэлемента, со
//! стилем, унаследованным от псевдоэлемента (`CreateComputedStyleBuilderInheritingFrom`: свои
//! `width`/`height` псевдоэлемента размер изображения не меняют, `display` — начальный `inline`).
//! Порождённое изображение (градиент, `IsGeneratedImage`) — `width`/`height: 100%` и без
//! собственных размеров (`StyleGeneratedImage`); у `url()` размер даёт
//! `LayoutTree::style_image`, пока его нет (грузится, ошибка) — 0×0.

use std::sync::Arc;

use taffy::Display;
use untra_css::{PropertyId as P, Unit, Value, ValueId as K};
use untra_style::ComputedStyle;

use crate::boxes::{BoxTree, Kind, Level, Prev};
use crate::convert::{self, BoxKind, Outer};
use crate::generated::{Owner, Part};
use crate::replaced::Replaced;
use crate::{LayoutTree, NaturalSize};

/// Изображение элемента `content` (Blink `ImageContentData`).
pub(crate) struct Image {
    /// Собственные размеры (`LayoutImage::GetNaturalDimensions`).
    natural: NaturalSize,
    /// Порождённое изображение: размер — по родителю (`match_parent_size`).
    generated: bool,
    value: Value,
}

impl Image {
    /// Изображение значения `<image>` хозяина `host`: `url()`, `image-set()` или градиент.
    pub(super) fn of<T: LayoutTree>(tree: &T, host: u32, v: &Value) -> Image {
        // `PhysicalNaturalSizingInfo` по умолчанию: 0×0 без соотношения.
        let unavailable = NaturalSize::fixed(0.0, 0.0);
        match v {
            Value::Function(K::Url, args) => {
                let natural = match args.as_slice() {
                    [Value::String(url)] => tree.style_image(host, url),
                    _ => None,
                };
                Image {
                    natural: natural.unwrap_or(unavailable),
                    generated: false,
                    value: v.clone(),
                }
            }
            // Выбор кандидата `image-set()` — долг (`SPEC.md`): как не загруженное.
            Value::Function(K::ImageSet, _) => Image {
                natural: unavailable,
                generated: false,
                value: v.clone(),
            },
            _ => Image {
                natural: NaturalSize::NONE,
                generated: true,
                value: v.clone(),
            },
        }
    }
}

impl<T: LayoutTree> BoxTree<'_, T> {
    /// Бокс изображения `image` псевдоэлемента хозяина `host` со стилем `pseudo` — в детей
    /// `parent`; `prev` — предыдущий бокс в потоке `parent`.
    pub(super) fn content_image(
        &mut self,
        host: u32,
        owner: Owner,
        pseudo: &ComputedStyle,
        image: &Image,
        parent: usize,
        prev: &mut Option<Prev>,
    ) {
        let mut cs = ComputedStyle::inherit_from(pseudo);
        if image.generated {
            cs.set(P::Width, Value::Numeric(100.0, Unit::Percent));
            cs.set(P::Height, Value::Numeric(100.0, Unit::Percent));
        }
        let cs = Arc::new(cs);
        let BoxKind::Box(display) = convert::box_kind(&cs, false) else {
            return;
        };
        let mut s = convert::element_style(&cs, display);
        // Замещаемый в строке — атомарный (`IsAtomicInlineLevel`); у flex/grid-родителя —
        // блокифицирован (CSS Display 3 §2.7), как у элемента (`BoxTree::element`).
        let outer = match self.nodes[parent].style.display {
            Display::Block | Display::FlowRoot => match convert::outer_display(&cs) {
                Outer::Inline => Outer::AtomicInline,
                o => o,
            },
            _ => Outer::Block,
        };
        s.item_is_replaced = true;
        // Размеры и соотношение — у `replaced.rs`, не у Taffy.
        s.aspect_ratio = None;
        if outer == Outer::AtomicInline {
            convert::shrink_to_fit(&mut s);
        }
        let level = match outer {
            Outer::Block => Level::Block,
            Outer::AtomicInline => Level::Atomic,
            Outer::Inline => Level::Inline,
        };
        let mut replaced = Replaced::new(image.natural, &cs, &self.nodes[parent].style);
        replaced.source = Some(image.value.clone());
        let claims = crate::positioned::claims(&cs, s.position, false, false);
        let order = convert::order(&cs);
        let n = self.push(
            Kind::Element {
                idx: host,
                level,
                inline_box: false,
                cs,
                pseudo: Some(Part { owner, item: true }),
            },
            s,
            order,
        );
        self.nodes[n].claims = claims;
        self.nodes[n].replaced = Some(Box::new(replaced));
        self.nodes[parent].children.push(n);
        self.close_box(n, level, false, prev);
    }
}
