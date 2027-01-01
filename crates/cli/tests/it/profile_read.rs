//! «Записал в профиль — страница прочитала». Строка таблицы — поле, два значения и чтение: в копию эталонного
//! профиля значение пишет `untra profile set`, страницу с loopback-сервера открывает `untra run`, поле читает её сценарий
//! и отправляет серверу; заголовки — какими их получил сервер. Меняется одно поле за раз (`with` — раздел, без которого
//! поля нет). Поле засчитано, только если верно прочитаны оба значения и все чтения строки.
//!
//! Ожидания — поведение Chrome 157, а не ответ движка. Несовпавшее в счёт не идёт; таблица краснеет от расхождения, которого
//! нет в [`FINDINGS`], а исправленное засчитывает сама. В знаменателе остаются и другие поля: `x-engine: no` — списком «не
//! читается», `partly` — «читается частично» (в счёт не идёт и при верной строке), без строки — «не проверено».
//! Отчёт: `cargo test -p untra-cli --test it profile_read -- --nocapture`.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use untra_profile::fields::{Field, Site, fields};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

/// Известные расхождения: поле и причина. Что прочитано на самом деле, печатает прогон.
const FINDINGS: &[(&str, &str)] = &[
    ("media.media_source_types", "список только добавляет типы: убранный из него `isTypeSupported` принимает и дальше (`codecs::media_source_type`)"),
];

/// Подсказки, которые сервер просит у страницы.
const ACCEPT_CH: &str = "sec-ch-ua-arch, sec-ch-ua-bitness, sec-ch-ua-model, sec-ch-ua-platform-version, sec-ch-ua-wow64, \
     sec-ch-ua-full-version, sec-ch-ua-full-version-list, device-memory, rtt, downlink, ect";

/// Сокращения выражений таблицы.
const HELPERS: &str = "\
const M = (name, ...values) => values.filter(v => matchMedia(`(${name}: ${v})`).matches);\
const S = (css, prop, tag = 'div') => { const e = document.createElement(tag); e.style.cssText = css; document.body.append(e);\
  const v = getComputedStyle(e)[prop]; e.remove(); return v; };\
const H = async name => (await navigator.userAgentData.getHighEntropyValues([name]))[name];\
const A = async options => { const a = await navigator.gpu.requestAdapter(options); return a && [a.info.vendor, a.info.architecture]; };\
const W = (family, size = 40, text = 'mmmiiiWWW') => { const e = document.createElement('span'); e.textContent = text;\
  e.style.cssText = `position: absolute; font-size: ${size}px; font-family: ${family}`; document.body.append(e);\
  const w = e.getBoundingClientRect().width; e.remove(); return w; };\
const G = (kind = 'webgl') => document.createElement('canvas').getContext(kind);\
const F = family => ['Arial', 'Courier New', 'Georgia', 'Impact', 'Times New Roman', 'Verdana'].filter(f => W(f) === W(family));\
const P = () => { const c = document.createElement('canvas').getContext('2d', {alpha: false}); c.fillStyle = '#fff'; c.fillRect(0, 0, 300, 150);\
  c.fillStyle = '#000'; c.font = '17px Arial'; c.fillText('Sample & 8', 5, 30); const d = c.getImageData(0, 0, 300, 150).data; let k = 'none';\
  for (let i = 0; i < d.length; i += 4) { if (d[i] !== d[i + 1] || d[i] !== d[i + 2]) return 'subpixel'; if (d[i] % 255) k = 'grayscale'; } return k; };\
const R = () => new Promise(done => { const t = []; requestAnimationFrame(function f(now) { t.push(now);\
  if (t.length < 20) requestAnimationFrame(f); else done(Math.round(Math.min(...t.slice(1).map((x, i) => x - t[i])))); }); });";

struct Row {
    field: &'static str,
    set: [Value; 2],
    /// Выражение страницы и что она должна прочитать.
    js: &'static str,
    want: [Value; 2],
    /// Заголовок запроса и его значения; `~` в начале — часть значения.
    header: Option<(&'static str, [&'static str; 2])>,
    with: Vec<(&'static str, Value)>,
}

/// Страница читает записанное как есть.
fn row(field: &'static str, a: impl Into<Value>, b: impl Into<Value>, js: &'static str) -> Row {
    let set = [a.into(), b.into()];
    Row { field, want: set.clone(), set, js, header: None, with: Vec::new() }
}

impl Row {
    fn want(mut self, a: impl Into<Value>, b: impl Into<Value>) -> Row {
        self.want = [a.into(), b.into()];
        self
    }
    fn header(mut self, name: &'static str, a: &'static str, b: &'static str) -> Row {
        self.header = Some((name, [a, b]));
        self
    }
    fn with(mut self, field: &'static str, v: Value) -> Row {
        self.with.push((field, v));
        self
    }
}

