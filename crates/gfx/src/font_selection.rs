//! Выбор начертания из граней одного семейства по (насыщенность, ширина, наклон), как
//! `FontSelectionAlgorithm` Blink 157 (`platform/fonts/font_selection_algorithm.cc`,
//! типы — `font_selection_types.h`), и перебор кандидатов `FontFaceCache::Get`
//! (`core/css/font_face_cache.cc`).

/// Значение подбора: число с фиксированной точкой, шаг 1/4 (`FontSelectionValue`, `int16_t`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct FontSelectionValue(i16);

/// `kFractionalEntropy`.
const ENTROPY: f32 = 4.0;

impl FontSelectionValue {
    /// `FontSelectionValue(float)`: `ClampTo<int16_t>(x * 4)` (усечение к нулю, NaN -> 0).
    pub fn new(x: f32) -> Self {
        // `as` для f32 -> i16 — насыщение и усечение к нулю, NaN -> 0, как `saturated_cast`.
        FontSelectionValue((x * ENTROPY) as i16)
    }

    /// Значение в единицах CSS.
    pub fn get(self) -> f32 {
        f32::from(self.0) / ENTROPY
    }

    /// Сырое значение (четверти).
    pub fn raw(self) -> i16 {
        self.0
    }

    /// Разность без расширения, как `operator-` (результат `int` сужается до `int16_t`).
    fn sub(self, other: Self) -> Self {
        FontSelectionValue(self.0.wrapping_sub(other.0))
    }
}

/// `kNormalWeightValue` и пороги подбора (`font_selection_types.h`).
pub const NORMAL_WEIGHT: f32 = 400.0;
/// `kBoldThreshold`: от него синтезируется полужирный.
pub const BOLD_THRESHOLD: f32 = 600.0;
/// `kNormalWidthValue` (100%).
pub const NORMAL_WIDTH: f32 = 100.0;
/// `kItalicSlopeValue` = `kItalicThreshold` (14°).
pub const ITALIC_SLOPE: f32 = 14.0;

fn v(x: f32) -> FontSelectionValue {
    FontSelectionValue::new(x)
}

/// Диапазон дескриптора `@font-face` (`FontSelectionRange`). `from_auto` — значение `auto`
/// (`kSetFromAuto`): для вариативного шрифта ось берётся из самого шрифта.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FontSelectionRange {
    pub min: FontSelectionValue,
    pub max: FontSelectionValue,
    pub from_auto: bool,
}

impl FontSelectionRange {
    /// Точное значение, заданное явно.
    pub fn single(x: f32) -> Self {
        FontSelectionRange { min: v(x), max: v(x), from_auto: false }
    }

    /// Диапазон `min..=max`, заданный явно.
    pub fn new(min: f32, max: f32) -> Self {
        FontSelectionRange { min: v(min), max: v(max), from_auto: false }
    }

    fn zero() -> Self {
        FontSelectionRange { min: FontSelectionValue(0), max: FontSelectionValue(0), from_auto: true }
    }

    fn includes(&self, x: FontSelectionValue) -> bool {
        x >= self.min && x <= self.max
    }

    fn is_valid(&self) -> bool {
        self.min <= self.max
    }

    fn expand(&mut self, other: &FontSelectionRange) {
        if !self.is_valid() {
            *self = *other;
        } else {
            self.min = self.min.min(other.min);
            self.max = self.max.max(other.max);
        }
    }

    /// `ClampToRange`: `std::clamp(x, min, max)`.
    pub fn clamp(&self, x: FontSelectionValue) -> FontSelectionValue {
        x.max(self.min).min(self.max)
    }
}

/// Возможности грани: ширина (`font-stretch`), наклон (`font-style`), насыщенность.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FontSelectionCapabilities {
    pub width: FontSelectionRange,
    pub slope: FontSelectionRange,
    pub weight: FontSelectionRange,
}

impl Default for FontSelectionCapabilities {
    /// Дескрипторы `@font-face` по умолчанию (`auto`): ширина 100%, наклон 0, насыщенность 400.
    fn default() -> Self {
        let auto = |x: f32| FontSelectionRange { min: v(x), max: v(x), from_auto: true };
        FontSelectionCapabilities { width: auto(NORMAL_WIDTH), slope: auto(0.0), weight: auto(NORMAL_WEIGHT) }
    }
}

/// Запрос стиля элемента (`FontSelectionRequest`): `font-weight`, `font-stretch` (%),
/// `font-style` как наклон в градусах (`italic` — 14, `oblique` — угол, по умолчанию 14).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FontSelectionRequest {
    pub weight: FontSelectionValue,
    pub width: FontSelectionValue,
    pub slope: FontSelectionValue,
}

impl FontSelectionRequest {
    pub fn new(weight: f32, width: f32, slope: f32) -> Self {
        FontSelectionRequest { weight: v(weight), width: v(width), slope: v(slope) }
    }
}

