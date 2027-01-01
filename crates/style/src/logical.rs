//! Логические свойства как суррогаты физических (CSS Logical 1; Blink `ResolveSurrogate`,
//! `logical_property_group` в `css_properties.json5`): объявление `margin-inline-start`
//! соревнуется в каскаде с `margin-left`/`margin-right` и пишется в физическое поле.

use std::sync::OnceLock;

use css::{PropertyId, ValueId};

/// Режим письма элемента: ось строки вертикальна, строка идёт от конца, блоки — к началу.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Mode {
    vertical: bool,
    rtl: bool,
    /// Блоки идут справа налево (`vertical-rl`, `sideways-rl`) или сверху вниз (`horizontal-tb`) —
    /// начало блока у правой/верхней стороны.
    block_start_far: bool,
    /// `sideways-lr`: начало строки при `ltr` — снизу.
    inline_flip: bool,
}

impl Mode {
    pub(crate) fn is_vertical(self) -> bool {
        self.vertical
    }

    pub(crate) fn new(direction: Option<ValueId>, writing_mode: Option<ValueId>) -> Self {
        let (vertical, block_start_far, inline_flip) = match writing_mode {
            Some(ValueId::VerticalRl | ValueId::SidewaysRl) => (true, true, false),
            Some(ValueId::VerticalLr) => (true, false, false),
            Some(ValueId::SidewaysLr) => (true, false, true),
            _ => (false, false, false),
        };
        Mode {
            vertical,
            rtl: direction == Some(ValueId::Rtl),
            block_start_far,
            inline_flip,
        }
    }

    /// Сторона начала (`end = false`) или конца оси: `0` left, `1` right, `2` top, `3` bottom.
    fn side(self, block: bool, end: bool) -> usize {
        // Горизонтальная ось физически: у горизонтального письма — ось строки, у вертикального —
        // ось блоков.
        let horizontal = block == self.vertical;
        let far = if block {
            // Начало блока: сверху (горизонтальное) / справа (`*-rl`) / слева (`*-lr`).
            if self.vertical {
                self.block_start_far
            } else {
                false
            }
        } else {
            self.rtl != self.inline_flip
        };
        let far = far != end;
        match (horizontal, far) {
            (true, false) => 0,
            (true, true) => 1,
            (false, false) => 2,
            (false, true) => 3,
        }
    }
}

const SIDES: [&str; 4] = ["left", "right", "top", "bottom"];