fn table(base: &Value) -> Vec<Row> {
    let brands = |brand: &str, version: &str| json!([{ "brand": brand, "version": version }]);
    let mut t = vec![
        row("navigator.cookie_enabled", false, true, "navigator.cookieEnabled"),
        row("navigator.device_memory", 8, 16, "navigator.deviceMemory").header("device-memory", "8", "16"),
        row("navigator.do_not_track", "1", "0", "navigator.doNotTrack").header("dnt", "1", "0"),
        row("navigator.global_privacy_control", true, false, "'globalPrivacyControl' in navigator").header("sec-gpc", "1", ""),
        row("navigator.hardware_concurrency", 4, 20, "navigator.hardwareConcurrency"),
        row("navigator.max_touch_points", 5, 10, "navigator.maxTouchPoints"),
        row("navigator.pdf_viewer_enabled", false, true, "navigator.pdfViewerEnabled"),
        row("navigator.platform", "MacIntel", "Linux armv81", "navigator.platform"),
        row("navigator.app_version", "5.0 (One)", "5.0 (Two)", "navigator.appVersion"),
        row("navigator.product_sub", "20100101", "20200202", "navigator.productSub"),
        row("navigator.vendor", "Acme Inc.", "Other Ltd.", "navigator.vendor"),
        row("navigator.vendor_sub", "7.1", "8.2", "navigator.vendorSub"),
        row("navigator.webdriver", true, false, "navigator.webdriver"),
        row(
            "navigator.plugins",
            json!([{"name": "One", "filename": "one.dll", "description": "First"}]),
            json!([{"name": "Two", "filename": "two.dll", "description": "Second"}, {"name": "Three", "filename": "three.dll", "description": ""}]),
            "[...navigator.plugins].map(p => ({name: p.name, filename: p.filename, description: p.description}))",
        ),
        row(
            "navigator.mime_types",
            json!([{"type": "application/x-one", "suffixes": "one", "description": "First"}]),
            json!([{"type": "application/x-two", "suffixes": "two,tw", "description": "Second"}, {"type": "text/x-three", "suffixes": "", "description": ""}]),
            "[...navigator.mimeTypes].map(m => ({type: m.type, suffixes: m.suffixes, description: m.description}))",
        ),
        row("screen.width", 2560, 1366, "screen.width"),
        row("screen.height", 1440, 768, "screen.height"),
        row("screen.avail_width", 1800, 1700, "screen.availWidth"),
        row("screen.avail_height", 1000, 900, "screen.availHeight"),
        row("screen.avail_left", 60, -1920, "screen.availLeft"),
        row("screen.avail_top", 25, -300, "screen.availTop"),
        row("screen.color_depth", 30, 48, "screen.colorDepth"),
        row("screen.device_pixel_ratio", 1.25, 2, "devicePixelRatio"),
        row("screen.orientation.angle", 90, 180, "screen.orientation.angle"),
        row("screen.orientation.type", "portrait-primary", "landscape-secondary", "screen.orientation.type"),
        row("screen.scrollbar_thickness", 0, 21, "(document.documentElement.style.overflowY = 'scroll', innerWidth - document.documentElement.clientWidth)"),
        row("screen.window.inner_width", 1111, 777, "innerWidth"),
        row("screen.window.inner_height", 666, 555, "innerHeight"),
        row("screen.window.outer_width", 1234, 987, "outerWidth"),
        row("screen.window.outer_height", 999, 888, "outerHeight"),
        row("screen.window.screen_x", 33, -44, "screenX"),
        row("screen.window.screen_y", 55, -66, "screenY"),
        row("locale.languages", json!(["de-DE", "de"]), json!(["fr-FR", "fr", "en"]), "navigator.language === navigator.languages[0] && navigator.languages"),
        row("locale.ui", "de", "fr", "Intl.DateTimeFormat().resolvedOptions().locale"),
        // Токио — UTC+9, Нью-Йорк зимой — UTC−5.
        row("locale.timezone", "Asia/Tokyo", "America/New_York", "[Intl.DateTimeFormat().resolvedOptions().timeZone, new Date(2026, 0, 15).getTimezoneOffset()]")
            .want(json!(["Asia/Tokyo", -540]), json!(["America/New_York", 300])),
        // Шум хоста 0,9…1,1 и шаг 50 (`network_state_notifier.cc` `RoundRtt`, `RoundMbps`): значения взяты там, где он ответа не меняет.
        row("connection.rtt_raw_ms", 200, 50, "navigator.connection.rtt").header("rtt", "200", "50"),
        row("connection.downlink_raw_kbps", 200, 20000, "navigator.connection.downlink").want(0.2, 10).header("downlink", "0.2", "10"),
        row("connection.effective_type", "3g", "slow-2g", "navigator.connection.effectiveType").header("ect", "3g", "slow-2g"),
        row("connection.save_data", true, false, "navigator.connection.saveData").header("save-data", "on", ""),
        // `color-gamut` и `dynamic-range`: широкий экран подходит и под узкие значения (`media_query_evaluator.cc`).
        row("features.media_queries.color_gamut", "p3", "rec2020", "M('color-gamut', 'srgb', 'p3', 'rec2020')")
            .want(json!(["srgb", "p3"]), json!(["srgb", "p3", "rec2020"])),
        row("features.media_queries.dynamic_range", "high", "standard", "M('dynamic-range', 'standard', 'high')")
            .want(json!(["standard", "high"]), json!(["standard"])),
        row("features.bluetooth.availability", true, false, "navigator.bluetooth.getAvailability()"),
        row("storage.quota_bytes", 5_000_000_000_u64, 7_000_000_000_u64, "navigator.storage.estimate().then(e => e.quota)"),
        row("storage.usage_bytes", 1000, 50_000, "navigator.storage.estimate().then(e => e.usage)"),
        row("net.user_agent", "Mozilla/5.0 (One)", "Mozilla/5.0 (Two)", "navigator.userAgent").header("user-agent", "Mozilla/5.0 (One)", "Mozilla/5.0 (Two)"),
        row("net.accept_language", "de-DE,de;q=0.9", "fr;q=0.5", "0").want(0, 0).header("accept-language", "de-DE,de;q=0.9", "fr;q=0.5"),
        row("net.client_hints.architecture", "arm", "mips", "H('architecture')").header("sec-ch-ua-arch", "\"arm\"", "\"mips\""),
        row("net.client_hints.bitness", "32", "128", "H('bitness')").header("sec-ch-ua-bitness", "\"32\"", "\"128\""),
        row("net.client_hints.mobile", true, false, "navigator.userAgentData.mobile").header("sec-ch-ua-mobile", "?1", "?0"),
        row("net.client_hints.model", "Pixel 9", "SM-1", "H('model')").header("sec-ch-ua-model", "\"Pixel 9\"", "\"SM-1\""),
        row("net.client_hints.platform", "Linux", "macOS", "navigator.userAgentData.platform").header("sec-ch-ua-platform", "\"Linux\"", "\"macOS\""),
        row("net.client_hints.platform_version", "10.0.0", "13.1.2", "H('platformVersion')").header("sec-ch-ua-platform-version", "\"10.0.0\"", "\"13.1.2\""),
        row("net.client_hints.wow64", true, false, "H('wow64')").header("sec-ch-ua-wow64", "?1", "?0"),
        row("net.client_hints.brands", brands("One", "1"), brands("Two", "2"), "navigator.userAgentData.brands")
            .header("sec-ch-ua", "\"One\";v=\"1\"", "\"Two\";v=\"2\""),
        row("net.client_hints.full_version_list", brands("One", "1.2.3.4"), brands("Two", "5.6.7.8"), "H('fullVersionList')")
            .header("sec-ch-ua-full-version-list", "\"One\";v=\"1.2.3.4\"", "\"Two\";v=\"5.6.7.8\""),
        row("net.client_hints.full_version", "1.2.3.4", "5.6.7.8", "H('uaFullVersion')").header("sec-ch-ua-full-version", "\"1.2.3.4\"", "\"5.6.7.8\""),
        row("net.client_hints.sent", false, true, "navigator.userAgentData.brands.length > 0").header("sec-ch-ua-mobile", "", "?0"),
        // Третья марка списка — GREASE, в её имени всегда есть `Not`.
        row("meta.browser.brand", "Google Chrome", "Acme Browser", "navigator.userAgentData.brands.map(b => b.brand).filter(b => !b.includes('Not')).sort()")
            .want(json!(["Chromium", "Google Chrome"]), json!(["Acme Browser", "Chromium"]))
            .header("sec-ch-ua", "~\"Google Chrome\";v=\"157\"", "~\"Acme Browser\";v=\"157\""),
        row("meta.chrome_version", "157.0.8103.11", "157.0.8000.5", "H('fullVersionList').then(l => l.find(b => b.brand === 'Chromium').version)")
            .header("sec-ch-ua-full-version-list", "~\"Chromium\";v=\"157.0.8103.11\"", "~\"Chromium\";v=\"157.0.8000.5\""),
        // `NavigatorID::platform`: на Windows всегда `Win32`, на Linux — `uname` с архитектурой.
        row("meta.os.family", "linux", "windows", "navigator.platform").want("Linux x86_64", "Win32"),
        row("meta.os.arch", "aarch64", "x86_64", "navigator.platform").want("Linux aarch64", "Linux x86_64").with("meta.os.family", json!("linux")),
        row("fonts.default_sizes.standard", 18, 21, "getComputedStyle(document.documentElement).fontSize").want("18px", "21px"),
        row("fonts.default_sizes.fixed", 15, 11, "S('', 'fontSize', 'tt')").want("15px", "11px"),
        row("fonts.defaults.standard_setting", "Georgia", "Verdana", "getComputedStyle(document.documentElement).fontFamily"),
        row("gpu.webgpu.preferred_canvas_format", "rgba8unorm", "bgra8unorm", "navigator.gpu.getPreferredCanvasFormat()"),
        row("gpu.webgpu.wgsl_language_features", json!(["pointer_composite_access"]), json!(["packed_4x8_integer_dot_product", "unrestricted_pointer_parameters"]), "[...navigator.gpu.wgslLanguageFeatures].sort()"),
    ];
    for (field, js, a, b) in [
        ("features.media_queries.forced_colors", "M('forced-colors', 'none', 'active')", "active", "none"),
        ("features.media_queries.prefers_color_scheme", "M('prefers-color-scheme', 'light', 'dark')", "light", "dark"),
        ("features.media_queries.prefers_contrast", "M('prefers-contrast', 'no-preference', 'more', 'less', 'custom')", "more", "less"),
        ("features.media_queries.prefers_reduced_motion", "M('prefers-reduced-motion', 'no-preference', 'reduce')", "reduce", "no-preference"),
        ("features.media_queries.prefers_reduced_transparency", "M('prefers-reduced-transparency', 'no-preference', 'reduce')", "reduce", "no-preference"),
        ("input.any_hover", "M('any-hover', 'none', 'hover')", "none", "hover"),
        ("input.any_pointer", "M('any-pointer', 'none', 'coarse', 'fine')", "none", "coarse"),
        ("input.hover", "M('hover', 'none', 'hover')", "none", "hover"),
        ("input.pointer", "M('pointer', 'none', 'coarse', 'fine')", "none", "coarse"),
    ] {
        t.push(row(field, a, b, js).want(json!([a]), json!([b])));
    }
    let (one, two) = (["#112233", "#445566"], ["rgb(17, 34, 51)", "rgb(68, 85, 102)"]);
    for (field, js) in [
        ("theme_colors.light.active_text", "S('color-scheme: light; color: ActiveText', 'color')"),
        ("theme_colors.light.button_face", "S('color-scheme: light; color: ButtonFace', 'color')"),
        ("theme_colors.light.gray_text", "S('color-scheme: light; color: GrayText', 'color')"),
        ("theme_colors.light.link_text", "S('color-scheme: light; color: LinkText', 'color')"),
        ("theme_colors.light.visited_text", "S('color-scheme: light; color: VisitedText', 'color')"),
        ("theme_colors.dark.active_text", "S('color-scheme: dark; color: ActiveText', 'color')"),
        ("theme_colors.dark.button_face", "S('color-scheme: dark; color: ButtonFace', 'color')"),
        ("theme_colors.dark.gray_text", "S('color-scheme: dark; color: GrayText', 'color')"),
        ("theme_colors.dark.link_text", "S('color-scheme: dark; color: LinkText', 'color')"),
        ("theme_colors.dark.visited_text", "S('color-scheme: dark; color: VisitedText', 'color')"),
    ] {
        t.push(row(field, one[0], one[1], js).want(two[0], two[1]));
    }
    let selection = json!({"highlight": "#010203", "highlight_text": "#040506"});
    for (field, js) in [
        ("system_colors.light.highlight", "S('color-scheme: light; color: Highlight', 'color')"),
        ("system_colors.light.highlight_text", "S('color-scheme: light; color: HighlightText', 'color')"),
        ("system_colors.dark.highlight", "S('color-scheme: dark; color: Highlight', 'color')"),
        ("system_colors.dark.highlight_text", "S('color-scheme: dark; color: HighlightText', 'color')"),
    ] {
        let section = json!({"light": selection, "dark": selection});
        t.push(row(field, one[0], one[1], js).want(two[0], two[1]).with("system_colors", section));
    }
    // Списки профиля — целиком, с одной изменённой записью.
    let list = |path: &str| base.pointer(path).unwrap().as_array().unwrap().clone();
    let edited = |path: &str, key: &str, name: &str, field: &str, v: &str| {
        let mut all = list(path);
        all.iter_mut().find(|x| x[key] == name).unwrap()[field] = v.into();
        Value::from(all)
    };
    let geo = |v| edited("/features/permissions", "name", "geolocation", "state", v);
    t.push(row("features.permissions", geo("granted"), geo("denied"), "navigator.permissions.query({name: 'geolocation'}).then(p => p.state)").want("granted", "denied"));
    let flac = |v| edited("/media/codecs", "type", "audio/flac", "can_play", v);
    t.push(row("media.codecs", flac("maybe"), flac(""), "document.createElement('audio').canPlayType('audio/flac')").want("maybe", ""));
    let without = |name: &str| Value::from(list("/media/media_source_types").into_iter().filter(|x| x != name).collect::<Vec<_>>());
    t.push(
        row("media.media_source_types", without("audio/aac"), without("audio/mpeg"), "['audio/aac', 'audio/mpeg'].map(t => MediaSource.isTypeSupported(t))")
            .want(json!([false, true]), json!([true, false])),
    );
    let adapter = |vendor: &str, arch: &str| {
        let mut a = base.pointer("/gpu/webgpu/adapters/compatibility").unwrap().clone();
        a["info"]["vendor"] = vendor.into();
        a["info"]["architecture"] = arch.into();
        a
    };
    for (field, js) in [
        ("gpu.webgpu.adapters.default", "A()"),
        ("gpu.webgpu.adapters.compatibility", "A({featureLevel: 'compatibility'})"),
        ("gpu.webgpu.adapters.fallback", "A({forceFallbackAdapter: true})"),
        ("gpu.webgpu.adapters.high_performance", "A({powerPreference: 'high-performance'})"),
        ("gpu.webgpu.adapters.low_power", "A({powerPreference: 'low-power'})"),
    ] {
        t.push(row(field, adapter("intel", "xe-lpg"), adapter("amd", "rdna-4"), js).want(json!(["intel", "xe-lpg"]), json!(["amd", "rdna-4"])));
    }
    // Период кадра — наименьший шаг меток `requestAnimationFrame`: пропуск кадра под нагрузкой его не уменьшает.
    t.push(row("screen.refresh_rate", 50, 20, "R()").want(20, 50));
    t.extend(unread_table(base));
    if windows_fonts() {
        t.extend(font_table(base, &list("/fonts/families")));
    }
    t
}

