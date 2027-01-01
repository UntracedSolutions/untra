//! Грани `@font-face` из каскада документа (Blink `RuleSet::font_face_rules_` →
//! `ScopedStyleResolver::AddFontFaceRules` → `FontFaceCache::Add`): порядок появления;
//! `@media`/`@supports`/`@layer` разворачиваются обходом набора правил, `@import` — на своём месте.

use std::sync::Arc;

/// Грань документа. Дескрипторы не вычислены (`calc()`, относительные единицы): их даёт
/// `rule.resolve(&css::FontFaceEnv)` вызывающего.
#[derive(Clone, Debug)]
pub struct FontFaceEntry {
    pub rule: Arc<css::FontFaceRule>,
    /// Адрес таблицы с правилом: база относительных `url()` и реферер запроса шрифта; у `<style>` —
    /// адрес документа.
    pub base: Option<Arc<str>>,
    /// Порядок слоя каскада (`CascadeLayerMap::CompareLayerOrder`): больше — старше; безслойные —
    /// наибольший.
    pub layer_order: u32,
    /// Идентичность правила между пересборками набора (Blink `StyleRuleFontFace` по указателю):
    /// адрес правила в разобранной таблице; новая таблица — новый `id`.
    pub id: u64,
}

/// Грань правила `u` (`@font-face`); без верных `font-family` и `src` грани нет. `layer_order`
/// проставляется после нумерации слоёв.
pub(crate) fn collect(base: &Option<Arc<str>>, u: &css::UnparsedRule) -> Option<FontFaceEntry> {
    // Признаки Blink, которые в 157 `stable` на всех платформах (`runtime_enabled_features.json5`):
    // без них теряются оси грани и `url()` с модификаторами.
    let enabled = |f: &str| {
        matches!(
            f,
            "CSSRevertRule" | "CSSURLRequestModifiers" | "FontStyleObliqueZeroDegreeAsNormal" | "FontVariationSettingsDescriptor"
        )
    };
    let ctx = css::Context {
        enabled: &enabled,
        ua_sheet: false,
        quirks: false,
    };
    Some(FontFaceEntry {
        rule: Arc::new(u.font_face(&ctx)?),
        base: base.clone(),
        layer_order: 0,
        id: u as *const css::UnparsedRule as u64,
    })
}
