//! Размеры замещаемых боксов (Blink `ComputeReplacedSize`, `length_utils.cc`): один расчёт для
//! потока, строки, flex, grid и вынесенных. Taffy соотношения замещаемого не знает
//! (`aspect_ratio: None`) и спрашивает размер у листа.

use taffy::{
    AvailableSpace, BoxSizing, Dimension, ExpandedDimension, LayoutInput, LayoutOutput,
    MaybeResolve, RequestedAxis, ResolveOrZero, Size, SizingMode, Style,
};
use untra_style::ComputedStyle;

use crate::calc::resolve;
use crate::convert::{self, Ratio};
use crate::NaturalSize;

/// Замещаемый бокс: собственные размеры (после сдерживания) и соотношение.
pub(crate) struct Replaced {
    natural: NaturalSize,
    ratio: Option<Ratio>,
    /// `BoxSizingForAspectRatio`: соотношение — у бокса `box-sizing`, а не у содержимого.
    ratio_of_box: bool,
    /// Элемент flex: строка ли контейнер и переносит ли он.
    flex: Option<(bool, bool)>,
    /// Ширина, доступная элементу flex (`ChildAvailableSize` без полей), если определена.
    pub flex_width: Option<f32>,
    /// Картинка из `content` псевдоэлемента; `None` — содержимое самого элемента.
    pub source: Option<untra_css::Value>,
}

impl Replaced {
    pub fn new(mut natural: NaturalSize, cs: &ComputedStyle, parent: &Style) -> Self {
        // `GetReplacedAspectRatio`: любое сдерживание размера отбрасывает собственное
        // соотношение; `GetOverrideIntrinsicSize`: собственный размер сдержанной оси — 0.
        let (cw, ch) = convert::size_containment(cs);
        if cw || ch {
            natural.ratio = None;
        }
        if cw {
            natural.width = Some(0.0);
        }
        if ch {
            natural.height = Some(0.0);
        }
        Replaced {
            natural,
            ratio: convert::replaced_ratio(natural, cs),
            ratio_of_box: matches!(convert::aspect_ratio(cs), (false, Some(_)))
                && convert::is_border_box(cs),
            flex: (parent.display == taffy::Display::Flex).then(|| {
                (
                    convert::is_row(parent.flex_direction),
                    parent.flex_wrap != taffy::FlexWrap::NoWrap,
                )
            }),
            flex_width: None,
            source: None,
        }
    }
}

/// `ReplacedSizeMode`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Normal,
    IgnoreInline,
    IgnoreBlock,
}

struct Ctx<'a> {
    r: &'a Replaced,
    s: &'a Style,
    /// Рамка и отступы.
    bp: Size<f32>,
    /// Заданный родителем размер рамки (`IsFixedInlineSize`/`IsFixedBlockSize`).
    fixed: Size<Option<f32>>,
    /// Основа процентов.
    percent: Size<Option<f32>>,
    /// Доступное место без полей.
    avail: Size<Option<f32>>,
}

/// `MinMaxSizes::ClampSizeToMinAndMax`.
fn clamp(v: f32, (min, max): (f32, f32)) -> f32 {
    v.min(max).max(min)
}

