//! Генератор таблицы свойств CSS: `css_properties.json5` (`third_party/chromium-data`) →
//! `PropertyId` и таблицы в OUT_DIR по правилам Blink `css_properties.py`.
#![forbid(unsafe_code)]

#[path = "gen/json5.rs"]
mod json5;
#[path = "gen/keywords.rs"]
mod keywords;
#[path = "gen/pool.rs"]
mod pool;
#[path = "gen/props.rs"]
mod props;

use std::path::PathBuf;

fn main() {
    if let Err(e) = run() {
        eprintln!("генератор таблицы свойств CSS: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let manifest_dir =
        PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").map_err(|e| e.to_string())?);
    let file = manifest_dir.join(
        "../../third_party/chromium-data/third_party/blink/renderer/core/css/css_properties.json5",
    );
    println!("cargo:rerun-if-changed={}", file.display());
    println!(
        "cargo:rerun-if-changed={}",
        manifest_dir.join("gen").display()
    );
    let text = std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    let root = json5::parse(&text).map_err(|e| format!("{}:{e}", file.display()))?;
    let table = props::build(&root).map_err(|e| format!("{}: {e}", file.display()))?;
    let kw_file = file.with_file_name("css_value_keywords.json5");
    println!("cargo:rerun-if-changed={}", kw_file.display());
    let kw_text =
        std::fs::read_to_string(&kw_file).map_err(|e| format!("{}: {e}", kw_file.display()))?;
    let kw_root = json5::parse(&kw_text).map_err(|e| format!("{}:{e}", kw_file.display()))?;
    let kws = keywords::build(&kw_root).map_err(|e| format!("{}: {e}", kw_file.display()))?;
    // Как `css_properties.py`: каждое слово `keywords` свойства есть в `css_value_keywords.json5`.
    for p in &table.props {
        for k in &p.keywords {
            if !kws.iter().any(|w| &w.name == k) {
                return Err(format!("{}: ключевое слово {k:?} не найдено", p.name));
            }
        }
    }
    let out = PathBuf::from(std::env::var("OUT_DIR").map_err(|e| e.to_string())?);
    std::fs::write(out.join("properties.rs"), props::emit(&table)).map_err(|e| e.to_string())?;
    std::fs::write(out.join("keywords.rs"), keywords::emit(&kws)).map_err(|e| e.to_string())
}
