#![forbid(unsafe_code)]
//! Короткий файл профиля (ADR 138). Развёрнутые значения сверяются с суммами, снятыми генератором
//! из pc/main c0db5dbb до появления короткого формата (`data/gen-sums.txt`), а не с собственной развёрткой.

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;
use untra_profile::r#gen::{GpuChoice, Opts, generate, to_text};
use untra_profile::short::ShortFile;
use untra_profile::types::MachineClass;
use untra_profile::{catalog, edit, load, validate};

const SUMS: &str = include_str!("data/gen-sums.txt");
/// SHA-256 выпущенного каталога версии 1.
const V1_SHA256: &str = "8855949c918beb3bbdd39f59c03bd2315f685d99855ecda2cb7a7d4857b3c3d8";
/// SHA-256 выпущенного каталога версии 2.
const V2_SHA256: &str = "066445d8219be1c90f7d4908194528b4e3520aa150fbeee2df2fe35d0062d6e5";
/// SHA-256 выпущенного каталога версии 3.
const V3_SHA256: &str = "924b2cb1cbe10b3c11c986d33463fbf35ab60d35e4546180dae7f5d7c9183310";
/// SHA-256 выпущенного каталога версии 4.
const V4_SHA256: &str = "d34f56673c9c02276cee1f6a777fb59a6547aa4faa2ff903b294c636294e786e";
/// SHA-256 выпущенного каталога версии 5.
const V5_SHA256: &str = "046d00b52cead1ec7a03d9b58a4a458d4f711d9dfa4dc91731708d8f3bee74f3";
/// `performance.memory.jsHeapSizeLimit`, снятый на CfT 157 (Windows, `deviceMemory` 32).
const HEAP_LIMIT: u64 = 4_395_630_592;

/// Убирает из полного вида поля, которые каталог 3 добавил к каталогу 2, сверив их значения: раскладка и предел кучи
/// (при памяти от 16 ГБ) — у всех, если `all`; `battery` — должна ли она быть (настольные).
fn without_v3(v: &mut Value, all: bool, battery: bool) {
    let limit = v["navigator"].as_object_mut().unwrap().remove("js_heap_size_limit");
    let known = all && v["navigator"]["device_memory"].as_f64().unwrap() >= 16.0;
    assert_eq!(limit, known.then(|| json!(HEAP_LIMIT)));
    let layout_was = v["input"].as_object_mut().unwrap().remove("keyboard_layout");
    assert_eq!(layout_was, all.then(|| json!("us")));
    let was = v["features"].as_object_mut().unwrap().remove("battery");
    let want = json!({ "charging": true, "level": 1.0, "charging_time": 0.0, "discharging_time": null });
    assert_eq!(was, battery.then_some(want));
}

/// Убирает пометку каталога 4: предел кучи при памяти 16 ГБ выведен, а не снят; у другой памяти её нет.
fn without_heap_note(v: &mut Value) {
    let derived = v["navigator"]["device_memory"].as_f64() == Some(16.0);
    let list = v["meta"]["generator"]["unverified"].as_array_mut().unwrap();
    let was = list.len();
    list.retain(|f| f != "navigator.js_heap_size_limit");
    assert_eq!(was - list.len(), usize::from(derived));
}

/// Убирает `theme_colors`, который каталог 5 добавил к каталогу 4, сверив значения.
fn without_theme(v: &mut Value) {
    let want = json!({
        "light": { "button_face": "#f0f0f0", "gray_text": "#6d6d6d", "link_text": "#0066cc", "active_text": "#0066cc", "visited_text": "#0066cc" },
        "dark": { "button_face": "#6b6b6b", "gray_text": "#808080", "link_text": "#9e9eff", "active_text": "#ff0000", "visited_text": "#d0adf0" },
    });
    assert_eq!(v.as_object_mut().unwrap().remove("theme_colors"), Some(want));
}

/// Убирает списки `SAMPLES`, которые каталог 6 добавил к каталогу 5 картам NVIDIA; у прочих карт их нет.
fn without_samples(v: &mut Value, nvidia: bool) {
    let was = v["gpu"]["webgl2"].as_object_mut().unwrap().remove("internalformat_samples");
    assert_eq!(was.is_some(), nvidia);
}

/// Каталог 6 назвал `gpu.webgl2` неподтверждённым и у моделей NVIDIA и Intel без своей съёмки; у AMD так было всегда.
fn webgl2_named_since_v6(id: &str) -> bool {
    !id.starts_with("amd-") && id != "nvidia-rtx-5070"
}

/// Убирает эту пометку; `named` — должна ли она быть.
fn without_webgl2_note(v: &mut Value, named: bool) {
    let list = v["meta"]["generator"]["unverified"].as_array_mut().unwrap();
    assert_eq!(list.iter().filter(|f| *f == "gpu.webgl2").count(), usize::from(named));
    list.retain(|f| f != "gpu.webgl2");
}

/// Правка памяти 8 → 32 даёт предел кучи, который у машины с 32 ГБ и есть, — в полном файле и в коротком; файл
/// каталога 3 остаётся при своих значениях.
#[test]
fn heap_limit_appears_when_the_memory_grows() {
    let limit = |text: &str| load(text).unwrap().navigator.js_heap_size_limit;
    let p = (0..).map(|s| generate(&any(s)).unwrap()).find(|p| p.navigator.device_memory == 8.0).unwrap();
    let file = ShortFile::of(&p).unwrap();
    for text in [to_text(&p).unwrap(), file.to_text().unwrap()] {
        assert_eq!(limit(&text), None);
        let grown = set(&text, "navigator.device_memory", "32");
        assert_eq!(limit(&grown), Some(HEAP_LIMIT), "{grown}");
        assert_eq!(limit(&set(&grown, "navigator.device_memory", "8")), None);
    }
    let old = ShortFile { catalog: 3, ..file }.to_text().unwrap();
    assert_eq!(limit(&set(&old, "navigator.device_memory", "32")), None);
}

/// Предел, записанный в `edits` вместе с памятью, остаётся; следующая правка памяти его заменяет.
#[test]
fn heap_limit_written_by_hand_survives_the_memory_edit() {
    let p = (0..).map(|s| generate(&any(s)).unwrap()).find(|p| p.navigator.device_memory == 32.0).unwrap();
    let mut file = ShortFile::of(&p).unwrap();
    file.edits.insert("navigator.device_memory".into(), json!(8));
    file.edits.insert("navigator.js_heap_size_limit".into(), json!(2_000_000_000_u64));
    let text = file.to_text().unwrap();
    assert_eq!(load(&text).unwrap().navigator.js_heap_size_limit, Some(2_000_000_000));
    let text = set(&text, "navigator.device_memory", "16");
    assert_eq!(load(&text).unwrap().navigator.js_heap_size_limit, Some(HEAP_LIMIT));
    let v: Value = serde_json::from_str(&text).unwrap();
    assert!(v["edits"].get("navigator.js_heap_size_limit").is_none(), "{text}");
}