impl Ctx<'_> {
    fn bp(&self) -> (f32, f32) {
        (self.bp.width, self.bp.height)
    }

    fn width_from(&self, r: Ratio, h: f32) -> f32 {
        r.inline_size(self.bp(), self.r.ratio_of_box, h)
    }

    fn height_from(&self, r: Ratio, w: f32) -> f32 {
        r.block_size(self.bp(), self.r.ratio_of_box, w)
    }

    /// `ComputeNormalizedNaturalSize` (рамка бокса).
    fn natural(&self) -> Option<Size<f32>> {
        let default = |v: f32| self.r.ratio.is_none().then_some(v);
        let w = self.r.natural.width.or(default(300.0));
        let h = self.r.natural.height.or(default(150.0));
        let (mut w, mut h) = (w.map(|v| v + self.bp.width), h.map(|v| v + self.bp.height));
        if let Some(r) = self.r.ratio {
            w = w.or(h.map(|h| self.width_from(r, h)));
            h = w.map(|w| self.height_from(r, w));
        }
        Some(Size {
            width: w?,
            height: h?,
        })
    }

    /// Длина размера в рамке бокса.
    fn len(&self, d: Dimension, basis: Option<f32>, bp: f32) -> Option<f32> {
        let v = d.maybe_resolve(basis, resolve)?;
        Some(if self.s.box_sizing == BoxSizing::ContentBox {
            v + bp
        } else {
            v.max(bp)
        })
    }

    /// `min-*`/`max-*` оси: минимум больше максимума — побеждает минимум.
    fn min_max(
        &self,
        min: taffy::LengthPercentageAuto,
        max: taffy::LengthPercentageAuto,
        basis: Option<f32>,
        bp: f32,
    ) -> (f32, f32) {
        let min = self.len(min.into(), basis, bp).unwrap_or(bp);
        let max = self.len(max.into(), basis, bp).unwrap_or(f32::INFINITY);
        (min, max.max(min))
    }

    /// Размер оси: длина, `stretch` в определённом месте; прочее (`auto`, ключевые слова,
    /// неразрешимый процент) — по содержимому.
    fn main(
        &self,
        d: Dimension,
        basis: Option<f32>,
        avail: Option<f32>,
        bp: f32,
        content: impl FnOnce() -> Option<f32>,
    ) -> Option<f32> {
        self.len(d, basis, bp)
            .or_else(|| match d.expand() {
                ExpandedDimension::Stretch => avail.map(|a| a.max(bp)),
                _ => None,
            })
            .or_else(content)
    }

    /// `ComputeReplacedSizeInternal`.
    fn size(&self, mode: Mode) -> Size<f32> {
        let s = self.s;
        let ratio = self.r.ratio;
        let natural = self.natural();

        let mut block_limits = (0.0, f32::INFINITY);
        let mut block = None;
        if mode != Mode::IgnoreBlock {
            block_limits = self.min_max(
                s.min_size.height,
                s.max_size.height,
                self.percent.height,
                self.bp.height,
            );
            block = self.fixed.height.or_else(|| {
                self.main(
                    s.size.height,
                    self.percent.height,
                    self.avail.height,
                    self.bp.height,
                    || match mode {
                        Mode::Normal if ratio.is_some() => {
                            Some(self.size(Mode::IgnoreBlock).height)
                        }
                        _ => natural.map(|n| n.height),
                    },
                )
                .map(|v| clamp(v, block_limits))
            });
        }

        // `ComputeTransferredMinMaxInlineSizes`.
        let transferred = match ratio {
            Some(r) => {
                let min = if block_limits.0 > 0.0 {
                    self.width_from(r, block_limits.0)
                } else {
                    0.0
                };
                let max = if block_limits.1.is_finite() {
                    self.width_from(r, block_limits.1)
                } else {
                    f32::INFINITY
                };
                (min, max.max(min))
            }
            None => (0.0, f32::INFINITY),
        };

        let mut inline_limits = transferred;
        let mut inline = None;
        if mode != Mode::IgnoreInline {
            inline_limits = self.min_max(
                s.min_size.width,
                s.max_size.width,
                self.percent.width,
                self.bp.width,
            );
            inline = self.fixed.width.or_else(|| {
                self.main(
                    s.size.width,
                    self.percent.width,
                    self.avail.width,
                    self.bp.width,
                    || match (ratio, block, natural) {
                        (None, _, n) => n.map(|n| n.width),
                        (Some(r), Some(b), _) => Some(self.width_from(r, b)),
                        (_, _, Some(n)) if mode == Mode::IgnoreBlock => Some(n.width),
                        (_, _, Some(_)) => Some(self.size(Mode::IgnoreInline).width),
                        _ => None,
                    },
                )
                .map(|v| clamp(v, inline_limits))
            });
            if inline.is_none() {
                inline_limits.0 = inline_limits.0.max(transferred.0.min(inline_limits.1));
                inline_limits.1 = inline_limits.1.min(transferred.1);
            }
        }

        // Только соотношение — по доступной ширине (`StretchFit`).
        if natural.is_none() && inline.is_none() && block.is_none() {
            let fit = match self.avail.width {
                Some(a) => a.max(self.bp.width),
                None if has_percent(s.size.width) => 300.0 + self.bp.width,
                None => self.bp.width,
            };
            inline = Some(clamp(fit, inline_limits));
        }
        let n = natural.unwrap_or(self.bp);
        let (width, height) = match (inline, block) {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) => {
                let h = ratio.map_or(n.height, |r| self.height_from(r, w));
                (w, clamp(h, block_limits))
            }
            (None, Some(h)) => {
                let w = ratio.map_or(n.width, |r| self.width_from(r, h));
                (clamp(w, inline_limits), h)
            }
            (None, None) => (clamp(n.width, inline_limits), clamp(n.height, block_limits)),
        };
        Size { width, height }
    }
}

