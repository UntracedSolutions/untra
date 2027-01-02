//! Профиль из эталона (`reference/<os-arch>/chrome-<версия>/{meta,values,net}.json`, если есть —
//! `geom-box.json`).
//! Берётся только то, что есть в эталоне. Чего нет, но требует схема, — ошибка со списком полей;
//! с явным `fill` (черновой профиль) такие поля копируются из него и перечисляются в `Built::gaps`.

use crate::derive;
use serde_json::{Map, Value};
use std::path::Path;

/// Файлы эталона.
pub struct RefData {
    /// `windows-x64/chrome-157.0.8103.78`.
    pub spec: String,
    pub meta: Value,
    pub values: Value,
    pub net: Value,
    /// Прямоугольники элементов корпуса `harness/pages/geom/` (`./x collect geom box`); снят не
    /// у всех эталонов.
    pub geom_box: Option<Value>,
}

/// Результат сборки: профиль и поля, взятые не из эталона.
pub struct Built {
    pub profile: Value,
    pub gaps: Vec<String>,
}

/// Читает `meta.json`, `values.json`, `net.json` (и `geom-box.json`, если он есть) эталона `spec`
/// из каталога `reference_dir`.
pub fn load_ref(reference_dir: &Path, spec: &str) -> Result<RefData, String> {
    let spec = spec.trim_matches('/');
    if spec.split('/').count() != 2
        || spec
            .split('/')
            .any(|s| s.is_empty() || s == "." || s == "..")
    {
        return Err(format!(
            "expected <os-arch>/chrome-<version>, got `{spec}`"
        ));
    }
    let read = |name: &str| -> Result<Value, String> {
        let f = reference_dir.join(spec).join(format!("{name}.json"));
        let text = std::fs::read_to_string(&f).map_err(|e| format!("{}: {e}", f.display()))?;
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", f.display()))
    };
    Ok(RefData {
        spec: spec.to_string(),
        meta: read("meta")?,
        values: read("values")?,
        net: read("net")?,
        geom_box: if reference_dir.join(spec).join("geom-box.json").exists() {
            Some(read("geom-box")?)
        } else {
            None
        },
    })
}

/// Страница корпуса выше окна: полоса прокрутки окна сужает корень на свою толщину.
const LONG_PAGE: &str = "32-long-page.html";

/// Толщина полосы прокрутки в DIP по `geom-box.json`: окно (`innerWidth`) минус ширина корня на
/// [`LONG_PAGE`] — в CSS px, умноженная на DPR — в физических px (Blink
/// `ScrollbarTheme::ScrollbarThickness` — целые физические px), делённая на DPR — DIP.
/// Значение не константа кода: в Blink его даёт тема ОС (Windows — `ui/native_theme/native_theme_fluent.h:35`
/// `kScrollbarThickness` = 15; Linux — Aura, тоже 15), а профиль хранит измеренное у эталона.
/// У эталона без `geom-box.json` поле остаётся пропуском — гадать (классика 15 или накладные 0)
/// нельзя: на странице значений документ не прокручивается.
fn scrollbar_thickness(geom_box: &Value) -> Option<Value> {
    let view = geom_box.get("view")?;
    let (inner, dpr) = (view.get(0)?.as_f64()?, view.get(2)?.as_f64()?);
    let root = geom_box
        .get("pages")?
        .get(LONG_PAGE)?
        .get("elements")?
        .as_array()?
        .iter()
        .find(|e| e.get(0).and_then(Value::as_str) == Some("0"))?;
    let width = root.get(5)?.as_f64()?;
    let device = ((inner - width) * dpr).round();
    (dpr > 0.0 && device >= 0.0).then(|| Value::from((device / dpr).round() as u64))
}

fn at<'a>(v: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.').try_fold(v, |cur, k| cur.get(k))
}

fn put(root: &mut Value, path: &str, v: Option<Value>) {
    let Some(v) = v else { return };
    let mut cur = root;
    let mut it = path.split('.').peekable();
    while let Some(k) = it.next() {
        let obj = cur
            .as_object_mut()
            .expect("root and intermediate nodes are objects");
        if it.peek().is_none() {
            obj.insert(k.to_string(), v);
            return;
        }
        cur = obj
            .entry(k.to_string())
            .or_insert_with(|| Value::Object(Map::new()));
    }
}

/// Элемент массива медиазапроса с наибольшим рангом по `order` (от слабого к сильному).
fn strongest(v: Option<&Value>, order: &[&str]) -> Option<Value> {
    let arr = v?.as_array()?;
    order
        .iter()
        .rev()
        .find(|o| arr.iter().any(|x| x.as_str() == Some(**o)))
        .map(|o| Value::String((*o).to_string()))
}

fn arch_of(dir_arch: &str) -> Option<&'static str> {
    match dir_arch {
        "arm64" | "aarch64" => Some("aarch64"),
        "x64" | "x86_64" | "amd64" => Some("x86_64"),
        _ => None,
    }
}

fn is_grease(brand: &str) -> bool {
    brand.starts_with("Not") && brand.ends_with("Brand")
}

/// Бренд сборки из `navigator.userAgentData.brands`: не Chromium и не GREASE; нет такого — `null`.
fn browser_brand(brands: &Value) -> Option<Value> {
    let list = brands.as_array()?;
    let names: Vec<&str> = list
        .iter()
        .filter_map(|b| b.get("brand")?.as_str())
        .collect();
    if names.len() != list.len() {
        return None;
    }
    let extra: Vec<&&str> = names
        .iter()
        .filter(|n| **n != "Chromium" && !is_grease(n))
        .collect();
    match extra.as_slice() {
        [] => Some(Value::Null),
        [one] => Some(Value::String((**one).to_string())),
        _ => None,
    }
}

/// Расширения trust_anchors (51764) и server_padding (4832) первого ClientHello
/// эталона (`client_hello.extensions`, данные в hex): идентификаторы якорей
/// доверия (относительные OID, draft-ietf-tls-trust-anchor-ids) и запрошенный
/// размер заполнения. Расширения нет — пустой список и `null`; нет ClientHello
/// или данные не разбираются — `None`.
fn tls_requests(net: &Value) -> Option<(Value, Value)> {
    let ext = net.get("client_hello")?.get("extensions")?.as_object()?;
    let data = |k: &str| -> Option<Option<Vec<u8>>> {
        let Some(e) = ext.get(k) else { return Some(None) };
        let h = e.get("hex")?.as_str()?;
        if h.len() % 2 != 0 {
            return None;
        }
        (0..h.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(h.get(i..i + 2)?, 16).ok())
            .collect::<Option<Vec<u8>>>()
            .map(Some)
    };
    let ids = match data("ext_51764")? {
        None => Vec::new(),
        Some(d) => trust_anchor_ids(&d)?,
    };
    let padding = match data("ext_4832")? {
        None => Value::Null,
        Some(d) => Value::from(u16::from_be_bytes(<[u8; 2]>::try_from(d.as_slice()).ok()?)),
    };
    Some((ids.into_iter().map(Value::from).collect(), padding))
}

