//! Синтаксис CSS без дерева (ADR 040): таблицы свойств и ключевых слов из данных Blink,
//! разбор и сериализация объявлений, `CSS.supports`, селекторы (`SelectorImpl`), таблицы стилей
//! (`parse_stylesheet`) и медиа-запросы (`MediaList`, `MediaEnv`).
//! Нижний крейт цепочки стилей: `page` → `dom` → `layout` → `style` → `css`.
#![forbid(unsafe_code)]

#[cfg(test)]
#[path = "../gen/json5.rs"]
mod json5;
mod keyframes;
mod timing;
mod typed_om;
mod calc;
mod container;
mod decl;
mod font_face;
mod keywords;
mod media;
mod nest;
mod parse;
mod properties;
mod selector;
mod serialize;
mod scope;
mod sheet;
mod supports;
mod value;
mod variable;

pub use calc::{
    CalcCategory, Math, MathNode, MathNodeKind, MathOperator, PixelsAndPercent, ValueRange,
};
pub use properties::{
    Exposure, Initial, NameMatch, PropertyId, StrList, computable, computable_candidates, named_properties,
};
pub use scope::ScopeRule;
pub use keyframes::{KeyframeOffset, KeyframeRule, KeyframesRule, RangeName, parse_key_list};
pub use typed_om::{
    BaseType, Numeric, NumericType, Segment, SumError, convert_unit, declared, declared_number,
    is_valid_declaration_value, parse_single, serialize_unparsed, unit_from_name, unit_name, unparsed_declaration,
    unparsed_segments,
};
pub use timing::{EaseType, LinearPoint, StepPosition, TimingFunction};
pub use font_face::{
    FontDisplay, FontFaceEnv, FontFaceRule, FontRange, FontSrc, RangeSpec, ResolvedFontFace, Scalar, descriptor_name as font_face_descriptor, descriptors_text,
};
pub use container::{ContainerQuery, ContainerQuerySet, ContainerRule};
pub use decl::{CustomDeclaration, Declaration, DeclarationBlock, Entry};
pub use keywords::ValueId;
pub use media::{
    ColorGamut, ColorScheme, Condition, Contrast, DevicePosture, DisplayMode, Feature, FontSizes,
    HoverType, Hovers, MediaEnv, MediaList, MediaQuery, MqValue, NavigationControls, Op,
    PointerType, Pointers, QueryFunction, Restrictor, Scripting, Size, Update, WindowShowState,
};
pub use parse::{
    Context, Parsed, PropertyRule, Syntax, SyntaxType, SyntaxValue, absolute_path, is_color_keyword, named_color,
    parse_value, parse_value_fast,
};
pub use selector::{
    Atom, AttrValue, Namespaces, PseudoClass, PseudoElement, SelectorImpl, SelectorParser, known_namespaces,
    nested_specificity, parent_specificity, parse_selector_list, parse_selector_list_in, parse_selectors, specificity,
    with_namespaces,
};
pub use sheet::{
    FontFeatureValuesRule, FontPaletteValuesRule, ImportRule, LayerBlockRule, LayerName, MediaRule, NamespaceRule, Rule, StyleRule, StyleSheet,
    KeyframesMut, SupportsRule, UnparsedRule, UrlModifiers, parse_declaration_list, parse_stylesheet,
};
pub use supports::{supports_condition, supports_property};
pub use sheet::parse_stylesheet_in;
pub use sheet::parse_keyframe_declaration_list;
pub use value::{Rgba, Sep, Unit, Value, format_number, serialize_identifier};
pub use variable::{AttrType, attr_tainted_address, attr_type, is_valid_name as is_valid_variable_name, strip_trailing_whitespace_and_comments};
