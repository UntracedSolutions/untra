//! Правила согласованности (ADR 005, правило 4 и 5). Каждое правило — отдельная функция.

use crate::{derive, short};
use crate::types::{Arch, MediaDeviceKind, OsFamily, PermissionState, Profile, Source, UaBrand, css_hex};

pub type RuleFn = fn(&Profile) -> Result<(), String>;

/// Идентификатор правила, функция. Порядок — порядок отчёта.
pub const RULES: &[(&str, RuleFn)] = &[
    ("ua-ch-os", ua_client_hints_os),
    ("tls-http2-version", network_profile_version),
    ("fonts-os", fonts_os),
    ("fonts-fallback", fonts_fallback),
    ("gpu-os", gpu_renderer_os),
    ("webgl-snapshot", webgl_snapshot),
    ("window-screen", window_within_screen),
    ("accept-language", languages_accept_language),
    ("closed-sets", closed_sets),
    ("hardware-concurrency", hardware_concurrency_limit),
    ("screen-dpr", screen_dpr_window),
    ("timezone-iana", timezone_iana),
    ("languages-bcp47", languages_bcp47),
    ("screen-refresh-rate", screen_refresh_rate),
    ("gpu-machine", gpu_machine),
    ("drm-brand", drm_brand),
    ("platform-version-os", platform_version_os),
    ("fonts-windows-version", fonts_windows_version),
    ("screen-taskbar", screen_taskbar),
    ("connection-ect", connection_ect),
    ("window-chrome", window_chrome),
    ("orientation", orientation),
    ("touch-pointer", touch_pointer),
    ("navigator-pdf", navigator_pdf),
    ("locale-ui", locale_ui),
    ("system-colors", system_colors),
    ("theme-colors", theme_colors),
    ("battery", battery),
    ("media-devices", media_devices),
    ("keyboard-layout", keyboard_layout),
    ("fonts-defaults", fonts_defaults),
    ("color-depth", color_depth),
    ("audio-limits", audio_limits),
    ("storage-usage", storage_usage),
    ("window-position", window_position),
    ("navigator-constants", navigator_constants),
    ("permissions-complete", permissions_complete),
    ("gpu-snapshot", gpu_snapshot),
    ("gpu-custom", crate::gpu_custom::lint_strings),
    ("gpu-class", crate::gpu_custom::lint_class),
    ("heap-limit", heap_limit),
    ("webgl-samples", webgl_samples),
    ("media-source-refused", media_source_refused),
    ("geolocation-permission", geolocation_permission),
    ("geolocation-timezone", geolocation_timezone),
    ("ua-data", ua_data_of_chrome),
];

/// Формат: значения, с которыми движок не может работать (отказ, паника, ноль в делителе). Только они мешают
/// открыть и сохранить профиль; остальные нарушения `RULES` — советы (`lint`). Одинаковый с `RULES` идентификатор —
/// то же поле, но проверка не строже.
pub const FORMAT: &[(&str, RuleFn)] = &[
    ("chrome-version", |p| major(p).map(drop)),
    ("tls-http2-version", network_profile_version),
    ("header-chars", header_chars),
    ("trust-anchor-ids", trust_anchor_ids),
    ("closed-sets", hardware_concurrency_range),
    ("screen-dpr", screen_dpr_window),
    ("screen-refresh-rate", refresh_period),
    ("timezone-iana", timezone_known),
    ("languages-bcp47", languages_syntax),
    ("locale-ui", locale_ui_syntax),
    ("system-colors", system_colors),
    ("theme-colors", theme_colors),
    ("audio-limits", audio_ranges),
    ("permissions-complete", permissions_complete),
    ("webgpu-limits", webgpu_limits),
];

/// Идентификатор правила 5 (проверяется отдельно: нужна архитектура машины).
pub const RULE_ARCH_HOST: &str = "arch-host";

/// Десктоп Chrome 157: степени двойки от 2 до 32 ГБ (`approximated_device_memory.cc`).
pub const DEVICE_MEMORY: &[f64] = &[2.0, 4.0, 8.0, 16.0, 32.0];

fn major(p: &Profile) -> Result<u32, String> {
    derive::chrome_major(&p.meta.chrome_version).ok_or_else(|| {
        format!(
            "meta.chrome_version `{}` does not start with a number",
            p.meta.chrome_version
        )
    })
}

fn header_text(field: &str, value: &str) -> Result<(), String> {
    match value.chars().find(|c| !matches!(c, '\t' | ' '..='~' | '\u{80}'..='\u{ff}')) {
        Some(c) => Err(format!("{field}: character {c:?} cannot be sent in an HTTP header")),
        None => Ok(()),
    }
}

/// Значения профиля, которые уходят в заголовки запроса: символ — один байт (ByteString Fetch), управляющих нет.
fn header_chars(p: &Profile) -> Result<(), String> {
    let (net, ch) = (&p.net, &p.net.client_hints);
    for (field, value) in [
        ("net.user_agent", net.user_agent.as_str()),
        ("net.accept_language", &net.accept_language),
        ("net.client_hints.platform", &ch.platform),
        ("net.client_hints.platform_version", &ch.platform_version),
        ("net.client_hints.architecture", &ch.architecture),
        ("net.client_hints.bitness", &ch.bitness),
        ("net.client_hints.model", &ch.model),
        ("meta.browser.brand", p.meta.browser.brand.as_deref().unwrap_or_default()),
    ] {
        header_text(field, value)?;
    }
    let brands = |list: &Option<Vec<UaBrand>>| list.iter().flatten().flat_map(|b| [b.brand.clone(), b.version.clone()]).collect::<String>();
    for (field, value) in [
        ("net.client_hints.brands", brands(&ch.brands)),
        ("net.client_hints.full_version_list", brands(&ch.full_version_list)),
        ("net.client_hints.full_version", ch.full_version.clone().unwrap_or_default()),
    ] {
        header_text(field, &value)?;
    }
    if net.user_agent.trim_matches([' ', '\t']) != net.user_agent {
        return Err("net.user_agent: a space or tab at the start or end is not part of an HTTP header value: a server would read another string than navigator.userAgent".into());
    }
    // Обычный запрос несёт U+0080–U+00FF одним байтом, а WebSocket и `CONNECT` — строку UTF-8 (`HeaderValue::from_str`,
    // http 1.5.0): у одного профиля было бы два разных значения.
    for (field, value) in [("net.user_agent", &net.user_agent), ("net.accept_language", &net.accept_language)] {
        if let Some(c) = value.chars().find(|c| !c.is_ascii()) {
            return Err(format!("{field}: character {c:?} is not supported yet, only ASCII: WebSocket and proxy CONNECT requests would send other bytes than page requests"));
        }
    }
    Ok(())
}

/// `net.trust_anchor_ids` записываются в ClientHello (draft-ietf-tls-trust-anchor-ids): число OID — `u64`, байт в
/// OID (base-128) — до 255, во всём списке с длинами — до 65533 (длины списка и расширения — `u16`).
fn trust_anchor_ids(p: &Profile) -> Result<(), String> {
    let mut total = 0;
    for id in &p.net.trust_anchor_ids {
        let mut len = 0;
        for arc in id.split('.') {
            let n: u64 = arc.parse().map_err(|_| format!("net.trust_anchor_ids: `{id}`: number `{arc}` does not fit in 64 bits"))?;
            len += n.checked_ilog2().unwrap_or(0) / 7 + 1;
        }
        if len > 255 {
            return Err(format!("net.trust_anchor_ids: an ID takes {len} bytes, at most 255 fit"));
        }
        total += len + 1;
    }
    if total > 65533 {
        return Err(format!("net.trust_anchor_ids take {total} bytes, at most 65533 fit"));
    }
    Ok(())
}

/// Заданные `navigator.platform`, `navigator.app_version` и необязательные поля `net.client_hints` ↔ то, что Chrome
/// этой версии и ОС выводит сам.
pub fn ua_data_of_chrome(p: &Profile) -> Result<(), String> {
    let mut plain = p.clone();
    let ch = &mut plain.net.client_hints;
    (ch.brands, ch.full_version_list, ch.full_version, ch.sent) = (None, None, None, None);
    (plain.navigator.platform, plain.navigator.app_version) = (None, None);
    let mut bad = Vec::new();
    match (derive::ua_data(p), derive::ua_data(&plain).unwrap_or_default()) {
        (None, _) => bad.push("net.client_hints.sent is false: Chrome always sends client hints".to_string()),
        (Some(has), want) => {
            for (field, has, want) in [
                ("brands", &has.brands, &want.brands),
                ("full_version_list", &has.full_version_list, &want.full_version_list),
            ] {
                if has != want {
                    bad.push(format!("net.client_hints.{field} is {has:?}, Chrome of this profile has {want:?}"));
                }
            }
            if has.full_version != want.full_version {
                bad.push(format!("net.client_hints.full_version is `{}`, meta.chrome_version is `{}`", has.full_version, want.full_version));
            }
        }
    }
    for (field, has, want) in [
        ("platform", derive::platform(p), derive::platform(&plain)),
        ("app_version", derive::app_version(p), derive::app_version(&plain)),
    ] {
        if has != want {
            bad.push(format!("navigator.{field} is `{has}`, Chrome with this OS and User-Agent has `{want}`"));
        }
    }
    if bad.is_empty() { Ok(()) } else { Err(bad.join("; ")) }
}

/// User-Agent ↔ client hints ↔ ОС.
pub fn ua_client_hints_os(p: &Profile) -> Result<(), String> {
    let (fam, arch) = (p.meta.os.family, p.meta.os.arch);
    let want_ua = derive::expected_user_agent(fam, arch, major(p)?);
    if p.net.user_agent != want_ua {
        return Err(format!(
            "net.user_agent does not match OS {fam:?}/{arch:?} and Chrome version {}: expected `{want_ua}`, profile has `{}`",
            p.meta.chrome_version, p.net.user_agent
        ));
    }
    let ch = &p.net.client_hints;
    let want_platform = derive::client_hint_platform(fam);
    if ch.platform != want_platform {
        return Err(format!(
            "net.client_hints.platform `{}` does not match OS {fam:?} (expected `{want_platform}`)",
            ch.platform
        ));
    }
    if ch.platform_version.is_empty() && fam != crate::types::OsFamily::Linux {
        return Err(format!(
            "net.client_hints.platform_version is empty: it is empty only in Chrome on Linux, profile OS is {fam:?}"
        ));
    }
    if !ch.platform_version.is_empty() && fam == crate::types::OsFamily::Linux {
        return Err(format!(
            "net.client_hints.platform_version `{}` is not empty: in Chrome on Linux it is always empty",
            ch.platform_version
        ));
    }
    let want_arch = derive::client_hint_architecture(arch);
    if ch.architecture != want_arch {
        return Err(format!(
            "net.client_hints.architecture `{}` does not match architecture {arch:?} (expected `{want_arch}`)",
            ch.architecture
        ));
    }
    if ch.bitness != "64" {
        return Err(format!(
            "net.client_hints.bitness `{}`: expected `64` for {arch:?}",
            ch.bitness
        ));
    }
    if ch.mobile {
        return Err("net.client_hints.mobile = true on a desktop OS".into());
    }
    if ch.wow64 {
        return Err("net.client_hints.wow64 = true in a 64-bit profile".into());
    }
    Ok(())
}

/// Профиль TLS и HTTP/2 ↔ мажорная версия Chrome.
pub fn network_profile_version(p: &Profile) -> Result<(), String> {
    let want = derive::network_profile_name(major(p)?);
    for (field, got) in [
        ("net.tls_profile", &p.net.tls_profile),
        ("net.http2_profile", &p.net.http2_profile),
    ] {
        if *got != want {
            return Err(format!(
                "{field} `{got}` does not match Chrome {}: expected `{want}`",
                p.meta.chrome_version
            ));
        }
    }
    Ok(())
}

const WINDOWS_ONLY: &[&str] = &[
    "Segoe UI",
    "Calibri",
    "Cambria",
    "Consolas",
    "Lucida Console",
    "Segoe UI Emoji",
    "Sylfaen",
    "Malgun Gothic",
];
const MAC_ONLY: &[&str] = &[
    "Helvetica Neue",
    "Menlo",
    "Lucida Grande",
    "Apple Color Emoji",
    "PingFang SC",
    "SF Pro",
    "Geneva",
    "Monaco",
];
const LINUX_ONLY: &[&str] = &[
    "DejaVu Sans",
    "DejaVu Serif",
    "DejaVu Sans Mono",
    "Liberation Sans",
    "Liberation Serif",
    "Liberation Mono",
    "Ubuntu",
    "Cantarell",
    "Droid Sans",
    "FreeSans",
];
const LINUX_BASELINE: &[&str] = &[
    "DejaVu Sans",
    "Liberation Sans",
    "Noto Sans",
    "Ubuntu",
    "Cantarell",
];