/// Поля, которых движок по пометке схемы не читает или читает частично: страница это подтверждает, а когда чтение появится —
/// поле войдёт в счёт само.
fn unread_table(base: &Value) -> Vec<Row> {
    let mut t = vec![
        row("audio.sample_rate", 44100, 96000, "new AudioContext().sampleRate"),
        row("audio.base_latency", 0.02, 0.005, "new AudioContext().baseLatency"),
        row("audio.max_channel_count", 6, 8, "new AudioContext().destination.maxChannelCount"),
        row("audio.channel_count", 1, 4, "new AudioContext().destination.channelCount").with("audio.max_channel_count", json!(8)),
        row("features.battery.level", 0.5, 0.25, "navigator.getBattery().then(b => b.level)"),
        row("features.battery.charging", false, true, "navigator.getBattery().then(b => b.charging)"),
        row("features.battery.charging_time", 600, 1200, "navigator.getBattery().then(b => b.chargingTime)"),
        row("features.battery.discharging_time", 3600, 7200, "navigator.getBattery().then(b => b.dischargingTime)").with("features.battery.charging", json!(false)),
        // Немецкая раскладка меняет местами Y и Z, французская — A и Q.
        row("input.keyboard_layout", "de", "fr", "navigator.keyboard.getLayoutMap().then(m => [m.get('KeyQ'), m.get('KeyY')])")
            .want(json!(["q", "z"]), json!(["a", "y"])),
        row("locale.calendar", "buddhist", "japanese", "Intl.DateTimeFormat().resolvedOptions().calendar"),
        row("locale.numbering_system", "arab", "deva", "Intl.DateTimeFormat().resolvedOptions().numberingSystem"),
        row("navigator.js_heap_size_limit", 2_248_146_944_u64, 1_136_656_384_u64, "performance.memory.jsHeapSizeLimit"),
        row("gpu.drawing_buffer_color_space", "display-p3", "srgb", "G().drawingBufferColorSpace"),
        // 37445 и 37446 — UNMASKED_VENDOR_WEBGL и UNMASKED_RENDERER_WEBGL.
        row("gpu.unmasked_vendor", "Google Inc. (Intel)", "Google Inc. (AMD)", "(g => (g.getExtension('WEBGL_debug_renderer_info'), g.getParameter(37445)))(G())"),
        row("gpu.unmasked_renderer", "ANGLE (Intel)", "ANGLE (AMD)", "(g => (g.getExtension('WEBGL_debug_renderer_info'), g.getParameter(37446)))(G())"),
    ];
    for (field, js) in [
        ("media.devices.audio_inputs", "navigator.mediaDevices.enumerateDevices().then(l => l.filter(d => d.kind === 'audioinput').length)"),
        ("media.devices.audio_outputs", "navigator.mediaDevices.enumerateDevices().then(l => l.filter(d => d.kind === 'audiooutput').length)"),
        ("media.devices.video_inputs", "navigator.mediaDevices.enumerateDevices().then(l => l.filter(d => d.kind === 'videoinput').length)"),
    ] {
        // Без разрешения Chrome показывает не больше одного устройства каждого вида.
        t.push(row(field, 0, 2, js).want(0, 1));
    }
    let put = |path: &str, key: &str, v: Value| {
        let mut all = base.pointer(path).unwrap().clone();
        *all.pointer_mut(key).unwrap() = v;
        all
    };
    const SIZE: &str = "(g => g.getParameter(g.MAX_TEXTURE_SIZE))(G())";
    const SIZE2: &str = "(g => g.getParameter(g.MAX_TEXTURE_SIZE))(G('webgl2'))";
    const PRECISION: &str = "(g => g.getShaderPrecisionFormat(g.FRAGMENT_SHADER, g.HIGH_FLOAT).precision)(G())";
    const PRECISION2: &str = "(g => g.getShaderPrecisionFormat(g.FRAGMENT_SHADER, g.HIGH_FLOAT).precision)(G('webgl2'))";
    const ATTRIBUTES: &str = "(a => [a.alpha, a.antialias])(G().getContextAttributes())";
    const ATTRIBUTES2: &str = "(a => [a.alpha, a.antialias])(G('webgl2').getContextAttributes())";
    let of = |field, path: &str, key: &str, a: Value, b: Value, js| row(field, put(path, key, a.clone()), put(path, key, b.clone()), js).want(a, b);
    t.push(of("gpu.params", "/gpu/params", "/max_texture_size", json!(8192), json!(4096), SIZE));
    t.push(of("gpu.webgl", "/gpu/webgl", "/params/MAX_TEXTURE_SIZE", json!(8192), json!(4096), SIZE));
    t.push(of("gpu.webgl.params", "/gpu/webgl/params", "/MAX_TEXTURE_SIZE", json!(8192), json!(4096), SIZE));
    t.push(of("gpu.webgl.shader_precisions", "/gpu/webgl/shader_precisions", "/fragment/high_float/precision", json!(10), json!(16), PRECISION));
    t.push(of("gpu.webgl2", "/gpu/webgl2", "/params/MAX_TEXTURE_SIZE", json!(8192), json!(4096), SIZE2));
    t.push(of("gpu.webgl2.params", "/gpu/webgl2/params", "/MAX_TEXTURE_SIZE", json!(8192), json!(4096), SIZE2));
    t.push(of("gpu.webgl2.shader_precisions", "/gpu/webgl2/shader_precisions", "/fragment/high_float/precision", json!(10), json!(16), PRECISION2));
    t.push(row("gpu.webgl.extensions", json!(["EXT_blend_minmax"]), json!(["EXT_frag_depth"]), "G().getSupportedExtensions()"));
    t.push(row("gpu.webgl2.extensions", json!(["EXT_float_blend"]), json!(["EXT_depth_clamp"]), "G('webgl2').getSupportedExtensions()"));
    for (field, path, js) in [
        ("gpu.webgl.context_attributes", "/gpu/webgl/context_attributes", ATTRIBUTES),
        ("gpu.webgl2.context_attributes", "/gpu/webgl2/context_attributes", ATTRIBUTES2),
    ] {
        let off = |key| put(path, key, json!(false));
        t.push(row(field, off("/antialias"), off("/alpha"), js).want(json!([true, false]), json!([false, true])));
    }
    t
}

