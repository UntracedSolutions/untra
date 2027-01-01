//! Преобразования, фильтры, сдерживание, `will-change`, поля прокрутки и
//! `overflow-clip-margin`. Ожидания сверены с кодом Blink 157: `ParseSingleValue` и
//! `ParseShorthand` свойств, `css_parsing_utils.cc` (`ConsumeTransformList`,
//! `ConsumeFilterFunctionList`, `ConsumeContainerType`…), сериализация —
//! `style_property_serializer.cc`.

use untra_css::{Context, DeclarationBlock, PropertyId};

fn off(_: &str) -> bool {
    false
}
const CTX: Context = Context {
    enabled: &off,
    ua_sheet: false,
    quirks: false,
};

fn ser(prop: &str, value: &str) -> Option<String> {
    let id = PropertyId::from_name(prop).expect(prop);
    let mut b = DeclarationBlock::new();
    b.set(id, value, false, &CTX).then(|| b.value(id, &off))
}

fn valid(prop: &str, value: &str, expected: &str) {
    assert_eq!(ser(prop, value).as_deref(), Some(expected), "{prop}: {value}");
}

fn invalid(prop: &str, value: &str) {
    assert_eq!(ser(prop, value), None, "{prop}: {value} должно быть недопустимо");
}

#[test]
fn transform_list() {
    for (v, e) in [
        ("none", "none"),
        ("translate(10px)", "translate(10px)"),
        ("translate(10px, 20%)", "translate(10px, 20%)"),
        ("translateX(0)", "translateX(0px)"),
        ("TRANSLATEY(1em)", "translateY(1em)"),
        ("translateZ(2px)", "translateZ(2px)"),
        ("translate3d(1px, 2%, 3px)", "translate3d(1px, 2%, 3px)"),
        ("rotate(0)", "rotate(0deg)"),
        ("rotate(45deg) scale(2)", "rotate(45deg) scale(2)"),
        ("rotateX(1turn)", "rotateX(1turn)"),
        ("rotate3d(1, 0, 0, 45deg)", "rotate3d(1, 0, 0, 45deg)"),
        ("scale(50%)", "scale(0.5)"),
        ("scale(2, 3)", "scale(2, 3)"),
        ("scale3d(1, 50%, 2)", "scale3d(1, 0.5, 2)"),
        ("skew(10deg, 0)", "skew(10deg, 0deg)"),
        ("skewY(-5deg)", "skewY(-5deg)"),
        ("matrix(1,0,0,1,0,0)", "matrix(1, 0, 0, 1, 0, 0)"),
        (
            "matrix3d(1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1)",
            "matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1)",
        ),
        ("perspective(none)", "perspective(none)"),
        ("perspective(10px)", "perspective(10px)"),
        ("translateX(10px)translateY(5px)", "translateX(10px) translateY(5px)"),
        ("translate(calc(10px + 5px))", "translate(calc(15px))"),
    ] {
        valid("transform", v, e);
    }
    for v in [
        "translate3d(1px, 2px, 3%)",
        "translateZ(10%)",
        "rotate(45)",
        "translate()",
        "scale()",
        "matrix(1,0,0,1,0)",
        "none rotate(1deg)",
        "rotate(1deg) none",
        "perspective(-1px)",
        "perspective(10)",
        "skew(1deg,)",
        "translate(1px 2px)",
        "blur(1px)",
        "10px",
    ] {
        invalid("transform", v);
    }
    // Через алиас число без единицы в `perspective()` — длина в px.
    valid("-webkit-transform", "perspective(10)", "perspective(10px)");
}

