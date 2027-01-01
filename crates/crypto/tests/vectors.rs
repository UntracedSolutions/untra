//! Известные векторы: NIST SP 800-38A/D, RFC 3394, 4231, 5869, 6070, 6979, 7748, 8032,
//! Wycheproof. Внешних источников случайности тесты не используют, кроме проверок
//! `generateKey` (там сверяется согласованность, а не значения).

#[path = "data/wycheproof.rs"]
mod wp;
#[path = "data/gcm.rs"]
mod gcm_data;

use hex::{decode as h, encode as hx};
use untra_crypto::*;

fn jwk(pairs: &[(&str, &str)]) -> Jwk {
    let mut j = Jwk::default();
    for (k, v) in pairs {
        let v = Some(v.to_string());
        match *k {
            "kty" => j.kty = v,
            "alg" => j.alg = v,
            "crv" => j.crv = v,
            "x" => j.x = v,
            "y" => j.y = v,
            "d" => j.d = v,
            "n" => j.n = v,
            "e" => j.e = v,
            "p" => j.p = v,
            "q" => j.q = v,
            "dp" => j.dp = v,
            "dq" => j.dq = v,
            "qi" => j.qi = v,
            "k" => j.k = v,
            "use" => j.use_ = v,
            _ => {}
        }
    }
    j
}

fn raw(bytes: &[u8], alg: Algorithm, usages: &[Usage]) -> CryptoKey {
    import_key(&KeyData::Raw(bytes.to_vec()), &alg, true, usages).unwrap()
}

fn aes(mode: AesMode) -> Algorithm {
    Algorithm::Aes { mode, length: 0 }
}

fn hmac_alg(hash: Hash) -> Algorithm {
    Algorithm::Hmac { hash, length: None }
}

fn ec(kind: EcKind, curve: Curve) -> Algorithm {
    Algorithm::Ec { kind, curve }
}

fn rsa(kind: RsaKind, hash: Hash) -> Algorithm {
    Algorithm::Rsa { kind, hash, modulus_length: 0, public_exponent: vec![] }
}

// ---------- digest ----------