/// Список `TrustAnchorIDList` расширения trust_anchors (BoringSSL
/// `ext_trust_anchors_add_clienthello`: u16-длина, затем идентификаторы с
/// байтом длины) → относительные OID через точку (дуги base-128).
fn trust_anchor_ids(d: &[u8]) -> Option<Vec<String>> {
    let (len, mut rest) = d.split_first_chunk::<2>()?;
    if usize::from(u16::from_be_bytes(*len)) != rest.len() {
        return None;
    }
    let mut out = Vec::new();
    while let Some((&n, tail)) = rest.split_first() {
        let (id, tail) = tail.split_at_checked(usize::from(n))?;
        rest = tail;
        let (mut arcs, mut v) = (Vec::new(), 0u64);
        for (i, b) in id.iter().enumerate() {
            v = v.checked_mul(128)? | u64::from(b & 0x7f);
            if b & 0x80 == 0 {
                arcs.push(v.to_string());
                v = 0;
            } else if i + 1 == id.len() {
                return None;
            }
        }
        if arcs.is_empty() {
            return None;
        }
        out.push(arcs.join("."));
    }
    Some(out)
}

/// Заголовки первого HEADERS-кадра h2: имена по порядку (без псевдозаголовков) и значения.
fn h2_headers(net: &Value) -> Option<Vec<(String, String)>> {
    let frames = net.get("h2")?.get("frames")?.as_array()?;
    let hs = frames.iter().find_map(|f| f.get("headers")?.as_array())?;
    let mut out = Vec::new();
    for h in hs {
        let s = h.as_str()?;
        if s.starts_with(':') {
            continue;
        }
        let (n, v) = s.split_once(':')?;
        out.push((n.to_ascii_lowercase(), v.trim_start().to_string()));
    }
    Some(out)
}

fn precision(v: &Value) -> Option<Value> {
    Some(serde_json::json!({
        "range_min": v.get("rangeMin")?.clone(),
        "range_max": v.get("rangeMax")?.clone(),
        "precision": v.get("precision")?.clone(),
    }))
}

fn snake(k: &str) -> String {
    let mut o = String::new();
    for ch in k.chars() {
        if ch.is_ascii_uppercase() {
            o.push('_');
            o.push(ch.to_ascii_lowercase());
        } else {
            o.push(ch);
        }
    }
    o
}

/// Имена разрешений Chrome 157, которых нет в эталоне linux-x64: он снят до того, как `values.js` стал
/// опрашивать их сам. Состояния — ответы Chrome for Testing 157.0.8103.78 (у Windows и Linux общие
/// имена совпадают); у windows-x64 они есть в эталоне, и таблица не участвует. `midi-sysex` и
/// `camera-ptz` — ключи отдельных разрешений Blink для `{name:'midi', sysex:true}` и
/// `{name:'camera', panTiltZoom:true}`. Долг: переснять linux-x64 и убрать таблицу.
const EXTRA_PERMISSIONS: &[(&str, &str)] = &[
    ("camera-ptz", "prompt"),
    ("captured-surface-control", "prompt"),
    ("fullscreen", "denied"),
    ("keyboard-lock", "granted"),
    ("local-network", "prompt"),
    ("local-network-access", "prompt"),
    ("loopback-network", "prompt"),
    ("midi-sysex", "prompt"),
    ("periodic-background-sync", "denied"),
    ("pointer-lock", "granted"),
    ("top-level-storage-access", "prompt"),
];

/// Список эталона плюс недостающие из `EXTRA_PERMISSIONS`; порядок — по имени.
fn with_extra_permissions(mut list: Vec<Value>) -> Vec<Value> {
    for (n, st) in EXTRA_PERMISSIONS {
        if !list.iter().any(|e| e.get("name").and_then(Value::as_str) == Some(n)) {
            list.push(serde_json::json!({ "name": n, "state": st }));
        }
    }
    list.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    list
}

/// `features.permissions` из раздела `permissions` снимка `values.json` (общие для `build` и
/// `nogpu_from`). Имя с ответом `error:*` в профиль не входит: `query` на нём отклоняется до профиля.
fn put_permissions(p: &mut Value, v: &Value) {
    let Some(perm) = at(v, "permissions").and_then(Value::as_object) else {
        return;
    };
    let list: Vec<Value> = perm
        .iter()
        .filter(|(_, st)| matches!(st.as_str(), Some("granted" | "denied" | "prompt")))
        .map(|(n, st)| serde_json::json!({ "name": n, "state": st }))
        .collect();
    put(p, "features.permissions", Some(Value::Array(with_extra_permissions(list))));
}

/// Адаптер WebGPU снимка (`webgpu.adapters.<запрос>`): `null` — `null`; неполный — `None`.
fn webgpu_adapter(node: &Value) -> Option<Value> {
    if node.is_null() {
        return Some(Value::Null);
    }
    let i = node.get("info")?;
    let mut info = Map::new();
    for (to, from) in [
        ("vendor", "vendor"),
        ("architecture", "architecture"),
        ("device", "device"),
        ("description", "description"),
        ("is_fallback_adapter", "isFallbackAdapter"),
        ("subgroup_min_size", "subgroupMinSize"),
        ("subgroup_max_size", "subgroupMaxSize"),
    ] {
        info.insert(to.to_string(), i.get(from)?.clone());
    }
    Some(serde_json::json!({
        "info": Value::Object(info),
        "features": node.get("features")?.clone(),
        "limits": node.get("limits")?.clone(),
    }))
}

/// Раздел `webgpu` снимка → `gpu.webgpu`. Нет раздела (эталон Linux) или он неполон — `None`.
fn webgpu(v: &Value) -> Option<Value> {
    let w = v.get("webgpu")?;
    let a = w.get("adapters")?;
    let mut adapters = Map::new();
    for (to, from) in [
        ("default", "default"),
        ("low_power", "low-power"),
        ("high_performance", "high-performance"),
        ("compatibility", "compatibility"),
        ("fallback", "fallback"),
    ] {
        adapters.insert(to.to_string(), webgpu_adapter(a.get(from)?)?);
    }
    Some(serde_json::json!({
        "adapters": Value::Object(adapters),
        "preferred_canvas_format": w.get("preferredCanvasFormat")?.clone(),
        "wgsl_language_features": w.get("wgslLanguageFeatures")?.clone(),
    }))
}

/// Полный снимок контекста WebGL из раздела `webgl`/`webgl2` эталона. `{available: false}` — `null`
/// (WebGL у снятого Chrome нет); раздел без нужных частей — `None` (поле остаётся пропуском).
fn webgl_context(node: Option<&Value>) -> Option<Value> {
    let node = node?;
    if node.get("available") == Some(&Value::Bool(false)) {
        return Some(Value::Null);
    }
    let mut prec = Map::new();
    for stage in ["vertex", "fragment"] {
        let mut st = Map::new();
        for kind in [
            "low_float",
            "medium_float",
            "high_float",
            "low_int",
            "medium_int",
            "high_int",
        ] {
            let n = node
                .get("shaderPrecision")?
                .get(format!("{stage}.{}", kind.to_ascii_uppercase()))?;
            st.insert(kind.to_string(), precision(n)?);
        }
        prec.insert(stage.to_string(), Value::Object(st));
    }
    let attrs: Map<String, Value> = node
        .get("contextAttributes")?
        .as_object()?
        .iter()
        .map(|(k, v)| (snake(k), v.clone()))
        .collect();
    Some(serde_json::json!({
        "params": node.get("params")?.as_object()?.clone(),
        "extensions": node.get("extensions")?.as_array()?.clone(),
        "shader_precisions": prec,
        "context_attributes": attrs,
    }))
}

