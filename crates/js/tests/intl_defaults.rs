//! Язык и часовой пояс ICU из профиля (`set_intl_defaults`), а не от хоста:
//! `Intl` и `Date` изолята, созданного после вызова, видят заданные.
#![forbid(unsafe_code)]

use untra_js_core::glue;
use untra_js_core::v8;

#[test]
fn intl_and_date_follow_defaults() {
    untra_js::init(untra_js::InitOptions::default());
    assert!(untra_js::set_intl_defaults("de-DE", "No/Such_Zone").is_err());
    assert!(untra_js::set_intl_defaults("", "UTC").is_err());
    untra_js::set_intl_defaults("de-DE", "Asia/Tokyo").expect("пояс");
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let ctx = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, ctx);
        let src = v8::String::new(
            s,
            "(o => [o.timeZone, o.locale, new Date(0).getTimezoneOffset(), (1234.5).toLocaleString()].join('|'))(Intl.DateTimeFormat().resolvedOptions())",
        )
        .unwrap();
        let v = v8::Script::compile(s, src, None).unwrap().run(s).unwrap();
        assert_eq!(v.to_rust_string_lossy(s), "Asia/Tokyo|de-DE|-540|1.234,5");
    });
}