#[derive(Clone, Copy)]
enum Kind {
    /// `{pre}{inline|block}-{start|end}{post}` → `{pre}{side}{post}`.
    Edge {
        block: bool,
        end: bool,
        pre: &'static str,
        post: &'static str,
    },
    /// `{pre}{inline|block}-size` → `{pre}{width|height}`.
    Size { block: bool, pre: &'static str },
    /// `{pre}{start|end}-{start|end}{post}` (`border-…-radius`, `corner-…-shape`): (блок, строка).
    Radius {
        block_end: bool,
        inline_end: bool,
        pre: &'static str,
        post: &'static str,
    },
    /// `{pre}{inline|block}` → `{pre}x`/`{pre}y` (`overflow-`, `overscroll-behavior-`).
    Overflow { block: bool, pre: &'static str },
}

fn table() -> &'static [Option<Kind>] {
    static T: OnceLock<Vec<Option<Kind>>> = OnceLock::new();
    T.get_or_init(|| {
        let mut t = vec![None; PropertyId::COUNT];
        let mut put = |name: &str, kind: Kind| {
            if let Some(id) = PropertyId::from_name(name) {
                t[id.resolve().index()] = Some(kind);
            }
        };
        for (axis, block) in [("inline", false), ("block", true)] {
            for (edge, end) in [("start", false), ("end", true)] {
                for pre in [
                    "margin-",
                    "padding-",
                    "scroll-margin-",
                    "scroll-padding-",
                    "",
                ] {
                    let kind = Kind::Edge {
                        block,
                        end,
                        pre,
                        post: "",
                    };
                    let name = if pre.is_empty() {
                        format!("inset-{axis}-{edge}")
                    } else {
                        format!("{pre}{axis}-{edge}")
                    };
                    put(&name, kind);
                }
                // Логический shorthand стороны рамки без своего `CSSValueFromComputedStyle`.
                put(
                    &format!("border-{axis}-{edge}"),
                    Kind::Edge {
                        block,
                        end,
                        pre: "border-",
                        post: "",
                    },
                );
                for (post, p) in [
                    ("width", "-width"),
                    ("style", "-style"),
                    ("color", "-color"),
                ] {
                    put(
                        &format!("border-{axis}-{edge}-{post}"),
                        Kind::Edge {
                            block,
                            end,
                            pre: "border-",
                            post: p,
                        },
                    );
                }
            }
            for pre in ["", "min-", "max-", "contain-intrinsic-"] {
                put(&format!("{pre}{axis}-size"), Kind::Size { block, pre });
            }
            for pre in ["overflow-", "overscroll-behavior-"] {
                put(&format!("{pre}{axis}"), Kind::Overflow { block, pre });
            }
        }
        for (b, block_end) in [("start", false), ("end", true)] {
            for (i, inline_end) in [("start", false), ("end", true)] {
                for (pre, post) in [("border-", "-radius"), ("corner-", "-shape")] {
                    put(
                        &format!("{pre}{b}-{i}{post}"),
                        Kind::Radius {
                            block_end,
                            inline_end,
                            pre,
                            post,
                        },
                    );
                }
            }
        }
        t
    })
}

/// Логическое ли свойство (`logical_property_group`): его место в стиле зависит от режима письма.
/// Синоним (`surrogate_for`) без режима — нет.
pub fn is_logical(prop: PropertyId) -> bool {
    table().get(prop.index()).copied().flatten().is_some()
}

/// Суррогат без своего места в стиле (`-webkit-line-break`) — свойство, которое он замещает.
pub(crate) fn surrogate(prop: PropertyId) -> PropertyId {
    match prop.surrogate_for() {
        Some(t) if table().get(prop.index()).copied().flatten().is_none() => t,
        _ => prop,
    }
}

/// Физическое свойство для `prop` при режиме `mode`; не логическое — само `prop`.
pub(crate) fn physical(prop: PropertyId, mode: Mode) -> PropertyId {
    let Some(kind) = table().get(prop.index()).copied().flatten() else {
        return surrogate(prop);
    };
    let name = match kind {
        Kind::Edge {
            block,
            end,
            pre,
            post,
        } => {
            format!("{pre}{}{post}", SIDES[mode.side(block, end)])
        }
        Kind::Size { block, pre } => {
            let horizontal = block == mode.vertical;
            format!("{pre}{}", if horizontal { "width" } else { "height" })
        }
        Kind::Overflow { block, pre } => {
            format!("{pre}{}", if block == mode.vertical { "x" } else { "y" })
        }
        Kind::Radius {
            block_end,
            inline_end,
            pre,
            post,
        } => {
            let b = mode.side(true, block_end);
            let i = mode.side(false, inline_end);
            let (v, h) = if b >= 2 { (b, i) } else { (i, b) };
            format!("{pre}{}-{}{post}", SIDES[v], SIDES[h])
        }
    };
    PropertyId::from_name(&name).map_or(prop, PropertyId::resolve)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logical_is_neither_physical_nor_synonym() {
        let id = |n: &str| PropertyId::from_name(n).expect(n);
        for n in ["margin-inline-start", "block-size", "overflow-inline", "border-start-end-radius"] {
            assert!(is_logical(id(n)), "{n}");
        }
        for n in ["margin-left", "width", "opacity"] {
            assert!(!is_logical(id(n)), "{n}");
        }
        let synonym = id("-webkit-line-break");
        assert!(synonym.surrogate_for().is_some());
        assert!(!is_logical(synonym));
    }
}
