// Перенесённая логика Chromium 157.0.8103.78 (ADR 010 п. 5), файл
// components/embedder_support/user_agent_utils.cc (GenerateBrandVersionList, GetGreasedUserAgentBrandVersion,
// GetRandomOrder, ShuffleBrandList); лицензия Chromium — third_party/chromium-data/LICENSE.
// Copyright 2018 The Chromium Authors. Use of this source code is governed by a BSD-style license
// that can be found in the LICENSE file.
//
//! Ожидание брендов для ворот `./x net` и `./x fp` (решение №34 п.2): эталон снят с Chrome for Testing
//! (бренд только «Chromium»), а профиль прогона может быть брендированным («Google Chrome»). Ожидание
//! считается здесь же независимой копией алгоритма — не вызовом крейта `profile`. Закрытый список полей,
//! для которых эталон заменяется ожиданием, — только в этом файле (`expect_net`, `expect_ua_data`);
//! всё прочее сравнивается с эталоном побайтно.

use serde_json::{json, Value};
use std::path::Path;

pub type Brands = Vec<(String, String)>;

const GREASEY_CHARS: [&str; 11] = [" ", "(", ":", "-", ".", "/", ")", ";", "=", "?", "_"];
const GREASED_VERSIONS: [&str; 3] = ["8", "99", "24"];
const ORDERS3: [[usize; 3]; 6] = [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]];
const ORDERS4: [[usize; 4]; 24] = [
    [0, 1, 2, 3], [0, 1, 3, 2], [0, 2, 1, 3], [0, 2, 3, 1], [0, 3, 1, 2], [0, 3, 2, 1],
    [1, 0, 2, 3], [1, 0, 3, 2], [1, 2, 0, 3], [1, 2, 3, 0], [1, 3, 0, 2], [1, 3, 2, 0],
    [2, 0, 1, 3], [2, 0, 3, 1], [2, 1, 0, 3], [2, 1, 3, 0], [2, 3, 0, 1], [2, 3, 1, 0],
    [3, 0, 1, 2], [3, 0, 2, 1], [3, 1, 0, 2], [3, 1, 2, 0], [3, 2, 0, 1], [3, 2, 1, 0],
];

fn random_order(seed: usize, size: usize) -> Vec<usize> {
    match size {
        2 => vec![seed % 2, (seed + 1) % 2],
        3 => ORDERS3[seed % 6].to_vec(),
        4 => ORDERS4[seed % 24].to_vec(),
        _ => unreachable!("Chromium: размер списка брендов 2..=4"),
    }
}

fn greased(seed: usize, full: bool) -> (String, String) {
    let n = GREASEY_CHARS.len();
    let brand = format!("Not{}A{}Brand", GREASEY_CHARS[seed % n], GREASEY_CHARS[(seed + 1) % n]);
    let v = GREASED_VERSIONS[seed % GREASED_VERSIONS.len()];
    (brand, if full { format!("{v}.0.0.0") } else { v.to_string() })
}

/// `GenerateBrandVersionList`: `version` — версия бренда и Chromium (мажор или полная), `full` — вид версии заглушки.
pub fn generate(seed: usize, brand: Option<&str>, version: &str, full: bool, additional: Option<(&str, &str)>) -> Brands {
    let mut list = vec![greased(seed, full), ("Chromium".to_string(), version.to_string())];
    if let Some(b) = brand {
        list.push((b.to_string(), version.to_string()));
    }
    if let Some((b, v)) = additional {
        list.push((b.to_string(), v.to_string()));
    }
    let order = random_order(seed, list.len());
    let mut out = vec![(String::new(), String::new()); list.len()];
    for (i, item) in list.into_iter().enumerate() {
        out[order[i]] = item;
    }
    out
}

/// `SerializeBrandMajorVersionList` / `SerializeBrandFullVersionList`: `"B";v="V", …`.
pub fn serialize(list: &Brands) -> String {
    list.iter().map(|(b, v)| format!("\"{b}\";v=\"{v}\"")).collect::<Vec<_>>().join(", ")
}