/// `FontSelectionAlgorithm`: запрос и границы всех граней семейства.
struct Algorithm {
    request: FontSelectionRequest,
    bounds: FontSelectionCapabilities,
}

impl Algorithm {
    fn stretch_distance(&self, caps: &FontSelectionCapabilities) -> FontSelectionValue {
        let width = caps.width;
        let r = self.request.width;
        if width.includes(r) {
            return FontSelectionValue(0);
        }
        if r > v(NORMAL_WIDTH) {
            if width.min > r {
                return width.min.sub(r);
            }
            let threshold = r.max(self.bounds.width.max);
            return threshold.sub(width.max);
        }
        if width.max < r {
            return r.sub(width.max);
        }
        let threshold = r.min(self.bounds.width.min);
        width.min.sub(threshold)
    }

    fn style_distance(&self, caps: &FontSelectionCapabilities) -> FontSelectionValue {
        let slope = caps.slope;
        let r = self.request.slope;
        let zero = FontSelectionValue(0);
        let italic = v(ITALIC_SLOPE);
        if slope.includes(r) {
            return zero;
        }
        if r >= italic {
            if slope.min > r {
                return slope.min.sub(r);
            }
            let threshold = r.max(self.bounds.slope.max);
            return threshold.sub(slope.max);
        }
        if r >= zero {
            if slope.max >= zero && slope.max < r {
                return r.sub(slope.max);
            }
            if slope.min > r {
                return slope.min;
            }
            let threshold = r.max(self.bounds.slope.max);
            return threshold.sub(slope.max);
        }
        if r > zero.sub(italic) {
            if slope.min > r && slope.min <= zero {
                return slope.min.sub(r);
            }
            if slope.max < r {
                return zero.sub(slope.max);
            }
            let threshold = r.min(self.bounds.slope.min);
            return slope.min.sub(threshold);
        }
        if slope.max < r {
            return r.sub(slope.max);
        }
        let threshold = r.min(self.bounds.slope.min);
        slope.min.sub(threshold)
    }

    fn weight_distance(&self, caps: &FontSelectionCapabilities) -> FontSelectionValue {
        let weight = caps.weight;
        let r = self.request.weight;
        // kLowerWeightSearchThreshold, kUpperWeightSearchThreshold.
        let (lower, upper) = (v(400.0), v(500.0));
        if weight.includes(r) {
            return FontSelectionValue(0);
        }
        if r >= lower && r <= upper {
            if weight.min > r && weight.min <= upper {
                return weight.min.sub(r);
            }
            if weight.max < r {
                return upper.sub(weight.max);
            }
            let threshold = r.min(self.bounds.weight.min);
            return weight.min.sub(threshold);
        }
        if r < lower {
            if weight.max < r {
                return r.sub(weight.max);
            }
            let threshold = r.min(self.bounds.weight.min);
            return weight.min.sub(threshold);
        }
        if weight.min > r {
            return weight.min.sub(r);
        }
        let threshold = r.max(self.bounds.weight.max);
        threshold.sub(weight.max)
    }

    /// `IsBetterMatchForRequest`: ширина, затем наклон, затем насыщенность.
    fn is_better(&self, first: &FontSelectionCapabilities, second: &FontSelectionCapabilities) -> bool {
        let pairs = [
            (self.stretch_distance(first), self.stretch_distance(second)),
            (self.style_distance(first), self.style_distance(second)),
        ];
        for (a, b) in pairs {
            if a != b {
                return a < b;
            }
        }
        self.weight_distance(first) < self.weight_distance(second)
    }
}