/// Поля `gpu.*` (WebGL, WebGL2, WebGPU) из снимка `values.json` — общие для `build` и генератора.
pub fn put_gpu(p: &mut Value, v: &Value) {
    let s = |root: &Value, path: &str| at(root, path).filter(|x| x.is_string()).cloned();
    let c = |root: &Value, path: &str| at(root, path).cloned();
    for (to, from) in [
        ("vendor", "VENDOR"),
        ("renderer", "RENDERER"),
        ("version", "VERSION"),
        ("shading_language_version", "SHADING_LANGUAGE_VERSION"),
    ] {
        put(
            p,
            &format!("gpu.{to}"),
            s(v, &format!("webgl.params.{from}")),
        );
    }
    put(p, "gpu.unmasked_vendor", s(v, "webgl.unmasked.vendor"));
    put(
        p,
        "gpu.unmasked_renderer",
        s(v, "webgl.unmasked.renderer"),
    );
    for (to, from) in [
        ("max_texture_size", "MAX_TEXTURE_SIZE"),
        ("max_cube_map_texture_size", "MAX_CUBE_MAP_TEXTURE_SIZE"),
        ("max_renderbuffer_size", "MAX_RENDERBUFFER_SIZE"),
        ("max_vertex_attribs", "MAX_VERTEX_ATTRIBS"),
        ("max_vertex_uniform_vectors", "MAX_VERTEX_UNIFORM_VECTORS"),
        (
            "max_fragment_uniform_vectors",
            "MAX_FRAGMENT_UNIFORM_VECTORS",
        ),
        ("max_varying_vectors", "MAX_VARYING_VECTORS"),
        (
            "max_combined_texture_image_units",
            "MAX_COMBINED_TEXTURE_IMAGE_UNITS",
        ),
        (
            "max_vertex_texture_image_units",
            "MAX_VERTEX_TEXTURE_IMAGE_UNITS",
        ),
        ("max_texture_image_units", "MAX_TEXTURE_IMAGE_UNITS"),
        ("aliased_line_width_range", "ALIASED_LINE_WIDTH_RANGE"),
        ("aliased_point_size_range", "ALIASED_POINT_SIZE_RANGE"),
        ("max_viewport_dims", "MAX_VIEWPORT_DIMS"),
    ] {
        put(
            p,
            &format!("gpu.params.{to}"),
            c(v, &format!("webgl.params.{from}")),
        );
    }
    put(p, "gpu.extensions", c(v, "webgl.extensions"));
    for stage in ["vertex", "fragment"] {
        for kind in [
            "low_float",
            "medium_float",
            "high_float",
            "low_int",
            "medium_int",
            "high_int",
        ] {
            // ключ эталона содержит точку: «fragment.HIGH_FLOAT»
            let node = at(v, "webgl.shaderPrecision")
                .and_then(|sp| sp.get(format!("{stage}.{}", kind.to_ascii_uppercase())));
            put(
                p,
                &format!("gpu.shader_precisions.{stage}.{kind}"),
                node.and_then(precision),
            );
        }
    }

    put(p, "gpu.webgl", webgl_context(at(v, "webgl")));
    put(p, "gpu.webgl2", webgl_context(at(v, "webgl2")));
    if at(p, "gpu.webgl2").is_some_and(Value::is_object) {
        put(p, WEBGL2_SAMPLES, internalformat_samples(v));
    }
    put(p, "gpu.webgpu", webgpu(v));
}

/// Списки `SAMPLES` форматов WebGL 2: в `values.json` их нет, снимаются отдельно (`catalog/webgl2-samples.json`).
const WEBGL2_SAMPLES: &str = "gpu.webgl2.internalformat_samples";

/// Списки той же карты и той же версии Chrome, что в снимке `v`; у другой карты они свои, поэтому `None`.
fn internalformat_samples(v: &Value) -> Option<Value> {
    let renderer = at(v, "webgl2.unmasked.renderer")?;
    let chrome = at(v, "navigator.userAgentData.highEntropy.uaFullVersion.uaFullVersion")?;
    // Файл вшит в крейт; разбор проверяет тест `internalformat_samples_are_those_of_the_capture`.
    let file: Value = serde_json::from_str(include_str!("../catalog/webgl2-samples.json")).expect("catalog/webgl2-samples.json");
    let captures = file.get("captures")?.as_array()?;
    captures.iter().find(|c| c.get("renderer") == Some(renderer) && c.get("chrome") == Some(chrome))?.get("samples").cloned()
}