/// Строки, где поле видно по ширине или точкам текста: нужны сами гарнитуры.
fn font_table(base: &Value, families: &[Value]) -> Vec<Row> {
    let without = |name: &str| Value::from(families.iter().filter(|x| *x != name).cloned().collect::<Vec<_>>());
    let mut t = vec![
        row("fonts.families", without("Impact"), without("Georgia"), "['Impact', 'Georgia'].map(f => W(`${f}, 'Courier New'`) !== W('Courier New'))")
            .want(json!([false, true]), json!([true, false])),
        // Без дробных позиций ширина знака — целая (`skia_text_metrics.cc`, `SkFontGetGlyphWidthForHarfBuzz`).
        row("fonts.subpixel_positioning", false, true, "Number.isInteger(W('Arial', 13, 'm'))").want(true, false),
        row("fonts.antialiasing", "none", "grayscale", "P()"),
    ];
    for (field, js) in [
        ("fonts.defaults.serif", "F('serif')"),
        ("fonts.defaults.sans_serif", "F('sans-serif')"),
        ("fonts.defaults.monospace", "F('monospace')"),
        ("fonts.defaults.cursive", "F('cursive')"),
        ("fonts.defaults.fantasy", "F('fantasy')"),
    ] {
        t.push(row(field, "Georgia", "Verdana", js).want(json!(["Georgia"]), json!(["Verdana"])));
    }
    // Начальное семейство — `standard_setting`, а `standard` — когда настройки в профиле нет: раздел пишется без неё.
    let mut defaults = base.pointer("/fonts/defaults").unwrap().clone();
    defaults.as_object_mut().unwrap().remove("standard_setting");
    t.push(row("fonts.defaults.standard", "Georgia", "Verdana", "F('')").want(json!(["Georgia"]), json!(["Verdana"])).with("fonts.defaults", defaults));
    // Тайских букв нет ни в Impact, ни в Times New Roman: стандартный шрифт пробуется раньше запасного.
    let thai = |family: &str| {
        let mut all = base.pointer("/fonts/fallback").unwrap().clone();
        for generic in all.as_object_mut().unwrap().values_mut().filter(|g| g["Thai"].is_array()) {
            generic["Thai"] = json!([family]);
        }
        all
    };
    const THAI: &str = "['Tahoma', 'Leelawadee UI', 'Microsoft Sans Serif'].filter(f => W(f, 40, 'ภาษาไทย') === W('Impact', 40, 'ภาษาไทย'))";
    t.push(row("fonts.fallback", thai("Leelawadee UI"), thai("Microsoft Sans Serif"), THAI).want(json!(["Leelawadee UI"]), json!(["Microsoft Sans Serif"])));
    t
}