/// Правки одной командой в полном и в коротком файле: профиль один и тот же.
fn set_both(pairs: &[(&str, &str)]) -> untra_profile::Profile {
    let p = (0..).map(|s| generate(&any(s)).unwrap()).find(|p| p.navigator.device_memory == 32.0).unwrap();
    let pairs: Vec<(String, String)> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let [full, file] = [to_text(&p).unwrap(), ShortFile::of(&p).unwrap().to_text().unwrap()]
        .map(|t| load(&edit::apply(&t, &pairs).unwrap_or_else(|e| panic!("{pairs:?}: {e}"))).unwrap());
    assert_eq!(full.hash(), file.hash(), "{pairs:?}");
    full
}

/// Раздел из `set_both` без правок с заменёнными полями — как его правит пользователь.
fn section(name: &str, fields: &[(&str, Value)]) -> String {
    let mut v = serde_json::to_value(set_both(&[])).unwrap()[name].take();
    fields.iter().for_each(|(k, x)| v[*k] = x.clone());
    v.to_string()
}

/// Раздел целиком выводит то же, что поле.
#[test]
fn a_section_derives_the_same_as_its_field() {
    let by_field = set_both(&[("locale.languages", "de-DE,de")]);
    assert_eq!((by_field.net.accept_language.as_str(), by_field.locale.ui.as_str()), ("de-DE,de;q=0.9", "de"));
    let locale = section("locale", &[("languages", json!(["de-DE", "de"]))]);
    assert_eq!(set_both(&[("locale", &locale)]).hash(), by_field.hash());
    // Прежний `Accept-Language`, приехавший вместе с разделом, явным не считается.
    let net = section("net", &[]);
    let (locale, net) = (("locale", locale.as_str()), ("net", net.as_str()));
    for pairs in [[locale, net], [net, locale]] {
        assert_eq!(set_both(&pairs).hash(), by_field.hash());
    }
    let old = section("locale", &[]);
    assert_eq!(set_both(&[("locale.languages", "de-DE"), ("locale", &old)]).hash(), set_both(&[]).hash());
    let navigator = section("navigator", &[("device_memory", json!(8))]);
    let less = set_both(&[("navigator", &navigator)]);
    assert_eq!(less.navigator.js_heap_size_limit, None);
    assert_eq!(less.hash(), set_both(&[("navigator.device_memory", "8")]).hash());
}

/// Заданное явно остаётся при любом порядке ключей — полем и разделом.
#[test]
fn an_explicit_value_is_kept_in_any_order() {
    let locale = section("locale", &[("languages", json!(["de-DE"])), ("ui", json!("fr"))]);
    let net = section("net", &[("accept_language", json!("xx"))]);
    let navigator = section("navigator", &[("device_memory", json!(8)), ("js_heap_size_limit", json!(2_000_000_000_u64))]);
    for mut pairs in [
        [("net.accept_language", "xx"), ("locale.languages", "de-DE")],
        [("net", net.as_str()), ("locale.languages", "de-DE")],
        [("net.accept_language", "xx"), ("locale", locale.as_str())],
    ] {
        for _ in 0..2 {
            let p = set_both(&pairs);
            assert_eq!((p.net.accept_language.as_str(), p.locale.languages.join(",")), ("xx", "de-DE".into()), "{pairs:?}");
            assert_eq!(p.locale.ui, if pairs.iter().any(|(k, _)| *k == "locale") { "fr" } else { "de" });
            pairs.reverse();
        }
    }
    let mut pairs = [("navigator.js_heap_size_limit", "2000000000"), ("navigator.device_memory", "8")];
    for _ in 0..2 {
        assert_eq!(set_both(&pairs).navigator.js_heap_size_limit, Some(2_000_000_000), "{pairs:?}");
        pairs.reverse();
    }
    assert_eq!(set_both(&[("navigator", &navigator)]).navigator.js_heap_size_limit, Some(2_000_000_000));
}

/// Убранный из `media_source_types` тип попадает в отвергнутые, возвращённый — уходит оттуда; полем и разделом.
#[test]
fn a_removed_media_source_type_is_refused() {
    let base = set_both(&[]);
    assert!(base.media.media_source_refused.is_empty() && !to_text(&base).unwrap().contains("media_source_refused"));
    let all = base.media.media_source_types.clone();
    let list = |types: &[String]| serde_json::to_string(types).unwrap();
    let (whole, less, gone) = (list(&all), list(&all[1..]), &all[..1]);
    const TYPES: &str = "media.media_source_types";
    const REFUSED: &str = "media.media_source_refused";

    let by_field = set_both(&[(TYPES, &less)]);
    assert_eq!((&by_field.media.media_source_types[..], &by_field.media.media_source_refused[..]), (&all[1..], gone));
    let media = section("media", &[("media_source_types", json!(all[1..]))]);
    assert_eq!(set_both(&[("media", &media)]).hash(), by_field.hash());
    let old = section("media", &[]);
    for back in [(TYPES, whole.as_str()), ("media", old.as_str())] {
        assert_eq!(set_both(&[(TYPES, &less), back]).hash(), base.hash());
    }
    // Двумя командами: список исчезает и из короткого файла.
    for text in [to_text(&base).unwrap(), ShortFile::of(&base).unwrap().to_text().unwrap()] {
        let removed = set(&text, TYPES, &less);
        assert_eq!(load(&removed).unwrap().media.media_source_refused, gone);
        for (key, value) in [(TYPES, &whole), (REFUSED, &"[]".to_string())] {
            let out = set(&removed, key, value);
            assert!(!out.contains("media_source_refused"), "{key}");
            assert_eq!(out.contains("\"media\":"), text.contains("\"media\":"), "{key}: раздел записан целиком");
        }
    }
    // Явный список остаётся при любом порядке; тип в обоих списках — совет.
    for pairs in [[(TYPES, less.as_str()), (REFUSED, "[\"x/y\"]")], [(REFUSED, "[\"x/y\"]"), (TYPES, less.as_str())]] {
        assert_eq!(set_both(&pairs).media.media_source_refused, ["x/y"]);
    }
    for pairs in [[(TYPES, less.as_str()), (REFUSED, "[]")], [(REFUSED, "[]"), (TYPES, less.as_str())]] {
        assert!(set_both(&pairs).media.media_source_refused.is_empty());
    }
    let both = set_both(&[(REFUSED, &list(gone))]);
    assert_eq!(both.media.media_source_types, all);
    assert!(untra_profile::lint(&both).iter().any(|v| v.rule == "media-source-refused"));
    assert!(!untra_profile::lint(&by_field).iter().any(|v| v.rule == "media-source-refused"));
}