/// Шрифты ↔ ОС.
pub fn fonts_os(p: &Profile) -> Result<(), String> {
    let fam = p.meta.os.family;
    let has = |n: &str| p.fonts.families.iter().any(|f| f == n);
    let foreign: Vec<(&str, &[&str])> = match fam {
        OsFamily::Linux => vec![("Windows", WINDOWS_ONLY), ("macOS", MAC_ONLY)],
        OsFamily::Windows => vec![("macOS", MAC_ONLY), ("Linux", LINUX_ONLY)],
    };
    for (os, list) in foreign {
        if let Some(f) = list.iter().find(|f| has(f)) {
            return Err(format!(
                "fonts.families contains font `{f}` that does not exist in {fam:?} (it is from {os})"
            ));
        }
    }
    let ok = match fam {
        OsFamily::Linux => LINUX_BASELINE.iter().any(|f| has(f)),
        OsFamily::Windows => has("Arial"),
    };
    if !ok {
        return Err(format!(
            "fonts.families contains none of the base fonts of {fam:?}"
        ));
    }
    Ok(())
}

/// Локализованное имя семейства (имя ОС из таблицы `name` шрифта) → английское. Источник —
/// `msjh.ttc` (Windows): nameID 1, язык 0x0404 «微軟正黑體» ↔ 0x0409 «Microsoft JhengHei»; тот же
/// шрифт в эталоне — `postscriptName` MicrosoftJhengHeiRegular, `local[].family` «Microsoft JhengHei».
/// Единственная строка, не снятая прямо с эталона; других не добавлять.
const LOCALIZED_FAMILIES: [(&str, &str); 1] = [("微軟正黑體", "Microsoft JhengHei")];

/// Имя вне `fonts.families` допустимо, только если оно в `LOCALIZED_FAMILIES` и его английское
/// соответствие есть в `fonts.families`.
fn localized_ok(p: &Profile, name: &str) -> bool {
    LOCALIZED_FAMILIES
        .iter()
        .any(|(loc, en)| *loc == name && p.fonts.families.iter().any(|f| f == en))
}