/// Шрифты запуска — Windows: сама Windows или каталог `UNTRA_FONTS_DIR` ворот.
fn windows_fonts() -> bool {
    let segoe = |dir| std::fs::read_dir(dir).is_ok_and(|mut d| d.any(|f| f.is_ok_and(|f| f.file_name().eq_ignore_ascii_case("segoeui.ttf"))));
    cfg!(windows) || std::env::var_os("UNTRA_FONTS_DIR").is_some_and(segoe)
}

/// Запрос: путь, голова, тело.
type Request = (String, String, Vec<u8>);

/// Сервер одного запуска: любой путь — страница `page`, журнал — запросы целиком.
fn serve(page: String) -> (u16, Arc<Mutex<Vec<Request>>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let seen: Arc<Mutex<Vec<Request>>> = Arc::default();
    let log = seen.clone();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            let (log, page) = (log.clone(), page.clone());
            std::thread::spawn(move || {
                let (mut data, mut b) = (Vec::new(), [0u8; 4096]);
                let (head, body) = loop {
                    if let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&data[..end]).into_owned();
                        let len = value(&head, "content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
                        if data.len() >= end + 4 + len {
                            break (head, data[end + 4..].to_vec());
                        }
                    }
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => data.extend_from_slice(&b[..n]),
                    }
                };
                let path = head.split(' ').nth(1).unwrap_or("").to_string();
                log.lock().unwrap().push((path, head, body));
                let r = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nAccept-CH: {ACCEPT_CH}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
                    page.len()
                );
                let _ = s.write_all(r.as_bytes());
            });
        }
    });
    (port, seen)
}