fn derive_from_ref(r: &RefData) -> Result<Value, String> {
    let (m, v, net) = (&r.meta, &r.values, &r.net);
    let mut p = Value::Object(Map::new());
    let s = |root: &Value, path: &str| at(root, path).filter(|x| x.is_string()).cloned();
    let c = |root: &Value, path: &str| at(root, path).cloned();

    put(&mut p, "schema", Some(Value::from(crate::SCHEMA_VERSION)));
    put(
        &mut p,
        "meta.id",
        Some(Value::String(r.spec.replace('/', "-"))),
    );
    put(&mut p, "meta.chrome_version", s(m, "chrome_version"));
    // Сборщик пока не снимает `/json/version`: нет в meta.json — пробел (из чернового профиля).
    put(&mut p, "meta.v8_version", s(m, "v8_version"));
    put(&mut p, "meta.revision", s(m, "revision"));
    put(&mut p, "meta.os.family", s(m, "os"));
    // Растеризация Windows задана платформой, а не настройкой пользователя
    // (`font_render_params_win.cc:82,88`): HINTING_MEDIUM, subpixel_positioning включён.
    if s(m, "os").is_some_and(|o| o == "windows") {
        put(&mut p, "fonts.hinting", Some(Value::from("medium")));
        put(
            &mut p,
            "fonts.subpixel_positioning",
            Some(Value::from(true)),
        );
    }
    put(
        &mut p,
        "meta.os.version",
        s(m, "os_version").filter(|v| v != ""),
    );
    let arch = m.get("arch").and_then(Value::as_str);
    put(
        &mut p,
        "meta.os.arch",
        arch.and_then(arch_of).map(Value::from),
    );
    put(&mut p, "meta.source", Some(Value::from("reference")));
    let brands = at(v, "navigator.userAgentData.brands");
    put(&mut p, "meta.browser.brand", brands.and_then(browser_brand));

    // net
    let major = at(m, "chrome_version")
        .and_then(Value::as_str)
        .and_then(derive::chrome_major)
        .ok_or("meta.chrome_version cannot be parsed")?;
    let name = derive::network_profile_name(major);
    put(&mut p, "net.tls_profile", Some(Value::from(name.clone())));
    put(&mut p, "net.http2_profile", Some(Value::from(name)));
    let headers = h2_headers(net);
    if let Some(h) = &headers {
        put(
            &mut p,
            "net.header_order",
            Some(h.iter().map(|(n, _)| Value::from(n.clone())).collect()),
        );
        let al = h
            .iter()
            .find(|(n, _)| n == "accept-language")
            .map(|(_, v)| Value::from(v.clone()));
        put(&mut p, "net.accept_language", al);
    }
    put(&mut p, "net.user_agent", s(v, "navigator.userAgent"));
    if let Some((ids, padding)) = tls_requests(net) {
        put(&mut p, "net.trust_anchor_ids", Some(ids));
        put(&mut p, "net.server_padding", Some(padding));
    }
    let he = "navigator.userAgentData.highEntropy";
    put(
        &mut p,
        "net.client_hints.platform",
        s(v, "navigator.userAgentData.platform"),
    );
    put(
        &mut p,
        "net.client_hints.platform_version",
        s(v, &format!("{he}.platformVersion.platformVersion")),
    );
    put(
        &mut p,
        "net.client_hints.architecture",
        s(v, &format!("{he}.architecture.architecture")),
    );
    put(
        &mut p,
        "net.client_hints.bitness",
        s(v, &format!("{he}.bitness.bitness")),
    );
    put(
        &mut p,
        "net.client_hints.model",
        s(v, &format!("{he}.model.model")),
    );
    put(
        &mut p,
        "net.client_hints.mobile",
        c(v, "navigator.userAgentData.mobile"),
    );
    put(
        &mut p,
        "net.client_hints.wow64",
        c(v, &format!("{he}.wow64.wow64")),
    );

    // navigator
    for (to, from) in [
        ("hardware_concurrency", "hardwareConcurrency"),
        ("device_memory", "deviceMemory"),
        ("max_touch_points", "maxTouchPoints"),
        ("vendor", "vendor"),
        ("vendor_sub", "vendorSub"),
        ("product_sub", "productSub"),
        ("cookie_enabled", "cookieEnabled"),
        ("pdf_viewer_enabled", "pdfViewerEnabled"),
        ("webdriver", "webdriver"),
        ("do_not_track", "doNotTrack"),
    ] {
        put(
            &mut p,
            &format!("navigator.{to}"),
            c(v, &format!("navigator.{from}")),
        );
    }
    let list = |path: &str, map: &[(&str, &str)]| -> Option<Value> {
        let arr = at(v, path)?.as_array()?;
        let mut out = Vec::new();
        for it in arr {
            let mut o = Map::new();
            for (to, from) in map {
                o.insert((*to).to_string(), it.get(*from)?.clone());
            }
            out.push(Value::Object(o));
        }
        Some(Value::Array(out))
    };
    put(
        &mut p,
        "navigator.plugins",
        list(
            "navigator.plugins",
            &[
                ("name", "name"),
                ("filename", "filename"),
                ("description", "description"),
            ],
        ),
    );
    put(
        &mut p,
        "navigator.mime_types",
        list(
            "navigator.mimeTypes",
            &[
                ("type", "type"),
                ("suffixes", "suffixes"),
                ("description", "description"),
            ],
        ),
    );

    // screen
    for (to, from) in [
        ("width", "width"),
        ("height", "height"),
        ("avail_width", "availWidth"),
        ("avail_height", "availHeight"),
        ("avail_left", "availLeft"),
        ("avail_top", "availTop"),
        ("color_depth", "colorDepth"),
    ] {
        put(
            &mut p,
            &format!("screen.{to}"),
            c(v, &format!("screen.{from}")),
        );
    }
    put(
        &mut p,
        "screen.device_pixel_ratio",
        c(v, "window.devicePixelRatio"),
    );
    put(&mut p, "screen.refresh_rate", c(v, "screen.refreshRate"));
    put(
        &mut p,
        "screen.scrollbar_thickness",
        r.geom_box.as_ref().and_then(scrollbar_thickness),
    );
    put(
        &mut p,
        "screen.orientation.type",
        c(v, "screen.orientation.type"),
    );
    put(
        &mut p,
        "screen.orientation.angle",
        c(v, "screen.orientation.angle"),
    );
    for (to, from) in [
        ("outer_width", "outerWidth"),
        ("outer_height", "outerHeight"),
        ("inner_width", "innerWidth"),
        ("inner_height", "innerHeight"),
        ("screen_x", "screenX"),
        ("screen_y", "screenY"),
    ] {
        put(
            &mut p,
            &format!("screen.window.{to}"),
            c(v, &format!("window.{from}")),
        );
    }

    // locale
    put(
        &mut p,
        "locale.timezone",
        s(v, "intl.dateTimeFormat.timeZone"),
    );
    put(&mut p, "locale.languages", c(v, "navigator.languages"));
    put(
        &mut p,
        "locale.calendar",
        s(v, "intl.dateTimeFormat.calendar"),
    );
    put(
        &mut p,
        "locale.numbering_system",
        s(v, "intl.dateTimeFormat.numberingSystem"),
    );

    // UI-локаль Chrome (ADR 117): Intl default эталона — ICU default рендерера.
    put(&mut p, "locale.ui", s(v, "intl.dateTimeFormat.locale"));

    put_gpu(&mut p, v);
    // Класс GPU (`gpu_class`, ADR 112) из эталона не выводится: основной класс canvas Windows —
    // `nogpu` (Chrome без аппаратного ускорения, конвейер Skia CPU); Graphite отложен.

    // audio
    put(&mut p, "audio.sample_rate", c(v, "audio.sampleRate"));
    put(
        &mut p,
        "audio.max_channel_count",
        c(v, "audio.maxChannelCount"),
    );
    put(&mut p, "audio.channel_count", c(v, "audio.channelCount"));
    put(&mut p, "audio.base_latency", c(v, "audio.baseLatency"));
    put(&mut p, "audio.output_latency", c(v, "audio.outputLatency"));

    // input и features из медиазапросов
    let mq = |k: &str| at(v, &format!("media.{k}"));
    put(
        &mut p,
        "input.pointer",
        strongest(mq("pointer"), &["none", "coarse", "fine"]),
    );
    put(
        &mut p,
        "input.any_pointer",
        strongest(mq("any-pointer"), &["none", "coarse", "fine"]),
    );
    put(
        &mut p,
        "input.hover",
        strongest(mq("hover"), &["none", "hover"]),
    );
    put(
        &mut p,
        "input.any_hover",
        strongest(mq("any-hover"), &["none", "hover"]),
    );
    let fm = "features.media_queries";
    put(
        &mut p,
        &format!("{fm}.prefers_color_scheme"),
        strongest(mq("prefers-color-scheme"), &["light", "dark"]),
    );
    put(
        &mut p,
        &format!("{fm}.prefers_reduced_motion"),
        strongest(mq("prefers-reduced-motion"), &["no-preference", "reduce"]),
    );
    put(
        &mut p,
        &format!("{fm}.prefers_reduced_transparency"),
        strongest(
            mq("prefers-reduced-transparency"),
            &["no-preference", "reduce"],
        ),
    );
    put(
        &mut p,
        &format!("{fm}.prefers_contrast"),
        strongest(mq("prefers-contrast"), &["no-preference", "less", "more"]),
    );
    put(
        &mut p,
        &format!("{fm}.forced_colors"),
        strongest(mq("forced-colors"), &["none", "active"]),
    );
    put(
        &mut p,
        &format!("{fm}.color_gamut"),
        strongest(mq("color-gamut"), &["srgb", "p3", "rec2020"]),
    );
    put(
        &mut p,
        &format!("{fm}.dynamic_range"),
        strongest(mq("dynamic-range"), &["standard", "high"]),
    );
    // пустой список при распознанной функции: Chrome не сопоставляет ни `none`, ни `inverted` — `null`
    let inv = strongest(mq("inverted-colors"), &["none", "inverted"]);
    let inv_known = at(v, "media.invertedColorsQuery.bare").and_then(Value::as_str)
        == Some("(inverted-colors)");
    put(
        &mut p,
        &format!("{fm}.inverted_colors"),
        inv.or(inv_known.then_some(Value::Null)),
    );
    put_permissions(&mut p, v);
    // Web Bluetooth: объект есть у эталона, если `bluetooth` — в `navigator.protoKeys`. Ответ
    // `getAvailability` сборщик не снимает (`navigator.bluetoothAvailability` — когда начнёт); без
    // него — `false`, как у хоста без радиомодуля (долг сборщика).
    let has_bluetooth = at(v, "navigator.protoKeys")
        .and_then(Value::as_array)
        .is_some_and(|k| k.iter().any(|k| k.as_str() == Some("bluetooth")));
    if has_bluetooth {
        let avail = at(v, "navigator.bluetoothAvailability").and_then(Value::as_bool).unwrap_or(false);
        put(&mut p, "features.bluetooth.availability", Some(Value::Bool(avail)));
    }
    if s(m, "os").is_some_and(|o| o == "windows") {
        put(&mut p, "input.keyboard_layout", at(v, "keyboard").and_then(crate::keyboard::layout_of).map(Value::from));
    }

    // шрифты: семейства — из queryLocalFonts, умолчания — шрифты, которые Chrome подставил для латиницы
    if let Some(local) = at(v, "fonts.local").and_then(Value::as_array) {
        let mut fam: Vec<&str> = local
            .iter()
            .filter_map(|f| f.get("family")?.as_str())
            .collect();
        fam.sort_unstable();
        fam.dedup();
        put(
            &mut p,
            "fonts.families",
            Some(fam.into_iter().map(Value::from).collect()),
        );
    }
    for (to, from) in [
        ("standard", "(default)"),
        ("serif", "serif"),
        ("sans_serif", "sans-serif"),
        ("monospace", "monospace"),
        ("cursive", "cursive"),
        ("fantasy", "fantasy"),
    ] {
        let name = at(v, &format!("fonts.platform.{from}.latin"))
            .and_then(|l| l.as_array()?.first()?.get("familyName").cloned());
        put(&mut p, &format!("fonts.defaults.{to}"), name);
    }
    // настройка «стандартный шрифт»: значение как в getComputedStyle (имя с пробелами — в кавычках)
    let setting = at(v, "fonts.defaultFamilies.standard")
        .and_then(Value::as_str)
        .map(|s| {
            s.strip_prefix('"')
                .and_then(|t| t.strip_suffix('"'))
                .map_or(s, |t| t)
                .replace("\\\"", "\"")
        });
    put(
        &mut p,
        "fonts.defaults.standard_setting",
        setting.map(Value::from),
    );
    put(
        &mut p,
        "fonts.default_sizes.standard",
        c(v, "fonts.defaultSizes.standard"),
    );
    put(
        &mut p,
        "fonts.default_sizes.fixed",
        c(v, "fonts.defaultSizes.fixed"),
    );

    // запасные шрифты: фактически выбранные Chrome семейства по письменностям
    if let Some(plat) = at(v, "fonts.platform").and_then(Value::as_object) {
        let mut out = Map::new();
        for (probe, scripts) in plat {
            let key = if probe == "(default)" {
                "standard"
            } else {
                probe.as_str()
            };
            if !FALLBACK_GENERICS.contains(&key) {
                continue;
            }
            let Some(scripts) = scripts.as_object() else {
                continue;
            };
            let mut per = Map::new();
            for (name, iso) in FALLBACK_SCRIPTS {
                let list: Vec<Value> = scripts
                    .get(*name)
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(|f| f.get("familyName")?.as_str())
                            .filter(|n| !n.is_empty())
                            .map(Value::from)
                            .collect()
                    })
                    .unwrap_or_default();
                if !list.is_empty() {
                    per.insert((*iso).to_string(), Value::Array(list));
                }
            }
            if !per.is_empty() {
                out.insert(key.to_string(), Value::Object(per));
            }
        }
        if !out.is_empty() {
            put(&mut p, "fonts.fallback", Some(Value::Object(out)));
        }
    }

    put_media(&mut p, v);

    // timing, storage, connection
    let step = at(v, "timing.performanceNowMinStepMs").and_then(Value::as_f64);
    put(
        &mut p,
        "timing.performance_now_resolution_us",
        step.map(|ms| Value::from((ms * 1000.0).round() as u64)),
    );
    let iso = at(v, "timing.isolated.performanceNowMinStepMs").and_then(Value::as_f64);
    put(
        &mut p,
        "timing.performance_now_isolated_resolution_us",
        iso.map(|ms| Value::from((ms * 1000.0).round() as u64)),
    );
    put(
        &mut p,
        "timing.date_now_resolution_ms",
        c(v, "timing.dateNowMinStepMs"),
    );
    put(
        &mut p,
        "storage.quota_bytes",
        c(v, "volatile.storage.estimate.quota"),
    );
    put(
        &mut p,
        "storage.usage_bytes",
        c(v, "volatile.storage.estimate.usage"),
    );
    put(
        &mut p,
        "connection.effective_type",
        c(v, "volatile.connection.effectiveType"),
    );
    // Страница видит значения уже с шумом Blink (соль процесса неизвестна): сырой оценки в
    // эталоне нет, берём значение JS как приближение (запись в gaps, `APPROX_RAW`).
    put_connection_rates(&mut p, v);
    put(&mut p, "connection.save_data", c(v, "connection.saveData"));

    // Предел кучи сборщик не снимает: он следует из объёма памяти (запись в gaps, `JS_HEAP_LIMIT`).
    let heap = at(&p, "navigator.device_memory").and_then(Value::as_f64).and_then(crate::derive::js_heap_size_limit);
    put(&mut p, JS_HEAP_LIMIT, heap.map(Value::from));

    // Батарею сборщик не снимает. Настольная машина (класс — по модели GPU эталона) без неё отвечает по
    // исходнику (запись в gaps, `WINDOWS_DESKTOP_BATTERY`); у ноутбука заряд свой, поля нет.
    let desktop = at(&p, "gpu.unmasked_renderer")
        .and_then(Value::as_str)
        .and_then(crate::catalog::model_by_renderer)
        .is_some_and(|m| m.machine_class == crate::types::MachineClass::Desktop);
    if desktop && s(m, "os").is_some_and(|o| o == "windows") {
        put(&mut p, WINDOWS_DESKTOP_BATTERY, Some(desktop_battery()));
    }

    // Цвета темы сборщик не снимает. Без контрастной темы на Windows это умолчания ОС и Chrome (запись в gaps,
    // `WINDOWS_THEME_COLORS`); при ней цвета выбирает пользователь, поля нет.
    let contrast = at(&p, &format!("{fm}.forced_colors")).and_then(Value::as_str) != Some("none");
    if !contrast && s(m, "os").is_some_and(|o| o == "windows") {
        put(&mut p, WINDOWS_THEME_COLORS, Some(windows_theme_colors()));
    }

    // Сверка собственного вывода с эталоном: бренды и заголовок sec-ch-ua.
    if let (Some(Value::Array(want)), Some(brand)) = (brands, at(&p, "meta.browser.brand")) {
        let got = derive::user_agent_data_brands(major, brand.as_str());
        let want: Vec<(String, String)> = want
            .iter()
            .filter_map(|b| {
                Some((
                    b.get("brand")?.as_str()?.to_string(),
                    b.get("version")?.as_str()?.to_string(),
                ))
            })
            .collect();
        if got != want {
            return Err(format!(
                "userAgentData.brands of the reference {want:?} do not match the Chromium algorithm {got:?}"
            ));
        }
        if let Some(h) = &headers
            && let Some((_, sec)) = h.iter().find(|(n, _)| n == "sec-ch-ua")
            && *sec != derive::sec_ch_ua(major, brand.as_str())
        {
            return Err(format!(
                "sec-ch-ua of the reference `{sec}` does not match the Chromium algorithm"
            ));
        }
    }
    Ok(p)
}