/// Возвращённый тип, закрытый другим отказом, запись не открывает, и `lint` об этом говорит.
#[test]
fn a_returned_type_under_another_refusal_is_advised() {
    const TYPES: &str = "media.media_source_types";
    let vp9 = r#"video/webm; codecs="vp9""#;
    let all = set_both(&[]).media.media_source_types;
    assert!(all.iter().any(|t| t == vp9));
    let less: Vec<&String> = all.iter().filter(|t| *t != vp9).collect();
    let (whole, less) = (json!(all).to_string(), json!(less).to_string());
    let advice = |p: &untra_profile::Profile| untra_profile::lint(p).into_iter().find(|v| v.rule == "media-source-refused");
    let refused = json!([vp9, "video/webm; codecs=vp9"]).to_string();
    let p = set_both(&[(TYPES, &less), ("media.media_source_refused", &refused)]);
    assert!(advice(&p).is_none());
    for text in [to_text(&p).unwrap(), ShortFile::of(&p).unwrap().to_text().unwrap()] {
        let back = load(&set(&text, TYPES, &whole)).unwrap();
        assert_eq!(back.media.media_source_refused, ["video/webm; codecs=vp9"]);
        let message = advice(&back).unwrap().message;
        assert!(message.contains(&format!("refused `video/webm; codecs=vp9` covers `{vp9}`")), "{message}");
    }
}