/// Запасные шрифты: известные ключи, непустые списки без повторов; имена —
/// из `fonts.families` (в эталонах исключений нет, кроме `LOCALIZED_FAMILIES`).
pub fn fonts_fallback(p: &Profile) -> Result<(), String> {
    let Some(map) = &p.fonts.fallback else {
        return Ok(());
    };
    for (generic, scripts) in map {
        if !crate::from_ref::FALLBACK_GENERICS.contains(&generic.as_str()) {
            return Err(format!(
                "fonts.fallback: unknown font-family `{generic}`"
            ));
        }
        for (script, list) in scripts {
            if !crate::from_ref::FALLBACK_SCRIPTS
                .iter()
                .any(|(_, iso)| iso == script)
            {
                return Err(format!(
                    "fonts.fallback.{generic}: unknown script `{script}`"
                ));
            }
            if list.is_empty() {
                return Err(format!("fonts.fallback.{generic}.{script}: empty list"));
            }
            for (i, name) in list.iter().enumerate() {
                if name.is_empty() {
                    return Err(format!(
                        "fonts.fallback.{generic}.{script}: empty family name"
                    ));
                }
                if list[..i].contains(name) {
                    return Err(format!(
                        "fonts.fallback.{generic}.{script}: duplicate `{name}`"
                    ));
                }
                if !p.fonts.families.contains(name) && !localized_ok(p, name) {
                    return Err(format!(
                        "fonts.fallback.{generic}.{script}: `{name}` is not in fonts.families ({:?})",
                        p.meta.os.family
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Строка рендерера GPU ↔ ОС (формат ANGLE).
pub fn gpu_renderer_os(p: &Profile) -> Result<(), String> {
    let fam = p.meta.os.family;
    // nogpu: верхних полей нет, согласованность «все или ни одного» — в `webgl-snapshot`.
    let Some(r) = &p.gpu.unmasked_renderer else {
        return Ok(());
    };
    let inner = r
        .strip_prefix("ANGLE (")
        .and_then(|s| s.strip_suffix(')'))
        .ok_or_else(|| {
            format!("gpu.unmasked_renderer `{r}` is not in the format `ANGLE (vendor, renderer, backend)`")
        })?;
    let parts: Vec<&str> = inner.split(", ").collect();
    if parts.len() < 3 {
        return Err(format!(
            "gpu.unmasked_renderer `{r}`: expected three parts separated by `, ` (vendor, renderer, backend)"
        ));
    }
    let (vendor, backend) = (parts[0], parts[parts.len() - 1]);
    let middle = parts[1..parts.len() - 1].join(", ");
    let backend_ok = match fam {
        OsFamily::Windows => backend == "D3D11" && middle.contains("Direct3D11"),
        OsFamily::Linux => {
            (backend.starts_with("OpenGL") || middle.contains("Vulkan"))
                && !middle.contains("Direct3D")
                && !middle.contains("Metal")
        }
    };
    if !backend_ok {
        return Err(format!(
            "gpu.unmasked_renderer `{r}` does not match ANGLE on {fam:?}"
        ));
    }
    let want = format!("Google Inc. ({vendor})");
    if p.gpu.unmasked_vendor.as_ref() != Some(&want) {
        return Err(format!(
            "gpu.unmasked_vendor `{:?}` does not match the renderer: expected `{want}`",
            p.gpu.unmasked_vendor
        ));
    }
    Ok(())
}

pub(crate) fn same_numbers(a: &serde_json::Value, b: &serde_json::Value) -> bool {
    use serde_json::Value::{Array, Number};
    match (a, b) {
        (Number(x), Number(y)) => x.as_f64() == y.as_f64(),
        (Array(x), Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same_numbers(p, q))
        }
        _ => a == b,
    }
}

/// Полный снимок WebGL согласован с типизированными полями `gpu` и между версиями контекста.
pub fn webgl_snapshot(p: &Profile) -> Result<(), String> {
    let copies = stale_copies(&p.gpu);
    let copies = (!copies.is_empty()).then(|| format!("copies differ from the values that sites see: {}", copies.join(", ")));
    match (webgl_contexts(p), copies) {
        (Err(e), Some(c)) => Err(format!("{e}; {c}")),
        (r, None) => r,
        (Ok(()), Some(c)) => Err(c),
    }
}

/// Списки `SAMPLES` форматов: только у WebGL 2, каждый строго убывает, числа от 1 до `MAX_SAMPLES` того же контекста.
pub fn webgl_samples(p: &Profile) -> Result<(), String> {
    if p.gpu.webgl.as_ref().is_some_and(|c| c.internalformat_samples.is_some()) {
        return Err("gpu.webgl.internalformat_samples: WebGL 1 has no getInternalformatParameter, only gpu.webgl2 may have it".into());
    }
    let Some(ctx) = &p.gpu.webgl2 else { return Ok(()) };
    let max = ctx.params.get("MAX_SAMPLES").and_then(serde_json::Value::as_u64);
    for (format, list) in ctx.internalformat_samples.iter().flatten() {
        let bad = |why: String| Err(format!("gpu.webgl2.internalformat_samples.{format} = {list:?}: {why}"));
        if list.contains(&0) {
            return bad("sample counts start from 1".into());
        }
        if !list.is_sorted_by(|a, b| a > b) {
            return bad("sample counts must go down without repeats".into());
        }
        if let Some(&top) = list.first() {
            match max {
                Some(max) if u64::from(top) <= max => {}
                Some(max) => return bad(format!("more than gpu.webgl2.params.MAX_SAMPLES = {max}")),
                None => return bad("gpu.webgl2.params.MAX_SAMPLES is not a number".into()),
            }
        }
    }
    Ok(())
}

/// Поля `gpu`, которых страница не видит и которые разошлись с действующими: строки, расширения и точности она
/// берёт из снимков контекстов, `UNMASKED_*` — из `gpu.unmasked_*`.
fn stale_copies(g: &crate::types::Gpu) -> Vec<String> {
    let mut out = Vec::new();
    let mut add = |same: bool, copy: String, seen: String| {
        if !same {
            out.push(format!("{copy} (sites see {seen})"));
        }
    };
    for (name, ctx) in [("webgl", &g.webgl), ("webgl2", &g.webgl2)] {
        let Some(c) = ctx else { continue };
        let get = |k: &str| c.params.get(k);
        for (k, field, want) in [
            ("UNMASKED_VENDOR_WEBGL", "unmasked_vendor", &g.unmasked_vendor),
            ("UNMASKED_RENDERER_WEBGL", "unmasked_renderer", &g.unmasked_renderer),
        ] {
            add(get(k).is_none_or(|x| x.as_str() == want.as_deref()), format!("gpu.{name}.params.{k}"), format!("gpu.{field}"));
        }
        for (k, field, copy, both) in [
            ("VENDOR", "vendor", &g.vendor, true),
            ("RENDERER", "renderer", &g.renderer, true),
            ("VERSION", "version", &g.version, false),
            ("SHADING_LANGUAGE_VERSION", "shading_language_version", &g.shading_language_version, false),
        ] {
            // Версии у контекстов разные: верхние поля сняты с WebGL 1.
            let judged = copy.is_some() && (both || name == "webgl");
            let same = !judged || get(k).and_then(|x| x.as_str()) == copy.as_deref();
            add(same, format!("gpu.{field}"), format!("gpu.{name}.params.{k}"));
        }
    }
    if let Some(c) = &g.webgl {
        add(g.extensions.as_ref().is_none_or(|x| *x == c.extensions), "gpu.extensions".into(), "gpu.webgl.extensions".into());
        let same = g.shader_precisions.as_ref().is_none_or(|x| *x == c.shader_precisions);
        add(same, "gpu.shader_precisions".into(), "gpu.webgl.shader_precisions".into());
    }
    out
}

fn webgl_contexts(p: &Profile) -> Result<(), String> {
    use serde_json::{Value, json};
    let g = &p.gpu;
    // Верхние поля — все или ни одного; при доступном WebGL обязательны все. Без WebGL они нужны,
    // только если их снял эталон (у nogpu `--disable-gpu` их нет и не выдумываются).
    let present = [
        ("vendor", g.vendor.is_some()),
        ("renderer", g.renderer.is_some()),
        ("unmasked_vendor", g.unmasked_vendor.is_some()),
        ("unmasked_renderer", g.unmasked_renderer.is_some()),
        ("version", g.version.is_some()),
        (
            "shading_language_version",
            g.shading_language_version.is_some(),
        ),
        ("params", g.params.is_some()),
        ("extensions", g.extensions.is_some()),
        ("shader_precisions", g.shader_precisions.is_some()),
        (
            "drawing_buffer_color_space",
            g.drawing_buffer_color_space.is_some(),
        ),
    ];
    let n = present.iter().filter(|(_, on)| *on).count();
    if n != 0 && n != present.len() || n == 0 && (g.webgl.is_some() || g.webgl2.is_some()) {
        let missing: Vec<&str> = present
            .iter()
            .filter(|(_, on)| !*on)
            .map(|(k, _)| *k)
            .collect();
        return Err(format!(
            "gpu: top-level fields are incomplete or unset with WebGL (missing: {})",
            missing.join(", ")
        ));
    }
    if n == 0 {
        return Ok(());
    }
    let Some(q) = &g.params else { return Ok(()) };
    for (name, ctx, ver) in [
        ("webgl", &g.webgl, "WebGL 1.0"),
        ("webgl2", &g.webgl2, "WebGL 2.0"),
    ] {
        let Some(c) = ctx else { continue };
        let get = |k: &str| c.params.get(k);
        match get("VERSION").and_then(Value::as_str) {
            Some(v) if v.starts_with(ver) => {}
            other => {
                return Err(format!(
                    "gpu.{name}.params.VERSION {other:?}: expected prefix `{ver}`"
                ));
            }
        }
        if c.extensions.is_empty() {
            return Err(format!("gpu.{name}.extensions is empty"));
        }
        let mut seen = std::collections::BTreeSet::new();
        if let Some(d) = c.extensions.iter().find(|e| !seen.insert(e.as_str())) {
            return Err(format!("gpu.{name}.extensions: duplicate `{d}`"));
        }
    }
    if let Some(c) = &g.webgl {
        let pairs = [
            ("MAX_TEXTURE_SIZE", json!(q.max_texture_size)),
            (
                "MAX_CUBE_MAP_TEXTURE_SIZE",
                json!(q.max_cube_map_texture_size),
            ),
            ("MAX_RENDERBUFFER_SIZE", json!(q.max_renderbuffer_size)),
            ("MAX_VERTEX_ATTRIBS", json!(q.max_vertex_attribs)),
            (
                "MAX_VERTEX_UNIFORM_VECTORS",
                json!(q.max_vertex_uniform_vectors),
            ),
            (
                "MAX_FRAGMENT_UNIFORM_VECTORS",
                json!(q.max_fragment_uniform_vectors),
            ),
            ("MAX_VARYING_VECTORS", json!(q.max_varying_vectors)),
            (
                "MAX_COMBINED_TEXTURE_IMAGE_UNITS",
                json!(q.max_combined_texture_image_units),
            ),
            (
                "MAX_VERTEX_TEXTURE_IMAGE_UNITS",
                json!(q.max_vertex_texture_image_units),
            ),
            ("MAX_TEXTURE_IMAGE_UNITS", json!(q.max_texture_image_units)),
            (
                "ALIASED_LINE_WIDTH_RANGE",
                json!(q.aliased_line_width_range),
            ),
            (
                "ALIASED_POINT_SIZE_RANGE",
                json!(q.aliased_point_size_range),
            ),
            ("MAX_VIEWPORT_DIMS", json!(q.max_viewport_dims)),
        ];
        for (k, want) in pairs {
            if !c.params.get(k).is_some_and(|got| same_numbers(got, &want)) {
                return Err(format!(
                    "gpu.webgl.params.{k} {:?} differs from gpu.params ({want})",
                    c.params.get(k)
                ));
            }
        }
    }
    Ok(())
}

/// GPU ↔ класс машины ↔ ядра ↔ память ↔ экран ↔ класс растра ↔ WebGPU — по данным `catalog/`.
/// Модель определяется по `gpu.unmasked_renderer`; нет её в каталоге (или профиль не Windows, или
/// без GPU) — правило не проверяется: судить не по чему, о такой модели говорит `gpu-snapshot`. Допустимые значения — из записи модели
/// (`threads` встроенного GPU) и её класса машины (`machine_class`): `hardware_concurrency`,
/// `device_memory`, экран (CSS-размер × DPR = разрешение записи) и частота. `gpu_class`, если задан, —
/// класс вендора; `gpu.webgpu` с адаптером — вендор и архитектура модели.
pub fn gpu_machine(p: &Profile) -> Result<(), String> {
    use crate::catalog;
    if p.meta.os.family != OsFamily::Windows {
        return Ok(());
    }
    let Some(model) = p
        .gpu
        .unmasked_renderer
        .as_deref()
        .and_then(catalog::model_by_renderer)
    else {
        return Ok(());
    };
    let (Some(vendor), Some(class)) = (
        catalog::vendor(model.vendor),
        catalog::machine_class(model.machine_class),
    ) else {
        return Err(format!(
            "catalog: model {} has no vendor or machine class",
            model.id
        ));
    };
    let cls = format!("{:?}", model.machine_class).to_lowercase();
    let n = p.navigator.hardware_concurrency;
    let threads: Vec<u32> = match &model.threads {
        Some(t) => t.iter().map(|s| s.value).collect(),
        None => class.hardware_concurrency.iter().map(|c| c.value).collect(),
    };
    if !threads.contains(&n) {
        return Err(format!(
            "navigator.hardware_concurrency = {n} is incompatible with {} ({cls}): allowed {threads:?}",
            model.id
        ));
    }
    let m = p.navigator.device_memory;
    if !class.device_memory.iter().any(|c| c.value == m) {
        let allowed: Vec<f64> = class.device_memory.iter().map(|c| c.value).collect();
        return Err(format!(
            "navigator.device_memory = {m} is not valid for class {cls}: allowed {allowed:?}"
        ));
    }
    if m < model.min_device_memory {
        return Err(format!(
            "navigator.device_memory = {m} is below the lower bound {} for {} ({cls})",
            model.min_device_memory, model.id
        ));
    }
    let s = &p.screen;
    let screen = class
        .screens
        .iter()
        .find(|e| e.dpr == s.device_pixel_ratio && e.css_size() == (s.width, s.height));
    let Some(screen) = screen else {
        return Err(format!(
            "screen {}x{} at DPR {} is not among the screens of class {cls}",
            s.width, s.height, s.device_pixel_ratio
        ));
    };
    if let Some(hz) = s.refresh_rate
        && !screen.refresh.iter().any(|r| f64::from(*r) == hz)
    {
        return Err(format!(
            "screen.refresh_rate = {hz} is not among the refresh rates of screen {}x{}: {:?}",
            screen.width, screen.height, screen.refresh
        ));
    }
    if let Some(c) = &p.gpu_class
        && c.name != vendor.gpu_class
    {
        return Err(format!(
            "gpu_class.name `{}` is not a class of vendor {}: `{}`",
            c.name, vendor.angle, vendor.gpu_class
        ));
    }
    if let Some(w) = &p.gpu.webgpu {
        let a = &w.adapters;
        for ad in [
            &a.default,
            &a.low_power,
            &a.high_performance,
            &a.compatibility,
        ]
        .into_iter()
        .flatten()
        {
            if ad.info.vendor != vendor.webgpu_vendor {
                return Err(format!(
                    "gpu.webgpu: info.vendor `{}` is not the vendor of model `{}`",
                    ad.info.vendor, vendor.webgpu_vendor
                ));
            }
            if let Some(arch) = &model.webgpu_architecture
                && &ad.info.architecture != arch
            {
                return Err(format!(
                    "gpu.webgpu: info.architecture `{}` is not the architecture of {} `{arch}`",
                    ad.info.architecture, model.id
                ));
            }
        }
    }
    Ok(())
}

/// Идентификатор правила частоты кадров: `check` — ошибка, запуск — предупреждение (`load_checked`).
pub const RULE_REFRESH_RATE: &str = "screen-refresh-rate";

/// Текст нарушения при `screen.refresh_rate = null`.
const REFRESH_RATE_MISSING: &str =
    "screen.refresh_rate is not captured: rAF and IntersectionObserver do not work";

/// Частота кадров экрана задана и положительна (ADR 042 п. 3): без неё период кадра не из чего
/// вывести, и `requestAnimationFrame` с `IntersectionObserver` молча не работают. Значение
/// берётся только из эталона; подставлять нечего.
pub fn screen_refresh_rate(p: &Profile) -> Result<(), String> {
    match p.screen.refresh_rate {
        Some(hz) if hz.is_finite() && hz > 0.0 => Ok(()),
        Some(hz) => Err(format!(
            "screen.refresh_rate = {hz} must be finite and positive"
        )),
        None => Err(REFRESH_RATE_MISSING.into()),
    }
}

/// Заданная частота даёт ненулевой период кадра; `null` — кадров нет, это совет.
fn refresh_period(p: &Profile) -> Result<(), String> {
    let Some(hz) = p.screen.refresh_rate else { return Ok(()) };
    screen_refresh_rate(p)?;
    match std::time::Duration::try_from_secs_f64(1.0 / hz) {
        Ok(d) if !d.is_zero() => Ok(()),
        _ => Err(format!("screen.refresh_rate = {hz}: the frame period is out of range")),
    }
}

/// Окно ≤ экран, область окна ≤ окно, доступная область ≤ экран.
pub fn window_within_screen(p: &Profile) -> Result<(), String> {
    let (s, w) = (&p.screen, &p.screen.window);
    if let Some(hz) = s.refresh_rate
        && (!hz.is_finite() || hz <= 0.0)
    {
        return Err(format!(
            "screen.refresh_rate = {hz} must be finite and positive"
        ));
    }
    let checks = [
        (
            "screen.window.outer_width",
            w.outer_width,
            "screen.width",
            s.width,
        ),
        (
            "screen.window.outer_height",
            w.outer_height,
            "screen.height",
            s.height,
        ),
        (
            "screen.window.inner_width",
            w.inner_width,
            "screen.window.outer_width",
            w.outer_width,
        ),
        (
            "screen.window.inner_height",
            w.inner_height,
            "screen.window.outer_height",
            w.outer_height,
        ),
        ("screen.avail_width", s.avail_width, "screen.width", s.width),
        (
            "screen.avail_height",
            s.avail_height,
            "screen.height",
            s.height,
        ),
    ];
    for (a, av, b, bv) in checks {
        if av > bv {
            return Err(format!("{a} = {av} is greater than {b} = {bv}"));
        }
    }
    Ok(())
}

/// `languages[0]` ↔ `Accept-Language`; полное значение строится из списка языков.
pub fn languages_accept_language(p: &Profile) -> Result<(), String> {
    let Some(lang0) = p.locale.languages.first() else {
        return Err("locale.languages is empty".into());
    };
    let first = p.net.accept_language.split(',').next().unwrap_or("");
    if first != lang0 {
        return Err(format!(
            "first Accept-Language language `{first}` is not equal to locale.languages[0] `{lang0}`"
        ));
    }
    let want = derive::accept_language(&p.locale.languages);
    if p.net.accept_language != want {
        return Err(format!(
            "net.accept_language `{}` does not match locale.languages: expected `{want}`",
            p.net.accept_language
        ));
    }
    Ok(())
}

/// Наибольшее `navigator.hardware_concurrency`: предел формата, а не Chrome (у него на Windows 64).
const MAX_THREADS: u32 = 256;

fn hardware_concurrency_range(p: &Profile) -> Result<(), String> {
    let n = p.navigator.hardware_concurrency;
    if !(1..=MAX_THREADS).contains(&n) {
        return Err(format!("navigator.hardware_concurrency = {n}: expected 1 to {MAX_THREADS}"));
    }
    Ok(())
}

/// Значения из закрытых множеств.
pub fn closed_sets(p: &Profile) -> Result<(), String> {
    let n = p.navigator.hardware_concurrency;
    if n < 1 {
        return Err(format!(
            "navigator.hardware_concurrency = {n}: Chrome reports the number of logical processors, an integer >= 1"
        ));
    }
    let m = p.navigator.device_memory;
    if !DEVICE_MEMORY.contains(&m) {
        return Err(format!(
            "navigator.device_memory = {m} is outside the set {DEVICE_MEMORY:?}"
        ));
    }
    Ok(())
}

/// Форма цветов выделения: `#rrggbb` или `#rrggbbaa`. Полноту пар и схем проверяет схема JSON.
pub fn system_colors(p: &Profile) -> Result<(), String> {
    let Some(c) = &p.system_colors else { return Ok(()) };
    for (scheme, pair) in [("light", &c.light), ("dark", &c.dark)] {
        for (word, color) in [("highlight", &pair.highlight), ("highlight_text", &pair.highlight_text)] {
            if css_hex(color).is_none() {
                return Err(format!("system_colors.{scheme}.{word} = `{color}`: #rrggbb or #rrggbbaa expected"));
            }
        }
    }
    Ok(())
}

/// Форма цветов темы ОС: `#rrggbb` или `#rrggbbaa`. Полноту слов и схем проверяет схема JSON.
pub fn theme_colors(p: &Profile) -> Result<(), String> {
    let Some(c) = &p.theme_colors else { return Ok(()) };
    for (scheme, words) in [("light", &c.light), ("dark", &c.dark)] {
        for (word, color) in [
            ("button_face", &words.button_face),
            ("gray_text", &words.gray_text),
            ("link_text", &words.link_text),
            ("active_text", &words.active_text),
            ("visited_text", &words.visited_text),
        ] {
            if css_hex(color).is_none() {
                return Err(format!("theme_colors.{scheme}.{word} = `{color}`: #rrggbb or #rrggbbaa expected"));
            }
        }
    }
    Ok(())
}

/// Устройства: список сходится со счётчиками и идёт с солью; при выданном праве без списка нечего показать странице.
pub fn media_devices(p: &Profile) -> Result<(), String> {
    let d = &p.media.devices;
    let kinds = [
        ("audio_inputs", d.audio_inputs, MediaDeviceKind::AudioInput, "microphone"),
        ("video_inputs", d.video_inputs, MediaDeviceKind::VideoInput, "camera"),
        ("audio_outputs", d.audio_outputs, MediaDeviceKind::AudioOutput, "microphone"),
    ];
    let Some(list) = &d.list else {
        let granted = |name: &str| p.features.permissions.iter().any(|x| x.name == name && x.state == PermissionState::Granted);
        return match kinds.iter().find(|(_, n, _, permission)| *n > 0 && granted(permission)) {
            Some((name, n, _, permission)) => Err(format!(
                "features.permissions grants `{permission}` and media.devices.{name} = {n}, but media.devices.list is not set: the page is to see labels and ids"
            )),
            None => Ok(()),
        };
    };
    for (name, n, kind, _) in kinds {
        let have = list.iter().filter(|x| x.kind == kind).count();
        if have != n as usize {
            return Err(format!("media.devices.{name} = {n}, but media.devices.list has {have}: the page is answered from the list"));
        }
    }
    if !list.is_empty() && d.salt.is_none() {
        return Err("media.devices.list is set without media.devices.salt: the ids are hashed with an empty salt".into());
    }
    Ok(())
}

/// Батарея: уровень 0…1 с шагом 0,01, время — секунды ≥ 0 или `null` (`Infinity`). Связи полей на Windows —
/// `ComputeWebBatteryStatus` (`services/device/battery/battery_status_manager_win.cc:117-143`): полный заряд от
/// сети — `charging_time` 0, неполный — `Infinity`; без сети `charging_time` — `Infinity`; время разряда от
/// сети остаётся умолчанием `battery_status.mojom` — `Infinity`.
pub fn battery(p: &Profile) -> Result<(), String> {
    let Some(b) = &p.features.battery else { return Ok(()) };
    let show = |t: Option<f64>| t.map_or("null".to_string(), |x| x.to_string());
    if !(0.0..=1.0).contains(&b.level) || (b.level * 100.0).round() / 100.0 != b.level {
        return Err(format!("features.battery.level = {}: 0 to 1 with at most two decimals expected", b.level));
    }
    for (name, t) in [("charging_time", b.charging_time), ("discharging_time", b.discharging_time)] {
        if t.is_some_and(|t| !t.is_finite() || t < 0.0) {
            return Err(format!("features.battery.{name} = {}: seconds >= 0 or null (Infinity) expected", show(t)));
        }
    }
    if p.meta.os.family != OsFamily::Windows {
        return Ok(());
    }
    let want = (b.charging && b.level == 1.0).then_some(0.0);
    if b.charging_time != want {
        return Err(format!(
            "features.battery.charging_time = {}: Windows reports {} when charging = {} and level = {}",
            show(b.charging_time),
            show(want),
            b.charging,
            b.level
        ));
    }
    if b.charging && b.discharging_time.is_some() {
        return Err(format!(
            "features.battery.discharging_time = {}: Windows reports null (Infinity) when charging = true",
            show(b.discharging_time)
        ));
    }
    Ok(())
}

/// Отказ закрывает тип из списка поддержанных: действует отказ.
pub fn media_source_refused(p: &Profile) -> Result<(), String> {
    let m = &p.media;
    let pairs = m.media_source_refused.iter().flat_map(|r| m.media_source_types.iter().map(move |t| (r, t)));
    let hidden: Vec<String> = pairs.filter(|(r, t)| refusal_covers(r, t)).map(|(r, t)| format!("refused `{r}` covers `{t}`")).collect();
    if hidden.is_empty() {
        return Ok(());
    }
    Err(format!("media.media_source_refused applies over media.media_source_types, the page gets false: {}", hidden.join("; ")))
}

/// Закрывает ли отказ `refused` тип `ty` — то же правило, что `covers` в `dom` (`media/codecs.rs`), менять вместе:
/// контейнер один без учёта регистра; кодеков нет у обоих либо все кодеки отказа названы в типе.
fn refusal_covers(refused: &str, ty: &str) -> bool {
    let (no, asked) = (container_and_codecs(refused), container_and_codecs(ty));
    no.0.eq_ignore_ascii_case(asked.0) && no.1.is_empty() == asked.1.is_empty() && no.1.iter().all(|c| asked.1.contains(c))
}

/// Тип до `;` и список из первого параметра `codecs`, без кавычек и пробелов; `;` в кавычках параметр не кончает.
fn container_and_codecs(s: &str) -> (&str, Vec<String>) {
    let ascii_space = |c: char| c.is_ascii_whitespace() || c == '\u{0b}';
    let mut quoted = false;
    let mut params = s.split(move |c: char| {
        quoted ^= c == '"';
        c == ';' && !quoted
    });
    let codecs = params.find_map(|x| x.split_once('=').filter(|(k, _)| k.trim().eq_ignore_ascii_case("codecs")));
    let codecs = codecs.map(|(_, v)| v.replace('"', "")).unwrap_or_default();
    let codecs = codecs.split(',').map(|c| c.trim_matches(ascii_space).to_string()).filter(|c| !c.is_empty()).collect();
    (s.split(';').next().unwrap_or_default().trim(), codecs)
}

/// Раскладка — только та, для которой есть таблица символов: по чужому имени отвечать было бы нечем.
pub fn keyboard_layout(p: &Profile) -> Result<(), String> {
    let have = crate::keyboard::LAYOUTS;
    match p.input.keyboard_layout.as_deref() {
        Some(l) if !have.contains(&l) => {
            Err(format!("input.keyboard_layout = `{l}`: no table for this layout, expected one of: {}", have.join(", ")))
        }
        _ => Ok(()),
    }
}

/// Widevine: `media.drm.widevine` ⇔ `com.widevine.alpha` ∈ `key_systems`; у брендированного Google Chrome
/// CDM есть всегда (ADR 115). Обратного ограничения нет: в эталоне Chrome for Testing на Linux
/// Widevine снят как `true`, на Windows — `false`, поэтому для бренда `null` значение берётся из съёма.
pub fn drm_brand(p: &Profile) -> Result<(), String> {
    let listed = p
        .media
        .drm
        .key_systems
        .iter()
        .any(|k| k == "com.widevine.alpha");
    if p.media.drm.widevine != listed {
        return Err(format!(
            "media.drm.widevine = {}, but com.widevine.alpha {} in media.drm.key_systems",
            p.media.drm.widevine,
            if listed { "is present" } else { "is absent" }
        ));
    }
    if p.meta.browser.brand.as_deref() == Some("Google Chrome") && !p.media.drm.widevine {
        return Err(
            "Google Chrome brand: Widevine is required (media.drm.widevine = true, com.widevine.alpha in key_systems)"
                .into(),
        );
    }
    Ok(())
}

/// Верхняя граница `navigator.hardwareConcurrency`: `base::SysInfo::NumberOfProcessors()`. Предел
/// есть только на Windows: это `dwNumberOfProcessors` из `GetSystemInfo`
/// (`base/win/windows_version.cc:174`) — процессоры одной группы, не больше 64. На Linux —
/// `sysconf(_SC_NPROCESSORS_CONF)` (`base/system/sys_info_posix.cc:143`), предела у Chrome нет.
/// Нижняя граница (≥ 1) — в `closed_sets`.
pub fn hardware_concurrency_limit(p: &Profile) -> Result<(), String> {
    let n = p.navigator.hardware_concurrency;
    if p.meta.os.family == OsFamily::Windows && n > 64 {
        return Err(format!(
            "navigator.hardware_concurrency = {n} is greater than 64: Windows reports the processors of a single group (<= 64)"
        ));
    }
    Ok(())
}

/// `screen.device_pixel_ratio` конечен и > 0 на всех ОС. Других границ нет: Windows допускает любой
/// пользовательский масштаб 100–500 % (список `DEVICE_SCALE_FACTOR` — лишь предустановки), а исходник
/// Chromium `ui/display/win` (`GetDPIScale` = dpi / 96) в `refs` отсутствует и подтвердить сужение
/// нечем. Связки с размерами экрана и окном тоже нет: `availWidth ≤ width` — в `window-screen`, окно
/// на втором мониторе законно (`screenX` — в общих координатах мониторов).
pub fn screen_dpr_window(p: &Profile) -> Result<(), String> {
    let d = p.screen.device_pixel_ratio;
    if !d.is_finite() || d <= 0.0 {
        return Err(format!(
            "screen.device_pixel_ratio = {d} must be finite and > 0"
        ));
    }
    Ok(())
}

/// Имена зон IANA (tzdata 2026f: зоны и ссылки `backward`), из `/usr/share/zoneinfo/tzdata.zi`.
const IANA_ZONES: &str = include_str!("iana_zones.txt");

/// `locale.timezone` — существующая зона IANA (Chrome отдаёт имя ICU из той же базы).
pub fn timezone_iana(p: &Profile) -> Result<(), String> {
    let z = &p.locale.timezone;
    if !IANA_ZONES.lines().any(|l| l == z) {
        return Err(format!(
            "locale.timezone `{z}` is not a zone in the IANA database (for example `Europe/Berlin`)"
        ));
    }
    Ok(())
}

/// Координаты заданы, а разрешения нет: страница их сразу не получит.
pub fn geolocation_permission(p: &Profile) -> Result<(), String> {
    let state = p.features.permissions.iter().find(|e| e.name == "geolocation").map(|e| e.state);
    if p.geolocation.is_none() || state == Some(PermissionState::Granted) {
        return Ok(());
    }
    Err("geolocation is set, but the geolocation permission in features.permissions is not `granted`: a page does not get the coordinates without it".into())
}

/// Стандартное (не летнее) смещение поясов IANA в минутах, строка на смещение; tzdata 2026f. Поясов без места (`UTC`,
/// `Etc/*`, `EST5EDT`) здесь нет. Источник — IANA Time Zone Database (https://www.iana.org/time-zones), она в общественном
/// достоянии; здесь только выведенные из неё смещения.
const IANA_OFFSETS: &str = include_str!("iana_offsets.txt");

/// Наибольшее расхождение солнечного времени долготы и пояса, часы. У настоящих мест — до 3,1 (запад Китая).
const MAX_SOLAR_GAP: f64 = 4.0;

/// Долгота координат грубо сходится со смещением `locale.timezone`; пояс без места не проверяется.
pub fn geolocation_timezone(p: &Profile) -> Result<(), String> {
    let z = &p.locale.timezone;
    let row = IANA_OFFSETS.lines().find(|l| l.split(' ').skip(1).any(|n| n == z));
    let offset = row.and_then(|l| l.split(' ').next()?.parse::<f64>().ok());
    let (Some(g), Some(offset)) = (&p.geolocation, offset) else { return Ok(()) };
    let gap = (g.longitude / 15.0 - offset / 60.0).abs() % 24.0;
    let gap = gap.min(24.0 - gap);
    if gap <= MAX_SOLAR_GAP {
        return Ok(());
    }
    Err(format!("geolocation.longitude = {} is {gap:.1} hours of solar time away from locale.timezone `{z}`", g.longitude))
}

/// Имена, которые ICU знает сверх IANA: старые короткие, `SystemV/*` и бывшие ссылки tzdata. Источник — `Names` из
/// `zoneinfo64` (ICU 78, tzdata 2026e) в `icudtl.dat` Chrome 157.0.8103.78; вместе с [`IANA_ZONES`] это весь его
/// список, кроме `Etc/Unknown` («пояса нет»). Тест `time_zones_of_the_format_are_those_of_icu` ловит только новое
/// каноническое имя ICU: псевдонимов `Intl.supportedValuesOf` не называет, при смене ICU список сверяется с `Names`.
const ICU_ZONES: &str = include_str!("icu_zones.txt");

/// `locale.timezone` — пояс, который ICU процесса ставит умолчанием: имя IANA или ICU либо смещение `GMT+05:00`.
fn timezone_known(p: &Profile) -> Result<(), String> {
    let z = p.locale.timezone.as_str();
    if IANA_ZONES.lines().any(|l| l == z) || ICU_ZONES.split_whitespace().any(|l| l == z) || is_gmt_offset(z) {
        return Ok(());
    }
    Err(format!(
        "locale.timezone `{z}`: expected an IANA time zone (for example `Europe/Berlin`) or an offset like `GMT+05:00`"
    ))
}

/// Нули десятичных цифр Unicode 17 (`Nd`, за каждым подряд до девятки): их ICU читает в смещении пояса наравне с
/// ASCII. Полноту сверяет с ICU движка тест `time_zones_of_the_format_are_those_of_icu`.
const DIGIT_ZEROS: [u32; 77] = [
    0x30, 0x660, 0x6F0, 0x7C0, 0x966, 0x9E6, 0xA66, 0xAE6, 0xB66, 0xBE6, 0xC66, 0xCE6, 0xD66, 0xDE6, 0xE50, 0xED0,
    0xF20, 0x1040, 0x1090, 0x17E0, 0x1810, 0x1946, 0x19D0, 0x1A80, 0x1A90, 0x1B50, 0x1BB0, 0x1C40, 0x1C50, 0xA620,
    0xA8D0, 0xA900, 0xA9D0, 0xA9F0, 0xAA50, 0xABF0, 0xFF10, 0x104A0, 0x10D30, 0x10D40, 0x11066, 0x110F0, 0x11136,
    0x111D0, 0x112F0, 0x11450, 0x114D0, 0x11650, 0x116C0, 0x116D0, 0x116DA, 0x11730, 0x118E0, 0x11950, 0x11BF0,
    0x11C50, 0x11D50, 0x11DA0, 0x11DE0, 0x11F50, 0x16130, 0x16A60, 0x16AC0, 0x16B50, 0x16D70, 0x1CCF0, 0x1D7CE,
    0x1D7D8, 0x1D7E2, 0x1D7EC, 0x1D7F6, 0x1E140, 0x1E2F0, 0x1E4F0, 0x1E5F1, 0x1E950, 0x1FBF0,
];

/// Смещённый пояс ICU (`TimeZone::parseCustomID`): `GMT`, знак и `H`, `HH`, `Hmm`, `HHmm`, `Hmmss`, `HHmmss` или
/// `H[H]:mm[:ss]`; часы до 23, минуты и секунды до 59. Цифры — любые десятичные; цифру вне BMP ICU
/// (`ICU_Utility::parseNumber`) читает дважды, по разу на половину суррогатной пары.
fn is_gmt_offset(z: &str) -> bool {
    let Some((gmt, rest)) = z.split_at_checked(3) else { return false };
    let Some(digits) = rest.strip_prefix(['+', '-']).filter(|_| gmt.eq_ignore_ascii_case("GMT")) else {
        return false;
    };
    let mut ascii = String::new();
    for c in digits.chars() {
        let digit = DIGIT_ZEROS.iter().find_map(|z| u32::from(c).checked_sub(*z).filter(|d| *d < 10));
        match digit.and_then(|d| char::from_digit(d, 10)) {
            Some(d) => ascii.extend(std::iter::repeat_n(d, c.len_utf16())),
            None if c == ':' => ascii.push(c),
            None => return false,
        }
    }
    let mut parts: Vec<&str> = ascii.split(':').collect();
    if let [all] = parts[..] {
        if all.len() > 6 {
            return false;
        }
        let (hours, rest) = all.split_at(if all.len() <= 2 { all.len() } else { 2 - all.len() % 2 });
        parts = vec![hours];
        parts.extend((0..rest.len()).step_by(2).map(|i| &rest[i..i + 2]));
    }
    let in_range = |i: usize, x: &str| {
        let width = if i == 0 { 1..=2 } else { 2..=2 };
        width.contains(&x.len())
            && x.parse::<u32>().is_ok_and(|n| n <= if i == 0 { 23 } else { 59 })
    };
    parts.len() <= 3 && parts.iter().enumerate().all(|(i, x)| in_range(i, x))
}

/// Структурная проверка тега языка BCP 47 (RFC 5646 §2.1, без реестра подтегов): язык
/// (2–3 буквы или 5–8), необязательные расширенный язык (до трёх `aaa`), письмо (4 буквы), регион
/// (2 буквы или 3 цифры), варианты (5–8 знаков или цифра и 3 знака), расширения (`s-…`, `s` не `x`;
/// подтеги 2–8 знаков) и частное использование `x-…`.
pub fn is_bcp47(tag: &str) -> bool {
    let parts: Vec<&str> = tag.split('-').collect();
    let alpha = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphabetic());
    let digit = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let alnum = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric());
    let first = parts[0];
    let private_only = first.eq_ignore_ascii_case("x");
    if !private_only && !(alpha(first) && matches!(first.len(), 2 | 3 | 5..=8)) {
        return false;
    }
    let mut i = usize::from(!private_only);
    if !private_only && first.len() <= 3 {
        let mut ext = 0;
        while ext < 3 && i < parts.len() && alpha(parts[i]) && parts[i].len() == 3 {
            i += 1;
            ext += 1;
        }
    }
    if i < parts.len() && alpha(parts[i]) && parts[i].len() == 4 {
        i += 1;
    }
    if i < parts.len()
        && ((alpha(parts[i]) && parts[i].len() == 2) || (digit(parts[i]) && parts[i].len() == 3))
    {
        i += 1;
    }
    while i < parts.len()
        && alnum(parts[i])
        && (matches!(parts[i].len(), 5..=8)
            || (parts[i].len() == 4 && parts[i].as_bytes()[0].is_ascii_digit()))
    {
        i += 1;
    }
    while i < parts.len()
        && parts[i].len() == 1
        && alnum(parts[i])
        && !parts[i].eq_ignore_ascii_case("x")
    {
        i += 1;
        let start = i;
        while i < parts.len() && alnum(parts[i]) && (2..=8).contains(&parts[i].len()) {
            i += 1;
        }
        if i == start {
            return false;
        }
    }
    if i < parts.len() && parts[i].eq_ignore_ascii_case("x") {
        i += 1;
        let start = i;
        while i < parts.len() && alnum(parts[i]) && parts[i].len() <= 8 {
            i += 1;
        }
        if i == start {
            return false;
        }
    }
    i == parts.len()
}

/// `locale.languages` не пуст, каждый элемент — тег BCP 47.
fn languages_syntax(p: &Profile) -> Result<(), String> {
    let langs = &p.locale.languages;
    if langs.is_empty() {
        return Err("locale.languages is empty".into());
    }
    match langs.iter().enumerate().find(|(_, l)| !is_bcp47(l)) {
        None => Ok(()),
        Some((i, l)) => Err(format!(
            "locale.languages[{i}] `{l}` is not a BCP 47 language tag (for example `ru-RU`)"
        )),
    }
}

/// `locale.languages` — корректные теги BCP 47, без повторов.
pub fn languages_bcp47(p: &Profile) -> Result<(), String> {
    languages_syntax(p)?;
    let langs = &p.locale.languages;
    for (i, l) in langs.iter().enumerate() {
        if langs[..i].contains(l) {
            return Err(format!("locale.languages[{i}] `{l}` is repeated"));
        }
    }
    Ok(())
}

/// `locale.ui` становится языком ICU по умолчанию: любой тег BCP 47.
fn locale_ui_syntax(p: &Profile) -> Result<(), String> {
    match is_bcp47(&p.locale.ui) {
        true => Ok(()),
        false => Err(format!("locale.ui `{}` is not a BCP 47 language tag (for example `ru`)", p.locale.ui)),
    }
}

/// UI-локаль Chrome (ADR 117): `locale.ui` ∈ локалям десктопа Chrome 157 (`ui_locale::UI_LOCALES`) и равна
/// результату `l10n_util` для `locale.languages[0]` (`ui_locale::ui_locale`).
pub fn locale_ui(p: &Profile) -> Result<(), String> {
    let ui = &p.locale.ui;
    if !crate::ui_locale::UI_LOCALES.contains(&ui.as_str()) {
        return Err(format!(
            "locale.ui `{ui}` is not in the Chrome 157 desktop locale list (build/config/locales.gni)"
        ));
    }
    let Some(lang0) = p.locale.languages.first() else {
        return Err("locale.languages is empty".into());
    };
    let want = crate::ui_locale::ui_locale(lang0);
    if *ui != want {
        return Err(format!(
            "locale.ui `{ui}` does not match locale.languages[0] `{lang0}`: expected `{want}`"
        ));
    }
    Ok(())
}

/// Архитектура машины в терминах профиля (`std::env::consts::ARCH`).
pub fn host_arch() -> Option<Arch> {
    arch_from_str(std::env::consts::ARCH)
}

pub fn arch_from_str(s: &str) -> Option<Arch> {
    match s {
        "x86_64" => Some(Arch::X86_64),
        "aarch64" | "arm64" => Some(Arch::Aarch64),
        _ => None,
    }
}

/// Биты NaN, которые процесс даёт страницам, — факт для правила 5 (ADR 146). Устанавливает его
/// вызывающий: крейт профиля о режиме FPU не знает.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostNan<'a> {
    /// Биты архитектуры машины (или вызывающий ничего не установил).
    Native,
    /// Машина aarch64, процесс исполняет страницы с NaN x86.
    X86,
    /// Машина aarch64, NaN x86 недостижимы: причина для сообщения.
    X86Unavailable(&'a str),
}

/// Правило 5: архитектура профиля равна архитектуре машины; `allow_mismatch` — явный флаг отключения.
pub fn check_host_arch(p: &Profile, host: Arch, allow_mismatch: bool) -> Result<(), String> {
    check_host_nan(p, host, allow_mismatch, HostNan::Native)
}

/// Правило 5 с фактом о битах NaN: профиль x86-64 на машине aarch64 проходит без флага, только если
/// процесс даёт NaN x86. Остальные несовпадения снимает только флаг.
pub fn check_host_nan(p: &Profile, host: Arch, allow_mismatch: bool, nan: HostNan<'_>) -> Result<(), String> {
    let arch = p.meta.os.arch;
    if arch == host || allow_mismatch {
        return Ok(());
    }
    let x86_on_arm = arch == Arch::X86_64 && host == Arch::Aarch64;
    let why = match nan {
        HostNan::X86 if x86_on_arm => return Ok(()),
        HostNan::X86Unavailable(why) if x86_on_arm => format!("; x86 NaN mode is unavailable: {why}"),
        _ => String::new(),
    };
    Err(format!(
        "profile architecture {arch:?} differs from the host architecture {host:?} (changes NaN bits{why}); only an explicit flag lifts this"
    ))
}

/// Номер сборки Windows из `meta.os.version` (`10.0.<сборка>.<ревизия>`).
fn windows_build(p: &Profile) -> Option<u32> {
    p.meta.os.version.split('.').nth(2)?.parse().ok()
}

/// `a.b.c` из трёх десятичных чисел.
fn triplet(s: &str) -> Option<[u32; 3]> {
    let mut it = s.split('.');
    let t = [
        it.next()?.parse().ok()?,
        it.next()?.parse().ok()?,
        it.next()?.parse().ok()?,
    ];
    it.next().is_none().then_some(t)
}

/// Первая Windows 11 — сборка 22000 (21H2); у неё `UniversalApiContract` не ниже 13.
const WINDOWS_11_BUILD: u32 = 22000;

/// `Sec-CH-UA-Platform-Version` ↔ версия ОС. Windows: `HIWORD.LOWORD.0` реестра `UniversalApiContract`,
/// мажор 1…19 (`components/embedder_support/user_agent_utils.cc:76,109-149`; при отсутствии ключа Chrome отдаёт
/// 19.0.0, до RS5 — 1…6); сборка ≥ 22000 (Windows 11) даёт мажор ≥ 13, ниже — не больше 10 (эталон: сборка
/// 26200 → 19.0.0).
/// Linux — в `ua-ch-os` (всегда пусто). `model` у десктопного Chrome всегда пуст.
pub fn platform_version_os(p: &Profile) -> Result<(), String> {
    let ch = &p.net.client_hints;
    if !ch.model.is_empty() {
        return Err(format!(
            "net.client_hints.model `{}` is not empty: it is empty in desktop Chrome",
            ch.model
        ));
    }
    match p.meta.os.family {
        OsFamily::Linux => Ok(()),
        OsFamily::Windows => {
            let v = triplet(&ch.platform_version)
                .filter(|t| t[2] == 0)
                .ok_or_else(|| {
                    format!(
                        "net.client_hints.platform_version `{}` is not of the form N.M.0 (UniversalApiContract Windows)",
                        ch.platform_version
                    )
                })?;
            if !(1..=19).contains(&v[0]) {
                return Err(format!(
                    "net.client_hints.platform_version `{}`: major {} is outside 1…19 (Chrome 157)",
                    ch.platform_version, v[0]
                ));
            }
            if let Some(build) = windows_build(p) {
                let win11 = build >= WINDOWS_11_BUILD;
                if win11 && v[0] < 13 {
                    return Err(format!(
                        "net.client_hints.platform_version `{}` (major < 13) on Windows 11: build {build} ≥ {WINDOWS_11_BUILD}",
                        ch.platform_version
                    ));
                }
                if !win11 && v[0] > 10 {
                    return Err(format!(
                        "net.client_hints.platform_version `{}` (major > 10) on Windows 10: build {build} < {WINDOWS_11_BUILD}",
                        ch.platform_version
                    ));
                }
            }
            Ok(())
        }
    }
}

/// Windows 11 ставит «Segoe Fluent Icons» (сборка ≥ 22000), Windows 10 — нет (там «Segoe MDL2 Assets»).
/// Единственный маркер: эталон снят на Windows 11 (сборка 26200), состав шрифтов Windows 10 не снимался,
/// поэтому других различий версий правило не требует.
pub fn fonts_windows_version(p: &Profile) -> Result<(), String> {
    if p.meta.os.family != OsFamily::Windows {
        return Ok(());
    }
    let Some(build) = windows_build(p) else {
        return Ok(());
    };
    let has = p.fonts.families.iter().any(|f| f == "Segoe Fluent Icons");
    let win11 = build >= WINDOWS_11_BUILD;
    if win11 && !has {
        return Err(format!(
            "Windows 11 (build {build}): fonts.families lacks `Segoe Fluent Icons`"
        ));
    }
    if !win11 && has {
        return Err(format!(
            "Windows 10 (build {build}): `Segoe Fluent Icons` in fonts.families exists only on Windows 11"
        ));
    }
    Ok(())
}

/// Нижняя граница размера основного монитора в CSS-пикселях: VGA 640×480 при масштабе 200 %.
const PRIMARY_MIN: (i64, i64) = (320, 240);

/// Панель задач Windows: у профиля она не на автоскрытии (эталон — 48 DIP), поэтому рабочая область
/// меньше экрана хотя бы по одной оси и помещается в него (`Screen::availWidth/availHeight/availLeft/availTop`
/// — рабочая область монитора, `core/frame/screen.cc`; на Linux панели бывают разными,
/// эталон Linux — слепок без рабочей области, правило только для Windows).
/// `availLeft`/`availTop` — координаты общего стола: начало у основного монитора, у второго они любые, слева и сверху —
/// меньше нуля. Начала экрана в профиле нет, поэтому рабочая область обязана лежать либо в экране с началом (0, 0),
/// либо в экране, который не накрывает основной монитор.
pub fn screen_taskbar(p: &Profile) -> Result<(), String> {
    if p.meta.os.family != OsFamily::Windows {
        return Ok(());
    }
    let s = &p.screen;
    if s.avail_width >= s.width && s.avail_height >= s.height {
        return Err(format!(
            "screen.avail_* = {}×{} equal screen.* = {}×{}: on Windows the taskbar reduces the work area",
            s.avail_width, s.avail_height, s.width, s.height
        ));
    }
    if s.avail_width > s.width || s.avail_height > s.height {
        return Err(format!(
            "screen.avail_* = {}×{}: the work area is larger than the screen {}×{}",
            s.avail_width, s.avail_height, s.width, s.height
        ));
    }
    let (left, top) = (i64::from(s.avail_left), i64::from(s.avail_top));
    let (right, bottom) = (left + i64::from(s.avail_width), top + i64::from(s.avail_height));
    let primary = left >= 0 && top >= 0 && right <= i64::from(s.width) && bottom <= i64::from(s.height);
    let secondary = right <= 0 || bottom <= 0 || left >= PRIMARY_MIN.0 || top >= PRIMARY_MIN.1;
    if !primary && !secondary {
        return Err(format!(
            "screen.avail_left = {left}, avail_top = {top}: the work area {left}..{right} × {top}..{bottom} is neither inside a primary screen {}×{} at 0, 0 nor beside one",
            s.width, s.height
        ));
    }
    Ok(())
}

/// `navigator.connection.effectiveType` ↔ HTTP RTT. Сопоставление из Blink
/// (`third_party/blink/renderer/platform/network/network_state_notifier.cc:226-247`), пороги RTT —
/// `net/nqe/network_quality_estimator_params.cc:309-380`:
/// RTT ≥ 2010 мс — slow-2g, ≥ 1420 — 2g, ≥ 272 — 3g, иначе 4g. У живого десктопа RTT > 0.
pub fn connection_ect(p: &Profile) -> Result<(), String> {
    use crate::types::EffectiveType;
    let c = &p.connection;
    if c.rtt_raw_ms == 0 {
        return Err("connection.rtt_raw_ms = 0: on desktop the RTT estimate is always positive".into());
    }
    let want = match c.rtt_raw_ms {
        2010.. => EffectiveType::Slow2g,
        1420.. => EffectiveType::G2,
        272.. => EffectiveType::G3,
        _ => EffectiveType::G4,
    };
    if c.effective_type != want {
        return Err(format!(
            "connection.effective_type = {:?} at rtt_raw_ms = {}: by the NQE thresholds expected {want:?}",
            c.effective_type, c.rtt_raw_ms
        ));
    }
    Ok(())
}

/// Окно браузера: размеры положительны и внешняя высота больше внутренней (полоса вкладок и адресная
/// строка; `outer == inner` — признак окна без интерфейса). Равенство окна экрану допустимо
/// (развёрнутое окно), поэтому его не запрещаем; предел «не больше экрана» — в `window-screen`.
pub fn window_chrome(p: &Profile) -> Result<(), String> {
    let w = &p.screen.window;
    for (n, v) in [
        ("outer_width", w.outer_width),
        ("outer_height", w.outer_height),
        ("inner_width", w.inner_width),
        ("inner_height", w.inner_height),
    ] {
        if v == 0 {
            return Err(format!("screen.window.{n} = 0"));
        }
    }
    if w.outer_height <= w.inner_height {
        return Err(format!(
            "screen.window.outer_height = {} is not greater than inner_height = {}: the Chrome window has a tab strip",
            w.outer_height, w.inner_height
        ));
    }
    Ok(())
}

/// `screen.orientation` ↔ размеры экрана и угол. Перенос `ScreenOrientationController::ComputeOrientation`
/// (`third_party/blink/renderer/modules/screen_orientation/screen_orientation_controller.cc:71-108`):
/// высокий экран при повороте на 0/180 — портретный, при 90/270 — наоборот; угол ∈ {0, 90, 180, 270}.
pub fn orientation(p: &Profile) -> Result<(), String> {
    use crate::types::OrientationType::*;
    let s = &p.screen;
    let angle = s.orientation.angle;
    if ![0, 90, 180, 270].contains(&angle) {
        return Err(format!(
            "screen.orientation.angle = {angle} is not in {{0, 90, 180, 270}}"
        ));
    }
    let tall = if !angle.is_multiple_of(180) {
        s.height < s.width
    } else {
        s.height > s.width
    };
    let want = match (angle, tall) {
        (0, true) | (270, false) => PortraitPrimary,
        (0, false) | (90, true) => LandscapePrimary,
        (90, false) | (180, true) => PortraitSecondary,
        _ => LandscapeSecondary,
    };
    if s.orientation.kind != want {
        return Err(format!(
            "screen.orientation = {:?}/{angle} at screen {}×{}: Blink gives {want:?}",
            s.orientation.kind, s.width, s.height
        ));
    }
    Ok(())
}

/// Сенсорный ввод и указатели. Без касаний (`max_touch_points == 0`) нет грубого указателя; медиа-запросы
/// `pointer`/`hover` описывают основное устройство, `any-*` — все: основное не может быть, когда их
/// нет вовсе, а без указателя нет наведения (Media Queries 4, `pointer`, `hover`, `any-pointer`).
pub fn touch_pointer(p: &Profile) -> Result<(), String> {
    use crate::types::{HoverKind, PointerKind};
    let (i, touch) = (&p.input, p.navigator.max_touch_points);
    if touch == 0 && (i.pointer == PointerKind::Coarse || i.any_pointer == PointerKind::Coarse) {
        return Err("input.pointer/any_pointer = coarse with navigator.max_touch_points = 0".into());
    }
    // Сенсорное устройство — всегда указатель (`GetAvailablePointerTypes`, `ui/base/pointer/pointer_device_win.cc`);
    // касания при `fine` законны: ноутбук с мышью и сенсорным экраном, `any_pointer` хранит одно значение.
    if touch > 0 && i.any_pointer == PointerKind::None {
        return Err(format!(
            "navigator.max_touch_points = {touch} with input.any_pointer = none: a touch device is a pointer, expected coarse or fine"
        ));
    }
    if i.pointer == PointerKind::None && i.hover != HoverKind::None {
        return Err("input.pointer = none, but input.hover is not none".into());
    }
    if i.any_pointer == PointerKind::None && i.any_hover != HoverKind::None {
        return Err("input.any_pointer = none, but input.any_hover is not none".into());
    }
    if i.pointer != PointerKind::None && i.any_pointer == PointerKind::None {
        return Err("input.pointer is set while input.any_pointer = none".into());
    }
    if i.hover != HoverKind::None && i.any_hover == HoverKind::None {
        return Err("input.hover is set while input.any_hover = none".into());
    }
    Ok(())
}

/// `navigator.plugins`/`mimeTypes` ↔ `pdfViewerEnabled`. Перенос `DOMPluginArray`
/// (`third_party/blink/renderer/modules/plugins/dom_plugin_array.cc:36-68,138-148`): при доступном PDF-просмотрщике
/// список жёстко задан — пять плагинов с `internal-pdf-viewer` и описанием «Portable Document Format», у каждого
/// MIME `application/pdf` и `text/pdf` (суффикс `pdf`); `mimeTypes` — типы первого плагина. Без просмотрщика пусто.
pub fn navigator_pdf(p: &Profile) -> Result<(), String> {
    const NAMES: [&str; 5] = [
        "PDF Viewer",
        "Chrome PDF Viewer",
        "Chromium PDF Viewer",
        "Microsoft Edge PDF Viewer",
        "WebKit built-in PDF",
    ];
    const MIMES: [&str; 2] = ["application/pdf", "text/pdf"];
    const DESC: &str = "Portable Document Format";
    let n = &p.navigator;
    if !n.pdf_viewer_enabled {
        if !n.plugins.is_empty() || !n.mime_types.is_empty() {
            return Err("navigator.pdf_viewer_enabled = false, but plugins/mime_types are not empty".into());
        }
        return Ok(());
    }
    let names: Vec<&str> = n.plugins.iter().map(|x| x.name.as_str()).collect();
    if names != NAMES {
        return Err(format!(
            "navigator.plugins {names:?} is not equal to the Blink list {NAMES:?}"
        ));
    }
    if let Some(x) = n
        .plugins
        .iter()
        .find(|x| x.filename != "internal-pdf-viewer" || x.description != DESC)
    {
        return Err(format!(
            "navigator.plugins `{}`: filename `{}` / description `{}` is not internal-pdf-viewer / {DESC}",
            x.name, x.filename, x.description
        ));
    }
    let types: Vec<&str> = n.mime_types.iter().map(|x| x.kind.as_str()).collect();
    if types != MIMES {
        return Err(format!(
            "navigator.mime_types {types:?} is not equal to {MIMES:?}"
        ));
    }
    if let Some(x) = n
        .mime_types
        .iter()
        .find(|x| x.suffixes != "pdf" || x.description != DESC)
    {
        return Err(format!(
            "navigator.mime_types `{}`: suffixes `{}` / description `{}` is not pdf / {DESC}",
            x.kind, x.suffixes, x.description
        ));
    }
    Ok(())
}

/// Черновик (`meta.source = draft`) неполон по определению: его списки не сняты, и правила полноты их не судят.
fn is_draft(p: &Profile) -> bool {
    p.meta.source == Source::Draft
}

/// Шрифты по умолчанию — из `fonts.families` (или локализованное имя, как в `fonts-fallback`): иначе страница видит
/// имя шрифта, которого у профиля нет. `standard_setting` — настройка, а не найденный шрифт: на Linux она называет
/// Times New Roman, которого в системе нет (эталон linux-x64), поэтому проверяется только на Windows.
pub fn fonts_defaults(p: &Profile) -> Result<(), String> {
    if is_draft(p) {
        return Ok(());
    }
    let d = &p.fonts.defaults;
    let setting = d.standard_setting.as_ref().filter(|_| p.meta.os.family == OsFamily::Windows);
    let named = [
        ("standard", Some(&d.standard)),
        ("standard_setting", setting),
        ("serif", Some(&d.serif)),
        ("sans_serif", Some(&d.sans_serif)),
        ("monospace", Some(&d.monospace)),
        ("cursive", Some(&d.cursive)),
        ("fantasy", Some(&d.fantasy)),
    ];
    for (field, name) in named {
        if let Some(n) = name
            && !p.fonts.families.contains(n)
            && !localized_ok(p, n)
        {
            return Err(format!("fonts.defaults.{field} = `{n}`: expected a family from fonts.families"));
        }
    }
    Ok(())
}

/// Глубины `screen.colorDepth`, которые бывают у браузера: список WPT `cssom-view-window-screen-interface.html:24`
/// без 0 — вместо него Blink отдаёт 24 (`Screen::colorDepth`, `core/frame/screen.cc`).
const COLOR_DEPTHS: &[u32] = &[16, 24, 30, 32];

/// Глубина цвета — из известного набора. Связь с `dynamic_range` и `color_gamut` не проверяется: в Blink это три
/// независимых поля `ScreenInfo` (`depth`, `SupportsHDR`, `GetPrimaries`), а кто их согласует на Windows
/// (`ui/display`), в refs не загружено.
pub fn color_depth(p: &Profile) -> Result<(), String> {
    let d = p.screen.color_depth;
    if !COLOR_DEPTHS.contains(&d) {
        return Err(format!("screen.color_depth = {d}: expected one of {COLOR_DEPTHS:?}"));
    }
    Ok(())
}

/// Пределы `media::limits` (`media/base/limits.h:41-43`), вне которых `AudioParameters::IsValid` ложно.
const AUDIO_SAMPLE_RATE: std::ops::RangeInclusive<u32> = 3_000..=768_000;
const AUDIO_CHANNELS: std::ops::RangeInclusive<u32> = 1..=32;

/// Частота и каналы аудиовыхода в пределах Chromium.
fn audio_ranges(p: &Profile) -> Result<(), String> {
    let a = &p.audio;
    if !AUDIO_SAMPLE_RATE.contains(&a.sample_rate) {
        return Err(format!("audio.sample_rate = {}: expected 3000 to 768000 Hz", a.sample_rate));
    }
    for (field, n) in [("max_channel_count", a.max_channel_count), ("channel_count", a.channel_count)] {
        if !AUDIO_CHANNELS.contains(&n) {
            return Err(format!("audio.{field} = {n}: expected 1 to 32"));
        }
    }
    Ok(())
}

/// Аудиовыход: частота и каналы в пределах Chromium, каналов назначения не больше максимума устройства
/// (`AudioDestinationNode`: больше `maxChannelCount` — `IndexSizeError`).
pub fn audio_limits(p: &Profile) -> Result<(), String> {
    audio_ranges(p)?;
    let a = &p.audio;
    if a.channel_count > a.max_channel_count {
        return Err(format!(
            "audio.channel_count = {}: expected at most audio.max_channel_count = {}",
            a.channel_count, a.max_channel_count
        ));
    }
    Ok(())
}

/// Предел кучи V8 ↔ память: где она его определяет, — ровно он, иначе не больше наибольшего
/// (`derive::js_heap_size_limit`). `performance.memory` отдаёт его точно в процессе, закреплённом за сайтом
/// (`core/timing/window_performance.cc`), а на настольных Chrome таков каждый сайт
/// (`ContentBrowserClient::ShouldEnableStrictSiteIsolation`).
pub fn heap_limit(p: &Profile) -> Result<(), String> {
    let (memory, max) = (p.navigator.device_memory, derive::MAX_JS_HEAP_SIZE_LIMIT);
    let Some(got) = p.navigator.js_heap_size_limit else {
        return Ok(());
    };
    match derive::js_heap_size_limit(memory) {
        Some(want) if got != want => Err(format!(
            "navigator.js_heap_size_limit = {got}: expected {want} with navigator.device_memory = {memory}"
        )),
        None if got > max => Err(format!("navigator.js_heap_size_limit = {got}: V8 allows at most {max}")),
        _ => Ok(()),
    }
}

/// Занято не больше квоты.
pub fn storage_usage(p: &Profile) -> Result<(), String> {
    let s = &p.storage;
    if s.usage_bytes > s.quota_bytes {
        return Err(format!(
            "storage.usage_bytes = {}: expected at most storage.quota_bytes = {}",
            s.usage_bytes, s.quota_bytes
        ));
    }
    Ok(())
}

/// Окно пересекает свой экран: `screen.*` описывает тот монитор, на котором окно. Второй монитор законен — у него
/// свой `avail_left`/`avail_top`. Начало экрана в профиле не хранится, панель может стоять с любой стороны, поэтому
/// экран берётся с запасом на неё; окно, частично вынесенное за край, проходит.
pub fn window_position(p: &Profile) -> Result<(), String> {
    let (s, w) = (&p.screen, &p.screen.window);
    let axes = [
        ("screen_x", w.screen_x, w.outer_width, "avail_left", s.avail_left, s.avail_width, s.width),
        ("screen_y", w.screen_y, w.outer_height, "avail_top", s.avail_top, s.avail_height, s.height),
    ];
    for (field, pos, size, origin, start, avail, full) in axes {
        let (pos, start, full) = (i64::from(pos), i64::from(start), i64::from(full));
        let (min, max) = (start + i64::from(avail) - full, start + full);
        if pos >= max || pos + i64::from(size) <= min {
            return Err(format!(
                "screen.window.{field} = {pos}: the window ({size} px) is outside its screen, which spans {min} to {max} (screen.{origin} = {start})"
            ));
        }
    }
    Ok(())
}

/// Постоянные Chrome: `GetProductSub`, `GetVendor`, `GetVendorSub` (`core/frame/navigator_id.cc:91-104`).
pub fn navigator_constants(p: &Profile) -> Result<(), String> {
    let n = &p.navigator;
    for (field, got, want) in [
        ("product_sub", &n.product_sub, "20030107"),
        ("vendor", &n.vendor, "Google Inc."),
        ("vendor_sub", &n.vendor_sub, ""),
    ] {
        if got != want {
            return Err(format!("navigator.{field} = `{got}`: Chrome always reports `{want}`"));
        }
    }
    Ok(())
}

/// Разрешения, состояние которых обязан знать профиль: имена `PermissionName` Chrome 157, на которые `query` отвечает
/// (эталон windows-x64), и ключи `camera-ptz`, `midi-sysex`. Без записи страница получила бы ошибку, которой у Chrome нет.
pub const PERMISSIONS: &[&str] = &[
    "accelerometer",
    "background-fetch",
    "background-sync",
    "camera",
    "camera-ptz",
    "captured-surface-control",
    "clipboard-read",
    "clipboard-write",
    "display-capture",
    "fullscreen",
    "geolocation",
    "gyroscope",
    "idle-detection",
    "keyboard-lock",
    "local-fonts",
    "local-network",
    "local-network-access",
    "loopback-network",
    "magnetometer",
    "microphone",
    "midi",
    "midi-sysex",
    "notifications",
    "payment-handler",
    "periodic-background-sync",
    "persistent-storage",
    "pointer-lock",
    "screen-wake-lock",
    "storage-access",
    "top-level-storage-access",
    "window-management",
];

/// Список разрешений полон; в ошибке — все недостающие имена.
pub fn permissions_complete(p: &Profile) -> Result<(), String> {
    if is_draft(p) {
        return Ok(());
    }
    let have = &p.features.permissions;
    let missing: Vec<&str> = PERMISSIONS.iter().copied().filter(|n| !have.iter().any(|e| e.name == *n)).collect();
    if !missing.is_empty() {
        return Err(format!(
            "features.permissions has {} of {} states, missing: {}",
            PERMISSIONS.len() - missing.len(),
            PERMISSIONS.len(),
            missing.join(", ")
        ));
    }
    Ok(())
}

/// Пределы `GPUSupportedLimits` вида `unsigned long`: значение обязано помещаться в 32 бита.
const WEBGPU_LIMITS: &[&str] = &[
    "maxTextureDimension1D", "maxTextureDimension2D", "maxTextureDimension3D", "maxTextureArrayLayers",
    "maxBindGroups", "maxBindGroupsPlusVertexBuffers", "maxBindingsPerBindGroup",
    "maxDynamicUniformBuffersPerPipelineLayout", "maxDynamicStorageBuffersPerPipelineLayout",
    "maxSampledTexturesPerShaderStage", "maxSamplersPerShaderStage", "maxStorageBuffersPerShaderStage",
    "maxStorageTexturesPerShaderStage", "maxUniformBuffersPerShaderStage", "minUniformBufferOffsetAlignment",
    "minStorageBufferOffsetAlignment", "maxVertexBuffers", "maxVertexAttributes", "maxVertexBufferArrayStride",
    "maxInterStageShaderVariables", "maxColorAttachments", "maxColorAttachmentBytesPerSample",
    "maxComputeWorkgroupStorageSize", "maxComputeInvocationsPerWorkgroup", "maxComputeWorkgroupSizeX",
    "maxComputeWorkgroupSizeY", "maxComputeWorkgroupSizeZ", "maxComputeWorkgroupsPerDimension", "maxImmediateSize",
    "maxStorageBuffersInFragmentStage", "maxStorageTexturesInFragmentStage", "maxStorageBuffersInVertexStage",
    "maxStorageTexturesInVertexStage",
];
/// Пределы вида `unsigned long long`.
const WEBGPU_LIMITS_64: &[&str] = &["maxUniformBufferBindingSize", "maxStorageBufferBindingSize", "maxBufferSize"];

/// Пределы каждого адаптера WebGPU полны: у `GPUSupportedLimits` нет значения «неизвестно».
fn webgpu_limits(p: &Profile) -> Result<(), String> {
    let Some(a) = p.gpu.webgpu.as_ref().map(|g| &g.adapters) else { return Ok(()) };
    for (name, adapter) in [
        ("default", &a.default),
        ("low_power", &a.low_power),
        ("high_performance", &a.high_performance),
        ("compatibility", &a.compatibility),
        ("fallback", &a.fallback),
    ] {
        let Some(limits) = adapter.as_ref().map(|x| &x.limits) else { continue };
        let field = |k: &str| format!("gpu.webgpu.adapters.{name}.limits.{k}");
        if let Some(k) = WEBGPU_LIMITS.iter().chain(WEBGPU_LIMITS_64).find(|k| !limits.contains_key(**k)) {
            return Err(format!("{} is missing", field(k)));
        }
        if let Some(k) = WEBGPU_LIMITS.iter().find(|k| limits[**k] > u64::from(u32::MAX)) {
            return Err(format!("{} = {}: expected at most {}", field(k), limits[*k], u32::MAX));
        }
    }
    Ok(())
}

/// WebGL, WebGPU и кодеки — те, что каталог знает о модели GPU (`gpu.unmasked_renderer`). Каталог описывает Windows и
/// один мажор Chrome; для других судить не по чему.
/// - `meta.source = generator`: все значения взяты из каталога, поэтому сверяется всё, а модель вне каталога — ошибка.
///   Годится любая версия: старый файл собран старой.
/// - Снятый профиль — сама машина, судит его новейшая версия (в версии 1 у AMD стоят кодеки NVIDIA). Сверяется только
///   подтверждённое съёмом (поля вне [`not_captured`]), модель вне каталога принимается; чего каталог не
///   подтвердил, называет [`gpu_unverified`]. Лишние типы медиа — не ошибка.
pub fn gpu_snapshot(p: &Profile) -> Result<(), String> {
    if !is_draft(p) {
        for (field, empty) in [
            ("codecs", p.media.codecs.is_empty()),
            ("media_source_types", p.media.media_source_types.is_empty()),
        ] {
            if empty {
                return Err(format!("media.{field} is empty: every Chrome plays WebM, expected its list of types"));
            }
        }
    }
    let Some(renderer) = catalog_renderer(p).filter(|_| p.meta.os.family == OsFamily::Windows) else {
        return Ok(());
    };
    let custom = p.meta.gpu_custom.is_some();
    let generated = p.meta.source == Source::Generator;
    let (mut known, mut newest) = (false, None);
    for s in short::model_snapshots(&renderer) {
        let s = s?;
        known = true;
        if derive::chrome_major(&s.profile.meta.chrome_version) != Some(major(p)?) {
            continue;
        }
        let unverified = not_captured(&s);
        let skip = |path: &str| {
            (custom && own_string(path)) || (!generated && unverified.iter().any(|u| covers(u, path)))
        };
        match model_diff(p, &s.profile, generated, &skip)? {
            None => return Ok(()),
            Some(d) => {
                newest.get_or_insert_with(|| format!("{}: {} in catalog {} has {}", d.found, s.model, s.catalog, d.want));
                if !generated {
                    break;
                }
            }
        }
    }
    match newest {
        Some(m) => Err(m),
        None if generated && !known => Err(format!(
            "gpu.unmasked_renderer = `{renderer}`: the model is not in the catalog, expected one of its models in a generated profile (meta.source = generator)"
        )),
        None => Ok(()),
    }
}

/// Пометка для `profile check` (не нарушение): что в снятом профиле Windows каталог не подтверждает. Сгенерированный
/// профиль несёт такой список сам (`meta.generator.unverified`).
pub fn gpu_unverified(p: &Profile) -> Option<String> {
    let renderer = catalog_renderer(p)?;
    if p.meta.os.family != OsFamily::Windows || p.meta.source == Source::Generator {
        return None;
    }
    match short::model_snapshots(&renderer).next() {
        None => Some(format!(
            "GPU `{renderer}` is not in the catalog: WebGL, WebGPU, codecs, cores, memory and screen are not verified against the model"
        )),
        Some(Ok(s)) => {
            let fields = not_captured(&s);
            let fields = (!fields.is_empty()).then(|| format!("the catalog has no capture of {}: these fields are not verified", fields.join(", ")));
            let notes: Vec<String> = fields.into_iter().chain(samples_unverified(p, &s)).collect();
            (!notes.is_empty()).then(|| format!("GPU {}: {}", s.model, notes.join("; ")))
        }
        Some(Err(_)) => None,
    }
}

/// Списки `SAMPLES` снятого профиля, которые [`gpu_snapshot`] не сверяет: они есть только в профиле или только в
/// каталоге. Модель, у которой не снят весь `gpu.webgl2`, уже названа.
fn samples_unverified(p: &Profile, s: &short::ModelSnapshot) -> Option<String> {
    const FIELD: &str = "gpu.webgl2.internalformat_samples";
    if not_captured(s).iter().any(|f| covers(f, FIELD)) {
        return None;
    }
    let has = |p: &Profile| p.gpu.webgl2.as_ref().map(|c| c.internalformat_samples.is_some());
    match (has(p)?, has(&s.profile)?) {
        (false, true) => Some(format!("{FIELD} is missing, catalog {} has it for this model", s.catalog)),
        (true, false) => Some(format!("{FIELD} is not verified, the catalog has no capture of it for this model")),
        _ => None,
    }
}

/// Строка модели, от которой значения карты: у своей карты (`meta.gpu_custom`) — `based_on`, а не строка профиля.
fn catalog_renderer(p: &Profile) -> Option<String> {
    match &p.meta.gpu_custom {
        Some(c) => crate::catalog::gpu_models().iter().find(|m| m.id == c.based_on)?.unmasked_renderer(),
        None => p.gpu.unmasked_renderer.clone(),
    }
}

/// Строка, которую задаёт `gpu.custom`.
fn own_string(path: &str) -> bool {
    let of = |ends: &[&str]| ends.iter().any(|e| path.ends_with(e));
    match path.starts_with("gpu.webgpu.adapters.") {
        true => of(&[".info.vendor", ".info.architecture", ".info.device", ".info.description"]),
        false => of(&[".params.UNMASKED_VENDOR_WEBGL", ".params.UNMASKED_RENDERER_WEBGL"]),
    }
}

/// Поля модели, которых съём не подтвердил. Не снята даже строка рендерера — модель не снимали вовсе: её WebGL, WebGPU
/// и медиа каталог взял с другой карты вендора, хотя в `unverified` они названы не у всех.
pub(crate) fn not_captured(s: &short::ModelSnapshot) -> Vec<&'static str> {
    let mut fields = s.unverified.clone();
    if fields.contains(&"gpu.unmasked_renderer") {
        for f in ["gpu.webgl", "gpu.webgl2", "gpu.webgpu", "media"] {
            if !fields.contains(&f) {
                fields.push(f);
            }
        }
    }
    fields
}

/// Поле `unverified` каталога относится к пути расхождения; адаптеры WebGPU каталог пишет без имени.
fn covers(field: &str, path: &str) -> bool {
    let mut path = path.to_owned();
    for a in ["default", "low_power", "high_performance", "compatibility", "fallback"] {
        path = path.replacen(&format!("gpu.webgpu.adapters.{a}"), "gpu.webgpu.adapters", 1);
    }
    path.strip_prefix(field).is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '[']))
}