/// Значение заголовка; имя — в любом регистре.
fn value<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.split("\r\n").skip(1).filter_map(|l| l.split_once(':')).find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim())
}

fn untra(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_untra"))
        .env("UNTRA_ALLOW_ARCH_MISMATCH", "1")
        .env_remove("UNTRA_PROFILE")
        .args(args)
        .output()
        .unwrap()
}

fn set(file: &str, field: &str, v: &Value) -> Result<(), String> {
    let o = untra(&["profile", "set", file, &format!("{field}={v}")]);
    if o.status.success() { Ok(()) } else { Err(format!("profile set: {}", String::from_utf8_lossy(&o.stderr).trim())) }
}

/// Открывает страницу с профилем `file` и сверяет чтения значения `i` строки.
fn read(file: &str, r: &Row, i: usize) -> Result<(), String> {
    let page = format!(
        "<!DOCTYPE html><title>p</title><body><script>{HELPERS}\nwindow.done = (async () => {{ let v; \
         try {{ v = JSON.stringify(await ({})) }} catch (e) {{ v = 'threw ' + e }} \
         await fetch('/read', {{method: 'POST', body: String(v)}}); return 'sent'; }})()</script>",
        r.js
    );
    let (port, seen) = serve(page);
    let o = untra(&["run", &format!("http://127.0.0.1:{port}/page"), "--profile", file, "--allow-private", "--eval", "done"]);
    let seen = seen.lock().unwrap();
    let Some((_, head, body)) = seen.iter().find(|(p, _, _)| p == "/read") else {
        let err = String::from_utf8_lossy(&o.stderr);
        return Err(format!("страница ничего не прислала, код {:?}: {}", o.status.code(), err.lines().last().unwrap_or("")));
    };
    let got = String::from_utf8_lossy(body);
    let same = serde_json::from_str::<Value>(&got).is_ok_and(|v| v == r.want[i] || v.as_f64().is_some_and(|v| Some(v) == r.want[i].as_f64()));
    if !same {
        return Err(format!("записано {}, ожидалось {}, прочитано {got}", short(&r.set[i]), r.want[i]));
    }
    let Some((name, want)) = &r.header else { return Ok(()) };
    // Документ запрошен до `Accept-CH`: подсказки, которых он не несёт, видны на запросе страницы.
    let page_head = seen.iter().find(|(p, _, _)| p == "/page").map_or("", |(_, h, _)| h);
    for (what, got, must) in [("страницы", value(head, name), true), ("документа", value(page_head, name), false)] {
        let ok = match (got, want[i].strip_prefix('~')) {
            (None, _) => !must || want[i].is_empty(),
            (Some(v), Some(part)) => v.contains(part),
            (Some(v), None) => v == want[i],
        };
        if !ok {
            return Err(format!("записано {}, заголовок {name} запроса {what}: ожидалось {:?}, пришло {got:?}", short(&r.set[i]), want[i]));
        }
    }
    Ok(())
}