/// Blink `LayoutImage::NeedsLayoutOnNaturalSizeChange` без условия flex: `width` и `height` —
/// фиксированные длины, `min-width` — длина или `auto`, `max-width` — длина или `none`.
pub(crate) fn fixed_size(s: &Style) -> bool {
    let fixed = |d: Dimension| d.maybe_resolve(None::<f32>, resolve).is_some();
    fixed(s.size.width)
        && fixed(s.size.height)
        && (s.min_size.width.is_auto() || fixed(s.min_size.width.into()))
        && (s.max_size.width.is_auto() || fixed(s.max_size.width.into()))
}

/// Процент в размере: без основы не разрешается, с основой — да.
pub(crate) fn has_percent(d: impl Into<Dimension>) -> bool {
    let d = d.into();
    d.maybe_resolve(None::<f32>, resolve).is_none() && d.maybe_resolve(Some(0.0), resolve).is_some()
}

/// Размер замещаемого бокса со стилем `s` на вопрос Taffy `i`.
pub(crate) fn compute(r: &Replaced, s: &Style, i: &LayoutInput) -> LayoutOutput {
    let pad = s.padding.resolve_or_zero(i.parent_size.width, resolve);
    let border = s.border.resolve_or_zero(i.parent_size.width, resolve);
    let content_mode = i.sizing_mode == SizingMode::ContentSize;
    let mut fixed = i.known_dimensions;
    // Taffy передаёт растянутую высоту элемента строки и тогда, когда она неопределённа
    // (перенос, высота контейнера `auto`); Blink (`BuildSpaceForLayout`) — только определённую.
    if let Some((row, wrap)) = r.flex
        && content_mode
    {
        let unknown =
            |size: Dimension, basis: Option<f32>| size.is_auto() && (wrap || basis.is_none());
        if row && fixed.width.is_none() && unknown(s.size.height, i.parent_size.height) {
            fixed.height = None;
        }
        if !row && fixed.height.is_none() && unknown(s.size.width, i.parent_size.width) {
            fixed.width = None;
        }
    }
    // Вклад в ширину по содержимому: ширины контейнера ещё нет.
    let contribution = !content_mode && fixed.width.is_none() && i.parent_size.width.is_none();
    // `MinMaxConstraintSpaceBuilder`: доступная ширина при расчёте вклада не определена — бокс с
    // одним соотношением и `width: auto` даёт рамку с отступами (`StretchFit`).
    let avail_width = if contribution {
        None
    } else {
        i.available_space.width.into_option()
    };
    let c = Ctx {
        r,
        s,
        bp: (pad + border).sum_axes(),
        fixed,
        percent: i.parent_size,
        avail: Size {
            width: r.flex_width.or(avail_width),
            height: i.available_space.height.into_option(),
        },
    };
    // Размер по содержимому одной оси (основа flex, автоминимум) свои длины этой оси не берёт.
    let mode = match i.axis {
        RequestedAxis::Horizontal if content_mode && fixed.width.is_none() => Mode::IgnoreInline,
        RequestedAxis::Vertical if content_mode && fixed.height.is_none() => Mode::IgnoreBlock,
        _ => Mode::Normal,
    };
    let mut size = c.size(mode);
    // `ComputeMinAndMaxContentContributionForReplaced`: min-content — `min-width` (процент — от
    // нуля, `auto` — рамка с отступами), max-content — собственная. Определённое место без основы
    // даёт только блок по содержимому (Taffy `determine_content_based_container_width`,
    // спрашивает одну ширину): `fit-content` от обоих вкладов. Без процента они равны.
    if contribution && (has_percent(s.size.width) || has_percent(s.max_size.width)) {
        let min = c
            .len(s.min_size.width.into(), Some(0.0), c.bp.width)
            .unwrap_or(c.bp.width);
        size.width = match i.available_space.width {
            AvailableSpace::MinContent => min,
            AvailableSpace::Definite(a) => size.width.min(a).max(min),
            AvailableSpace::MaxContent => size.width,
        };
    }
    LayoutOutput::from_outer_size(size)
}