fn resolve<'a>(root: &'a Value, node: &'a Value) -> &'a Value {
    match node
        .get("$ref")
        .and_then(Value::as_str)
        .and_then(|r| r.strip_prefix("#/"))
    {
        Some(path) => path
            .split('/')
            .try_fold(root, |c, k| c.get(k))
            .unwrap_or(node),
        None => node,
    }
}

/// Пути обязательных листьев схемы, которых нет в `have` (`null` считается значением).
fn missing(root: &Value, node: &Value, have: Option<&Value>, path: &str, out: &mut Vec<String>) {
    let node = resolve(root, node);
    match node.get("properties").and_then(Value::as_object) {
        Some(props) => {
            let required: Vec<&str> = node
                .get("required")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            for k in required {
                let sub = &props[k];
                let child = if path.is_empty() {
                    k.to_string()
                } else {
                    format!("{path}.{k}")
                };
                missing(root, sub, have.and_then(|h| h.get(k)), &child, out);
            }
        }
        None => {
            if have.is_none() {
                out.push(path.to_string());
            }
        }
    }
}

/// Строит профиль из эталона. Без `fill` недостающие поля — ошибка; с `fill` они берутся из него.
/// Верхние поля `gpu` (необязательны по схеме, обязательны при доступном WebGL).
const GPU_TOP: [&str; 10] = [
    "vendor",
    "renderer",
    "unmasked_vendor",
    "unmasked_renderer",
    "version",
    "shading_language_version",
    "params",
    "extensions",
    "shader_precisions",
    "drawing_buffer_color_space",
];