#[test]
fn translate_rotate_scale() {
    for (v, e) in [
        ("none", "none"),
        ("10px", "10px"),
        ("0", "0px"),
        ("10px 0px", "10px"),
        ("10px 0%", "10px 0%"),
        ("10px 0px 0px", "10px"),
        ("10px 0px 5px", "10px 0px 5px"),
        ("10px 20px 0px", "10px 20px"),
        ("10% 20%", "10% 20%"),
    ] {
        valid("translate", v, e);
    }
    for v in ["10px 20px 30%", "none 10px", "10deg", "1px 2px 3px 4px"] {
        invalid("translate", v);
    }

    for (v, e) in [
        ("none", "none"),
        ("45deg", "45deg"),
        ("x 45deg", "x 45deg"),
        ("45deg y", "y 45deg"),
        ("z 45deg", "45deg"),
        ("0 0 1 45deg", "45deg"),
        ("1 0 0 45deg", "x 45deg"),
        ("2 0 0 45deg", "x 45deg"),
        ("-1 0 0 45deg", "x -45deg"),
        ("0 -2 0 1turn", "y -1turn"),
        ("0 0 -2 30deg", "-30deg"),
        ("1 1 0 45deg", "1 1 0 45deg"),
        // `ConsumeAxis` съедает числа до неудачи; угол уже разобран — остаётся он один.
        ("45deg 1 2", "45deg"),
    ] {
        valid("rotate", v, e);
    }
    for v in ["0", "x", "1 0 0", "45deg 45deg", "x y 45deg", "1 0 45deg"] {
        invalid("rotate", v);
    }

    for (v, e) in [
        ("none", "none"),
        ("2", "2"),
        ("2 2", "2"),
        ("2 3", "2 3"),
        ("2 2 1", "2"),
        ("2 3 1", "2 3"),
        ("2 2 2", "2 2 2"),
        ("50%", "0.5"),
        ("50% 0.5", "0.5"),
    ] {
        valid("scale", v, e);
    }
    for v in ["2px", "1 2 3 4", "none 2"] {
        invalid("scale", v);
    }
}

#[test]
fn perspective_and_origins() {
    valid("perspective", "none", "none");
    valid("perspective", "10px", "10px");
    valid("perspective", "0", "0px");
    invalid("perspective", "-1px");
    invalid("perspective", "10");
    invalid("perspective", "10%");
    valid("-webkit-perspective", "10", "10px");

    for (v, e) in [
        ("left", "left center"),
        ("top", "center top"),
        ("10px 20px", "10px 20px"),
        ("right 10px bottom 20%", "right 10px bottom 20%"),
        ("50%", "50% center"),
    ] {
        valid("perspective-origin", v, e);
    }
    for v in ["left 10px top", "10px 20px 30px", "left right"] {
        invalid("perspective-origin", v);
    }

    for (v, e) in [
        ("left", "left center"),
        ("top left", "left top"),
        ("10px 20px 30px", "10px 20px 30px"),
        ("center center 0", "center center 0px"),
        ("bottom", "center bottom"),
    ] {
        valid("transform-origin", v, e);
    }
    for v in ["10px 20px 30%", "left 10px top 20px", "10px 20px 30px 40px"] {
        invalid("transform-origin", v);
    }
}

#[test]
fn filters() {
    for prop in ["filter", "backdrop-filter", "-webkit-filter"] {
        for (v, e) in [
            ("none", "none"),
            ("blur(5px)", "blur(5px)"),
            ("blur()", "blur()"),
            ("blur(0)", "blur(0px)"),
            ("grayscale(150%)", "grayscale(100%)"),
            ("grayscale(2)", "grayscale(1)"),
            ("invert(0.5) opacity(3) sepia(200%)", "invert(0.5) opacity(1) sepia(100%)"),
            ("saturate(200%)", "saturate(200%)"),
            ("brightness(1.5) contrast(0)", "brightness(1.5) contrast(0)"),
            ("hue-rotate(0)", "hue-rotate(0deg)"),
            ("hue-rotate(-90deg)", "hue-rotate(-90deg)"),
            ("drop-shadow(1px 2px red)", "drop-shadow(red 1px 2px)"),
            ("drop-shadow(red 1px 2px 3px)", "drop-shadow(red 1px 2px 3px)"),
            ("drop-shadow(1px 2px)", "drop-shadow(1px 2px)"),
            ("url(#a) blur(1px)", "url(\"#a\") blur(1px)"),
            ("blur(1px)blur(2px)", "blur(1px) blur(2px)"),
        ] {
            valid(prop, v, e);
        }
        for v in [
            "blur(-1px)",
            "blur(1)",
            "blur(10%)",
            "opacity(-1)",
            "saturate(-10%)",
            "hue-rotate(10)",
            "drop-shadow(1px 2px 3px 4px)",
            "drop-shadow(inset 1px 2px)",
            "drop-shadow(1px 2px inset)",
            "drop-shadow()",
            "drop-shadow(1px)",
            "foo(1)",
            "none blur(1px)",
            "blur(1px, 2px)",
            "url(#a)(1px)",
        ] {
            invalid(prop, v);
        }
    }
}

