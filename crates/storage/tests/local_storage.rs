//! `localStorage` движка над диском сессии: записать, пересоздать пространство имён и бэкенд с
//! того же каталога, прочитать (ADR 070).

use std::path::PathBuf;
use std::sync::Arc;

use untra_storage::DiskBackend;
use untra_web::StorageNamespace;

const O: &str = "https://a.test";

/// Временный каталог (`tempfile` вне белого списка уровня, `harness/tiers.toml`).
struct TestDir(PathBuf);

impl TestDir {
    fn new(name: &str) -> Self {
        let p = std::env::temp_dir().join(format!("untra-storage-it-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn namespace(dir: &TestDir) -> StorageNamespace {
    StorageNamespace::with_backend(Arc::new(DiskBackend::open(&dir.0).unwrap()))
}

#[test]
fn local_storage_survives_recreate_on_disk() {
    let dir = TestDir::new("recreate");
    {
        let ns = namespace(&dir);
        let a = ns.area_for(O).unwrap();
        for (k, v) in [("b", "1"), ("a", "2"), ("я", "3"), ("k", "4"), ("€", "")] {
            a.set_item(k, v).unwrap();
        }
        a.remove_item("k");
        a.set_item("b", "5").unwrap();
        ns.area_for("https://other.test").unwrap().set_item("x", "y").unwrap();
        ns.area_for("https://other.test").unwrap().clear();
    }
    let ns = namespace(&dir);
    let a = ns.area_for(O).unwrap();
    assert_eq!(a.length(), 4);
    assert_eq!(
        ["a", "b", "я", "€", "k"].map(|k| a.get_item(k)),
        [Some("2".into()), Some("5".into()), Some("3".into()), Some(String::new()), None]
    );
    assert_eq!(ns.area_for("https://other.test").unwrap().length(), 0);
    // sessionStorage — без бэкенда, новое пространство пусто.
    assert_eq!(StorageNamespace::new().area_for(O).unwrap().length(), 0);
}

/// Сон движка: `flush` пространства имён кладёт изменения на диск до задержки сброса, их видит
/// новый брокер после закрытия старого.
#[test]
fn flush_before_sleep_persists_without_delay() {
    let dir = TestDir::new("flush");
    let backend = Arc::new(DiskBackend::open(&dir.0).unwrap());
    let ns = StorageNamespace::with_backend(backend.clone());
    ns.area_for(O).unwrap().set_item("k", "v").unwrap();
    ns.flush().unwrap();
    let file_count = std::fs::read_dir(dir.0.join("local_storage")).unwrap().filter(|e| {
        e.as_ref().is_ok_and(|e| e.path().extension().is_some_and(|x| x == "ls"))
    });
    assert_eq!(file_count.count(), 1);
    drop(ns);
    drop(backend);
    assert_eq!(namespace(&dir).area_for(O).unwrap().get_item("k").as_deref(), Some("v"));
}