#[test]
fn digest_fips180() {
    assert_eq!(hx(digest(Hash::Sha1, b"abc")), "a9993e364706816aba3e25717850c26c9cd0d89d");
    assert_eq!(
        hx(digest(Hash::Sha256, b"abc")),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        hx(digest(Hash::Sha384, b"abc")),
        "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7"
    );
    assert_eq!(
        hx(digest(Hash::Sha512, b"abc")),
        "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"
    );
    assert_eq!(hx(digest(Hash::Sha256, b"")), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
}

// ---------- HMAC ----------

#[test]
fn hmac_rfc4231_rfc2202() {
    let data = b"what do ya want for nothing?";
    let cases = [
        (Hash::Sha1, "effcdf6ae5eb2fa2d27416d5f184df9c259a7c79"),
        (Hash::Sha256, "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"),
        (Hash::Sha384, "af45d2e376484031617f78d2b58a6b1b9c7ef464f5a01b47e42ec3736322445e8e2240ca5e69e2c78b3239ecfab21649"),
        (Hash::Sha512, "164b7a7bfcf819e2e395fbe73b56e0a387bd64222e831fd610270cd7ea2505549758bf75c05a994a6d034f65f8f0e6fdcaeab1a34d4a6b4b636e070a38bce737"),
    ];
    for (hash, want) in cases {
        let k = raw(b"Jefe", hmac_alg(hash), &[Usage::Sign, Usage::Verify]);
        let sig = sign(&OpParams::Hmac, &k, data).unwrap();
        assert_eq!(hx(&sig), want);
        assert!(verify(&OpParams::Hmac, &k, &sig, data).unwrap());
        let mut bad = sig.clone();
        bad[0] ^= 1;
        assert!(!verify(&OpParams::Hmac, &k, &bad, data).unwrap());
        assert!(!verify(&OpParams::Hmac, &k, &sig[..sig.len() - 1], data).unwrap());
    }
}

#[test]
fn hmac_generate_import_export() {
    let alg = Algorithm::Hmac { hash: Hash::Sha256, length: None };
    let Generated::Key(k) = generate_key(&alg, true, &[Usage::Verify, Usage::Sign]).unwrap() else { panic!() };
    assert_eq!(k.algorithm(), &Algorithm::Hmac { hash: Hash::Sha256, length: Some(512) });
    assert_eq!(k.usages(), &[Usage::Sign, Usage::Verify]);
    let Exported::Bytes(b) = export_key(KeyFormat::Raw, &k).unwrap() else { panic!() };
    assert_eq!(b.len(), 64);
    let Exported::Jwk(j) = export_key(KeyFormat::Jwk, &k).unwrap() else { panic!() };
    assert_eq!(j.kty.as_deref(), Some("oct"));
    assert_eq!(j.alg.as_deref(), Some("HS256"));
    assert_eq!(j.ext, Some(true));
    assert_eq!(j.key_ops, Some(vec!["sign".to_string(), "verify".to_string()]));
    let k2 = import_key(&KeyData::Jwk(j), &alg, true, &[Usage::Sign]).unwrap();
    assert_eq!(
        sign(&OpParams::Hmac, &k, b"m").unwrap(),
        sign(&OpParams::Hmac, &k2, b"m").unwrap()
    );
    // Длина в битах: последний байт обнуляется.
    let k3 = import_key(
        &KeyData::Raw(vec![0xff, 0xff]),
        &Algorithm::Hmac { hash: Hash::Sha1, length: Some(12) },
        true,
        &[Usage::Sign],
    )
    .unwrap();
    let Exported::Bytes(b) = export_key(KeyFormat::Raw, &k3).unwrap() else { panic!() };
    assert_eq!(b, vec![0xff, 0xf0]);
    let e = import_key(&KeyData::Raw(vec![1, 2]), &Algorithm::Hmac { hash: Hash::Sha1, length: Some(8) }, true, &[Usage::Sign]).unwrap_err();
    assert_eq!(e, Error::HmacImportBadLength);
    assert_eq!(import_key(&KeyData::Raw(vec![]), &alg, true, &[Usage::Sign]).unwrap_err(), Error::HmacEmptyKey);
}

// ---------- AES ----------

const NIST_KEY: &str = "2b7e151628aed2a6abf7158809cf4f3c";
const NIST_PT: &str = "6bc1bee22e409f96e93d7e117393172aae2d8a571e03ac9c9eb76fac45af8e51";

#[test]
fn aes_cbc_sp800_38a() {
    let k = raw(&h(NIST_KEY).unwrap(), aes(AesMode::Cbc), &[Usage::Encrypt, Usage::Decrypt]);
    let iv = h("000102030405060708090a0b0c0d0e0f").unwrap();
    let p = OpParams::AesCbc { iv: &iv };
    let ct = encrypt(&p, &k, &h(NIST_PT).unwrap()).unwrap();
    assert_eq!(
        hx(&ct[..32]),
        "7649abac8119b246cee98e9b12e9197d5086cb9b507219ee95db113a917678b2"
    );
    assert_eq!(ct.len(), 48);
    assert_eq!(decrypt(&p, &k, &ct).unwrap(), h(NIST_PT).unwrap());
    // Испорченное дополнение — OperationError.
    let mut bad = ct.clone();
    *bad.last_mut().unwrap() ^= 0x55;
    assert_eq!(decrypt(&p, &k, &bad).unwrap_err().name(), "OperationError");
    assert_eq!(encrypt(&OpParams::AesCbc { iv: &iv[..8] }, &k, b"x").unwrap_err(), Error::AesCbcIvLength);
    assert_eq!(encrypt(&OpParams::AesCbc { iv: &iv[..8] }, &k, b"x").unwrap_err().name(), "OperationError");
}

#[test]
fn aes_cbc_wycheproof() {
    for (set, bits) in [(wp::AES_CBC_128, 128), (wp::AES_CBC_256, 256)] {
        let [key, iv, msg, ct] = set else { panic!() };
        let k = raw(&h(key).unwrap(), aes(AesMode::Cbc), &[Usage::Encrypt, Usage::Decrypt]);
        let Algorithm::Aes { length, .. } = k.algorithm() else { panic!() };
        assert_eq!(*length, bits);
        let iv = h(iv).unwrap();
        let p = OpParams::AesCbc { iv: &iv };
        assert_eq!(hx(encrypt(&p, &k, &h(msg).unwrap()).unwrap()), *ct);
        assert_eq!(hx(decrypt(&p, &k, &h(ct).unwrap()).unwrap()), *msg);
    }
}

#[test]
fn aes_ctr_sp800_38a() {
    let k = raw(&h(NIST_KEY).unwrap(), aes(AesMode::Ctr), &[Usage::Encrypt, Usage::Decrypt]);
    let counter = h("f0f1f2f3f4f5f6f7f8f9fafbfcfdfeff").unwrap();
    let want = "874d6191b620e3261bef6864990db6ce9806f66b7970fdff8617187bb9fffdff";
    let p = OpParams::AesCtr { counter: &counter, length: 128 };
    let ct = encrypt(&p, &k, &h(NIST_PT).unwrap()).unwrap();
    assert_eq!(hx(&ct), want);
    assert_eq!(decrypt(&p, &k, &ct).unwrap(), h(NIST_PT).unwrap());
}

#[test]
fn aes_ctr_counter_wrap() {
    // SP 800-38A F.5.1: блок 2 использует счётчик f0..fdff00 (перенос из байта 15 в 14).
    let k = raw(&h(NIST_KEY).unwrap(), aes(AesMode::Ctr), &[Usage::Encrypt]);
    let pt = h(NIST_PT).unwrap();
    let nist_ct = h("874d6191b620e3261bef6864990db6ce9806f66b7970fdff8617187bb9fffdff").unwrap();
    // length=128: перенос идёт через все старшие биты, как в NIST.
    let c1 = h("f0f1f2f3f4f5f6f7f8f9fafbfcfdfeff").unwrap();
    let ct = encrypt(&OpParams::AesCtr { counter: &c1, length: 128 }, &k, &pt).unwrap();
    assert_eq!(ct, nist_ct);
    // length=8, младший байт ff -> 00 без переноса в байт 14: второй блок использует
    // счётчик f0..fdff00 — тот же, что у блока 2 в NIST (первый блок NIST не сверяется).
    let c2 = h("f0f1f2f3f4f5f6f7f8f9fafbfcfdffff").unwrap();
    let ct = encrypt(&OpParams::AesCtr { counter: &c2, length: 8 }, &k, &pt[..32]).unwrap();
    assert_eq!(ct[16..], nist_ct[16..32]);
    // length=16 даёт тот же результат: 0xffff -> 0x0000 меняет только два младших байта,
    // но счётчик f0..fdffff + 1 = f0..fd0000, а не fdff00 — поток иной.
    let ct16 = encrypt(&OpParams::AesCtr { counter: &c2, length: 16 }, &k, &pt[..32]).unwrap();
    assert_eq!(ct16[..16], ct[..16]);
    assert_ne!(ct16[16..], ct[16..]);
    // Больше 2^length блоков — ошибка.
    let big = vec![0u8; 16 * 2 + 1];
    assert_eq!(
        encrypt(&OpParams::AesCtr { counter: &c1, length: 1 }, &k, &big).unwrap_err(),
        Error::AesCtrInputTooLong
    );
    assert_eq!(
        encrypt(&OpParams::AesCtr { counter: &c1, length: 0 }, &k, &pt).unwrap_err(),
        Error::AesCtrLengthRange
    );
    assert_eq!(
        encrypt(&OpParams::AesCtr { counter: &c1[..8], length: 64 }, &k, &pt).unwrap_err(),
        Error::AesCtrCounterLength
    );
}

#[test]
fn aes_gcm_mcgrew_case4() {
    let key = h("feffe9928665731c6d6a8f9467308308").unwrap();
    let iv = h("cafebabefacedbaddecaf888").unwrap();
    let aad = h("feedfacedeadbeeffeedfacedeadbeefabaddad2").unwrap();
    let pt = h("d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a721c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b39").unwrap();
    let ct = "42831ec2217774244b7221b784d0d49ce3aa212f2c02a4e035c17e2329aca12e21d514b25466931c7d8f6a5aac84aa051ba30b396a0aac973d58e091";
    let tag = "5bc94fbc3221a5db94fae95ae7121a47";
    let k = raw(&key, aes(AesMode::Gcm), &[Usage::Encrypt, Usage::Decrypt]);
    let p = OpParams::AesGcm { iv: &iv, additional_data: Some(&aad), tag_length: None };
    let out = encrypt(&p, &k, &pt).unwrap();
    assert_eq!(hx(&out), format!("{ct}{tag}"));
    assert_eq!(decrypt(&p, &k, &out).unwrap(), pt);
    // Усечённые теги (32 и 64 бита — префикс полного тега) и 120 бит.
    for bits in [32u32, 64, 96, 104, 112, 120] {
        let p = OpParams::AesGcm { iv: &iv, additional_data: Some(&aad), tag_length: Some(bits) };
        let out = encrypt(&p, &k, &pt).unwrap();
        assert_eq!(hx(&out), format!("{ct}{}", &tag[..(bits / 4) as usize]), "tag {bits}");
        assert_eq!(decrypt(&p, &k, &out).unwrap(), pt, "tag {bits}");
        let mut bad = out.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert_eq!(decrypt(&p, &k, &bad).unwrap_err(), Error::Operation, "tag {bits}");
    }
}

fn gcm_params<'a>(iv: &'a [u8], aad: &'a [u8], tag_bytes: usize) -> OpParams<'a> {
    OpParams::AesGcm { iv, additional_data: Some(aad), tag_length: Some(tag_bytes as u32 * 8) }
}

#[test]
fn aes_gcm_nist_cavp() {
    // Все длины IV (8, 96, 1024 бит), все длины тегов (32..128), случаи с неверным тегом.
    let mut ivs = std::collections::BTreeSet::new();
    let mut tags = std::collections::BTreeSet::new();
    let mut bad = 0;
    for (key, iv, aad, pt, ct, tag, ok, seal) in gcm_data::CAVP {
        let k = raw(&h(key).unwrap(), aes(AesMode::Gcm), &[Usage::Encrypt, Usage::Decrypt]);
        let (iv, aad, pt) = (h(iv).unwrap(), h(aad).unwrap(), h(pt).unwrap());
        let p = gcm_params(&iv, &aad, tag.len() / 2);
        ivs.insert(iv.len() * 8);
        tags.insert(tag.len() * 4);
        let sealed = h(format!("{ct}{tag}")).unwrap();
        if *ok {
            assert_eq!(decrypt(&p, &k, &sealed).unwrap(), pt, "{key} {}", iv.len());
            if *seal {
                assert_eq!(encrypt(&p, &k, &pt).unwrap(), sealed, "{key} {}", iv.len());
            }
        } else {
            bad += 1;
            assert_eq!(decrypt(&p, &k, &sealed).unwrap_err(), Error::Operation);
        }
    }
    assert_eq!(ivs.into_iter().collect::<Vec<_>>(), vec![8, 96, 1024]);
    assert_eq!(tags.into_iter().collect::<Vec<_>>(), vec![32, 64, 96, 104, 112, 120, 128]);
    assert!(bad > 40);
}

#[test]
fn aes_gcm_wycheproof() {
    let mut ivs = std::collections::BTreeSet::new();
    for (key, iv, aad, msg, ct, tag, result) in gcm_data::WYCHEPROOF_GCM {
        let k = raw(&h(key).unwrap(), aes(AesMode::Gcm), &[Usage::Encrypt, Usage::Decrypt]);
        let (iv, aad, msg) = (h(iv).unwrap(), h(aad).unwrap(), h(msg).unwrap());
        let p = gcm_params(&iv, &aad, 16);
        let sealed = h(format!("{ct}{tag}")).unwrap();
        ivs.insert(iv.len() * 8);
        match *result {
            "valid" => {
                assert_eq!(decrypt(&p, &k, &sealed).unwrap(), msg);
                assert_eq!(encrypt(&p, &k, &msg).unwrap(), sealed);
            }
            "invalid" => assert!(decrypt(&p, &k, &sealed).is_err()),
            _ => {}
        }
    }
    assert!(ivs.contains(&8) && ivs.contains(&1024) && ivs.contains(&2056));
}

#[test]
fn aes_gcm_iv_and_tag_checks() {
    let k = raw(&[0u8; 16], aes(AesMode::Gcm), &[Usage::Encrypt, Usage::Decrypt]);
    let e = OpParams::AesGcm { iv: &[], additional_data: None, tag_length: None };
    assert_eq!(encrypt(&e, &k, b"x").unwrap_err(), Error::AesGcmIvLength);
    for bits in [0u32, 8, 40, 100, 129] {
        let e = OpParams::AesGcm { iv: &[1; 12], additional_data: None, tag_length: Some(bits) };
        assert_eq!(encrypt(&e, &k, b"x").unwrap_err(), Error::AesGcmTagLength, "{bits}");
    }
    // Шифртекст короче тега.
    let d = OpParams::AesGcm { iv: &[1; 12], additional_data: None, tag_length: Some(128) };
    assert_eq!(decrypt(&d, &k, &[0; 15]).unwrap_err(), Error::Operation);
    // Произвольная длина IV: туда-обратно.
    for n in [1usize, 7, 13, 33] {
        let iv = vec![9u8; n];
        let p = OpParams::AesGcm { iv: &iv, additional_data: None, tag_length: None };
        let ct = encrypt(&p, &k, b"hello").unwrap();
        assert_eq!(decrypt(&p, &k, &ct).unwrap(), b"hello");
    }
}

#[test]
fn aes_kw_rfc3394_and_wycheproof() {
    let cases = [
        ("000102030405060708090a0b0c0d0e0f", "00112233445566778899aabbccddeeff", "1fa68b0a8112b447aef34bd8fb5a7b829d3e862371d2cfe5"),
        (
            "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f",
            "00112233445566778899aabbccddeeff000102030405060708090a0b0c0d0e0f",
            "28c9f404c4b810f4cbccb35cfb87f8263f5786e2d80ed326cbc7f0e71a99f43bfb988b9b7a02dd21",
        ),
    ];
    for (key, pt, ct) in cases {
        let k = raw(&h(key).unwrap(), aes(AesMode::Kw), &[Usage::WrapKey, Usage::UnwrapKey]);
        assert_eq!(hx(wrap_bytes(&OpParams::AesKw, &k, &h(pt).unwrap()).unwrap()), ct);
        assert_eq!(hx(unwrap_bytes(&OpParams::AesKw, &k, &h(ct).unwrap()).unwrap()), pt);
    }
    for set in [wp::AES_KW_128, wp::AES_KW_256] {
        let [key, msg, ct] = set else { panic!() };
        let k = raw(&h(key).unwrap(), aes(AesMode::Kw), &[Usage::WrapKey, Usage::UnwrapKey]);
        assert_eq!(hx(wrap_bytes(&OpParams::AesKw, &k, &h(msg).unwrap()).unwrap()), *ct);
        assert_eq!(hx(unwrap_bytes(&OpParams::AesKw, &k, &h(ct).unwrap()).unwrap()), *msg);
    }
    let k = raw(&[0u8; 16], aes(AesMode::Kw), &[Usage::WrapKey, Usage::UnwrapKey]);
    assert_eq!(wrap_bytes(&OpParams::AesKw, &k, &[0u8; 12]).unwrap_err(), Error::AesKwDataLength);
    assert_eq!(unwrap_bytes(&OpParams::AesKw, &k, &[0u8; 24]).unwrap_err(), Error::Operation);
    // Короткий вход unwrap (8 байт A6*8) не даёт пустой ключ.
    assert_eq!(unwrap_bytes(&OpParams::AesKw, &k, &[0xA6u8; 8]).unwrap_err(), Error::DataTooSmall);
    assert_eq!(unwrap_bytes(&OpParams::AesKw, &k, &[0xA6u8; 28]).unwrap_err(), Error::AesKwDataLength);
    // AES-KW не участвует в encrypt/decrypt.
    assert!(encrypt(&OpParams::AesKw, &k, &[0u8; 16]).is_err());
}

#[test]
fn aes_generate_import_export() {
    for bits in [128u32, 256] {
        let alg = Algorithm::Aes { mode: AesMode::Cbc, length: bits };
        let Generated::Key(k) = generate_key(&alg, true, &[Usage::Encrypt]).unwrap() else { panic!() };
        let Exported::Bytes(b) = export_key(KeyFormat::Raw, &k).unwrap() else { panic!() };
        assert_eq!(b.len() as u32 * 8, bits);
        let Exported::Jwk(j) = export_key(KeyFormat::Jwk, &k).unwrap() else { panic!() };
        assert_eq!(j.alg.unwrap(), format!("A{bits}CBC"));
    }
    // AES-192 не поддерживается: generate -> OperationError, import -> DataError.
    let a192 = Algorithm::Aes { mode: AesMode::Gcm, length: 192 };
    assert_eq!(generate_key(&a192, true, &[Usage::Encrypt]).unwrap_err(), Error::Aes192Unsupported);
    assert_eq!(key_length(&a192).unwrap_err(), Error::Aes192Unsupported);
    let e = import_key(&KeyData::Raw(vec![0; 24]), &a192, true, &[Usage::Encrypt]).unwrap_err();
    assert_eq!((e.clone(), e.name()), (Error::Aes192Unsupported, "OperationError"));
    let mut j = jwk(&[("kty", "oct"), ("k", "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA")]);
    j.key_ops = None;
    assert_eq!(
        import_key(&KeyData::Jwk(Box::new(j)), &a192, true, &[Usage::Encrypt]).unwrap_err(),
        Error::Aes192Unsupported
    );
    assert_eq!(
        import_key(&KeyData::Raw(vec![0; 20]), &a192, true, &[Usage::Encrypt]).unwrap_err(),
        Error::ImportAesKeyLength
    );
    let bad = Algorithm::Aes { mode: AesMode::Gcm, length: 100 };
    assert_eq!(generate_key(&bad, true, &[Usage::Encrypt]).unwrap_err(), Error::GenerateAesKeyLength);
    let alg = Algorithm::Aes { mode: AesMode::Gcm, length: 128 };
    assert_eq!(generate_key(&alg, true, &[Usage::Sign]).unwrap_err().name(), "SyntaxError");
    assert_eq!(generate_key(&alg, true, &[]).unwrap_err(), Error::EmptyUsages);
    assert_eq!(
        import_key(&KeyData::Raw(vec![0; 15]), &alg, true, &[Usage::Encrypt]).unwrap_err().name(),
        "DataError"
    );
    // Неизвлекаемый ключ.
    let k = import_key(&KeyData::Raw(vec![0; 16]), &alg, false, &[Usage::Encrypt]).unwrap();
    assert_eq!(export_key(KeyFormat::Raw, &k).unwrap_err(), Error::KeyNotExtractable);
    // Неверное назначение и неверный алгоритм.
    let p = OpParams::AesGcm { iv: &[0; 12], additional_data: None, tag_length: None };
    assert_eq!(decrypt(&p, &k, &[0; 16]).unwrap_err(), Error::KeyUsageDenied);
    assert_eq!(encrypt(&OpParams::AesCbc { iv: &[0; 16] }, &k, b"").unwrap_err(), Error::KeyAlgorithmMismatch);
}

#[test]
fn jwk_import_checks() {
    let alg = Algorithm::Aes { mode: AesMode::Cbc, length: 128 };
    let good = jwk(&[("kty", "oct"), ("k", "AAAAAAAAAAAAAAAAAAAAAA"), ("alg", "A128CBC")]);
    assert!(import_key(&KeyData::Jwk(Box::new(good.clone())), &alg, true, &[Usage::Encrypt]).is_ok());
    let mut j = good.clone();
    j.alg = Some("A256CBC".into());
    assert_eq!(import_key(&KeyData::Jwk(Box::new(j)), &alg, true, &[Usage::Encrypt]).unwrap_err(), Error::JwkAlgorithmInconsistent);
    let mut j = good.clone();
    j.kty = Some("RSA".into());
    assert_eq!(import_key(&KeyData::Jwk(Box::new(j)), &alg, true, &[Usage::Encrypt]).unwrap_err(), Error::JwkIncorrectKeyType("oct"));
    let mut j = good.clone();
    j.k = Some("AAAA====".into());
    assert_eq!(import_key(&KeyData::Jwk(Box::new(j)), &alg, true, &[Usage::Encrypt]).unwrap_err(), Error::JwkBase64Decode("k"));
    let mut j = good.clone();
    j.k = None;
    let e = import_key(&KeyData::Jwk(Box::new(j)), &alg, true, &[Usage::Encrypt]).unwrap_err();
    assert_eq!(e.message(), "The required JWK member \"k\" was missing");
    let mut j = good.clone();
    j.ext = Some(false);
    assert_eq!(import_key(&KeyData::Jwk(Box::new(j)), &alg, true, &[Usage::Encrypt]).unwrap_err(), Error::JwkExtInconsistent);
    let mut j = good.clone();
    j.key_ops = Some(vec!["decrypt".into()]);
    assert_eq!(import_key(&KeyData::Jwk(Box::new(j)), &alg, true, &[Usage::Encrypt]).unwrap_err(), Error::JwkKeyOpsInconsistent);
    let mut j = good.clone();
    j.key_ops = Some(vec!["encrypt".into(), "encrypt".into()]);
    assert_eq!(import_key(&KeyData::Jwk(Box::new(j)), &alg, true, &[Usage::Encrypt]).unwrap_err(), Error::JwkDuplicateKeyOps);
    let mut j = good;
    j.use_ = Some("sig".into());
    assert_eq!(import_key(&KeyData::Jwk(Box::new(j)), &alg, true, &[Usage::Encrypt]).unwrap_err(), Error::JwkUseInconsistent);
}

// ---------- KDF ----------

#[test]
fn hkdf_rfc5869_case1() {
    let k = import_key(&KeyData::Raw(vec![0x0b; 22]), &Algorithm::Hkdf, false, &[Usage::DeriveBits]).unwrap();
    let salt = h("000102030405060708090a0b0c").unwrap();
    let info = h("f0f1f2f3f4f5f6f7f8f9").unwrap();
    let out = derive_bits(&OpParams::Hkdf { hash: Hash::Sha256, salt: &salt, info: &info }, &k, Some(42 * 8)).unwrap();
    assert_eq!(
        hx(out),
        "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865"
    );
}

#[test]
fn kdf_import_rules() {
    assert_eq!(
        import_key(&KeyData::Raw(vec![1]), &Algorithm::Hkdf, true, &[Usage::DeriveBits]).unwrap_err(),
        Error::KdfImportExtractable
    );
    assert_eq!(
        import_key(&KeyData::Raw(vec![1]), &Algorithm::Pbkdf2, false, &[Usage::Sign]).unwrap_err(),
        Error::CreateKeyBadUsages
    );
    assert_eq!(
        import_key(&KeyData::Pkcs8(vec![1]), &Algorithm::Pbkdf2, false, &[Usage::DeriveBits]).unwrap_err(),
        Error::UnsupportedImportKeyFormat
    );
    assert_eq!(generate_key(&Algorithm::Hkdf, false, &[Usage::DeriveBits]).unwrap_err(), Error::Unsupported);
}

#[test]
fn hkdf_wycheproof() {
    let sets = [
        (wp::HKDF_SHA1, Hash::Sha1),
        (wp::HKDF_SHA256, Hash::Sha256),
        (wp::HKDF_SHA384, Hash::Sha384),
        (wp::HKDF_SHA512, Hash::Sha512),
    ];
    for (set, hash) in sets {
        let [ikm, salt, info, size, okm] = set else { panic!() };
        let k = import_key(&KeyData::Raw(h(ikm).unwrap()), &Algorithm::Hkdf, false, &[Usage::DeriveBits]).unwrap();
        let (salt, info) = (h(salt).unwrap(), h(info).unwrap());
        let n: u32 = size.parse().unwrap();
        let out = derive_bits(&OpParams::Hkdf { hash, salt: &salt, info: &info }, &k, Some(n * 8)).unwrap();
        assert_eq!(hx(out), *okm);
    }
    let k = import_key(&KeyData::Raw(vec![1]), &Algorithm::Hkdf, false, &[Usage::DeriveBits]).unwrap();
    let p = OpParams::Hkdf { hash: Hash::Sha1, salt: &[], info: &[] };
    assert_eq!(derive_bits(&p, &k, Some(255 * 20 * 8 + 8)).unwrap_err().name(), "OperationError");
    assert_eq!(derive_bits(&p, &k, Some(12)).unwrap_err(), Error::DeriveLengthNotWholeByte("HKDF"));
    assert_eq!(derive_bits(&p, &k, None).unwrap_err().name(), "OperationError");
}

#[test]
fn pbkdf2_rfc6070_and_sha256() {
    let k = import_key(&KeyData::Raw(b"password".to_vec()), &Algorithm::Pbkdf2, false, &[Usage::DeriveBits, Usage::DeriveKey]).unwrap();
    let p = |hash, iterations| OpParams::Pbkdf2 { hash, salt: b"salt", iterations };
    assert_eq!(hx(derive_bits(&p(Hash::Sha1, 1), &k, Some(160)).unwrap()), "0c60c80f961f0e71f3a9b524af6012062fe037a6");
    assert_eq!(hx(derive_bits(&p(Hash::Sha1, 2), &k, Some(160)).unwrap()), "ea6c014dc72d6f8ccd1ed92ace1d41f0d8de8957");
    assert_eq!(hx(derive_bits(&p(Hash::Sha1, 4096), &k, Some(160)).unwrap()), "4b007901b765489abead49d926f721d065a429c1");
    assert_eq!(
        hx(derive_bits(&p(Hash::Sha256, 1), &k, Some(256)).unwrap()),
        "120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b"
    );
    assert_eq!(derive_bits(&p(Hash::Sha1, 0), &k, Some(160)).unwrap_err(), Error::Pbkdf2Iterations);
    assert_eq!(derive_bits(&p(Hash::Sha1, 1), &k, Some(7)).unwrap_err(), Error::DeriveLengthNotWholeByte("PBKDF2"));
    // deriveKey в AES-CBC 128: первые 16 байт SHA-1/PBKDF2 (RFC 6070, 20 байт → 16).
    let d = derive_key(&p(Hash::Sha1, 1), &k, &Algorithm::Aes { mode: AesMode::Cbc, length: 128 }, true, &[Usage::Encrypt]).unwrap();
    let Exported::Bytes(b) = export_key(KeyFormat::Raw, &d).unwrap() else { panic!() };
    assert_eq!(hx(b), "0c60c80f961f0e71f3a9b524af601206");
    // Для KDF-цели deriveKey невозможен.
    assert!(matches!(key_length(&Algorithm::Hkdf), Ok(None)));
    assert_eq!(key_length(&Algorithm::Hmac { hash: Hash::Sha384, length: None }).unwrap(), Some(1024));
}

// ---------- ECDSA / ECDH ----------

fn ec_pub(kind: EcKind, curve: Curve, key: &[(&str, &str)], usages: &[Usage]) -> CryptoKey {
    import_key(&KeyData::Jwk(Box::new(jwk(key))), &ec(kind, curve), true, usages).unwrap()
}

#[test]
fn ecdsa_wycheproof() {
    let sets = [
        (Curve::P256, Hash::Sha256, wp::ECDSA_P256_KEY, wp::ECDSA_P256_VALID, wp::ECDSA_P256_INVALID),
        (Curve::P384, Hash::Sha384, wp::ECDSA_P384_KEY, wp::ECDSA_P384_VALID, wp::ECDSA_P384_INVALID),
        (Curve::P521, Hash::Sha512, wp::ECDSA_P521_KEY, wp::ECDSA_P521_VALID, wp::ECDSA_P521_INVALID),
    ];
    for (curve, hash, key, valid, invalid) in sets {
        let k = ec_pub(EcKind::Ecdsa, curve, key, &[Usage::Verify]);
        assert_eq!(k.key_type(), KeyType::Public);
        let p = OpParams::Ecdsa { hash };
        let [msg, sig] = valid else { panic!() };
        assert!(verify(&p, &k, &h(sig).unwrap(), &h(msg).unwrap()).unwrap(), "{curve:?}");
        let [msg, sig] = invalid else { panic!() };
        assert!(!verify(&p, &k, &h(sig).unwrap(), &h(msg).unwrap()).unwrap(), "{curve:?}");
        // Raw-экспорт/импорт той же точки.
        let Exported::Bytes(raw_q) = export_key(KeyFormat::Raw, &k).unwrap() else { panic!() };
        assert_eq!(raw_q.len(), 1 + 2 * curve.field_len());
        let k2 = import_key(&KeyData::Raw(raw_q), &ec(EcKind::Ecdsa, curve), true, &[Usage::Verify]).unwrap();
        let Exported::Jwk(j) = export_key(KeyFormat::Jwk, &k2).unwrap() else { panic!() };
        assert_eq!(j.x, jwk(key).x);
        assert_eq!(j.y, jwk(key).y);
        let Exported::Bytes(spki) = export_key(KeyFormat::Spki, &k2).unwrap() else { panic!() };
        let k3 = import_key(&KeyData::Spki(spki), &ec(EcKind::Ecdsa, curve), true, &[Usage::Verify]).unwrap();
        let Exported::Bytes(a) = export_key(KeyFormat::Raw, &k3).unwrap() else { panic!() };
        let Exported::Bytes(b) = export_key(KeyFormat::Raw, &k).unwrap() else { panic!() };
        assert_eq!(a, b);
    }
}

#[test]
fn ecdsa_rfc6979_p256_sample() {
    // RFC 6979 A.2.5: детерминированная подпись SHA-256("sample").
    let d = "C9AFA9D845BA75166B5C215767B1D6934E50C3DB36E89B127B8A622B120F6721";
    let ux = "60FED4BA255A9D31C961EB74C6356D68C049B8923B61FA6CE669622E60F29FB6";
    let uy = "7903FE1008B8BC99A41AE9E95628BC64F2F1B20C2D7E9F5177A3C294D4462299";
    let b64 = |s: &str| {
        use base64ct::{Base64UrlUnpadded, Encoding};
        Base64UrlUnpadded::encode_string(&h(s).unwrap())
    };
    let j = Jwk {
        kty: Some("EC".into()),
        crv: Some("P-256".into()),
        x: Some(b64(ux)),
        y: Some(b64(uy)),
        d: Some(b64(d)),
        ..Jwk::default()
    };
    let k = import_key(&KeyData::Jwk(Box::new(j)), &ec(EcKind::Ecdsa, Curve::P256), true, &[Usage::Sign]).unwrap();
    assert_eq!(k.key_type(), KeyType::Private);
    let sig = sign(&OpParams::Ecdsa { hash: Hash::Sha256 }, &k, b"sample").unwrap();
    assert_eq!(
        hx(&sig),
        "efd48b2aacb6a8fd1140dd9cd45e81d69d2c877b56aaf991c34d0ea84eaf3716f7cb1c942d657c41d436c7a1b6e29f65f3e900dbb9aff4064dc4ab2f843acda8"
    );
    // Неверная пара x/y и d.
    let mut bad = Jwk {
        kty: Some("EC".into()),
        crv: Some("P-256".into()),
        x: Some(b64(ux)),
        y: Some(b64(uy)),
        d: Some(b64(&"11".repeat(32))),
        ..Jwk::default()
    };
    assert_eq!(
        import_key(&KeyData::Jwk(Box::new(bad.clone())), &ec(EcKind::Ecdsa, Curve::P256), true, &[Usage::Sign]).unwrap_err().name(),
        "DataError"
    );
    bad.crv = Some("P-384".into());
    assert_eq!(
        import_key(&KeyData::Jwk(Box::new(bad)), &ec(EcKind::Ecdsa, Curve::P256), true, &[Usage::Sign]).unwrap_err(),
        Error::JwkIncorrectCrv("P-256")
    );
}

#[test]
fn ecdsa_generate_roundtrip_all_curves_and_hashes() {
    for curve in [Curve::P256, Curve::P384, Curve::P521] {
        let alg = ec(EcKind::Ecdsa, curve);
        let Generated::Pair { public_key, private_key } =
            generate_key(&alg, true, &[Usage::Sign, Usage::Verify]).unwrap()
        else {
            panic!()
        };
        assert_eq!(public_key.usages(), &[Usage::Verify]);
        assert_eq!(private_key.usages(), &[Usage::Sign]);
        assert!(public_key.extractable());
        for hash in [Hash::Sha1, Hash::Sha256, Hash::Sha384, Hash::Sha512] {
            let p = OpParams::Ecdsa { hash };
            let sig = sign(&p, &private_key, b"message").unwrap();
            assert_eq!(sig.len(), 2 * curve.field_len());
            assert!(verify(&p, &public_key, &sig, b"message").unwrap(), "{curve:?} {hash:?}");
            assert!(!verify(&p, &public_key, &sig, b"other").unwrap());
        }
        // pkcs8/jwk закрытого ключа возвращаются в тот же ключ.
        let Exported::Bytes(p8) = export_key(KeyFormat::Pkcs8, &private_key).unwrap() else { panic!() };
        let k2 = import_key(&KeyData::Pkcs8(p8), &alg, true, &[Usage::Sign]).unwrap();
        let Exported::Jwk(j) = export_key(KeyFormat::Jwk, &k2).unwrap() else { panic!() };
        let Exported::Jwk(j0) = export_key(KeyFormat::Jwk, &private_key).unwrap() else { panic!() };
        assert_eq!(j, j0);
        assert_eq!(j.kty.as_deref(), Some("EC"));
        assert_eq!(j.crv.as_deref(), Some(curve.name()));
        // Нельзя: raw и spki закрытого, pkcs8 открытого.
        assert_eq!(export_key(KeyFormat::Raw, &private_key).unwrap_err(), Error::UnexpectedKeyType);
        assert_eq!(export_key(KeyFormat::Pkcs8, &public_key).unwrap_err(), Error::UnexpectedKeyType);
        // Данные чужой кривой не импортируются.
        let other = if curve == Curve::P256 { Curve::P384 } else { Curve::P256 };
        let Exported::Bytes(q) = export_key(KeyFormat::Raw, &public_key).unwrap() else { panic!() };
        assert!(import_key(&KeyData::Raw(q), &ec(EcKind::Ecdsa, other), true, &[Usage::Verify]).is_err());
    }
}

#[test]
fn ecdh_wycheproof_webcrypto() {
    let sets = [
        (Curve::P256, wp::ECDH_P256_PUBLIC, wp::ECDH_P256_PRIVATE, wp::ECDH_P256_SHARED),
        (Curve::P384, wp::ECDH_P384_PUBLIC, wp::ECDH_P384_PRIVATE, wp::ECDH_P384_SHARED),
        (Curve::P521, wp::ECDH_P521_PUBLIC, wp::ECDH_P521_PRIVATE, wp::ECDH_P521_SHARED),
    ];
    for (curve, public, private, shared) in sets {
        let publ = ec_pub(EcKind::Ecdh, curve, public, &[]);
        let privk = ec_pub(EcKind::Ecdh, curve, private, &[Usage::DeriveBits, Usage::DeriveKey]);
        let p = OpParams::Ecdh { public: &publ };
        assert_eq!(hx(derive_bits(&p, &privk, None).unwrap()), shared, "{curve:?}");
        let full = shared.len() / 2 * 8;
        assert_eq!(hx(derive_bits(&p, &privk, Some(full as u32)).unwrap()), shared);
        // Усечение до 12 бит: 2 байта, нижние 4 бита нули.
        let t = derive_bits(&p, &privk, Some(12)).unwrap();
        assert_eq!(t.len(), 2);
        assert_eq!(t[0], h(shared).unwrap()[0]);
        assert_eq!(t[1], h(shared).unwrap()[1] & 0xf0);
        assert_eq!(derive_bits(&p, &privk, Some(full as u32 + 1)).unwrap_err(), Error::Operation);
        // Публичный ключ ECDH с назначениями недопустим.
        assert!(import_key(&KeyData::Jwk(Box::new(jwk(public))), &ec(EcKind::Ecdh, curve), true, &[Usage::DeriveBits]).is_err());
        // deriveKey в AES-GCM 256 (или 128 для P-256 хватает всех кривых).
        let d = derive_key(&p, &privk, &Algorithm::Aes { mode: AesMode::Gcm, length: 128 }, true, &[Usage::Encrypt]).unwrap();
        let Exported::Bytes(b) = export_key(KeyFormat::Raw, &d).unwrap() else { panic!() };
        assert_eq!(hx(b), &shared[..32]);
    }
}

#[test]
fn ecdh_checks() {
    let pair = |curve| {
        let Generated::Pair { public_key, private_key } =
            generate_key(&ec(EcKind::Ecdh, curve), true, &[Usage::DeriveBits]).unwrap()
        else {
            panic!()
        };
        (public_key, private_key)
    };
    let (pa, sa) = pair(Curve::P256);
    let (pb, sb) = pair(Curve::P256);
    assert!(pa.usages().is_empty());
    let ab = derive_bits(&OpParams::Ecdh { public: &pb }, &sa, None).unwrap();
    let ba = derive_bits(&OpParams::Ecdh { public: &pa }, &sb, None).unwrap();
    assert_eq!(ab, ba);
    assert_eq!(ab.len(), 32);
    assert_eq!(derive_bits(&OpParams::Ecdh { public: &sb }, &sa, None).unwrap_err(), Error::EcdhPublicKeyWrongType);
    let (p384, _) = pair(Curve::P384);
    assert_eq!(derive_bits(&OpParams::Ecdh { public: &p384 }, &sa, None).unwrap_err(), Error::EcdhCurveMismatch);
    // Ключ ECDSA вместо ECDH.
    let Generated::Pair { public_key: ecdsa_pub, .. } =
        generate_key(&ec(EcKind::Ecdsa, Curve::P256), true, &[Usage::Sign]).unwrap()
    else {
        panic!()
    };
    assert_eq!(derive_bits(&OpParams::Ecdh { public: &ecdsa_pub }, &sa, None).unwrap_err(), Error::EcdhAlgorithmMismatch);
    assert_eq!(derive_bits(&OpParams::Ecdh { public: &pb }, &sa, None).unwrap().len(), 32);
    // Без deriveKey — deriveKey запрещён.
    assert_eq!(
        derive_key(&OpParams::Ecdh { public: &pb }, &sa, &Algorithm::Aes { mode: AesMode::Cbc, length: 128 }, true, &[Usage::Encrypt]).unwrap_err(),
        Error::KeyUsageDenied
    );
}

// ---------- Ed25519 / X25519 ----------

#[test]
fn ed25519_rfc8032_test1() {
    let seed = "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60";
    let public = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a";
    let sig = "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b";
    // RFC 8410: PKCS#8 = префикс + seed.
    let p8 = h(format!("302e020100300506032b657004220420{seed}")).unwrap();
    let k = import_key(&KeyData::Pkcs8(p8.clone()), &Algorithm::Ed25519, true, &[Usage::Sign]).unwrap();
    assert_eq!(hx(sign(&OpParams::Ed25519, &k, b"").unwrap()), sig);
    assert_eq!(export_key(KeyFormat::Pkcs8, &k).unwrap(), Exported::Bytes(p8));
    let Exported::Jwk(j) = export_key(KeyFormat::Jwk, &k).unwrap() else { panic!() };
    assert_eq!(j.kty.as_deref(), Some("OKP"));
    assert_eq!(j.crv.as_deref(), Some("Ed25519"));
    assert_eq!(j.x.as_deref(), Some(base64ct::Base64UrlUnpadded::encode_string(&h(public).unwrap()).as_str()));
    let pk = import_key(&KeyData::Raw(h(public).unwrap()), &Algorithm::Ed25519, true, &[Usage::Verify]).unwrap();
    assert!(verify(&OpParams::Ed25519, &pk, &h(sig).unwrap(), b"").unwrap());
    assert!(!verify(&OpParams::Ed25519, &pk, &h(sig).unwrap(), b"x").unwrap());
    assert!(!verify(&OpParams::Ed25519, &pk, &h(sig).unwrap()[..63], b"").unwrap());
    let Exported::Bytes(spki) = export_key(KeyFormat::Spki, &pk).unwrap() else { panic!() };
    assert_eq!(hx(&spki), format!("302a300506032b6570032100{public}"));
    let pk2 = import_key(&KeyData::Spki(spki), &Algorithm::Ed25519, true, &[Usage::Verify]).unwrap();
    assert_eq!(export_key(KeyFormat::Raw, &pk2).unwrap(), Exported::Bytes(h(public).unwrap()));
    // JWK с несовпадающими x и d.
    let mut bad = j.clone();
    bad.x = Some(base64ct::Base64UrlUnpadded::encode_string(&[1u8; 32]));
    assert!(import_key(&KeyData::Jwk(bad), &Algorithm::Ed25519, true, &[Usage::Sign]).is_err());
    assert_eq!(
        import_key(&KeyData::Raw(vec![0; 31]), &Algorithm::Ed25519, true, &[Usage::Verify]).unwrap_err().name(),
        "DataError"
    );
    // generate
    let Generated::Pair { public_key, private_key } =
        generate_key(&Algorithm::Ed25519, true, &[Usage::Sign, Usage::Verify]).unwrap()
    else {
        panic!()
    };
    let s = sign(&OpParams::Ed25519, &private_key, b"m").unwrap();
    assert!(verify(&OpParams::Ed25519, &public_key, &s, b"m").unwrap());
}

use base64ct::Encoding;

#[test]
fn x25519_rfc7748() {
    let a_priv = "77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a";
    let a_pub = "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a";
    let b_priv = "5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb";
    let b_pub = "de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f";
    let shared = "4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742";
    let p8 = |s: &str| KeyData::Pkcs8(h(format!("302e020100300506032b656e04220420{s}")).unwrap());
    let ka = import_key(&p8(a_priv), &Algorithm::X25519, true, &[Usage::DeriveBits]).unwrap();
    let kb = import_key(&p8(b_priv), &Algorithm::X25519, true, &[Usage::DeriveBits]).unwrap();
    let pa = import_key(&KeyData::Raw(h(a_pub).unwrap()), &Algorithm::X25519, true, &[]).unwrap();
    let pb = import_key(&KeyData::Raw(h(b_pub).unwrap()), &Algorithm::X25519, true, &[]).unwrap();
    assert_eq!(hx(derive_bits(&OpParams::X25519 { public: &pb }, &ka, Some(256)).unwrap()), shared);
    assert_eq!(hx(derive_bits(&OpParams::X25519 { public: &pa }, &kb, None).unwrap()), shared);
    let Exported::Jwk(j) = export_key(KeyFormat::Jwk, &ka).unwrap() else { panic!() };
    assert_eq!(j.crv.as_deref(), Some("X25519"));
    assert_eq!(j.x.unwrap(), base64ct::Base64UrlUnpadded::encode_string(&h(a_pub).unwrap()));
    let Exported::Bytes(spki) = export_key(KeyFormat::Spki, &pa).unwrap() else { panic!() };
    assert_eq!(hx(spki), format!("302a300506032b656e032100{a_pub}"));
    // Точка нулевого порядка даёт нулевой секрет — OperationError.
    let zero = import_key(&KeyData::Raw(vec![0; 32]), &Algorithm::X25519, true, &[]).unwrap();
    assert_eq!(derive_bits(&OpParams::X25519 { public: &zero }, &ka, None).unwrap_err(), Error::X25519SmallOrder);
    let Generated::Pair { public_key, private_key } =
        generate_key(&Algorithm::X25519, true, &[Usage::DeriveBits]).unwrap()
    else {
        panic!()
    };
    assert!(public_key.usages().is_empty());
    assert!(derive_bits(&OpParams::X25519 { public: &public_key }, &private_key, None).is_ok());
}

// ---------- RSA ----------

#[test]
fn rsassa_pkcs1_wycheproof() {
    let k = import_key(&KeyData::Jwk(Box::new(jwk(wp::RSA_PKCS1_KEY))), &rsa(RsaKind::Pkcs1v15, Hash::Sha256), true, &[Usage::Verify]).unwrap();
    assert_eq!(k.algorithm(), &Algorithm::Rsa { kind: RsaKind::Pkcs1v15, hash: Hash::Sha256, modulus_length: 2048, public_exponent: vec![1, 0, 1] });
    let [msg, sig] = wp::RSA_PKCS1_VALID else { panic!() };
    assert!(verify(&OpParams::RsaSsaPkcs1v15, &k, &h(sig).unwrap(), &h(msg).unwrap()).unwrap());
    let [msg, sig] = wp::RSA_PKCS1_INVALID else { panic!() };
    assert!(!verify(&OpParams::RsaSsaPkcs1v15, &k, &h(sig).unwrap(), &h(msg).unwrap()).unwrap());
    // Экспорт JWK возвращает те же n, e.
    let Exported::Jwk(j) = export_key(KeyFormat::Jwk, &k).unwrap() else { panic!() };
    assert_eq!(j.n, jwk(wp::RSA_PKCS1_KEY).n);
    assert_eq!(j.e.as_deref(), Some("AQAB"));
    assert_eq!(j.alg.as_deref(), Some("RS256"));
    // alg другого хеша отвергается.
    assert_eq!(
        import_key(&KeyData::Jwk(Box::new(jwk(wp::RSA_PKCS1_KEY))), &rsa(RsaKind::Pkcs1v15, Hash::Sha1), true, &[Usage::Verify]).unwrap_err(),
        Error::JwkAlgorithmInconsistent
    );
    // spki-раундтрип.
    let Exported::Bytes(spki) = export_key(KeyFormat::Spki, &k).unwrap() else { panic!() };
    let k2 = import_key(&KeyData::Spki(spki.clone()), &rsa(RsaKind::Pkcs1v15, Hash::Sha256), true, &[Usage::Verify]).unwrap();
    assert_eq!(export_key(KeyFormat::Spki, &k2).unwrap(), Exported::Bytes(spki));
    // Закрытые назначения для открытого ключа.
    assert_eq!(
        import_key(&KeyData::Jwk(Box::new(jwk(wp::RSA_PKCS1_KEY))), &rsa(RsaKind::Pkcs1v15, Hash::Sha256), true, &[Usage::Sign]).unwrap_err(),
        Error::CreateKeyBadUsages
    );
}

#[test]
fn rsa_pss_wycheproof() {
    let k = import_key(&KeyData::Jwk(Box::new(jwk(wp::RSA_PSS_KEY))), &rsa(RsaKind::Pss, Hash::Sha256), true, &[Usage::Verify]).unwrap();
    let p = OpParams::RsaPss { salt_length: 32 };
    let [msg, sig] = wp::RSA_PSS_VALID else { panic!() };
    assert!(verify(&p, &k, &h(sig).unwrap(), &h(msg).unwrap()).unwrap());
    let [msg, sig] = wp::RSA_PSS_INVALID else { panic!() };
    assert!(!verify(&p, &k, &h(sig).unwrap(), &h(msg).unwrap()).unwrap());
    let [msg, sig] = wp::RSA_PSS_VALID else { panic!() };
    assert!(!verify(&OpParams::RsaPss { salt_length: 20 }, &k, &h(sig).unwrap(), &h(msg).unwrap()).unwrap());
}

#[test]
fn rsa_oaep_wycheproof() {
    for (key, p8, valid, label, hash) in [
        (wp::RSA_OAEP_SHA256_KEY, wp::RSA_OAEP_SHA256_PKCS8, wp::RSA_OAEP_SHA256_VALID, wp::RSA_OAEP_SHA256_LABEL, Hash::Sha256),
        (wp::RSA_OAEP_SHA1_KEY, wp::RSA_OAEP_SHA1_PKCS8, wp::RSA_OAEP_SHA1_VALID, wp::RSA_OAEP_SHA1_LABEL, Hash::Sha1),
    ] {
        let alg = rsa(RsaKind::Oaep, hash);
        let k = import_key(&KeyData::Jwk(Box::new(jwk(key))), &alg, true, &[Usage::Decrypt]).unwrap();
        assert_eq!(k.key_type(), KeyType::Private);
        let k8 = import_key(&KeyData::Pkcs8(h(p8).unwrap()), &alg, true, &[Usage::Decrypt, Usage::UnwrapKey]).unwrap();
        let [ct, msg] = valid else { panic!() };
        for k in [&k, &k8] {
            assert_eq!(hx(decrypt(&OpParams::RsaOaep { label: None }, k, &h(ct).unwrap()).unwrap()), *msg);
        }
        let [ct, msg, lab] = label else { panic!() };
        let lab = h(lab).unwrap();
        assert_eq!(hx(decrypt(&OpParams::RsaOaep { label: Some(&lab) }, &k, &h(ct).unwrap()).unwrap()), *msg);
        assert_eq!(decrypt(&OpParams::RsaOaep { label: None }, &k, &h(ct).unwrap()).unwrap_err(), Error::Operation);
        // pkcs8 и JWK экспортируются обратно в тот же ключ.
        let Exported::Jwk(j) = export_key(KeyFormat::Jwk, &k).unwrap() else { panic!() };
        let orig = jwk(key);
        assert_eq!((j.n, j.e, j.d, j.p, j.q, j.dp, j.dq, j.qi), (orig.n, orig.e, orig.d, orig.p, orig.q, orig.dp, orig.dq, orig.qi));
        // Шифрование открытой частью и расшифрование закрытой.
        let Exported::Jwk(mut pubj) = export_key(KeyFormat::Jwk, &k).unwrap() else { panic!() };
        pubj.key_ops = None;
        pubj.d = None;
        pubj.p = None;
        pubj.q = None;
        pubj.dp = None;
        pubj.dq = None;
        pubj.qi = None;
        let pk = import_key(&KeyData::Jwk(pubj), &alg, true, &[Usage::Encrypt]).unwrap();
        let ct = encrypt(&OpParams::RsaOaep { label: None }, &pk, b"secret").unwrap();
        assert_eq!(ct.len(), 256);
        assert_eq!(decrypt(&OpParams::RsaOaep { label: None }, &k, &ct).unwrap(), b"secret");
        assert_eq!(decrypt(&OpParams::RsaOaep { label: None }, &pk, &ct).unwrap_err(), Error::KeyUsageDenied);
        // Метка из произвольных байтов (не UTF-8).
        let lab = [0xffu8, 0x00, 0xfe, 0x80];
        let ct = encrypt(&OpParams::RsaOaep { label: Some(&lab) }, &pk, b"secret").unwrap();
        assert_eq!(decrypt(&OpParams::RsaOaep { label: Some(&lab) }, &k, &ct).unwrap(), b"secret");
        assert_eq!(decrypt(&OpParams::RsaOaep { label: None }, &k, &ct).unwrap_err(), Error::Operation);
        assert_eq!(decrypt(&OpParams::RsaOaep { label: Some(&[0xff]) }, &k, &ct).unwrap_err(), Error::Operation);
    }
}

#[test]
fn rsa_generate_all_kinds() {
    // 512 бит — только ради скорости отладочной сборки.
    for (kind, hash) in [(RsaKind::Pkcs1v15, Hash::Sha1), (RsaKind::Pss, Hash::Sha256)] {
        let alg = Algorithm::Rsa { kind, hash, modulus_length: 512, public_exponent: vec![1, 0, 1] };
        let Generated::Pair { public_key, private_key } =
            generate_key(&alg, true, &[Usage::Sign, Usage::Verify]).unwrap()
        else {
            panic!()
        };
        assert_eq!(public_key.algorithm(), &alg);
        let p = if kind == RsaKind::Pss { OpParams::RsaPss { salt_length: 8 } } else { OpParams::RsaSsaPkcs1v15 };
        let sig = sign(&p, &private_key, b"data").unwrap();
        assert_eq!(sig.len(), 64);
        assert!(verify(&p, &public_key, &sig, b"data").unwrap());
        assert!(!verify(&p, &public_key, &sig, b"datb").unwrap());
        let Exported::Bytes(p8) = export_key(KeyFormat::Pkcs8, &private_key).unwrap() else { panic!() };
        let k2 = import_key(&KeyData::Pkcs8(p8), &alg, true, &[Usage::Sign]).unwrap();
        assert_eq!(sign(&p, &k2, b"data").unwrap().len(), 64);
        if kind == RsaKind::Pkcs1v15 {
            assert_eq!(sig, sign(&p, &k2, b"data").unwrap(), "PKCS#1 v1.5 детерминирован");
        }
    }
    let alg = Algorithm::Rsa { kind: RsaKind::Oaep, hash: Hash::Sha256, modulus_length: 1024, public_exponent: vec![3] };
    let Generated::Pair { public_key, private_key } = generate_key(&alg, true, &[Usage::Encrypt, Usage::Decrypt]).unwrap() else { panic!() };
    let Algorithm::Rsa { public_exponent, .. } = public_key.algorithm() else { panic!() };
    assert_eq!(public_exponent, &vec![3]);
    let ct = encrypt(&OpParams::RsaOaep { label: None }, &public_key, b"hi").unwrap();
    assert_eq!(decrypt(&OpParams::RsaOaep { label: None }, &private_key, &ct).unwrap(), b"hi");
    let e = |bits, exp: Vec<u8>| Algorithm::Rsa { kind: RsaKind::Pss, hash: Hash::Sha1, modulus_length: bits, public_exponent: exp };
    assert_eq!(generate_key(&e(1020, vec![1, 0, 1]), true, &[Usage::Sign]).unwrap_err(), Error::RsaModulusLength);
    assert_eq!(generate_key(&e(128, vec![1, 0, 1]), true, &[Usage::Sign]).unwrap_err(), Error::RsaModulusLength);
    assert_eq!(generate_key(&e(1024, vec![5]), true, &[Usage::Sign]).unwrap_err(), Error::RsaPublicExponent);
    assert_eq!(generate_key(&e(1024, vec![1, 0, 1]), true, &[Usage::Verify]).unwrap_err(), Error::EmptyUsages);
}

#[test]
fn error_names_and_messages() {
    assert_eq!(Error::Operation.name(), "OperationError");
    assert_eq!(Error::KeyUsageDenied.message(), "key.usages does not permit this operation");
    assert_eq!(Error::CreateKeyBadUsages.name(), "SyntaxError");
    assert_eq!(Error::HmacGenerateLengthZero.kind(), ErrorKind::TypeError);
    assert_eq!(Error::UnsupportedImportKeyFormat.name(), "NotSupportedError");
    assert_eq!(Error::JwkMemberMissing("n").to_string(), "The required JWK member \"n\" was missing");
}

#[test]
fn names_roundtrip() {
    for h in [Hash::Sha1, Hash::Sha256, Hash::Sha384, Hash::Sha512] {
        assert_eq!(Hash::from_name(&h.name().to_lowercase()), Some(h));
    }
    assert_eq!(Curve::from_name("P-521"), Some(Curve::P521));
    assert_eq!(Curve::from_name("P-224"), None);
    assert_eq!(Usage::from_name("wrapKey"), Some(Usage::WrapKey));
    assert_eq!(KeyFormat::from_name("pkcs8"), Some(KeyFormat::Pkcs8));
}

/// BoringSSL `X25519_keypair`: маска, обратная RFC 7748 (`[0] |= 7`, `[31] &= 0xBF`, `[31] |= 0x80`).
#[test]
fn x25519_generated_private_key_mask_matches_boringssl() {
    for _ in 0..8 {
        let Generated::Pair { private_key, public_key } =
            generate_key(&Algorithm::X25519, true, &[Usage::DeriveBits]).unwrap()
        else {
            panic!()
        };
        let Exported::Bytes(p8) = export_key(KeyFormat::Pkcs8, &private_key).unwrap() else { panic!() };
        let d = &p8[p8.len() - 32..];
        assert_eq!(d[0] & 7, 7);
        assert_eq!(d[31] & 0xC0, 0x80);
        // Открытый ключ считается от тех же байт.
        let Exported::Bytes(raw) = export_key(KeyFormat::Raw, &public_key).unwrap() else { panic!() };
        assert_eq!(raw.len(), 32);
    }
}

/// `rsa_generate_key_impl`: модуль вниз до кратного 128; `p > q`.
#[test]
fn rsa_generate_rounds_modulus_and_orders_primes() {
    let alg = Algorithm::Rsa { kind: RsaKind::Oaep, hash: Hash::Sha256, modulus_length: 1032, public_exponent: vec![1, 0, 1] };
    let Generated::Pair { private_key, .. } = generate_key(&alg, true, &[Usage::Decrypt]).unwrap() else { panic!() };
    let Algorithm::Rsa { modulus_length, .. } = private_key.algorithm() else { panic!() };
    assert_eq!(*modulus_length, 1024);
    let Exported::Jwk(j) = export_key(KeyFormat::Jwk, &private_key).unwrap() else { panic!() };
    let dec = |s: &Option<String>| base64ct::Base64UrlUnpadded::decode_vec(s.as_ref().unwrap()).unwrap();
    let (p, q) = (dec(&j.p), dec(&j.q));
    assert_eq!(p.len(), q.len());
    assert!(p > q);
    // `isValidModulus` (rsa.cc) пропускает 256..=504, отказывает уже BoringSSL — без текста.
    let small = Algorithm::Rsa { kind: RsaKind::Oaep, hash: Hash::Sha256, modulus_length: 504, public_exponent: vec![1, 0, 1] };
    assert_eq!(generate_key(&small, true, &[Usage::Decrypt]).unwrap_err(), Error::Operation);
    // Больше 8192 — отказ до округления вниз (8200 -> 8192 не проходит).
    assert_eq!(
        Error::RsaModulusLength.message(),
        "The modulus length must be a multiple of 8 bits and >= 256 and <= 8192"
    );
    let big = Algorithm::Rsa { kind: RsaKind::Oaep, hash: Hash::Sha256, modulus_length: 8200, public_exponent: vec![1, 0, 1] };
    assert_eq!(generate_key(&big, true, &[Usage::Decrypt]).unwrap_err(), Error::RsaModulusLength);
}

/// `rsa_check_public_key`: открытый ключ короче 512 бит не импортируется.
#[test]
fn rsa_import_rejects_small_modulus() {
    // SPKI RSA-256 (модуль 0xC5…, e = 65537), собранный вручную.
    let mut n = vec![0xC5u8];
    n.extend(std::iter::repeat_n(0x11, 31));
    n.extend([0x01]);
    let mut seq = vec![0x02, 0x21, 0x00];
    seq.extend(&n);
    seq.extend([0x02, 0x03, 0x01, 0x00, 0x01]);
    let mut rsa_pub = vec![0x30, seq.len() as u8];
    rsa_pub.extend(&seq);
    let mut bits = vec![0x03, (rsa_pub.len() + 1) as u8, 0x00];
    bits.extend(&rsa_pub);
    let mut spki = vec![0x30, 0x00, 0x30, 0x0d, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01, 0x05, 0x00];
    spki.extend(&bits);
    spki[1] = (spki.len() - 2) as u8;
    let alg = Algorithm::Rsa { kind: RsaKind::Oaep, hash: Hash::Sha256, modulus_length: 0, public_exponent: vec![] };
    assert!(import_key(&KeyData::Spki(spki), &alg, true, &[Usage::Encrypt]).is_err());
}

#[test]
fn ed25519_import_checks_only_length() {
    // y = 2 не лежит на кривой: импорт проходит, verify -> false.
    let mut bad = [0u8; 32];
    bad[0] = 2;
    let k = import_key(&KeyData::Raw(bad.to_vec()), &Algorithm::Ed25519, true, &[Usage::Verify]).unwrap();
    assert!(!verify(&OpParams::Ed25519, &k, &[0u8; 64], b"m").unwrap());
    let e = import_key(&KeyData::Raw(vec![0; 31]), &Algorithm::Ed25519, true, &[Usage::Verify]).unwrap_err();
    assert_eq!(e.name(), "DataError");
}

#[test]
fn jwk_unknown_key_ops_skipped_duplicates_rejected() {
    let alg = Algorithm::Aes { mode: AesMode::Gcm, length: 128 };
    let mut j = jwk(&[("kty", "oct"), ("k", "AAAAAAAAAAAAAAAAAAAAAA")]);
    j.key_ops = Some(vec!["encrypt".into(), "foo".into()]);
    assert!(import_key(&KeyData::Jwk(Box::new(j.clone())), &alg, true, &[Usage::Encrypt]).is_ok());
    j.key_ops = Some(vec!["encrypt".into(), "encrypt".into()]);
    assert_eq!(
        import_key(&KeyData::Jwk(Box::new(j)), &alg, true, &[Usage::Encrypt]).unwrap_err().name(),
        "DataError"
    );
}

#[test]
fn rsa_signature_must_be_below_modulus() {
    use base64ct::{Base64UrlUnpadded, Encoding};
    for (kind, p) in [
        (RsaKind::Pss, OpParams::RsaPss { salt_length: 8 }),
        (RsaKind::Pkcs1v15, OpParams::RsaSsaPkcs1v15),
    ] {
        let alg = Algorithm::Rsa { kind, hash: Hash::Sha256, modulus_length: 512, public_exponent: vec![1, 0, 1] };
        let Generated::Pair { public_key, private_key } =
            generate_key(&alg, true, &[Usage::Sign, Usage::Verify]).unwrap()
        else {
            panic!()
        };
        let Exported::Jwk(jw) = export_key(KeyFormat::Jwk, &public_key).unwrap() else { panic!() };
        let n = Base64UrlUnpadded::decode_vec(&jw.n.unwrap()).unwrap();
        let mut checked = false;
        for i in 0..200u32 {
            let sig = sign(&p, &private_key, &i.to_be_bytes()).unwrap();
            // s + n в 64 байтах (если не переполняет).
            let mut sum = sig.clone();
            let mut carry = 0u16;
            for (s, n) in sum.iter_mut().zip(&n).rev() {
                let t = *s as u16 + *n as u16 + carry;
                *s = t as u8;
                carry = t >> 8;
            }
            if carry == 0 {
                assert!(verify(&p, &public_key, &sig, &i.to_be_bytes()).unwrap());
                assert!(!verify(&p, &public_key, &sum, &i.to_be_bytes()).unwrap());
                checked = true;
                break;
            }
        }
        assert!(checked);
    }
}

#[test]
fn rsa_jwk_crt_fields_are_validated() {
    let alg = Algorithm::Rsa { kind: RsaKind::Pkcs1v15, hash: Hash::Sha256, modulus_length: 512, public_exponent: vec![1, 0, 1] };
    let Generated::Pair { private_key, .. } = generate_key(&alg, true, &[Usage::Sign, Usage::Verify]).unwrap() else {
        panic!()
    };
    let Exported::Jwk(mut j) = export_key(KeyFormat::Jwk, &private_key).unwrap() else { panic!() };
    assert!(import_key(&KeyData::Jwk(j.clone()), &alg, true, &[Usage::Sign]).is_ok());
    let mut dp = j.dp.clone().unwrap().into_bytes();
    let last = dp.len() - 2;
    dp[last] = if dp[last] == b'A' { b'B' } else { b'A' };
    j.dp = Some(String::from_utf8(dp).unwrap());
    let e = import_key(&KeyData::Jwk(j), &alg, true, &[Usage::Sign]).unwrap_err();
    assert_eq!(e.name(), "DataError");
}

#[test]
fn pkcs8_version_one_is_rejected() {
    // RFC 8410 §10.3: OneAsymmetricKey v2 с открытым ключом.
    let der = h("3051020101300506032b657004220420d4ee72dbf913584ad5b6d8f1f769f8ad3afe7c28cbf1d4fbe097a88f44755842a01f301d060a2a864886f70d01090914310f0c0d43757276617475726520466f6f81210019bf44096984cdfe8541bac167dc3b96c85086aa30b6b6cb0c5c38ad703166e1").unwrap();
    for alg in [Algorithm::Ed25519, Algorithm::X25519] {
        let e = import_key(&KeyData::Pkcs8(der.clone()), &alg, true, &[if alg == Algorithm::Ed25519 { Usage::Sign } else { Usage::DeriveBits }]).unwrap_err();
        assert_eq!(e.name(), "DataError");
    }
    // Ed25519 версии 0 по-прежнему принимается.
    let ok = h("302e020100300506032b657004220420d4ee72dbf913584ad5b6d8f1f769f8ad3afe7c28cbf1d4fbe097a88f44755842").unwrap();
    assert!(import_key(&KeyData::Pkcs8(ok), &Algorithm::Ed25519, true, &[Usage::Sign]).is_ok());
}

/// `ApplyRsaPssOptions` и `RSA_padding_add_PKCS1_PSS_mgf1`/`RSA_verify_PKCS1_PSS_mgf1`: длина соли.
#[test]
fn rsa_pss_salt_length_limits() {
    let alg = Algorithm::Rsa { kind: RsaKind::Pss, hash: Hash::Sha256, modulus_length: 512, public_exponent: vec![1, 0, 1] };
    let Generated::Pair { public_key, private_key } = generate_key(&alg, true, &[Usage::Sign, Usage::Verify]).unwrap()
    else {
        panic!()
    };
    let pss = |salt_length| OpParams::RsaPss { salt_length };
    // emLen 64 - hLen 32 - 2.
    let sig = sign(&pss(30), &private_key, b"m").unwrap();
    assert!(verify(&pss(30), &public_key, &sig, b"m").unwrap());
    assert_eq!(sign(&pss(31), &private_key, b"m").unwrap_err(), Error::Operation);
    // Соль в пределах `int` — неверная подпись, дальше — ошибка.
    assert!(!verify(&pss(31), &public_key, &sig, b"m").unwrap());
    assert!(!verify(&pss(i32::MAX as u32), &public_key, &sig, b"m").unwrap());
    assert_eq!(verify(&pss(i32::MAX as u32 + 1), &public_key, &sig, b"m").unwrap_err(), Error::Operation);
    assert_eq!(verify(&pss(u32::MAX), &public_key, &sig, b"m").unwrap_err(), Error::Operation);
}

fn der_tlv(tag: u8, body: &[u8]) -> Vec<u8> {
    let len = (body.len() as u32).to_be_bytes();
    let len = &len[len.iter().position(|b| *b != 0).unwrap()..];
    let mut out = vec![tag];
    if body.len() >= 0x80 {
        out.push(0x80 | len.len() as u8);
    }
    out.extend(len);
    out.extend(body);
    out
}

/// SPKI ключа RSA с e = 65537.
fn rsa_spki(n: &[u8]) -> Vec<u8> {
    let mut int = vec![0; usize::from(n[0] >= 0x80)];
    int.extend(n);
    let key = der_tlv(0x30, &[der_tlv(0x02, &int), der_tlv(0x02, &[1, 0, 1])].concat());
    let alg = h("300d06092a864886f70d0101010500").unwrap();
    der_tlv(0x30, &[alg, der_tlv(0x03, &[vec![0], key].concat())].concat())
}

fn rsa_public_jwk(n: &[u8]) -> KeyData {
    let n = base64ct::Base64UrlUnpadded::encode_string(n);
    KeyData::Jwk(Box::new(jwk(&[("kty", "RSA"), ("n", n.as_str()), ("e", "AQAB")])))
}

/// Закрытый ключ из простых Мерсенна `2^a - 1` и `2^b - 1`, e = 65537.
fn mersenne_rsa(a: usize, b: usize) -> rsa::RsaPrivateKey {
    let prime = |bits: usize| {
        let mut v = vec![0xffu8; bits.div_ceil(8)];
        v[0] >>= v.len() * 8 - bits;
        rsa::BigUint::from_bytes_be(&v)
    };
    rsa::RsaPrivateKey::from_p_q(prime(a), prime(b), rsa::BigUint::from(65537u32)).unwrap()
}

fn rsa_private_jwk(k: &rsa::RsaPrivateKey) -> KeyData {
    use rsa::traits::{PrivateKeyParts, PublicKeyParts};
    let b = |n: &rsa::BigUint| Some(base64ct::Base64UrlUnpadded::encode_string(&n.to_bytes_be()));
    KeyData::Jwk(Box::new(Jwk {
        kty: Some("RSA".into()),
        n: b(k.n()),
        e: b(k.e()),
        d: b(k.d()),
        p: b(&k.primes()[0]),
        q: b(&k.primes()[1]),
        dp: b(k.dp().unwrap()),
        dq: b(k.dq().unwrap()),
        qi: b(&k.crt_coefficient().unwrap()),
        ..Jwk::default()
    }))
}

/// `rsa_check_public_key`: модуль до 16384 бит, в SPKI и JWK одинаково.
#[test]
fn rsa_import_accepts_modulus_up_to_16384() {
    let alg = rsa(RsaKind::Pkcs1v15, Hash::Sha256);
    let import = |data: &KeyData| import_key(data, &alg, true, &[Usage::Verify]);
    for bytes in [513, 2048] {
        let n = vec![0xffu8; bytes];
        let spki = rsa_spki(&n);
        for data in [KeyData::Spki(spki.clone()), rsa_public_jwk(&n)] {
            let k = import(&data).unwrap();
            let Algorithm::Rsa { modulus_length, .. } = k.algorithm() else { panic!() };
            assert_eq!(*modulus_length as usize, bytes * 8);
            assert_eq!(export_key(KeyFormat::Spki, &k).unwrap(), Exported::Bytes(spki.clone()));
        }
    }
    // 16385 бит.
    let mut n = vec![0xffu8; 2049];
    n[0] = 1;
    assert_eq!(import(&KeyData::Spki(rsa_spki(&n))).unwrap_err().name(), "DataError");
    assert_eq!(import(&rsa_public_jwk(&n)).unwrap_err().name(), "OperationError");
}

/// Ключ 4484 бит: закрытый (PKCS#8, JWK) подписывает, открытый (SPKI, JWK) проверяет.
#[test]
fn rsa_keys_above_4096_sign_and_verify() {
    use rsa::pkcs8::EncodePrivateKey;
    use rsa::traits::PublicKeyParts;
    let k = mersenne_rsa(2203, 2281);
    let n = k.n().to_bytes_be();
    let alg = rsa(RsaKind::Pss, Hash::Sha256);
    let p = OpParams::RsaPss { salt_length: 32 };
    let pkcs8 = KeyData::Pkcs8(k.to_pkcs8_der().unwrap().as_bytes().to_vec());
    for (private, public) in [(pkcs8, KeyData::Spki(rsa_spki(&n))), (rsa_private_jwk(&k), rsa_public_jwk(&n))] {
        let private = import_key(&private, &alg, true, &[Usage::Sign]).unwrap();
        let public = import_key(&public, &alg, true, &[Usage::Verify]).unwrap();
        let sig = sign(&p, &private, b"m").unwrap();
        assert!(verify(&p, &public, &sig, b"m").unwrap());
        assert!(!verify(&p, &public, &sig, b"x").unwrap());
    }
}

/// `p` намного меньше `q`: закрытые операции кончаются, порядок множителей в экспорте прежний.
#[test]
fn rsa_private_ops_with_small_first_prime() {
    let k = mersenne_rsa(521, 1279);
    let n = rsa::traits::PublicKeyParts::n(&k).to_bytes_be();
    let KeyData::Jwk(jwk) = rsa_private_jwk(&k) else { unreachable!() };
    for (kind, p) in [(RsaKind::Pkcs1v15, OpParams::RsaSsaPkcs1v15), (RsaKind::Pss, OpParams::RsaPss { salt_length: 32 })] {
        let key = import_key(&rsa_private_jwk(&k), &rsa(kind, Hash::Sha256), true, &[Usage::Sign]).unwrap();
        let public = import_key(&rsa_public_jwk(&n), &rsa(kind, Hash::Sha256), true, &[Usage::Verify]).unwrap();
        let sig = sign(&p, &key, b"m").unwrap();
        assert!(verify(&p, &public, &sig, b"m").unwrap());
        let Exported::Jwk(out) = export_key(KeyFormat::Jwk, &key).unwrap() else { unreachable!() };
        assert_eq!((&out.p, &out.q), (&jwk.p, &jwk.q));
    }
    let oaep = rsa(RsaKind::Oaep, Hash::Sha256);
    let public = import_key(&rsa_public_jwk(&n), &oaep, true, &[Usage::Encrypt]).unwrap();
    let private = import_key(&rsa_private_jwk(&k), &oaep, true, &[Usage::Decrypt]).unwrap();
    let ct = encrypt(&OpParams::RsaOaep { label: None }, &public, b"m").unwrap();
    assert_eq!(decrypt(&OpParams::RsaOaep { label: None }, &private, &ct).unwrap(), b"m");
}

/// `RSA_check_key`: `d` не обязан быть приведён по `lcm(p-1, q-1)`, но обязан быть меньше `n`.
#[test]
fn rsa_import_bounds_private_exponent() {
    use rsa::pkcs8::EncodePrivateKey;
    use rsa::traits::{PrivateKeyParts, PublicKeyParts};
    let k = mersenne_rsa(521, 607);
    let one = rsa::BigUint::from(1u32);
    let phi = (&k.primes()[0] - &one) * (&k.primes()[1] - &one);
    let half = &phi / 2u32;
    let low = k.d() % &half;
    let (inside, outside) = (&low + &half, &low + &phi);
    assert!(&inside < k.n() && &outside >= k.n());
    let alg = rsa(RsaKind::Pkcs1v15, Hash::Sha256);
    for (d, ok) in [(low, true), (inside, true), (outside, false)] {
        let mut k = rsa::RsaPrivateKey::from_components(k.n().clone(), k.e().clone(), d, k.primes().to_vec()).unwrap();
        k.precompute().unwrap();
        let pkcs8 = KeyData::Pkcs8(k.to_pkcs8_der().unwrap().as_bytes().to_vec());
        for data in [pkcs8, rsa_private_jwk(&k)] {
            let name = import_key(&data, &alg, true, &[Usage::Sign]).map(|_| ()).map_err(|e| e.name());
            assert_eq!(name, if ok { Ok(()) } else { Err("DataError") });
        }
    }
}

/// `RSA_check_key` при импорте JWK: модуль короче 512 бит; виды ошибок — `ImportRsaPublicKey` и
/// `ImportRsaPrivateKey` (rsa.cc).
#[test]
fn rsa_jwk_import_rejects_small_modulus() {
    let alg = rsa(RsaKind::Pkcs1v15, Hash::Sha256);
    let public = |n: &[u8]| import_key(&rsa_public_jwk(n), &alg, true, &[Usage::Verify]);
    assert!(public(&[0xff; 64]).is_ok());
    assert_eq!(public(&[0xff; 63]).unwrap_err().name(), "OperationError");
    let private = |a, b| import_key(&rsa_private_jwk(&mersenne_rsa(a, b)), &alg, true, &[Usage::Sign]);
    assert!(private(521, 607).is_ok());
    assert_eq!(private(89, 127).unwrap_err().name(), "DataError");
}
