//! Производные значения (ADR 005, правило 3): в профиле не хранятся, вычисляются здесь.

use crate::types::{Arch, OsFamily, Profile};

/// Мажорная версия Chrome из `meta.chrome_version`.
pub fn chrome_major(full: &str) -> Option<u32> {
    full.split('.').next()?.parse().ok()
}

/// `performance.memory.jsHeapSizeLimit` машины с этим `navigator.deviceMemory`; `None` — объём памяти его не
/// определяет. Не короче 8 ГиБ физической памяти V8 упирается в пределы: старое поколение 4 ГиБ
/// (`Heap::OldGenerationSizeFromPhysicalMemory`: половина памяти, не больше `kDefaultMaxHeapSize`) и три полупространства
/// по 32 МиБ (`DefaultMaxSemiSpaceSize`, `Heap::MaxReserved`), `v8/src/heap/heap.cc`. `deviceMemory` 16 — это не меньше
/// 12 ГиБ (`approximated_device_memory.cc`, ближайшая степень двойки), а 8 — от 6 до 12: там предел бывает и ниже.
/// Снято на CfT 157.0.8103.78, Windows, `deviceMemory` 32: ровно это число.
pub fn js_heap_size_limit(device_memory: f64) -> Option<u64> {
    (device_memory >= 16.0).then_some(MAX_JS_HEAP_SIZE_LIMIT)
}

/// Больше предел кучи не бывает ни при какой памяти.
pub const MAX_JS_HEAP_SIZE_LIMIT: u64 = (4096 + 3 * 32) << 20;

/// `navigator.platform`.
pub fn navigator_platform(family: OsFamily, arch: Arch) -> &'static str {
    match (family, arch) {
        (OsFamily::Linux, Arch::X86_64) => "Linux x86_64",
        (OsFamily::Linux, Arch::Aarch64) => "Linux aarch64",
        (OsFamily::Windows, _) => "Win32",
    }
}

/// `navigator.appVersion`: User-Agent без префикса `Mozilla/`.
pub fn navigator_app_version(user_agent: &str) -> &str {
    user_agent.strip_prefix("Mozilla/").unwrap_or(user_agent)
}

/// `navigator.language`.
pub fn navigator_language(p: &Profile) -> &str {
    p.locale.languages.first().map_or("", String::as_str)
}

/// `screen.pixelDepth` равен `screen.colorDepth`.
pub fn screen_pixel_depth(p: &Profile) -> u32 {
    p.screen.color_depth
}

/// Версия WebKit у Chrome постоянна; в CDP (`WebKit-Version`) она не зависит от строки UA.
pub const WEBKIT_VERSION: &str = "537.36";

/// Сокращённый (reduced) User-Agent Chrome для ОС, архитектуры и мажорной версии.
pub fn expected_user_agent(family: OsFamily, arch: Arch, major: u32) -> String {
    let os = match (family, arch) {
        (OsFamily::Linux, Arch::X86_64) => "X11; Linux x86_64",
        // На Linux всегда x86_64, даже на aarch64. Сверено косвенно по
        // blink/renderer/core/execution_context/navigator_base.cc:31,49-50 (navigator.platform
        // «Linux x86_64»); user_agent.cc в refs нет.
        (OsFamily::Linux, Arch::Aarch64) => "X11; Linux x86_64",
        (OsFamily::Windows, _) => "Windows NT 10.0; Win64; x64",
    };
    format!(
        "Mozilla/5.0 ({os}) AppleWebKit/{WEBKIT_VERSION} (KHTML, like Gecko) Chrome/{major}.0.0.0 Safari/537.36"
    )
}

/// `Sec-CH-UA-Platform` без кавычек.
pub fn client_hint_platform(family: OsFamily) -> &'static str {
    match family {
        OsFamily::Linux => "Linux",
        OsFamily::Windows => "Windows",
    }
}

/// `Sec-CH-UA-Arch`.
pub fn client_hint_architecture(arch: Arch) -> &'static str {
    match arch {
        Arch::X86_64 => "x86",
        Arch::Aarch64 => "arm",
    }
}

/// `net::ExpandLanguageList`: после группы региональных вариантов добавляется базовый язык.
fn expand_languages(languages: &[String]) -> Vec<String> {
    let base_of = |l: &str| l.split('-').next().unwrap_or(l).to_owned();
    let mut out: Vec<String> = Vec::new();
    for (i, l) in languages.iter().enumerate() {
        if !out.contains(l) {
            out.push(l.clone());
        }
        if !l.contains('-') || l.starts_with("x-") || l.starts_with("i-") {
            continue;
        }
        let base = base_of(l);
        let next_same = languages.get(i + 1).is_some_and(|n| base_of(n) == base);
        if !next_same && !out.contains(&base) {
            out.push(base);
        }
    }
    out
}

/// Значение `Accept-Language` по списку языков: `en-US,en;q=0.9,ru;q=0.8`.
pub fn accept_language(languages: &[String]) -> String {
    let mut out = String::new();
    for (i, l) in expand_languages(languages).iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(l);
        if i > 0 {
            let q = 10usize.saturating_sub(i).max(1);
            out.push_str(&format!(";q=0.{q}"));
        }
    }
    out
}

/// Профиль TLS/HTTP2 для мажорной версии: `chrome<N>`.
pub fn network_profile_name(major: u32) -> String {
    format!("chrome{major}")
}