/// Бренд и версия профиля прогона и вычисленные из них ожидания.
pub struct Expect {
    pub brand: Option<String>,
    pub version: String,
    major: Brands,
    full: Brands,
}

impl Expect {
    pub fn new(brand: Option<&str>, version: &str) -> Result<Expect, String> {
        let major: usize = version
            .split('.')
            .next()
            .and_then(|m| m.parse().ok())
            .filter(|_| version.split('.').count() == 4)
            .ok_or(format!("версия профиля «{version}» не вида N.N.N.N"))?;
        Ok(Expect {
            brand: brand.map(str::to_string),
            version: version.to_string(),
            major: generate(major, brand, &major.to_string(), false, None),
            full: generate(major, brand, version, true, None),
        })
    }

    /// Читает `meta.browser.brand` и `meta.chrome_version` из файла профиля (JSON).
    pub fn from_profile(path: &Path) -> Result<Expect, String> {
        let t = std::fs::read_to_string(path).map_err(|e| format!("профиль {}: {e}", path.display()))?;
        let v: Value = serde_json::from_str(&t).map_err(|e| format!("профиль {}: {e}", path.display()))?;
        let version = v["meta"]["chrome_version"].as_str().ok_or("в профиле нет meta.chrome_version")?;
        Expect::new(v["meta"]["browser"]["brand"].as_str(), version)
    }

    /// Строка для вывода ворот: подмена ожидания должна быть видна.
    pub fn line(&self) -> String {
        format!(
            "бренды: сравнены с алгоритмом (brand={}, версия={})",
            self.brand.as_deref().unwrap_or("нет"),
            self.version
        )
    }

    pub fn sec_ch_ua(&self) -> String {
        serialize(&self.major)
    }

    pub fn sec_ch_ua_full_version_list(&self) -> String {
        // у заглушки версия «<gv>.0.0.0», у Chromium и бренда — полная версия профиля
        serialize(&self.full)
    }

    fn json_list(l: &Brands) -> Value {
        Value::Array(l.iter().map(|(b, v)| json!({"brand": b, "version": v})).collect())
    }

    /// Поля `./x net`: заголовки `sec-ch-ua`, `sec-ch-ua-full-version-list`, `sec-ch-ua-full-version`
    /// (строки «имя: значение» в эталоне; решение №34). Остальные строки не трогаются.
    pub fn expect_net(&self, v: &mut Value) {
        match v {
            Value::Object(m) => m.values_mut().for_each(|x| self.expect_net(x)),
            Value::Array(a) => a.iter_mut().for_each(|x| {
                let Some(s) = x.as_str() else { return self.expect_net(x) };
                let want = [
                    ("sec-ch-ua: ", self.sec_ch_ua()),
                    ("sec-ch-ua-full-version-list: ", self.sec_ch_ua_full_version_list()),
                    ("sec-ch-ua-full-version: ", format!("\"{}\"", self.version)),
                ];
                if let Some((p, val)) = want.iter().find(|(p, _)| s.starts_with(p)) {
                    *x = json!(format!("{p}{val}"));
                }
            }),
            _ => {}
        }
    }

    /// Поля `./x fp`: `userAgentData.brands`, `json.brands`, `highEntropy.*.brands`,
    /// `highEntropy.fullVersionList.fullVersionList`, `highEntropy.uaFullVersion.uaFullVersion`
    /// (решение №34). Заменяются только присутствующие в эталоне ключи.
    pub fn expect_ua_data(&self, v: &mut Value) {
        match v {
            Value::Object(m) => {
                if let Some(u) = m.get_mut("userAgentData").filter(|u| u.is_object()) {
                    self.fix_ua_object(u);
                }
                m.iter_mut().filter(|(k, _)| *k != "userAgentData").for_each(|(_, x)| self.expect_ua_data(x));
            }
            Value::Array(a) => a.iter_mut().for_each(|x| self.expect_ua_data(x)),
            _ => {}
        }
    }