/// Лучшая грань для запроса: индекс в `candidates` (`FontFaceCache::FontSelectionQueryResult`).
/// Границы для расстояний — объединение возможностей всех граней, начатое с нулевых
/// диапазонов, как `FontSelectionCapabilities()` по умолчанию в Blink. При равенстве остаётся
/// более ранний кандидат: Blink обходит хеш-таблицу граней, здесь — порядок вызывающего.
/// Пустой список — `None`.
pub fn select_face(request: &FontSelectionRequest, candidates: &[FontSelectionCapabilities]) -> Option<usize> {
    let mut bounds = FontSelectionCapabilities {
        width: FontSelectionRange::zero(),
        slope: FontSelectionRange::zero(),
        weight: FontSelectionRange::zero(),
    };
    for c in candidates {
        bounds.width.expand(&c.width);
        bounds.slope.expand(&c.slope);
        bounds.weight.expand(&c.weight);
    }
    let alg = Algorithm { request: *request, bounds };
    let mut best: Option<usize> = None;
    for (i, c) in candidates.iter().enumerate() {
        if best.is_none_or(|b| alg.is_better(c, &candidates[b])) {
            best = Some(i);
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caps(width: (f32, f32), slope: (f32, f32), weight: (f32, f32)) -> FontSelectionCapabilities {
        FontSelectionCapabilities {
            width: FontSelectionRange::new(width.0, width.1),
            slope: FontSelectionRange::new(slope.0, slope.1),
            weight: FontSelectionRange::new(weight.0, weight.1),
        }
    }

    fn pick(req: FontSelectionRequest, faces: &[FontSelectionCapabilities]) -> FontSelectionCapabilities {
        faces[select_face(&req, faces).unwrap()]
    }

    /// `FontFaceCacheTest.SimpleWidthMatch`.
    #[test]
    fn simple_width_match() {
        let faces = [caps((200.0, 200.0), (0.0, 0.0), (400.0, 400.0)), caps((75.0, 75.0), (0.0, 0.0), (400.0, 400.0))];
        let got = pick(FontSelectionRequest::new(400.0, 75.0, 0.0), &faces);
        assert_eq!(got, faces[1]);
    }

    /// `FontFaceCacheTest.SimpleWeightMatch`.
    #[test]
    fn simple_weight_match() {
        let faces = [caps((100.0, 100.0), (0.0, 0.0), (900.0, 900.0)), caps((100.0, 100.0), (0.0, 0.0), (100.0, 100.0))];
        assert_eq!(pick(FontSelectionRequest::new(700.0, 100.0, 0.0), &faces), faces[0]);
    }

    /// `FontFaceCacheTest.WidthRangeMatching` (диапазоны насыщенности).
    #[test]
    fn weight_range_match() {
        let faces = [caps((100.0, 100.0), (0.0, 0.0), (700.0, 800.0)), caps((100.0, 100.0), (0.0, 0.0), (100.0, 200.0))];
        assert_eq!(pick(FontSelectionRequest::new(700.0, 100.0, 0.0), &faces), faces[0]);
    }

    /// `FontFaceCacheTest.WidthRangeMatchingBetween400500`: запрос 450 — сначала вверх до 500,
    /// затем вниз, затем выше 500.
    #[test]
    fn weight_between_400_and_500() {
        let req = FontSelectionRequest::new(450.0, 100.0, 0.0);
        let mut faces = vec![caps((100.0, 100.0), (0.0, 0.0), (600.0, 610.0))];
        assert_eq!(pick(req, &faces).weight.min, v(600.0));
        faces.push(caps((100.0, 100.0), (0.0, 0.0), (415.0, 425.0)));
        assert_eq!(pick(req, &faces).weight.min, v(415.0));
        faces.push(caps((100.0, 100.0), (0.0, 0.0), (475.0, 485.0)));
        assert_eq!(pick(req, &faces).weight.min, v(475.0));
    }

    /// `FontFaceCacheTest.StretchRangeMatching`.
    #[test]
    fn stretch_range_match() {
        let faces = [caps((65.0, 70.0), (0.0, 0.0), (400.0, 400.0)), caps((110.0, 120.0), (0.0, 0.0), (400.0, 400.0))];
        assert_eq!(pick(FontSelectionRequest::new(400.0, 105.0, 0.0), &faces), faces[1]);
    }

    /// `FontFaceCacheTest.ObliqueRangeMatching`: курсив (14°) — грань 30–35° лучше, чем 5–10°.
    #[test]
    fn oblique_range_match() {
        let faces = [caps((100.0, 100.0), (30.0, 35.0), (400.0, 400.0)), caps((100.0, 100.0), (5.0, 10.0), (400.0, 400.0))];
        assert_eq!(pick(FontSelectionRequest::new(400.0, 100.0, ITALIC_SLOPE), &faces), faces[0]);
    }

    /// Ширина важнее наклона, наклон — насыщенности; равенство — первый кандидат.
    #[test]
    fn priority_and_ties() {
        let faces = [caps((100.0, 100.0), (14.0, 14.0), (700.0, 700.0)), caps((75.0, 75.0), (0.0, 0.0), (400.0, 400.0))];
        assert_eq!(select_face(&FontSelectionRequest::new(400.0, 100.0, 0.0), &faces), Some(0));
        let same = [caps((100.0, 100.0), (0.0, 0.0), (400.0, 400.0)); 2];
        assert_eq!(select_face(&FontSelectionRequest::new(400.0, 100.0, 0.0), &same), Some(0));
        assert_eq!(select_face(&FontSelectionRequest::new(400.0, 100.0, 0.0), &[]), None);
    }

    #[test]
    fn value_is_quarter_fixed_point() {
        assert_eq!(FontSelectionValue::new(62.5).raw(), 250);
        assert_eq!(FontSelectionValue::new(0.3).get(), 0.25);
        assert_eq!(FontSelectionValue::new(f32::NAN).raw(), 0);
        assert_eq!(FontSelectionValue::new(1e9).raw(), i16::MAX);
    }
}