fn short(v: &Value) -> String {
    v.to_string().chars().take(60).collect()
}

/// Оба значения строки: каждое пишется в тот же файл поверх прежнего.
fn check(r: &Row, dir: &Path) -> Result<(), String> {
    let file = dir.join(format!("{}.json", r.field));
    std::fs::copy(PROFILE, &file).unwrap();
    let file = file.to_str().unwrap();
    for (field, v) in &r.with {
        set(file, field, v)?;
    }
    for i in 0..2 {
        set(file, r.field, &r.set[i])?;
        read(file, r, i)?;
    }
    Ok(())
}

/// Поля, которых сайт не видит, хотя запрос о них есть: страница при обоих значениях читает одно и то же.
fn unseen_table() -> Vec<Row> {
    // `MediaQueryParser` не знает признака без `InvertedColors` (experimental): запрос неизвестен и не совпадает ни с чем.
    let js = "[M('inverted-colors', 'none', 'inverted'), matchMedia('(inverted-colors)').matches]";
    vec![row("features.media_queries.inverted_colors", "inverted", "none", js).want(json!([[], false]), json!([[], false]))]
}

/// Сама таблица: поле есть в схеме и меняется, строка одна, оба значения разные и не по умолчанию. У поля ровно с двумя
/// значениями одно из них — по умолчанию; оно пишется вторым, поверх первого.
fn sound(r: &Row, all: &[Field], text: &str) {
    let f = all.iter().find(|f| f.path == r.field).unwrap_or_else(|| panic!("{}: нет в схеме", r.field));
    assert!(f.locked.is_none(), "{}: set не меняет", r.field);
    assert_ne!(r.set[0], r.set[1], "{}", r.field);
    let default = untra_profile::edit::get(text, r.field).unwrap().unwrap_or(Value::Null);
    let equal = |v: &Value| *v == default || v.as_f64().is_some_and(|v| Some(v) == default.as_f64());
    assert!(!equal(&r.set[0]), "{}: первое значение — по умолчанию", r.field);
    let two = f.kind == "boolean" || f.kind == "string" && f.values.split(';').next().unwrap().matches('`').count() == 4;
    assert!(two || !equal(&r.set[1]), "{}: второе значение — по умолчанию", r.field);
}