/// Голоса ставятся правкой одинаково в полном и коротком файле; генератор их не пишет.
#[test]
fn voices_are_set_as_a_list() {
    assert_eq!(set_both(&[]).features.voices, None);
    assert_eq!(set_both(&[("features.voices", "[]")]).features.voices, Some(vec![]));
    let p = set_both(&[("features.voices", r#"[{"name":"B","lang":"de-DE","local_service":false},{"name":"A","lang":"en-US","local_service":true}]"#)]);
    let voices: Vec<_> = p.features.voices.unwrap().into_iter().map(|v| (v.name, v.lang, v.local_service)).collect();
    assert_eq!(voices, [("B".into(), "de-DE".into(), false), ("A".to_string(), "en-US".to_string(), true)]);
}

fn sha(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn any(seed: u64) -> Opts {
    Opts {
        seed,
        gpu: GpuChoice::Any,
        lang: None,
        tz: None,
        screen: None,
        class: None,
    }
}

fn short(o: &Opts) -> String {
    ShortFile::of(&generate(o).unwrap())
        .unwrap()
        .to_text()
        .unwrap()
}

fn set(text: &str, key: &str, value: &str) -> String {
    edit::apply(text, &[(key.to_string(), value.to_string())]).unwrap_or_else(|e| panic!("{key}: {e}"))
}

/// Строки `data/gen-sums.txt`: параметры генератора и SHA-256 полного файла.
fn cases() -> Vec<(Opts, &'static str)> {
    SUMS.lines()
        .filter(|l| !l.starts_with('#'))
        .map(|l| {
            let f: Vec<&str> = l.split(' ').collect();
            let o = Opts {
                seed: f[0].parse().unwrap(),
                gpu: match f[1] {
                    "nvidia" => GpuChoice::Nvidia,
                    "amd" => GpuChoice::Amd,
                    "intel" => GpuChoice::Intel,
                    _ => GpuChoice::Any,
                },
                lang: (f[2] != "-").then(|| f[2].split(',').map(String::from).collect()),
                tz: (f[3] != "-").then(|| f[3].to_string()),
                screen: (f[4] != "-").then(|| {
                    let (w, h) = f[4].split_once('x').unwrap();
                    (w.parse().unwrap(), h.parse().unwrap())
                }),
                class: match f[5] {
                    "desktop" => Some(MachineClass::Desktop),
                    "laptop" => Some(MachineClass::Laptop),
                    _ => None,
                },
            };
            (o, f[6])
        })
        .collect()
}

/// Файл `f` данными каталога версии 1.
fn as_v1(f: &ShortFile) -> String {
    let mut f = ShortFile { catalog: 1, ..f.clone() };
    // Список, записанный правкой, несёт и пометки каталогов 4 и 6.
    let webgl2 = webgl2_named_since_v6(&f.gpu);
    if let Some(list) = f.edits.get_mut("meta.generator.unverified") {
        list.as_array_mut().unwrap().retain(|x| x != "navigator.js_heap_size_limit" && !(webgl2 && x == "gpu.webgl2"));
    }
    f.to_text().unwrap()
}

/// Выбор генератора и развёртка — те же, что до короткого формата: факты нового профиля, развёрнутые
/// каталогом версии 1, дают прежнюю сумму, а нынешний каталог отличается от него только ответами о кодеках,
/// раскладкой, пределом кучи, цветами темы, батареей настольных машин, списками `SAMPLES` у NVIDIA и пометкой
/// `gpu.webgl2` у моделей без съёмки.
#[test]
fn expanded_values_equal_the_output_before_the_short_format() {
    let cases = cases();
    assert!(cases.len() >= 300, "{}", cases.len());
    let mut models = std::collections::BTreeSet::new();
    for (o, want) in &cases {
        let p = generate(o).unwrap();
        models.insert(p.meta.generator.as_ref().unwrap().gpu_model.clone());
        let file = ShortFile::of(&p).unwrap();
        let text = file.to_text().unwrap();
        assert!(text.len() < 3072 && text.lines().count() < 100, "{text}");
        assert_eq!(to_text(&load(&text).unwrap()).unwrap(), to_text(&p).unwrap(), "короткий файл: {o:?}\n{text}");
        let old = load(&as_v1(&file)).unwrap();
        assert_eq!(sha(&to_text(&old).unwrap()), *want, "каталог 1: {o:?}\n{text}");
        let mut now = serde_json::to_value(&p).unwrap();
        without_heap_note(&mut now);
        without_theme(&mut now);
        without_samples(&mut now, file.gpu.starts_with("nvidia-"));
        if !file.gpu.starts_with("amd-") {
            without_webgl2_note(&mut now, webgl2_named_since_v6(&file.gpu));
        }
        without_v3(&mut now, true, p.meta.generator.as_ref().unwrap().machine_class == MachineClass::Desktop);
        let old = serde_json::to_value(&old).unwrap();
        for k in ["codecs", "media_source_types"] {
            assert_ne!(now["media"][k], old["media"][k], "{k}: {o:?}");
            now["media"][k] = old["media"][k].clone();
        }
        assert_eq!(now, old, "{o:?}");
    }
    let refused = catalog::gpu_models().len() - models.len();
    println!("случаев {}, моделей {}, без случая {refused}", cases.len(), models.len());
}

/// Строки `data/short-v<N>.txt`: сумма полного вида и короткий файл.
fn frozen_in(text: &str) -> Vec<(&str, &str)> {
    text.lines()
        .filter(|l| !l.starts_with('#'))
        .map(|l| l.split_once(' ').unwrap())
        .collect()
}

fn frozen() -> Vec<(&'static str, &'static str)> {
    frozen_in(include_str!("data/short-v1.txt"))
}

/// Файлы, созданные с каталогом версий 2–6: то же правило, что у версии 1. Пустой файл новой версии заполняет
/// `UNTRA_WRITE_FROZEN=1` — строками версии 1 с новым номером каталога; заполненный не переписывается.
#[test]
fn frozen_files_of_later_versions_keep_their_values() {
    let sum = |text: &str| sha(&to_text(&load(text).unwrap()).unwrap());
    for version in [2, 3, 4, 5, 6] {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/data/short-v{version}.txt"));
        let mut data = std::fs::read_to_string(&path).unwrap();
        if data.is_empty() && std::env::var_os("UNTRA_WRITE_FROZEN").is_some() {
            data = format!(
                "# Короткие файлы каталога версии {version} (ADR 138), заморожены: SHA-256 полного вида и текст. Файлы версии 1\n\
                 # с каталогом {version}. Строки не изменяются; у новой версии каталога - свой файл.\n"
            );
            for (_, text) in frozen() {
                let text = text.replacen("\"catalog\":1,", &format!("\"catalog\":{version},"), 1);
                data += &format!("{} {text}\n", sum(&text));
            }
            std::fs::write(&path, &data).unwrap();
        }
        let files = frozen_in(&data);
        for (want, text) in &files {
            assert_eq!(serde_json::from_str::<Value>(text).unwrap()["catalog"], version);
            assert_eq!(sum(text), *want, "{text}");
        }
        assert!(files.len() > 60, "{}", files.len());
    }
}

/// Файлы, созданные с каталогом версии 1, без генератора: значения не меняет ни правка данных, ни правка
/// кода развёртки. Расходится сумма — нужна новая версия каталога (ADR 138 п. 3), а не новые суммы.
#[test]
fn frozen_v1_files_keep_their_values() {
    let known: std::collections::BTreeSet<&str> = [SUMS, include_str!("data/set-gpu-sums.txt")]
        .iter()
        .flat_map(|t| t.lines().filter_map(|l| l.rsplit(' ').next()))
        .collect();
    let files = frozen();
    for (want, text) in &files {
        assert!(known.contains(want), "сумма не от генератора до правок: {want}");
        assert_eq!(sha(&to_text(&load(text).unwrap()).unwrap()), *want, "{text}");
    }
    assert!(files.len() > 60, "{}", files.len());
}

/// Язык и правки файла версии 1: чего нет в суммах генератора — отличиями от замороженного файла.
#[test]
fn frozen_v1_languages_and_edits_keep_their_meaning() {
    let base: Value = serde_json::from_str(frozen()[0].1).unwrap();
    let full = |v: &Value| serde_json::to_value(load(&v.to_string()).unwrap()).unwrap();
    let from = full(&base);
    let langs = |l: &str| json!(l.split(',').collect::<Vec<_>>());
    for (list, ui, accept) in [
        ("en-GB,en", "en-GB", "en-GB,en;q=0.9"),
        ("en-US,en-AU,fr", "en-US", "en-US,en-AU;q=0.9,en;q=0.8,fr;q=0.7"),
        ("pt-AO", "pt-PT", "pt-AO,pt;q=0.9"),
        ("xx", "en-US", "xx"),
        (
            "de,fr,it,es,nl,pl,cs,da,fi,sv,ru,uk",
            "de",
            "de,fr;q=0.9,it;q=0.8,es;q=0.7,nl;q=0.6,pl;q=0.5,cs;q=0.4,da;q=0.3,fi;q=0.2,sv;q=0.1,ru;q=0.1,uk;q=0.1",
        ),
    ] {
        let mut want = from.clone();
        want["locale"]["languages"] = langs(list);
        want["locale"]["ui"] = ui.into();
        want["net"]["accept_language"] = accept.into();
        let mut edited = base.clone();
        edited["edits"] = json!({ "locale.languages": langs(list) });
        assert_eq!(full(&edited), want, "edits: {list}");

        let mut fact = base.clone();
        fact["languages"] = langs(list);
        let mut got = full(&fact);
        got["meta"] = want["meta"].clone();
        assert_eq!(got, want, "languages: {list}");
    }

    let mut edited = base.clone();
    edited["edits"] = json!({
        "locale.languages": ["de"], "locale.ui": "fr", "fonts.families": ["-Calibri", "+Aaa"],
        "screen.window.screen_x": 3, "gpu.webgl2": null,
    });
    let mut want = from.clone();
    want["locale"]["languages"] = json!(["de"]);
    want["locale"]["ui"] = "fr".into();
    want["net"]["accept_language"] = "de".into();
    want["screen"]["window"]["screen_x"] = 3.into();
    want["gpu"]["webgl2"] = Value::Null;
    let fonts = want["fonts"]["families"].as_array_mut().unwrap();
    fonts.retain(|f| f != "Calibri");
    fonts.insert(0, "Aaa".into());
    assert_eq!(full(&edited), want);
}

/// Таблицы `ui_locale` тоже входят в значения версии 1; сумма — код pc/main c0db5dbb.
#[test]
fn ui_locale_tables_are_those_of_v1() {
    let two: Vec<String> = (b'a'..=b'z')
        .flat_map(|a| (b'a'..=b'z').map(move |b| String::from_utf8(vec![a, b]).unwrap()))
        .collect();
    let mut tags: Vec<String> = ["", "-Latn", "-Cyrl", "-Arab", "-Hant", "-Hans"]
        .iter()
        .flat_map(|s| two.iter().chain([&"fil".to_string()]).map(|l| format!("{l}{s}")).collect::<Vec<_>>())
        .collect();
    for l in ["en", "es", "pt", "zh", "hi", "sr"] {
        tags.extend(two.iter().map(|r| format!("{l}-{r}")));
        tags.extend(["001", "150", "419"].map(|r| format!("{l}-{r}")));
    }
    let table: String = tags.iter().map(|t| format!("{t}={}\n", untra_profile::ui_locale::ui_locale(t))).collect();
    assert_eq!(sha(&table), "c25597e4ac7d3e8e90b0e3cad575934a018796ff00e5f6bc6f2e4c50b807838a");
}

/// `gpu=<id>` в полном и коротком файле — тоже против сумм, снятых до правок; отказы те же. Полный файл своей
/// версии каталога не помнит: ноутбук, ставший настольной машиной, получает батарею нынешнего каталога.
#[test]
fn gpu_edit_equals_the_output_before_the_short_format() {
    let mut texts = std::collections::BTreeMap::new();
    let mut n = 0;
    for l in include_str!("data/set-gpu-sums.txt").lines().filter(|l| !l.starts_with('#')) {
        let f: Vec<&str> = l.split(' ').collect();
        let (full, file) = texts.entry((f[1], f[2])).or_insert_with(|| {
            let p = generate(&Opts {
                gpu: match f[1] {
                    "nvidia" => GpuChoice::Nvidia,
                    "amd" => GpuChoice::Amd,
                    _ => GpuChoice::Intel,
                },
                class: Some(if f[2] == "desktop" { MachineClass::Desktop } else { MachineClass::Laptop }),
                ..any(f[0].parse().unwrap())
            })
            .unwrap();
            let file = as_v1(&ShortFile::of(&p).unwrap());
            (to_text(&load(&file).unwrap()).unwrap(), file)
        });
        let desktop = |id: &str| catalog::gpu_models().iter().any(|m| m.id == id && m.machine_class == MachineClass::Desktop);
        for (text, is_full) in [(full, true), (file, false)] {
            let got = edit::set_gpu(text, f[3]).map(|t| {
                let mut v = serde_json::to_value(load(&t).unwrap()).unwrap();
                without_v3(&mut v, false, is_full && f[2] == "laptop" && desktop(f[3]));
                // Карту того же вендора полный файл сохраняет прежней, карту другого берёт из нынешнего каталога.
                without_samples(&mut v, is_full && f[1] != "nvidia" && f[3].starts_with("nvidia-"));
                if f[1] != "amd" {
                    without_webgl2_note(&mut v, is_full && webgl2_named_since_v6(f[3]));
                }
                sha(&to_text(&serde_json::from_value(v).unwrap()).unwrap())
            });
            // Отказ прежнего `set_gpu` — теперь отказ или совет: память и экран с моделью не сходятся.
            if f[4] == "error" {
                let notes = edit::set_gpu(text, f[3]).map(|t| untra_profile::lint(&load(&t).unwrap()));
                assert!(notes.is_err() || notes.is_ok_and(|n| n.iter().any(|v| v.rule == "gpu-machine")), "{l}");
                continue;
            }
            assert_eq!(got.unwrap(), f[4], "{l}");
        }
        n += 1;
    }
    assert!(n > 100, "{n}");
}

#[test]
fn full_examples_load_as_before() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
    let want = include_str!("data/example-hashes.txt").lines().filter(|l| !l.starts_with('#')).collect::<Vec<_>>();
    let got = want.iter().map(|l| {
        let file = l.split_once(' ').unwrap().0;
        let hash = load(&std::fs::read_to_string(dir.join(file)).unwrap()).map(|p| p.hash());
        format!("{file} {}", hash.unwrap_or_else(|_| "error".into()))
    });
    assert_eq!(got.collect::<Vec<_>>(), want);
    let files = std::fs::read_dir(&dir).unwrap().filter(|e| {
        e.as_ref().unwrap().path().extension().is_some_and(|x| x == "json")
    });
    assert_eq!(files.count(), want.len());
}

/// Пересъём кодеков, раскладка, батарея, предел кучи, цвета темы и списки `SAMPLES` меняют в примерах Windows только `media` и эти поля:
/// `Profile::hash` каждого с `media` черновика Linux и без них — как у файлов до правок (pc/main 5481f612a).
#[test]
fn examples_differ_from_the_previous_ones_only_in_media_and_the_new_fields() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
    let read = |f: &str| load(&std::fs::read_to_string(dir.join(f)).unwrap()).unwrap();
    let media = read("linux-chrome157-draft.json").media;
    let want = include_str!("data/example-rest-hashes.txt").lines().filter(|l| !l.starts_with('#')).collect::<Vec<_>>();
    let got = want.iter().map(|l| {
        let file = l.split_once(' ').unwrap().0;
        let mut p = read(file);
        p.media = media.clone();
        assert_eq!(p.input.keyboard_layout.take().as_deref(), Some("us"), "{file}");
        assert!(p.features.battery.take().is_some(), "{file}");
        assert_eq!(p.navigator.js_heap_size_limit.take(), Some(HEAP_LIMIT), "{file}");
        assert!(p.theme_colors.take().is_some(), "{file}");
        let samples = p.gpu.webgl2.as_mut().and_then(|c| c.internalformat_samples.take());
        assert_eq!(samples.is_some(), !file.contains("amd") && !file.contains("nogpu"), "{file}");
        format!("{file} {}", p.hash())
    });
    assert_eq!(got.collect::<Vec<_>>(), want);
}

/// `catalog/expand-v6.json` — ровно сборка из основы, снимка AMD и `catalog/*.json`. Пересобрать:
/// `UNTRA_WRITE_CATALOG=1` (только новую версию: выпущенные не изменяются, версии 1–5 держат их суммы).
#[test]
fn catalog_file_is_built_from_its_sources() {
    const AMD: &str = "reference/windows-x64/chrome-157.0.8103.78/gpu/amd-graphite/values.json";
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let read = |p: &Path| std::fs::read_to_string(p).unwrap();
    let base = read(&root.join("examples/windows-x64-chrome157.json"));
    let amd = read(&root.join("../..").join(AMD));
    let built = untra_profile::pack::build_catalog(6, &base, &[(AMD, &amd)]).unwrap();
    let file = root.join("catalog/expand-v6.json");
    if std::env::var_os("UNTRA_WRITE_CATALOG").is_some() {
        std::fs::write(&file, &built).unwrap();
    }
    assert!(read(&file) == built, "catalog/expand-v6.json не совпадает со своими источниками");
    assert_eq!(sha(&read(&root.join("catalog/expand-v1.json"))), V1_SHA256);
    assert_eq!(sha(&read(&root.join("catalog/expand-v2.json"))), V2_SHA256);
    assert_eq!(sha(&read(&root.join("catalog/expand-v3.json"))), V3_SHA256);
    assert_eq!(sha(&read(&root.join("catalog/expand-v4.json"))), V4_SHA256);
    assert_eq!(sha(&read(&root.join("catalog/expand-v5.json"))), V5_SHA256);
}

#[test]
fn short_file_holds_only_the_facts() {
    let v: Value = serde_json::from_str(&short(&any(1))).unwrap();
    let keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    let mut want = vec![
        "schema", "chrome", "catalog", "seed", "gpu", "machine", "screen", "languages", "timezone",
    ];
    want.sort_unstable();
    let mut keys_sorted = keys.clone();
    keys_sorted.sort_unstable();
    assert_eq!(keys_sorted, want);
    assert!(validate(&short(&any(1)), None).violations.is_empty());
}

#[test]
fn edits_give_the_same_profile_as_in_a_full_file() {
    let mut full = to_text(&generate(&any(5)).unwrap()).unwrap();
    let mut file = short(&any(5));
    for (key, value) in [
        ("net.accept_language", "xx"),
        ("machine.cpu_name", "Ryzen 7 9700X"),
        ("machine.cpu_name", "Ryzen 5"),
        ("features.battery", r#"{"charging":true,"level":0.5,"charging_time":0,"discharging_time":null}"#),
        ("features.battery.level", "0.25"),
        ("locale.languages", "de-DE,de,en"),
        ("locale.timezone", "Europe/Berlin"),
        ("navigator.hardware_concurrency", "12"),
        ("navigator.device_memory", "16"),
        ("screen.window.screen_x", "4"),
        ("connection.rtt_raw_ms", "75"),
        ("fonts.families", "-Calibri,-Corbel"),
        ("fonts.families", "+Calibri"),
        ("locale.languages", "fr-FR,fr"),
    ] {
        full = set(&full, key, value);
        file = set(&file, key, value);
        assert_eq!(load(&file).unwrap().hash(), load(&full).unwrap().hash(), "{key}={value}");
        let edits = &serde_json::from_str::<Value>(&file).unwrap()["edits"];
        let key = match key {
            "machine.cpu_name" => "meta.machine",
            "features.battery.level" => "features.battery",
            k => k,
        };
        assert!(edits.get(key).is_some(), "{key}: {edits}");
    }
    let edits = serde_json::from_str::<Value>(&file).unwrap()["edits"].clone();
    assert_eq!(edits["fonts.families"], json!(["-Corbel"]));
    assert_eq!(edits["locale.languages"], json!(["fr-FR", "fr"]));
    // Правки переживают упаковку полного файла.
    let packed = ShortFile::of(&load(&full).unwrap()).unwrap().to_text().unwrap();
    assert_eq!(load(&packed).unwrap(), load(&full).unwrap());
    assert!(file.len() < 3072, "{file}");
    assert!(full.len() > 50_000, "полный файл остаётся полным");
}

#[test]
fn gpu_edit_is_recorded_and_equals_the_full_file() {
    let o = Opts {
        gpu: GpuChoice::Nvidia,
        class: Some(MachineClass::Desktop),
        ..any(1)
    };
    let full = edit::set_gpu(&to_text(&generate(&o).unwrap()).unwrap(), "nvidia-rtx-3060").unwrap();
    let file = edit::set_gpu(&short(&o), "nvidia-rtx-3060").unwrap();
    assert_eq!(load(&file).unwrap().hash(), load(&full).unwrap().hash());
    let v: Value = serde_json::from_str(&file).unwrap();
    assert_eq!(v["edits"], json!({ "gpu": "nvidia-rtx-3060" }));
    assert_eq!(edit::set_gpu(&file, "nope").unwrap_err(), edit::set_gpu(&full, "nope").unwrap_err());
}

/// Любое поле полного профиля правится в файле руками; правила и схема проверяют итог.
#[test]
fn any_field_can_be_edited_by_hand_and_is_checked() {
    let with = |edits: Value| {
        let mut v: Value = serde_json::from_str(&short(&any(2))).unwrap();
        v["edits"] = edits;
        v.to_string()
    };
    let ok = with(json!({ "audio.sample_rate": 44100, "navigator.do_not_track": "1", "input.keyboard_layout": "us" }));
    let r = validate(&ok, None);
    assert!(r.violations.is_empty(), "{:?}", r.violations);
    let p = r.profile.unwrap();
    assert_eq!(p.navigator.do_not_track.as_deref(), Some("1"));
    assert_eq!(serde_json::to_value(&p.audio).unwrap()["sample_rate"], json!(44100));

    for (edits, rule) in [
        (json!({ "navigator.nope": 1 }), "schema"),
        (json!({ "nope.x": 1 }), "load"),
        (json!({ "navigator.device_memory": "8" }), "schema"),
        (json!({ "locale.ui": "de" }), "locale-ui"),
        (json!({ "input.keyboard_layout": "de" }), "keyboard-layout"),
    ] {
        let r = validate(&with(edits.clone()), None);
        assert!(r.violations.iter().any(|v| v.rule == rule), "{edits}: {:?}", r.violations);
    }
}

#[test]
fn broken_short_files_are_refused_with_the_reason() {
    let text = short(&any(3));
    let v: Value = serde_json::from_str(&text).unwrap();
    for (key, value, part) in [
        ("catalog", json!(99), "catalog 99 is not in this program (it has 1, 2, 3, 4, 5, 6)"),
        ("chrome", json!("158.0.1.2"), "catalog 6 describes Chrome 157.0.8103.79"),
        ("schema", json!(3), "schema = 3"),
        ("gpu", json!("intel-uhd-620"), "is not in catalog 6"),
        ("languages", json!([]), "empty language list"),
        ("extra", json!(1), "unknown field"),
        ("screen", json!({ "width": 10, "height": 10, "device_pixel_ratio": 1.0, "refresh_rate": 60.0 }), "too small"),
    ] {
        let mut v = v.clone();
        v[key] = value;
        let e = load(&v.to_string()).unwrap_err();
        assert!(e.contains(part), "{key}: {e}");
        assert!(!validate(&v.to_string(), None).violations.is_empty());
        assert!(edit::apply(&v.to_string(), &[("locale.timezone".into(), "Europe/Berlin".into())]).is_err());
    }
}

/// Ручная правка поля, которое задаёт модель: отказ с именем поля, правка не снимается и не побеждает молча.
#[test]
fn gpu_edit_refuses_to_lose_to_a_manual_edit() {
    let o = Opts {
        gpu: GpuChoice::Nvidia,
        class: Some(MachineClass::Desktop),
        ..any(1)
    };
    let r3060 = load(&edit::set_gpu(&short(&o), "nvidia-rtx-3060").unwrap()).unwrap().gpu.unmasked_renderer.unwrap();
    let with = |edits: Value| {
        let mut v: Value = serde_json::from_str(&short(&o)).unwrap();
        v["edits"] = edits;
        v.to_string()
    };
    let ctx = "UNMASKED_RENDERER_WEBGL";
    let manual = json!({
        "gpu.unmasked_renderer": r3060,
        format!("gpu.webgl.params.{ctx}"): r3060,
        format!("gpu.webgl2.params.{ctx}"): r3060,
    });
    let file = with(manual.clone());
    assert_eq!(load(&file).unwrap().gpu.unmasked_renderer.as_deref(), Some(r3060.as_str()));
    let only_model = json!({ "gpu": "nvidia-rtx-3070" });
    let edits = |c: &edit::GpuChange| serde_json::from_str::<Value>(&c.text).unwrap()["edits"].clone();
    let c = edit::change_gpu(&file, "nvidia-rtx-3070").unwrap();
    assert_eq!(edits(&c), only_model);
    // Копии строки отдельно не называются: их запишет действующее поле.
    assert_eq!(c.dropped, [("gpu.unmasked_renderer".to_string(), Value::from(r3060.clone()))]);
    // Правка разделом называется своим ключом.
    let webgl = serde_json::to_value(load(&file).unwrap().gpu.webgl).unwrap();
    let c = edit::change_gpu(&with(json!({ "gpu.webgl": webgl })), "nvidia-rtx-3070").unwrap();
    assert_eq!(edits(&c), only_model);
    assert_eq!(c.dropped, [("gpu.webgl".to_string(), webgl)]);
    // Правка, которой модель не касается, не мешает и остаётся.
    let ok = edit::set_gpu(&with(json!({ "gpu.webgl2.params.MAX_SAMPLES": 8 })), "nvidia-rtx-3070").unwrap();
    let v: Value = serde_json::from_str(&ok).unwrap();
    assert_eq!(v["edits"], json!({ "gpu": "nvidia-rtx-3070", "gpu.webgl2.params.MAX_SAMPLES": 8 }));
}

/// Батарея следует классу машины: у настольной — ответ основы, у ноутбука поля нет; смена модели через границу классов даёт в коротком файле то же, что в полном.
#[test]
fn battery_follows_the_machine_class() {
    let of = |class, seed| Opts { gpu: GpuChoice::Nvidia, class: Some(class), ..any(seed) };
    for seed in 1..=20 {
        let p = generate(&of(MachineClass::Desktop, seed)).unwrap();
        let b = p.features.battery.as_ref().unwrap();
        assert_eq!((b.charging, b.level, b.charging_time, b.discharging_time), (true, 1.0, Some(0.0), None));
        let p = generate(&of(MachineClass::Laptop, seed)).unwrap();
        assert!(p.features.battery.is_none());
    }
    let id = |c| catalog::gpu_models().iter().filter(move |m| m.vendor == catalog::GpuVendor::Nvidia && m.machine_class == c);
    let mut crossed = 0;
    for (from, to) in [(MachineClass::Laptop, MachineClass::Desktop), (MachineClass::Desktop, MachineClass::Laptop)] {
        for seed in 1..=60 {
            let o = of(from, seed);
            for m in id(to).take(3) {
                let Ok(full) = edit::set_gpu(&to_text(&generate(&o).unwrap()).unwrap(), &m.id) else { continue };
                let (a, b) = (load(&edit::set_gpu(&short(&o), &m.id).unwrap()).unwrap(), load(&full).unwrap());
                assert_eq!(a.hash(), b.hash(), "{seed} {}", m.id);
                assert_eq!(a.features.battery.is_some(), to == MachineClass::Desktop);
                crossed += 1;
            }
        }
    }
    assert!(crossed > 0);
}

/// Правка, которая с моделью не спорит, но записана иначе, чем её пишет `Profile` (целое вместо дробного,
/// выключенный флаг явно), смене модели не мешает; итог — как у тех же действий над полным файлом.
#[test]
fn gpu_edit_ignores_how_a_manual_edit_is_written() {
    let o = Opts {
        gpu: GpuChoice::Nvidia,
        class: Some(MachineClass::Desktop),
        ..any(1)
    };
    let p = generate(&o).unwrap();
    let pairs = [
        ("navigator.device_memory", "16"),
        ("screen.refresh_rate", "144"),
        ("screen.device_pixel_ratio", "1"),
    ];
    let together = |text: &str| edit::apply(text, &pairs.map(|(k, v)| (k.into(), v.into()))).unwrap();
    let apart = |text: &str| pairs.iter().fold(text.to_string(), |t, (k, v)| set(&t, k, v));
    let gpu = |text: &str| edit::set_gpu(text, "nvidia-rtx-3070").unwrap();
    let full = load(&gpu(&together(&to_text(&p).unwrap()))).unwrap();
    assert_eq!((full.navigator.device_memory, full.screen.refresh_rate), (16.0, Some(144.0)));
    for file in [gpu(&together(&short(&o))), gpu(&apart(&short(&o))), apart(&gpu(&short(&o)))] {
        assert_eq!(load(&file).unwrap().hash(), full.hash());
        let v: Value = serde_json::from_str(&file).unwrap();
        assert_eq!(v["edits"]["navigator.device_memory"], 16);
        assert_eq!(v["edits"]["screen.refresh_rate"], 144);
    }

    let o = Opts { gpu: GpuChoice::Amd, class: Some(MachineClass::Desktop), ..any(1) };
    let mut v: Value = serde_json::from_str(&short(&o)).unwrap();
    v["edits"] = json!({ "gpu_class.unorm_write_truncate_12": false });
    let plain = edit::set_gpu(&short(&o), "amd-rx-7800-xt").unwrap();
    let same = edit::set_gpu(&v.to_string(), "amd-rx-7800-xt").unwrap();
    assert_eq!(load(&same).unwrap().hash(), load(&plain).unwrap().hash());
}

/// Список неподтверждённых полей после смен модели — как в полном файле, и когда генератор записал его правкой.
#[test]
fn unverified_after_gpu_edits_equals_the_full_file() {
    let own = |l: &str| Some(l.split(',').map(String::from).collect());
    // У начальных моделей неподтверждённых полей меньше, чем у следующих: список растёт.
    for (gpu, start, lang, ids) in [
        (GpuChoice::Nvidia, "nvidia-rtx-5070", own("ru-RU,ru,en-US,en"), ["nvidia-rtx-3070", "nvidia-rtx-3060"]),
        (GpuChoice::Nvidia, "nvidia-rtx-5070", None, ["nvidia-rtx-3070", "nvidia-rtx-5070"]),
        (GpuChoice::Amd, "amd-radeon-graphics-granite-ridge", own("ru-RU,ru,en-US,en"), ["amd-rx-6600", "amd-rx-7800-xt"]),
    ] {
        let o = (0..2000)
            .map(|seed| Opts { gpu, lang: lang.clone(), class: Some(MachineClass::Desktop), ..any(seed) })
            .find(|o| generate(o).is_ok_and(|p| {
                p.meta.generator.unwrap().gpu_model == start
                    && ids.iter().all(|id| edit::set_gpu(&to_text(&generate(o).unwrap()).unwrap(), id).is_ok())
            }))
            .unwrap();
        let p = generate(&o).unwrap();
        let (mut full, mut file) = (to_text(&p).unwrap(), ShortFile::of(&p).unwrap().to_text().unwrap());
        for id in ids {
            full = edit::set_gpu(&full, id).unwrap();
            file = edit::set_gpu(&file, id).unwrap();
            let (a, b) = (load(&file).unwrap(), load(&full).unwrap());
            assert_eq!(a.meta.generator.as_ref().unwrap().unverified, b.meta.generator.as_ref().unwrap().unverified, "{id}");
            assert_eq!(a.hash(), b.hash(), "{id}");
        }
    }
}

/// Повтор ключа — ошибка на любой вложенности, как у полного файла: молча брать последний нельзя.
#[test]
fn repeated_keys_are_refused() {
    let text = serde_json::from_str::<Value>(&short(&any(3))).unwrap().to_string();
    let edits = |e: &str| text.replacen('{', &format!("{{\"edits\":{e},"), 1);
    assert!(load(&edits(r#"{"locale.timezone":"Asia/Tokyo"}"#)).is_ok());
    for (bad, key) in [
        (text.replacen('{', "{\"timezone\":\"Asia/Tokyo\",", 1), "timezone"),
        (text.replacen('{', "{\"catalog\":1,", 1), "catalog"),
        (text.replacen("\"machine\":{", "\"machine\":{\"device_memory\":8,", 1), "device_memory"),
        (edits(r#"{"locale.timezone":"Asia/Tokyo","locale.timezone":"Europe/Berlin"}"#), "locale.timezone"),
        (edits(r#"{"gpu.webgl":{"params":[{"a":1,"a":2}]}}"#), "a"),
    ] {
        let want = format!("duplicate key `{key}`");
        let e = load(&bad).unwrap_err();
        assert!(e.contains(&want), "{key}: {e}");
        assert!(validate(&bad, None).violations.iter().any(|v| v.message.contains(&want)), "{key}");
        let e = edit::apply(&bad, &[("connection.rtt_raw_ms".into(), "75".into())]).unwrap_err().to_string();
        assert!(e.contains(&want), "{key}: {e}");
        assert!(edit::set_gpu(&bad, "nvidia-rtx-3060").unwrap_err().contains(&want), "{key}");
    }
}

#[test]
fn short_file_without_a_catalog_version_is_named_so() {
    let mut v: Value = serde_json::from_str(&short(&any(3))).unwrap();
    v.as_object_mut().unwrap().remove("catalog");
    let text = v.to_string();
    let want = "short profile: no `catalog`";
    assert!(load(&text).unwrap_err().contains(want), "{}", load(&text).unwrap_err());
    let r = validate(&text, None);
    assert_eq!(r.violations.len(), 1, "{:?}", r.violations);
    assert!(r.violations[0].message.contains(want));
    // У полного файла без поля ошибка прежняя.
    let mut full: Value = serde_json::from_str(&to_text(&generate(&any(3)).unwrap()).unwrap()).unwrap();
    full.as_object_mut().unwrap().remove("audio");
    assert!(load(&full.to_string()).unwrap_err().contains("missing field `audio`"));
}

/// `system_colors` вписан в профиль генератора: короткая запись держит раздел одной правкой и
/// разворачивает его без изменений, правка рукой даёт тот же профиль.
#[test]
fn system_colors_round_trip_through_the_short_file() {
    use untra_profile::types::{SelectionColors, SystemColors};
    let pair = |a: &str, b: &str| SelectionColors { highlight: a.into(), highlight_text: b.into() };
    let plain = generate(&any(4)).unwrap();
    let mut p = plain.clone();
    p.system_colors = Some(SystemColors { light: pair("#010203", "#fefdfc"), dark: pair("#0a0b0c80", "#f0e0d0") });

    let text = ShortFile::of(&p).unwrap().to_text().unwrap();
    let v: Value = serde_json::from_str(&text).unwrap();
    let section = json!({
        "light": { "highlight": "#010203", "highlight_text": "#fefdfc" },
        "dark": { "highlight": "#0a0b0c80", "highlight_text": "#f0e0d0" },
    });
    assert_eq!(v["edits"], json!({ "system_colors": section }));
    let back = load(&text).unwrap();
    assert_eq!((back.hash(), &back.system_colors), (p.hash(), &p.system_colors));
    assert_eq!(ShortFile::of(&back).unwrap().to_text().unwrap(), text);

    let mut hand: Value = serde_json::from_str(&short(&any(4))).unwrap();
    assert!(hand.get("edits").is_none());
    hand["edits"] = json!({ "system_colors": section });
    assert_eq!(load(&hand.to_string()).unwrap().hash(), p.hash());
    hand["edits"]["system_colors"].as_object_mut().unwrap().remove("dark");
    assert!(load(&hand.to_string()).is_err());
    assert_ne!(plain.hash(), p.hash());
}