/// `connection.rtt_raw_ms` и `connection.downlink_raw_kbps` из `volatile.connection` снимка.
fn put_connection_rates(p: &mut Value, v: &Value) {
    put(
        p,
        "connection.rtt_raw_ms",
        at(v, "volatile.connection.rtt").cloned(),
    );
    put(
        p,
        "connection.downlink_raw_kbps",
        at(v, "volatile.connection.downlink")
            .and_then(Value::as_f64)
            .map(|mbps| Value::from((mbps * 1000.0).round() as u64)),
    );
}

/// Поля `media.*` из `mediaSupport` снимка `values.json` (общие для `build` и `nogpu_from`).
pub fn put_media(p: &mut Value, v: &Value) {
    let c = |root: &Value, path: &str| at(root, path).cloned();
    if let Some(cp) = at(v, "mediaSupport.canPlayType").and_then(Value::as_object) {
        let codecs: Vec<Value> = cp
            .iter()
            .map(|(t, r)| serde_json::json!({ "type": t, "can_play": r }))
            .collect();
        put(p, "media.codecs", Some(Value::Array(codecs)));
    }
    if let Some(ms) = at(v, "mediaSupport.mediaSource").and_then(Value::as_object) {
        let ok: Vec<Value> = ms
            .iter()
            .filter(|(_, r)| **r == Value::Bool(true))
            .map(|(t, _)| Value::from(t.clone()))
            .collect();
        put(p, "media.media_source_types", Some(Value::Array(ok)));
    }
    for (to, from) in [
        ("audio_inputs", "audioinput"),
        ("video_inputs", "videoinput"),
        ("audio_outputs", "audiooutput"),
    ] {
        put(
            p,
            &format!("media.devices.{to}"),
            c(v, &format!("mediaSupport.devices.{from}")),
        );
    }
    if let Some(ks) = at(v, "mediaSupport.keySystems").and_then(Value::as_object) {
        let ok: Vec<Value> = ks
            .iter()
            .filter(|(_, r)| **r == Value::Bool(true))
            .map(|(n, _)| Value::from(n.clone()))
            .collect();
        put(
            p,
            "media.drm.widevine",
            ks.get("com.widevine.alpha").cloned(),
        );
        put(p, "media.drm.key_systems", Some(Value::Array(ok)));
    }
}

pub fn build(r: &RefData, fill: Option<&Value>) -> Result<Built, String> {
    let mut profile = derive_from_ref(r)?;
    let schema: Value = serde_json::from_str(crate::SCHEMA_JSON).map_err(|e| e.to_string())?;
    let mut miss = Vec::new();
    missing(&schema, &schema, Some(&profile), "", &mut miss);
    // Верхние поля gpu необязательны по схеме (у nogpu их нет), но при доступном WebGL эталон
    // обязан их дать: недостающие — такие же пробелы, как обязательные, в порядке схемы.
    if ["gpu.webgl", "gpu.webgl2"]
        .iter()
        .any(|w| at(&profile, w).is_some_and(|v| !v.is_null()))
        || GPU_TOP
            .iter()
            .any(|k| at(&profile, &format!("gpu.{k}")).is_some())
    {
        let sections: Vec<&str> = schema
            .get("required")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let rank = |p: &str| {
            sections
                .iter()
                .position(|k| *k == p.split('.').next().unwrap_or(""))
        };
        let gpu_rank = rank("gpu");
        let at_pos = miss
            .iter()
            .position(|m| rank(m) > gpu_rank)
            .unwrap_or(miss.len());
        let absent: Vec<String> = GPU_TOP
            .iter()
            .map(|k| format!("gpu.{k}"))
            .filter(|path| at(&profile, path).is_none())
            .collect();
        for (i, path) in absent.into_iter().enumerate() {
            miss.insert(at_pos + i, path);
        }
    }
    // Поля, заполненные приближением из эталона (не пробел схемы): в список пробелов, но не ошибка.
    let approx: Vec<String> = APPROX_RAW
        .iter()
        .copied()
        .chain(WINDOWS_RASTER_RULE)
        .chain([WINDOWS_DESKTOP_BATTERY, JS_HEAP_LIMIT, WINDOWS_THEME_COLORS, WEBGL2_SAMPLES])
        .filter(|a| at(&profile, a).is_some())
        .map(str::to_string)
        .collect();
    if miss.is_empty() {
        return Ok(Built {
            profile,
            gaps: approx,
        });
    }
    let Some(fill) = fill else {
        return Err(format!(
            "the reference lacks fields required by the schema ({}):\n  {}",
            miss.len(),
            miss.join("\n  ")
        ));
    };
    let mut absent = Vec::new();
    for path in &miss {
        match at(fill, path) {
            Some(v) => put(&mut profile, path, Some(v.clone())),
            None => absent.push(path.clone()),
        }
    }
    if !absent.is_empty() {
        return Err(format!(
            "absent from both the reference and the draft profile:\n  {}",
            absent.join("\n  ")
        ));
    }
    miss.extend(approx);
    Ok(Built {
        profile,
        gaps: miss,
    })
}