/// Расхождение: `found` — «путь = значение профиля», `want` — значение каталога.
struct Difference {
    found: String,
    want: String,
}

/// Первое расхождение разделов, зависящих от модели. Контекст WebGL и WebGPU, которых в профиле нет, не сняты.
fn model_diff(
    p: &Profile,
    model: &Profile,
    extra_types: bool,
    skip: &dyn Fn(&str) -> bool,
) -> Result<Option<Difference>, String> {
    use serde_json::{Value, to_value};
    let sections = |x: &Profile| -> Result<[Value; 5], String> {
        let codecs = x.media.codecs.iter().map(|c| Ok((c.kind.clone(), to_value(c.can_play)?)));
        let codecs = codecs.collect::<Result<serde_json::Map<_, _>, serde_json::Error>>().map_err(|e| e.to_string())?;
        let mse = x.media.media_source_types.iter().map(|t| (t.clone(), Value::Bool(true))).collect();
        let gpu = |v: serde_json::Result<Value>| v.map_err(|e| e.to_string());
        Ok([
            gpu(to_value(&x.gpu.webgl))?,
            gpu(to_value(&x.gpu.webgl2))?,
            gpu(to_value(&x.gpu.webgpu))?,
            Value::Object(codecs),
            Value::Object(mse),
        ])
    };
    let names = ["gpu.webgl", "gpu.webgl2", "gpu.webgpu", "media.codecs", "media.media_source_types"];
    for ((name, mut got), mut want) in names.into_iter().zip(sections(p)?).zip(sections(model)?) {
        if got.is_null() {
            continue;
        }
        if let (false, true, Value::Object(g), Value::Object(w)) = (extra_types, name.starts_with("media."), &mut got, &want) {
            g.retain(|k, _| w.contains_key(k));
        }
        // Списки SAMPLES снимают отдельно: в снятом профиле или у модели каталога их может не быть — сверять не с чем,
        // об этом говорит `samples_unverified`.
        if let (false, "gpu.webgl2", Value::Object(g), Value::Object(w)) = (extra_types, name, &mut got, &mut want) {
            const KEY: &str = "internalformat_samples";
            if !(g.contains_key(KEY) && w.contains_key(KEY)) {
                g.remove(KEY);
                w.remove(KEY);
            }
        }
        if let Some(d) = first_diff(name, Some(&got), Some(&want), skip) {
            return Ok(Some(d));
        }
    }
    Ok(None)
}

