//! Порядок функций при линковке (ADR 156): обёртка линковки из сборочного скрипта.

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsString;

#[path = "../../build_order.rs"]
mod order;

/// Одна таблица строк в ELF64: заголовок, строки, заголовки секций.
fn elf(strings: &[&str]) -> Vec<u8> {
    let mut table = vec![0u8];
    for s in strings {
        table.extend(s.as_bytes());
        table.push(0);
    }
    let mut b = vec![0u8; 64];
    b[..6].copy_from_slice(b"\x7fELF\x02\x01");
    b.extend(&table);
    let off = b.len() as u64;
    b[40..48].copy_from_slice(&off.to_le_bytes());
    b[58..60].copy_from_slice(&64u16.to_le_bytes());
    b[60..62].copy_from_slice(&1u16.to_le_bytes());
    let mut section = [0u8; 64];
    section[4] = 3;
    section[24..32].copy_from_slice(&64u64.to_le_bytes());
    section[32..40].copy_from_slice(&(table.len() as u64).to_le_bytes());
    b.extend(section);
    b
}

fn ar(members: &[&[u8]]) -> Vec<u8> {
    let mut b = b"!<arch>\n".to_vec();
    for m in members {
        b.extend(format!("{:<48}{:<10}`\n", "m.o/", m.len()).as_bytes());
        b.extend(*m);
        b.resize(b.len().next_multiple_of(2), b'\n');
    }
    b
}

#[test]
fn normalize_drops_crate_hashes_and_llvm_suffix() {
    assert_eq!(
        order::normalize("_RNvNtCsbhcOF0QBABs_10wreq_proto5proto4pollCskwTDgihysH_4wreq.llvm.6924143038950021916"),
        "_RNvNtC10wreq_proto5proto4pollC4wreq"
    );
    // Хеш «_» — нулевой номер; `Cs` внутри идентификатора без `_<цифра>` остаётся.
    assert_eq!(order::normalize("_RNvCs_3foo7setCssX"), "_RNvC3foo7setCssX");
    assert_eq!(order::normalize("_ZN2v88internal10CancelableD0Ev"), "_ZN2v88internal10CancelableD0Ev");
}

#[test]
fn names_come_from_objects_and_archives() {
    let a = elf(&["_RNvCsAAA_3foo3bar", ".text._RNvCsBBB_3foo3bar", "_RNvCsAAA_3foo5other"]);
    // Общий хвост строк LLVM хранит один раз: у функции с перемещениями отдельной строки имени может не быть.
    let b = elf(&[".rela.text.unlikely._RNvCsCCC_3foo3baz.llvm.12", ".rela.text._RNvCsCCC_3foo3qux"]);
    let want = HashSet::from(["_RNvC3foo3bar", "_RNvC3foo3baz", "_RNvC3foo3qux"]);
    let mut found = BTreeMap::new();
    order::functions(&ar(&[b"x", &a, &b]), &want, &mut found).expect("архив цел");
    let list = "# заголовок\n_RNvC3foo3baz\n_ZN1a1bEv\n_RNvC3foo4gone\n_RNvC3foo3bar\n_RNvC3foo3qux\n";
    assert_eq!(
        order::resolve(list, &found),
        "_RNvCsCCC_3foo3baz.llvm.12\n_ZN1a1bEv\n_RNvCsAAA_3foo3bar\n_RNvCsBBB_3foo3bar\n_RNvCsCCC_3foo3qux\n"
    );
    assert!(order::functions(&a[..a.len() - 30], &want, &mut found).is_none(), "обрезанный файл — ошибка, не паника");
}

#[test]
fn response_file_quoting() {
    let want: Vec<OsString> = ["-o", "a b.o", "c\"d.o", ""].map(OsString::from).into();
    assert_eq!(order::split_args("-o \"a b.o\"\n c\\\"d.o ''\n"), want);
}

#[test]
fn install_without_list_is_an_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let e = order::install(&dir.path().join("ld"), &dir.path().join("list"));
    assert!(e.expect_err("списка нет").contains("list"));
    assert!(!dir.path().join("ld").join(order::TOOL).exists());
}

/// `-wrapper` делится по запятым: с такой обёрткой не собралось бы ничего.
#[test]
fn install_refuses_comma_in_path() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("list"), "").expect("list");
    let e = order::install(&dir.path().join("a,b"), &dir.path().join("list"));
    assert!(e.expect_err("запятая").contains("запятая"));
    let tool = order::install(&dir.path().join("ab"), &dir.path().join("list")).expect("обычный путь");
    assert!(std::path::Path::new(&tool).is_file());
}

/// Список сопоставлен — LLD получает файл порядка; объектный файл повреждён — те же аргументы без него.
/// Файл порядка — свой у процесса: линковка другого процесса в том же каталоге его не меняет.
#[cfg(target_os = "linux")]
#[test]
fn link_orders_or_falls_back() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().expect("tempdir");
    let at = |n: &str| dir.path().join(n);
    std::fs::write(at("lld"), "#!/bin/sh\nd=$(dirname \"$0\")\nprintf '%s\\n' \"$@\" > \"$d/args\"\n\
               for a; do case $a in --symbol-ordering-file=*) cat \"${a#*=}\" > \"$d/order\";; esac; done\nexit 3\n").expect("lld");
    std::fs::set_permissions(at("lld"), std::fs::Permissions::from_mode(0o755)).expect("права");
    std::fs::write(at("list.txt"), "_RNvC3foo3bar\n").expect("list");
    let obj = at("a.o");
    let args = [at("lld").into_os_string(), obj.clone().into_os_string(), OsString::from("--icf=safe")];
    let seen = || std::fs::read_to_string(at("args")).expect("args");

    std::fs::write(&obj, elf(&["_RNvCsAAA_3foo3bar"])).expect("a.o");
    assert_eq!(order::link(dir.path(), &args), 3, "код LLD");
    assert_eq!(std::fs::read_to_string(at("order")).expect("order"), "_RNvCsAAA_3foo3bar\n");
    let own = at(&format!("order-{}.txt", std::process::id()));
    assert!(seen().contains(&format!("--icf=safe\n--symbol-ordering-file={}\n", own.display())), "{}", seen());
    assert!(!own.exists() && !own.with_extension("part").exists(), "после линковки файл порядка не нужен");

    std::fs::write(&obj, b"\x7fELF").expect("a.o");
    assert_eq!(order::link(dir.path(), &args), 3);
    assert_eq!(seen(), format!("{}\n--icf=safe\n", obj.display()));
}