/// Пробы `fonts.platform`, попадающие в `fonts.fallback` (`(default)` → `standard`).
pub const FALLBACK_GENERICS: &[&str] = &[
    "standard",
    "serif",
    "sans-serif",
    "monospace",
    "cursive",
    "fantasy",
    "system-ui",
    "ui-serif",
    "ui-sans-serif",
    "ui-monospace",
    "ui-rounded",
    "math",
    "emoji",
    "fangsong",
];
/// Проба эталона → ключ второго уровня `fonts.fallback` (66 проб на семейство). Старые 11 и
/// `script:<имя>` — ISO 15924; `block:`/`char:`/`plane:` — как в эталоне; `<письм>:<Jpan|Kore|Hans|Hant>` —
/// проба с `lang`. Проба, которой в эталоне нет, пропускается.
#[rustfmt::skip]
pub const FALLBACK_SCRIPTS: &[(&str, &str)] = &[
    ("arabic", "Arab"), ("block:Alchemical_Symbols", "block:Alchemical_Symbols"),
    ("block:Arabic_Mathematical_Alphabetic_Symbols", "block:Arabic_Mathematical_Alphabetic_Symbols"),
    ("block:Arrows", "block:Arrows"), ("block:Dingbats", "block:Dingbats"),
    ("block:Emoticons", "block:Emoticons"),
    ("block:Enclosed_Alphanumeric_Supplement", "block:Enclosed_Alphanumeric_Supplement"),
    ("block:Geometric_Shapes", "block:Geometric_Shapes"),
    ("block:Geometric_Shapes_Extended", "block:Geometric_Shapes_Extended"),
    ("block:Mathematical_Alphanumeric_Symbols", "block:Mathematical_Alphanumeric_Symbols"),
    ("block:Mathematical_Operators", "block:Mathematical_Operators"),
    ("block:Miscellaneous_Mathematical_Symbols_A", "block:Miscellaneous_Mathematical_Symbols_A"),
    ("block:Miscellaneous_Mathematical_Symbols_B", "block:Miscellaneous_Mathematical_Symbols_B"),
    ("block:Miscellaneous_Symbols", "block:Miscellaneous_Symbols"),
    ("block:Miscellaneous_Symbols_And_Arrows", "block:Miscellaneous_Symbols_And_Arrows"),
    ("block:Miscellaneous_Symbols_And_Pictographs", "block:Miscellaneous_Symbols_And_Pictographs"),
    ("block:Miscellaneous_Technical", "block:Miscellaneous_Technical"),
    ("block:Playing_Cards", "block:Playing_Cards"),
    ("block:Supplemental_Arrows_A", "block:Supplemental_Arrows_A"),
    ("block:Supplemental_Arrows_B", "block:Supplemental_Arrows_B"),
    ("block:Supplemental_Mathematical_Operators", "block:Supplemental_Mathematical_Operators"),
    ("block:Transport_And_Map_Symbols", "block:Transport_And_Map_Symbols"),
    ("char:U+263A", "char:U+263A"), ("char:U+263A+FE0E", "char:U+263A+FE0E"),
    ("cyrillic", "Cyrl"), ("devanagari", "Deva"), ("emoji", "Zsye"), ("greek", "Grek"),
    ("han", "Hani"), ("han:Hans", "Hani:Hans"), ("han:Hant", "Hani:Hant"),
    ("han:Jpan", "Hani:Jpan"), ("han:Kore", "Hani:Kore"), ("hangul", "Hang"),
    ("hangul:Hans", "Hang:Hans"), ("hangul:Hant", "Hang:Hant"), ("hangul:Jpan", "Hang:Jpan"),
    ("hangul:Kore", "Hang:Kore"), ("hebrew", "Hebr"), ("kana", "Hira"),
    ("kana:Hans", "Hira:Hans"), ("kana:Hant", "Hira:Hant"), ("kana:Jpan", "Hira:Jpan"),
    ("kana:Kore", "Hira:Kore"), ("latin", "Latn"), ("plane:U+10330", "plane:U+10330"),
    ("plane:U+20000", "plane:U+20000"), ("plane:U+30000", "plane:U+30000"),
    ("script:armenian", "Armn"), ("script:bengali", "Beng"), ("script:ethiopic", "Ethi"),
    ("script:georgian", "Geor"), ("script:gujarati", "Gujr"), ("script:gurmukhi", "Guru"),
    ("script:kannada", "Knda"), ("script:khmer", "Khmr"), ("script:lao", "Laoo"),
    ("script:malayalam", "Mlym"), ("script:myanmar", "Mymr"), ("script:sinhala", "Sinh"),
    ("script:syriac", "Syrc"), ("script:tamil", "Taml"), ("script:telugu", "Telu"),
    ("script:thaana", "Thaa"), ("script:tibetan", "Tibt"), ("thai", "Thai"),
];

/// Сырая оценка сети: из эталона берётся значение `navigator.connection` (с шумом Blink).
const APPROX_RAW: [&str; 2] = ["connection.rtt_raw_ms", "connection.downlink_raw_kbps"];

/// Поля растеризации, заданные правилом платформы Windows (`font_render_params_win.cc:82,88`);
/// как `APPROX_RAW`, перечисляются в пробелах, но не требуют черновика.
const WINDOWS_RASTER_RULE: [&str; 2] = ["fonts.hinting", "fonts.subpixel_positioning"];

/// Предел кучи V8 по объёму памяти; как `APPROX_RAW`, перечисляется в пробелах, но не требует черновика.
const JS_HEAP_LIMIT: &str = "navigator.js_heap_size_limit";

/// Поле батареи настольной Windows; как `APPROX_RAW`, перечисляется в пробелах, но не требует черновика.
const WINDOWS_DESKTOP_BATTERY: &str = "features.battery";

/// Ответ Chrome на Windows без батареи: `ACLineStatus` не `OFFLINE` — `charging`, `BatteryLifePercent` 255 —
/// уровень и время остаются умолчаниями `battery_status.mojom` (`battery_status_manager_win.cc:117-143`). Снято так же на
/// CfT 157.0.8103.78, машина без батареи, 30.12.2026.
fn desktop_battery() -> Value {
    serde_json::json!({ "charging": true, "level": 1, "charging_time": 0, "discharging_time": null })
}

/// Цвета темы Windows; как `APPROX_RAW`, перечисляются в пробелах, но не требуют черновика.
const WINDOWS_THEME_COLORS: &str = "theme_colors";

/// Цвета темы Windows по умолчанию. Светлые Chrome берёт у ОС; их же ждёт на несерверной Windows с темой по умолчанию
/// `content/child/webthemeengine_impl_default_browsertest.cc:125-135` Chromium 157. Тёмные — съёмка
/// CfT 157.0.8103.78, Windows, 31.12.2026; они же — тёмные цвета `DefaultSystemColor` Blink
/// (`core/layout/layout_theme.cc:644-752`). Светлые в съёмке те же.
fn windows_theme_colors() -> Value {
    serde_json::json!({
        "light": {
            "button_face": "#f0f0f0",
            "gray_text": "#6d6d6d",
            "link_text": "#0066cc",
            "active_text": "#0066cc",
            "visited_text": "#0066cc",
        },
        "dark": {
            "button_face": "#6b6b6b",
            "gray_text": "#808080",
            "link_text": "#9e9eff",
            "active_text": "#ff0000",
            "visited_text": "#d0adf0",
        },
    })
}