#[test]
fn page_reads_what_was_written_to_the_profile() {
    let text = std::fs::read_to_string(PROFILE).unwrap();
    let (hidden, all): (Vec<Field>, Vec<Field>) =
        fields().unwrap().into_iter().partition(|f| f.site == Site::No);
    // Поле, которое `set` не меняет, — вне счёта.
    let (locked, all): (Vec<Field>, Vec<Field>) = all.into_iter().partition(|f| f.locked.is_some());
    let mut rows = table(&serde_json::from_str(&text).unwrap());
    let seen = rows.len();
    rows.extend(unseen_table());
    for (i, r) in rows.iter().enumerate() {
        sound(r, if i < seen { &all } else { &hidden }, &text);
        assert!(rows[..i].iter().all(|x| x.field != r.field), "{}: две строки", r.field);
    }
    let dir = tempfile::tempdir().unwrap();
    let (next, failed) = (AtomicUsize::new(0), Mutex::new(Vec::new()));
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                while let Some(r) = rows.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if let Err(why) = check(r, dir.path()) {
                        failed.lock().unwrap().push((r.field, why));
                    }
                }
            });
        }
    });
    let mut failed = failed.into_inner().unwrap();
    failed.sort();
    let failed_why = |path: &str| failed.iter().find(|(f, _)| *f == path).map(|(_, why)| why.as_str());
    let mut new: Vec<String> = Vec::new();
    for r in &rows[seen..] {
        match failed_why(r.field) {
            None => println!("сайт не видит, страница подтверждает: {}", r.field),
            Some(why) => new.push(format!("{}: {why}", r.field)),
        }
    }
    let (mut read, mut wrong, mut unread, mut partly, mut unchecked) = (0, 0, 0, 0, 0);
    for f in &all {
        // `yes` в схеме значит «проверено страницей»: без верной строки такой пометки быть не должно.
        let no_fonts = f.path.starts_with("fonts.") && !windows_fonts();
        if f.engine.as_deref() == Some("yes") && !no_fonts && !rows.iter().any(|r| r.field == f.path) {
            new.push(format!("{}: пометка `yes`, а строки нет", f.path));
        }
        let note = f.engine.as_deref().filter(|e| e.starts_with("no: "));
        let known = FINDINGS.iter().find(|(p, _)| *p == f.path).map(|(_, why)| *why);
        let in_table = rows.iter().any(|r| r.field == f.path);
        if let Some(note) = f.engine.as_deref().filter(|e| e.starts_with("partly: ")) {
            partly += 1;
            let row = if in_table { failed_why(&f.path).unwrap_or("строка верна") } else { "страницей не проверено" };
            println!("читается частично: {}: {note}; {row}", f.path);
        } else if in_table && failed_why(&f.path).is_none() {
            read += 1;
            println!("прочитано: {}", f.path);
            if let Some(note) = note {
                println!("пометка схемы устарела: {}: {note}", f.path);
            }
            if known.is_some() {
                println!("исправлено, строку убрать из FINDINGS: {}", f.path);
            }
        } else if let Some(note) = note {
            unread += 1;
            println!("не читается: {}: {note}; {}", f.path, failed_why(&f.path).unwrap_or("страницей не проверено"));
        } else if let Some(why) = failed_why(&f.path) {
            wrong += 1;
            println!("страница читает неверно: {}: {why}; {}", f.path, known.unwrap_or("НОВОЕ"));
            if known.is_none() {
                new.push(format!("{}: {why}", f.path));
            }
        } else {
            unchecked += 1;
            let fonts = if no_fonts { "нет шрифтов Windows (UNTRA_FONTS_DIR)" } else { "строки нет" };
            println!("не проверено: {}: {fonts}", f.path);
        }
    }
    println!("неверно {wrong}, частично {partly}, не читается {unread}, не проверено {unchecked}");
    for f in &locked {
        println!("вне счёта, не настраивается: {}: {}", f.path, f.locked.unwrap_or_default());
    }
    println!("сайт видит {}, вне счёта {}", all.len() + locked.len(), locked.len());
    println!("на странице {read} из {}", all.len());
    assert!(new.is_empty(), "расхождения, которых нет в FINDINGS: {new:#?}");
}