const GREASE_CHARS: [&str; 11] = [" ", "(", ":", "-", ".", "/", ")", ";", "=", "?", "_"];
const GREASE_VERSIONS: [&str; 3] = ["8", "99", "24"];
const ORDERS3: [[usize; 3]; 6] = [
    [0, 1, 2],
    [0, 2, 1],
    [1, 0, 2],
    [1, 2, 0],
    [2, 0, 1],
    [2, 1, 0],
];

/// Перестановка Chromium (`GetRandomOrder`): элемент `i` исходного списка встаёт на место `order[i]`.
fn brand_order(seed: usize, size: usize) -> Vec<usize> {
    match size {
        2 => vec![seed % 2, (seed + 1) % 2],
        3 => ORDERS3[seed % ORDERS3.len()].to_vec(),
        _ => unreachable!("brand list: 2 or 3 elements"),
    }
}

/// `GenerateBrandVersionList` Chromium: GREASE, Chromium и (если есть) бренд сборки; затем перестановка по мажорной версии.
fn brand_pairs(major: u32, brand: Option<&str>, full: Option<&str>) -> Vec<(String, String)> {
    let seed = major as usize;
    let grease = format!(
        "Not{}A{}Brand",
        GREASE_CHARS[seed % GREASE_CHARS.len()],
        GREASE_CHARS[(seed + 1) % GREASE_CHARS.len()]
    );
    let gv = GREASE_VERSIONS[seed % GREASE_VERSIONS.len()];
    let (grease_v, real_v) = match full {
        Some(f) => (format!("{gv}.0.0.0"), f.to_string()),
        None => (gv.to_string(), major.to_string()),
    };
    let mut list = vec![(grease, grease_v), ("Chromium".to_string(), real_v.clone())];
    if let Some(b) = brand {
        list.push((b.to_string(), real_v));
    }
    let order = brand_order(seed, list.len());
    let mut slots: Vec<(String, String)> = vec![Default::default(); list.len()];
    for (i, item) in list.into_iter().enumerate() {
        slots[order[i]] = item;
    }
    slots
}

fn brand_list(major: u32, brand: Option<&str>, full: Option<&str>) -> String {
    brand_pairs(major, brand, full)
        .iter()
        .map(|(b, v)| format!("\"{b}\";v=\"{v}\""))
        .collect::<Vec<_>>()
        .join(", ")
}

/// `navigator.userAgentData.brands`: пары (бренд, мажорная версия) в порядке `Sec-CH-UA`.
pub fn user_agent_data_brands(major: u32, brand: Option<&str>) -> Vec<(String, String)> {
    brand_pairs(major, brand, None)
}

/// Заголовок `Sec-CH-UA`; `brand` — `meta.browser.brand` (`None` для Chromium и Chrome for Testing).
pub fn sec_ch_ua(major: u32, brand: Option<&str>) -> String {
    brand_list(major, brand, None)
}

/// `Sec-CH-UA-Full-Version-List`.
pub fn sec_ch_ua_full_version_list(major: u32, brand: Option<&str>, full_version: &str) -> String {
    brand_list(major, brand, Some(full_version))
}

/// `GetFormFactorsClientHint` (user_agent_utils.cc): по биту `mobile`; XR — только Android.
/// Общий источник заголовка `sec-ch-ua-form-factors` и `getHighEntropyValues(['formFactors'])`.
pub fn form_factors(mobile: bool) -> Vec<&'static str> {
    vec![if mobile { "Mobile" } else { "Desktop" }]
}

/// Значение `Sec-CH-UA-Form-Factors`: структурированный список строк (RFC 8941).
pub fn sec_ch_ua_form_factors(mobile: bool) -> String {
    form_factors(mobile)
        .iter()
        .map(|f| format!("\"{f}\""))
        .collect::<Vec<_>>()
        .join(", ")
}

/// `Sec-CH-UA-Mobile`.
pub fn sec_ch_ua_mobile(mobile: bool) -> &'static str {
    if mobile { "?1" } else { "?0" }
}

/// FNV-1a 64 бита: стабильный вывод солей из `meta.id` (не хеш Chromium).
fn seed_hash(id: &str, label: &str) -> u64 {
    let mut h: u64 = 14695981039346656037;
    for b in id.bytes().chain(std::iter::once(0)).chain(label.bytes()) {
        h = (h ^ u64::from(b)).wrapping_mul(1099511628211);
    }
    h
}

/// Соль шума `rtt`/`downlink` в заголовках: `RandIntInclusive(1, kMaxRandomNumbers = 21)`
/// (`content/browser/client_hints/client_hints.cc`). У Chrome случайна на процесс; здесь —
/// детерминированный вывод из зерна профиля (`meta.id`), диапазон как у Chrome (ADR 101).
pub fn header_salt(p: &Profile) -> u8 {
    (seed_hash(&p.meta.id, "client-hints-salt") % 21) as u8 + 1
}

/// Соль шума `navigator.connection` в Blink: `RandIntInclusive(1, 20)`
/// (`network_state_notifier.h`, `randomization_salt_`); вывод из `meta.id`, независим от заголовочной.
pub fn blink_salt(p: &Profile) -> u8 {
    (seed_hash(&p.meta.id, "blink-network-salt") % 20) as u8 + 1
}