    fn fix_ua_object(&self, u: &mut Value) {
        let brands = Self::json_list(&self.major);
        let set = |o: &mut Value, k: &str, val: Value| {
            if let Some(slot) = o.get_mut(k) {
                *slot = val;
            }
        };
        set(u, "brands", brands.clone());
        if let Some(j) = u.get_mut("json") {
            set(j, "brands", brands.clone());
        }
        if let Some(h) = u.get_mut("highEntropy").and_then(Value::as_object_mut) {
            for (_, hint) in h.iter_mut() {
                set(hint, "brands", brands.clone());
            }
            if let Some(f) = h.get_mut("fullVersionList") {
                set(f, "fullVersionList", Self::json_list(&self.full));
            }
            if let Some(f) = h.get_mut("uaFullVersion") {
                set(f, "uaFullVersion", json!(self.version));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(seed: usize, brand: Option<&str>, v: &str, full: bool, add: Option<(&str, &str)>) -> String {
        serialize(&generate(seed, brand, v, full, add))
    }

    // user_agent_utils_unittest.cc:464-477, 480-504
    #[test]
    fn chromium_unittest_vectors() {
        assert_eq!(list(84, None, "84", false, None), r#""Not;A=Brand";v="8", "Chromium";v="84""#);
        assert_eq!(list(84, None, "84.0.0.0", true, None), r#""Not;A=Brand";v="8.0.0.0", "Chromium";v="84.0.0.0""#);
        assert_eq!(list(85, None, "85", false, None), r#""Chromium";v="85", "Not=A?Brand";v="99""#);
        assert_eq!(list(85, None, "85.0.0.0", true, None), r#""Chromium";v="85.0.0.0", "Not=A?Brand";v="99.0.0.0""#);
    }

    // user_agent_utils_unittest.cc:507-570 (с дополнительным брендом: четыре элемента)
    #[test]
    fn chromium_unittest_vectors_additional_brand() {
        let a = Some(("Add Brand", "1"));
        let af = Some(("Add Brand", "1.0.0.0"));
        assert_eq!(list(84, None, "84", false, a), r#""Not;A=Brand";v="8", "Chromium";v="84", "Add Brand";v="1""#);
        assert_eq!(
            list(84, Some("Product Brand"), "84", false, a),
            r#""Chromium";v="84", "Product Brand";v="84", "Not;A=Brand";v="8", "Add Brand";v="1""#
        );
        assert_eq!(
            list(86, Some("Product Brand"), "84.0.0.0", true, af),
            r#""Product Brand";v="84.0.0.0", "Chromium";v="84.0.0.0", "Not?A_Brand";v="24.0.0.0", "Add Brand";v="1.0.0.0""#
        );
    }

    // refs/chromium-157.0.8103.78/net/http/http_request_headers_perftest.cc:30-32 — настоящий заголовок Sec-Ch-Ua Chrome 117
    #[test]
    fn real_chrome_117_header() {
        assert_eq!(
            list(117, Some("Google Chrome"), "117", false, None),
            r#""Google Chrome";v="117", "Not;A=Brand";v="8", "Chromium";v="117""#
        );
    }

    fn reference(platform: &str, file: &str) -> Value {
        let p = crate::root().join("reference").join(platform).join("chrome-157.0.8103.78").join(file);
        serde_json::from_str(&std::fs::read_to_string(p).expect("эталон")).expect("JSON")
    }

    fn header(v: &Value, name: &str, out: &mut Vec<String>) {
        match v {
            Value::String(s) if s.starts_with(&format!("{name}: ")) => out.push(s.clone()),
            Value::Array(a) => a.iter().for_each(|x| header(x, name, out)),
            Value::Object(m) => m.values().for_each(|x| header(x, name, out)),
            _ => {}
        }
    }

    // Самопроверка переноса на настоящих данных: бренд «Chromium» один (CfT) — алгоритм обязан
    // побайтно воспроизвести бренды эталона обеих платформ.
    #[test]
    fn reproduces_cft_reference() {
        for platform in ["linux-x64", "windows-x64"] {
            let meta = reference(platform, "meta.json");
            let full = meta["chrome_version"].as_str().or(meta["version"].as_str()).unwrap_or("157.0.8103.78");
            let e = Expect::new(None, full).expect("версия");
            let (mut ua, mut fl) = (vec![], vec![]);
            let net = reference(platform, "net.json");
            header(&net, "sec-ch-ua", &mut ua);
            header(&reference(platform, "subresources.json"), "sec-ch-ua", &mut ua);
            header(&net, "sec-ch-ua-full-version-list", &mut fl);
            assert!(!ua.is_empty(), "{platform}: в эталоне нет sec-ch-ua");
            ua.iter().for_each(|s| assert_eq!(s, &format!("sec-ch-ua: {}", e.sec_ch_ua()), "{platform}"));
            fl.iter()
                .for_each(|s| assert_eq!(s, &format!("sec-ch-ua-full-version-list: {}", e.sec_ch_ua_full_version_list())));
            // подмена эталона ожиданием для профиля «как CfT» ничего не меняет
            for f in ["net.json", "subresources.json", "values.json"] {
                let (orig, mut fixed) = (reference(platform, f), reference(platform, f));
                e.expect_net(&mut fixed);
                e.expect_ua_data(&mut fixed);
                assert_eq!(orig, fixed, "{platform}/{f}");
            }
        }
    }

    #[test]
    fn branded_profile_changes_only_listed_fields() {
        let e = Expect::new(Some("Google Chrome"), "157.0.8103.79").expect("версия");
        assert_eq!(e.sec_ch_ua(), r#""Not-A.Brand";v="99", "Google Chrome";v="157", "Chromium";v="157""#);
        assert_eq!(
            e.sec_ch_ua_full_version_list(),
            r#""Not-A.Brand";v="99.0.0.0", "Google Chrome";v="157.0.8103.79", "Chromium";v="157.0.8103.79""#
        );
        let mut got = json!(["sec-ch-ua: x", "sec-ch-ua-mobile: ?0", "sec-ch-ua-full-version: \"1\"", "user-agent: u"]);
        e.expect_net(&mut got);
        assert_eq!(got[1], "sec-ch-ua-mobile: ?0");
        assert_eq!(got[2], "sec-ch-ua-full-version: \"157.0.8103.79\"");
        assert_eq!(got[3], "user-agent: u");
        assert_eq!(got[0], format!("sec-ch-ua: {}", e.sec_ch_ua()));
        let mut ua = json!({"navigator": {"userAgentData": {"mobile": false, "brands": [], "json": {"brands": [], "mobile": false},
            "highEntropy": {"platform": {"brands": [], "platform": "Windows"}, "uaFullVersion": {"brands": [], "uaFullVersion": "x"},
            "fullVersionList": {"brands": [], "fullVersionList": []}}}}});
        e.expect_ua_data(&mut ua);
        let u = &ua["navigator"]["userAgentData"];
        assert_eq!(u["brands"][1], json!({"brand": "Google Chrome", "version": "157"}));
        assert_eq!(u["json"]["brands"].as_array().map(Vec::len), Some(3));
        assert_eq!(u["highEntropy"]["platform"]["platform"], "Windows");
        assert_eq!(u["highEntropy"]["uaFullVersion"]["uaFullVersion"], "157.0.8103.79");
        assert_eq!(u["highEntropy"]["fullVersionList"]["fullVersionList"][1]["version"], "157.0.8103.79");
        assert_eq!(u["mobile"], false);
    }

    #[test]
    fn bad_version_is_rejected() {
        assert!(Expect::new(None, "157").is_err());
    }
}