#[test]
fn containment() {
    for (v, e) in [
        ("none", "none"),
        ("strict", "strict"),
        ("content", "content"),
        ("paint layout", "layout paint"),
        ("style size", "size style"),
        ("paint style layout inline-size", "inline-size layout style paint"),
    ] {
        valid("contain", v, e);
    }
    for v in ["size inline-size", "strict paint", "layout layout", "none paint", "auto"] {
        invalid("contain", v);
    }

    for v in ["visible", "auto", "hidden"] {
        valid("content-visibility", v, v);
    }
    invalid("content-visibility", "none");

    for (v, e) in [
        ("normal", "normal"),
        ("size", "size"),
        ("scroll-state inline-size", "inline-size scroll-state"),
        ("anchored size", "size anchored"),
        ("anchored scroll-state", "scroll-state anchored"),
    ] {
        valid("container-type", v, e);
    }
    for v in ["size inline-size", "normal size", "size size", "none", "style"] {
        invalid("container-type", v);
    }

    for (v, e) in [("none", "none"), ("foo bar", "foo bar"), ("Foo", "Foo")] {
        valid("container-name", v, e);
    }
    for v in ["foo none", "and", "not", "OR", "foo initial", "default", "foo, bar", "10px"] {
        invalid("container-name", v);
    }

    for (v, e) in [
        ("foo", "foo"),
        ("foo / size", "foo / size"),
        ("none / normal", "none"),
        ("none / size", "none / size"),
        ("foo bar / inline-size scroll-state", "foo bar / inline-size scroll-state"),
    ] {
        valid("container", v, e);
    }
    // `size` — допустимое имя контейнера.
    valid("container", "size", "size");
    for v in ["/ size", "foo /", "foo / none"] {
        invalid("container", v);
    }
    assert_eq!(ser("container-type", "inherit").as_deref(), Some("inherit"));
}

#[test]
fn will_change() {
    for (v, e) in [
        ("auto", "auto"),
        ("transform", "transform"),
        ("transform, opacity", "transform, opacity"),
        ("scroll-position, Contents", "scroll-position, contents"),
        ("Foo", "Foo"),
    ] {
        valid("will-change", v, e);
    }
    for v in [
        "none",
        "transform, all",
        "will-change",
        "WILL-CHANGE",
        "auto, transform",
        "transform opacity",
        "transform,",
        "10px",
        "default",
    ] {
        invalid("will-change", v);
    }
}

#[test]
fn scroll_margin_padding() {
    valid("scroll-margin-top", "-5px", "-5px");
    valid("scroll-margin-top", "0", "0px");
    invalid("scroll-margin-top", "10%");
    invalid("scroll-margin-top", "auto");
    valid("scroll-margin", "10px", "10px");
    valid("scroll-margin", "1px 2px", "1px 2px");
    valid("scroll-margin", "1px 2px 1px 2px", "1px 2px");
    valid("scroll-margin", "1px 2px 3px 4px", "1px 2px 3px 4px");
    invalid("scroll-margin", "10%");
    valid("scroll-margin-block", "1px 2px", "1px 2px");
    valid("scroll-margin-inline", "3px", "3px");

    valid("scroll-padding-left", "auto", "auto");
    valid("scroll-padding-left", "10%", "10%");
    invalid("scroll-padding-left", "-1px");
    valid("scroll-padding", "auto 10px", "auto 10px");
    valid("scroll-padding", "1px 1px 1px 1px", "1px");
    valid("scroll-padding-block", "1px auto", "1px auto");
    valid("scroll-padding-inline", "5%", "5%");
    invalid("scroll-padding-inline", "1px 2px 3px");
}

#[test]
fn overflow_clip_margin() {
    for (v, e) in [
        ("10px", "10px"),
        ("content-box", "content-box"),
        ("padding-box", "0px"),
        ("padding-box 5px", "5px"),
        ("border-box 0px", "border-box"),
        ("5px content-box", "content-box 5px"),
        ("-5px", "-5px"),
    ] {
        valid("overflow-clip-margin", v, e);
    }
    for v in ["0", "10%", "calc(1px)", "auto", "content-box padding-box", "1px 2px"] {
        invalid("overflow-clip-margin", v);
    }
}