/// Первое отличие `got` от `want` с путём до листа; `None` в аргументе — значения нет.
fn first_diff(
    path: &str,
    got: Option<&serde_json::Value>,
    want: Option<&serde_json::Value>,
    skip: &dyn Fn(&str) -> bool,
) -> Option<Difference> {
    use serde_json::Value::{Array, Object};
    if skip(path) {
        return None;
    }
    match (got, want) {
        (Some(g), Some(w)) if same_numbers(g, w) => None,
        (Some(Object(g)), Some(Object(w))) => {
            let added = g.keys().filter(|k| !w.contains_key(*k));
            w.keys().chain(added).find_map(|k| first_diff(&format!("{path}.{k}"), g.get(k), w.get(k), skip))
        }
        (Some(Array(g)), Some(Array(w))) => {
            (0..g.len().max(w.len())).find_map(|i| first_diff(&format!("{path}[{i}]"), g.get(i), w.get(i), skip))
        }
        _ => {
            let show = |v: Option<&serde_json::Value>| {
                let text = v.map_or("nothing".to_owned(), ToString::to_string);
                match text.char_indices().nth(80) {
                    Some((end, _)) => format!("{}...", &text[..end]),
                    None => text,
                }
            };
            Some(Difference { found: format!("{path} = {}", show(got)), want: show(want) })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIN: &str = include_str!("../examples/windows-x64-chrome157.json");

    #[test]
    fn gmt_offsets_are_parsed() {
        for z in ["GMT+5", "GMT+05", "gmt-530", "GMT+0530", "GMT+53059", "GMT+053059", "GMT+5:30", "GMT-05:30:15", "GMT+23:59"] {
            assert!(is_gmt_offset(z), "{z}");
        }
        for z in ["GMT+٥", "GMT-٠٥:٣٠", "GMT+1５", "GMT+𝟏", "GMT+𝟎𝟓", "GMT+𝟎:30"] {
            assert!(is_gmt_offset(z), "{z}");
        }
        for z in ["GMT", "GMT+", "GMT+24", "GMT+5:3", "GMT+5:60", "GMT+1234567", "GMT+05:", "GMT+a", "UTC+5", "+05:00", "GMT+²", "GMT+五", "GMT+𝟑", "GMT+5：30"] {
            assert!(!is_gmt_offset(z), "{z}");
        }
    }

    /// Ошибка формата — ровно значения, с которыми движок не работает; остальное — совет.
    #[test]
    fn format_refuses_only_what_the_engine_cannot_use() {
        let after = |ptr: &str, x: serde_json::Value| {
            let mut v: serde_json::Value = serde_json::from_str(WIN).unwrap();
            *v.pointer_mut(ptr).unwrap() = x;
            let r = crate::check_format(&v.to_string(), None);
            let rules: Vec<String> = r.violations.into_iter().map(|v| v.rule).collect();
            (rules, r.profile.map(|p| crate::lint(&p).len()).unwrap_or_default())
        };
        let cut = |ptr: &str, key: &str| {
            let v: serde_json::Value = serde_json::from_str(WIN).unwrap();
            let mut o = v.pointer(ptr).unwrap().clone();
            o.as_object_mut().unwrap().remove(key).unwrap();
            o
        };
        let with = |ptr: &str, key: &str, x: serde_json::Value| {
            let v: serde_json::Value = serde_json::from_str(WIN).unwrap();
            let mut o = v.pointer(ptr).unwrap().clone();
            o[key] = x;
            o
        };
        let limits = "/gpu/webgpu/adapters/default/limits";
        // 256 OID: 255 по 255 байт (и байт длины у каждого), последний добирает список до `total`.
        let anchors = |total: usize| -> serde_json::Value {
            (0..256).map(|i| format!("{}{}", 1000 + i, ".1".repeat(if i < 255 { 253 } else { total - 255 * 256 - 3 }))).collect()
        };
        assert_eq!(after("/net/trust_anchor_ids", anchors(65533)).0, [""; 0]);
        for (ptr, x, rule) in [
            ("/net/trust_anchor_ids", anchors(65534), "trust-anchor-ids"),
            ("/meta/chrome_version", "4294967296.0.0.0".into(), "chrome-version"),
            ("/meta/chrome_version", "158.0.0.0".into(), "tls-http2-version"),
            ("/net/user_agent", "a\nb".into(), "header-chars"),
            ("/net/user_agent", "Any/1.0 é".into(), "header-chars"),
            ("/net/user_agent", "".into(), "schema"),
            ("/net/user_agent", " Any/1.0".into(), "header-chars"),
            ("/net/user_agent", "Any/1.0\t".into(), "header-chars"),
            ("/net/accept_language", "dé".into(), "header-chars"),
            ("/net/client_hints/model", "Модель".into(), "header-chars"),
            ("/net/client_hints", with("/net/client_hints", "brands", serde_json::json!([{ "brand": "a\nb", "version": "1" }])), "header-chars"),
            ("/net/client_hints", with("/net/client_hints", "full_version_list", serde_json::json!([{ "brand": "a", "version": "Ж" }])), "header-chars"),
            ("/net/client_hints", with("/net/client_hints", "full_version", "1\r".into()), "header-chars"),
            ("/net/client_hints", with("/net/client_hints", "brands", serde_json::json!([{ "brand": "a" }])), "schema"),
            ("/net/trust_anchor_ids", serde_json::json!(["1.x"]), "schema"),
            ("/net/trust_anchor_ids", serde_json::json!(["1.18446744073709551616"]), "trust-anchor-ids"),
            ("/net/trust_anchor_ids", serde_json::json!(["1.".repeat(255) + "1"]), "trust-anchor-ids"),
            ("/gpu/webgpu/preferred_canvas_format", "bgra8".into(), "schema"),
            ("/navigator/hardware_concurrency", 257.into(), "closed-sets"),
            ("/screen/refresh_rate", 1e-300.into(), "screen-refresh-rate"),
            ("/screen/refresh_rate", 1e12.into(), "screen-refresh-rate"),
            ("/locale/timezone", "Mars/Olympus".into(), "timezone-iana"),
            ("/locale/languages", serde_json::json!(["ru_RU"]), "languages-bcp47"),
            ("/locale/ui", "ru_RU".into(), "locale-ui"),
            ("/audio/sample_rate", 1.into(), "audio-limits"),
            ("/features/permissions", serde_json::json!([]), "permissions-complete"),
            (limits, cut(limits, "maxBufferSize"), "webgpu-limits"),
            ("/gpu/webgpu/adapters/default/limits/maxBindGroups", 4294967296_u64.into(), "webgpu-limits"),
        ] {
            assert!(after(ptr, x.clone()).0.iter().any(|r| r == rule), "{ptr} = {x}: {:?}", after(ptr, x.clone()).0);
        }
        for (ptr, x) in [
            ("/net/user_agent", serde_json::json!("Any/1.0")),
            ("/net/client_hints/model", "é".into()),
            ("/net/client_hints/architecture", "".into()),
            ("/net/client_hints/bitness", "".into()),
            ("/net/client_hints/platform", "".into()),
            ("/net/client_hints", with("/net/client_hints", "brands", serde_json::json!([]))),
            ("/net/client_hints", with("/net/client_hints", "brands", serde_json::json!([{ "brand": "A\"\\B", "version": "" }]))),
            ("/net/client_hints", with("/net/client_hints", "full_version", "9".into())),
            ("/net/client_hints", with("/net/client_hints", "sent", false.into())),
            ("/navigator/vendor", "".into()),
            ("/navigator", with("/navigator", "platform", "MacIntel".into())),
            ("/navigator", with("/navigator", "app_version", "".into())),
            ("/navigator/device_memory", 3.into()),
            ("/navigator/hardware_concurrency", 200.into()),
            ("/screen/refresh_rate", serde_json::Value::Null),
            ("/locale/timezone", "GMT+05:00".into()),
            ("/locale/ui", "de".into()),
            ("/locale/languages", serde_json::json!(["de", "de"])),
            ("/fonts/families", serde_json::json!(["Menlo"])),
            ("/input/keyboard_layout", "xx".into()),
        ] {
            let (format, notes) = after(ptr, x.clone());
            assert!(format.is_empty() && notes > 0, "{ptr} = {x}: {format:?}, советов {notes}");
        }
    }

    #[test]
    fn bcp47_accepts_chrome_language_tags() {
        for t in [
            "en",
            "en-US",
            "ru-RU",
            "zh-Hans-CN",
            "es-419",
            "de-DE-1996",
            "sr-Latn-RS",
            "en-u-ca-gregory",
            "x-private",
            "yue-HK",
        ] {
            assert!(is_bcp47(t), "{t}");
        }
    }

    #[test]
    fn bcp47_rejects_malformed_tags() {
        for t in [
            "", "e", "ru_RU", "en-", "-en", "en--US", "e1", "en-US-", "en-u", "en-x", "123",
            "en-USAA-",
        ] {
            assert!(!is_bcp47(t), "{t}");
        }
    }
}
