//! Длины, заданные страницей, проверяются до выделения памяти. Отдельный файл с одним тестом:
//! пик адресного пространства — счётчик всего процесса, соседние тесты его бы сдвигали.
#![cfg(target_os = "linux")]

use untra_crypto::*;

const LEN: u32 = 256 << 20;

/// Пик адресного пространства процесса, КиБ. Виден и `vec![0; n]`, к которому не обращались.
fn vm_peak_kib() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find_map(|l| l.strip_prefix("VmPeak:")).unwrap();
    line.trim().trim_end_matches("kB").trim().parse().unwrap()
}

fn assert_no_big_alloc(what: &str, f: impl FnOnce()) {
    let before = vm_peak_kib();
    f();
    let grown = vm_peak_kib() - before;
    assert!(grown < u64::from(LEN) / 1024 / 2, "{what}: пик вырос на {grown} КиБ");
}

#[test]
fn page_lengths_are_checked_before_allocation() {
    let alg = Algorithm::Rsa {
        kind: RsaKind::Pss,
        hash: Hash::Sha256,
        modulus_length: 512,
        public_exponent: vec![1, 0, 1],
    };
    let Generated::Pair { private_key, .. } = generate_key(&alg, true, &[Usage::Sign]).unwrap() else { panic!() };
    assert_no_big_alloc("RSA-PSS sign", || {
        let e = sign(&OpParams::RsaPss { salt_length: LEN }, &private_key, b"m").unwrap_err();
        assert_eq!(e, Error::Operation);
    });

    let key = import_key(&KeyData::Raw(vec![1; 16]), &Algorithm::Hkdf, false, &[Usage::DeriveBits]).unwrap();
    let params = OpParams::Hkdf { hash: Hash::Sha256, salt: b"", info: b"" };
    assert_no_big_alloc("HKDF", || {
        let e = derive_bits(&params, &key, Some(LEN * 8)).unwrap_err();
        assert_eq!(e, Error::DeriveLengthTooLarge("HKDF"));
    });
    // Сам предел `255 * hLen` не сдвинут.
    assert_eq!(derive_bits(&params, &key, Some(255 * 32 * 8)).unwrap().len(), 255 * 32);
    assert!(derive_bits(&params, &key, Some(255 * 32 * 8 + 8)).is_err());
}