/// Профиль nogpu (Chrome с `--disable-gpu`) из профиля эталона `base` и `meta.json` съёма
/// `reference/<os-arch>/chrome-<версия>/gpu/nogpu/`. В съёме nogpu только отпечаток (`fp.json`,
/// `fp-pixels.json`) и `meta.json`: `getContext('webgl'|'webgl2')` — `null`, `GL_*` — `null`.
/// Поэтому: `gpu.webgl` и `gpu.webgl2` = `null`, верхних полей `gpu` нет (их у nogpu никто не снимал,
/// из GPU-профиля они не копируются); версия и ОС — из съёма nogpu и обязаны совпасть с `base`;
/// `screen.refresh_rate`, `connection.*_raw_*`, `features.permissions` и `media.*` (`canPlayType`, `MediaSource`, устройства, DRM) — из `values.json`
/// съёма nogpu (`snap_values`; те же правила, что в `build`), `gpu.webgl*` = `null` только если съём
/// сообщает `webgl.available` и `webgl2.available` = false; остальные поля — как в `base` (тот же хост).
/// `gpu.webgpu` — из раздела `webgpu` съёма nogpu (адаптеры `null`), если он есть. Схема профиля не
/// хранит `mediaSupport.decoding` (`powerEfficient`/`smooth`/`supported`). `meta.id` получает суффикс `-nogpu`, `meta.source = "generator"`.
pub fn nogpu_from(base: &Value, snap_meta: &Value, snap_values: &Value) -> Result<Value, String> {
    let sm = |k: &str| snap_meta.get(k).and_then(Value::as_str);
    let flags = snap_meta.get("chrome_flags").and_then(Value::as_array);
    if sm("gpu_class") != Some("nogpu")
        || !flags.is_some_and(|f| f.iter().any(|x| x == "--disable-gpu"))
        || !snap_meta
            .get("gl")
            .and_then(Value::as_object)
            .is_some_and(|g| g.values().all(Value::is_null))
    {
        return Err(
            "meta.json of the capture is not nogpu: requires gpu_class = nogpu, --disable-gpu, GL_* = null".into(),
        );
    }
    let b = |p: &str| at(base, p).and_then(Value::as_str);
    if b("meta.chrome_version") != sm("chrome_version") || b("meta.os.family") != sm("os") {
        return Err(format!(
            "version or OS of the nogpu capture ({:?}, {:?}) does not match the base profile ({:?}, {:?})",
            sm("chrome_version"),
            sm("os"),
            b("meta.chrome_version"),
            b("meta.os.family")
        ));
    }
    if at(snap_values, "webgl.available") != Some(&Value::Bool(false))
        || at(snap_values, "webgl2.available") != Some(&Value::Bool(false))
    {
        return Err("values.json of the nogpu capture: webgl or webgl2 is available".into());
    }
    let mut out = base.clone();
    put_media(&mut out, snap_values);
    put_permissions(&mut out, snap_values);
    put_connection_rates(&mut out, snap_values);
    put(
        &mut out,
        "screen.refresh_rate",
        at(snap_values, "screen.refreshRate").cloned(),
    );
    put(
        &mut out,
        "meta.id",
        Some(format!("{}-nogpu", b("meta.id").unwrap_or_default()).into()),
    );
    put(&mut out, "meta.source", Some("generator".into()));
    let mut gpu = serde_json::json!({ "webgl": null, "webgl2": null });
    put(&mut gpu, "webgpu", webgpu(snap_values));
    put(&mut out, "gpu", Some(gpu));
    Ok(out)
}

/// Откуда брать поле, которое страница сообщить не может (для `.gaps.txt`).
pub fn gap_source(path: &str) -> &'static str {
    match path {
        "fonts.hinting" | "fonts.subpixel_positioning" => {
            "Windows: platform rule in from_ref.rs (WINDOWS_RASTER_RULE: HINTING_MEDIUM and subpixel_positioning, font_render_params_win.cc:82,88 of Chromium 157); other OSes: OS settings and rasterization mode (neither the page nor CDP reports them); measure from a text rendering snapshot"
        }
        "features.battery" => {
            "Windows desktop without a battery: rule in from_ref.rs (WINDOWS_DESKTOP_BATTERY: ComputeWebBatteryStatus, battery_status_manager_win.cc:117-143 of Chromium 157), confirmed by a separate capture of 30.12.2026 (CfT 157.0.8103.78, 3 runs); not in the reference files: the collector should read `navigator.getBattery()`"
        }
        "navigator.js_heap_size_limit" => {
            "V8 heap limit for the device memory: derive::js_heap_size_limit (v8/src/heap/heap.cc), confirmed by a separate capture of 30.12.2026 (CfT 157.0.8103.78, Windows, deviceMemory 32, 3 runs); not in the reference files: the collector should read `performance.memory.jsHeapSizeLimit`"
        }
        "theme_colors" => {
            "Windows theme defaults: rule in from_ref.rs (WINDOWS_THEME_COLORS: content/child/webthemeengine_impl_default_browsertest.cc:125-135 and core/layout/layout_theme.cc:644-752 of Chromium 157), confirmed by a separate capture of 31.12.2026 (CfT 157.0.8103.78, one machine); not in the reference files: the collector should read `getComputedStyle` of these system color words in both color schemes"
        }
        "gpu.webgl2.internalformat_samples" => {
            "separate capture of 01.01.2027 on the same card (catalog/webgl2-samples.json: CfT 157.0.8103.78, 2 runs); not in the reference files: the collector should read `gl.getInternalformatParameter(gl.RENDERBUFFER, format, gl.SAMPLES)` with all extensions enabled"
        }
        "fonts.antialiasing" => {
            "OS settings and rasterization mode (neither the page nor CDP reports them); measure from a text rendering snapshot"
        }
        "gpu.drawing_buffer_color_space" => {
            "values.js does not read `gl.drawingBufferColorSpace` (add it to harness/collect/values.js for webgl and webgl2)"
        }
        "screen.refresh_rate" => {
            "frame rate measurement (requestAnimationFrame interval) by the collector: `screen.refreshRate` in values.json (the collector writes it since 26.11; a reference captured earlier has to be recaptured)"
        }
        "meta.v8_version" | "meta.revision" => {
            "`/json/version` (`V8-Version`) and `Browser.getVersion` (`revision`) of the reference: the collector must write `v8_version` and `revision` to meta.json (harness/collect); for now taken from CfT 157.0.8103.78 captured locally"
        }
        "screen.scrollbar_thickness" => {
            "`geom-box.json` of the reference (`./x collect geom box`): window minus root width on a page taller than the window (`32-long-page.html`); the reference has none: capture it"
        }
        "connection.rtt_raw_ms" | "connection.downlink_raw_kbps" => {
            "approximation: the page cannot see the raw network estimate, so the reference `navigator.connection` value is used (already with Blink noise, process salt unknown); the exact one comes from a capture of rtt/downlink headers on several hosts (ADR 101)"
        }
        "input.wheel_delta_px" => "live input recording: delta of one wheel click, wheel events",
        "input.key_repeat_delay_ms" | "input.key_repeat_interval_ms" => {
            "OS settings or live input recording: keydown intervals with repeat"
        }
        "input.pointer_device" | "input.poll_hz" => {
            "input device and pointer polling rate: live input recording on the reference machine (pointermove events) or an OS query; the draft value is not captured (unverified)"
        }
        "input.double_click_interval_ms" | "input.double_click_radius_px" => {
            "OS settings (Windows: GetDoubleClickTime and SM_CXDOUBLECLK, defaults 500 ms and 4 px, as kDoubleClickTimeMS and kDoubleClickRange in content/common/input/synthetic_mouse_driver.cc:183-184); not captured in the reference (unverified)"
        }
        "net.trust_anchor_ids" | "net.server_padding" => {
            "ClientHello of the reference (`net.client_hello.extensions`, extensions 51764 and 4832): capture the network reference"
        }
        _ => "absent from the reference and the source is not defined",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn geom_box(view: [f64; 3], root_width: f64) -> Value {
        let mut pages = Map::new();
        pages.insert(
            LONG_PAGE.to_string(),
            json!({ "elements": [["0", "html", "block", 0.0, 0.0, root_width, 3000.0]] }),
        );
        json!({ "view": view, "pages": pages })
    }

    #[test]
    fn scrollbar_thickness_from_long_page_root() {
        assert_eq!(
            scrollbar_thickness(&geom_box([945.0, 600.0, 1.0], 930.0)),
            Some(Value::from(15))
        );
        // DPR 1,25: 19 физических px (`ClampRound(15 · 1,25)`) — 15,2 CSS px.
        assert_eq!(
            scrollbar_thickness(&geom_box([945.0, 600.0, 1.25], 929.8)),
            Some(Value::from(15))
        );
        // Накладные полосы: корень во всё окно.
        assert_eq!(
            scrollbar_thickness(&geom_box([945.0, 600.0, 2.0], 945.0)),
            Some(Value::from(0))
        );
        assert_eq!(
            scrollbar_thickness(&json!({ "view": [945, 600, 1], "pages": {} })),
            None
        );
    }
}
