//! Нормализация и операции на подставном словаре (без V8). Тексты и порядок разбора — Blink 157
//! (`normalize_algorithm.cc`); значения — векторы `untra-crypto` (NIST SP 800-38D, RFC 4231).

use super::normalize::{Dict, Fail, Id, Identifier, Op, Params, normalize};
use super::ops;
use std::collections::HashMap;
use untra_crypto::{CryptoKey, Exported, Generated, KeyData, Usage};

#[derive(Clone)]
enum V {
    Bytes(Vec<u8>),
    U8(Vec<u8>),
    Num(f64),
    Str(String),
    Obj(M),
    Key(CryptoKey),
    Other,
}

#[derive(Clone, Default)]
struct M(HashMap<&'static str, V>);

impl M {
    fn with(mut self, k: &'static str, v: V) -> M {
        self.0.insert(k, v);
        self
    }
}

impl Dict<()> for M {
    type Thrown = ();
    fn bytes(&self, _: &mut (), n: &str) -> Result<Option<Option<Vec<u8>>>, Fail<()>> {
        Ok(self.0.get(n).map(|v| match v {
            V::Bytes(b) | V::U8(b) => Some(b.clone()),
            _ => None,
        }))
    }
    fn uint8_array(&self, _: &mut (), n: &str) -> Result<Option<Vec<u8>>, Fail<()>> {
        Ok(match self.0.get(n) {
            Some(V::U8(b)) => Some(b.clone()),
            _ => None,
        })
    }
    fn number(&self, _: &mut (), n: &str) -> Result<Option<f64>, ()> {
        Ok(self.0.get(n).map(|v| if let V::Num(x) = v { *x } else { f64::NAN }))
    }
    fn string(&self, _: &mut (), n: &str) -> Result<Option<String>, ()> {
        Ok(self.0.get(n).map(|v| if let V::Str(s) = v { s.clone() } else { "[object]".into() }))
    }
    fn object(&self, _: &mut (), n: &str) -> Result<Option<M>, ()> {
        Ok(match self.0.get(n) {
            Some(V::Obj(o)) => Some(o.clone()),
            _ => None,
        })
    }
    fn key(&self, _: &mut (), n: &str) -> Result<Option<Option<CryptoKey>>, ()> {
        Ok(self.0.get(n).map(|v| if let V::Key(k) = v { Some(k.clone()) } else { None }))
    }
}

fn name(s: &str) -> Identifier<M> {
    Identifier::Name(s.into())
}

fn obj(n: &str, m: M) -> Identifier<M> {
    Identifier::Object(m.with("name", V::Str(n.into())))
}

fn s(x: &str) -> V {
    V::Str(x.into())
}

fn err(r: Result<super::normalize::Normalized, Fail<()>>) -> String {
    match r {
        Err(Fail::Type(m)) => format!("TypeError: {m}"),
        Err(Fail::Dom(n, m)) => format!("{n}: {m}"),
        Err(Fail::Thrown(())) => "thrown".into(),
        Ok(n) => format!("ok {:?}", n.id),
    }
}

#[test]
fn names_are_case_insensitive_and_canonical() {
    let n = normalize(&mut (), &name("sha-256"), Op::Digest).unwrap();
    assert_eq!(n.id, Id::Sha256);
    assert_eq!(normalize(&mut (), &name("rsassa-pkcs1-V1_5"), Op::Sign).unwrap().id.name(), "RSASSA-PKCS1-v1_5");
    assert_eq!(err(normalize(&mut (), &name("nope"), Op::Digest)), "NotSupportedError: Algorithm: Unrecognized name");
}

#[test]
fn unsupported_operation_text() {
    assert_eq!(
        err(normalize(&mut (), &name("AES-GCM"), Op::Sign)),
        "NotSupportedError: AES-GCM: Unsupported operation: sign"
    );
    assert_eq!(err(normalize(&mut (), &name("HMAC"), Op::Digest)), "NotSupportedError: HMAC: Unsupported operation: digest");
    // Блок `hash` — путь ошибки целиком.
    let hmac = obj("HMAC", M::default().with("hash", s("HMAC")));
    assert_eq!(
        err(normalize(&mut (), &hmac, Op::GenerateKey)),
        "NotSupportedError: HmacKeyGenParams: hash: HMAC: Unsupported operation: digest"
    );
}

#[test]
fn missing_and_malformed_members() {
    assert_eq!(
        err(normalize(&mut (), &name("AES-CBC"), Op::Encrypt)),
        "TypeError: AesCbcParams: iv: Missing required property"
    );
    let bad_iv = obj("AES-CBC", M::default().with("iv", V::Num(1.0)));
    assert_eq!(err(normalize(&mut (), &bad_iv, Op::Encrypt)), "TypeError: AesCbcParams: iv: Not a BufferSource");
    let no_name = Identifier::Object(M::default());
    assert_eq!(err(normalize(&mut (), &no_name, Op::Digest)), "TypeError: Algorithm: name: Missing or not a string");
    let len = |v: f64| obj("AES-GCM", M::default().with("length", V::Num(v)));
    for (v, text) in [(f64::NAN, "Is not a number"), (-1.0, "Outside of numeric range"), (65536.0, "Outside of numeric range")] {
        assert_eq!(err(normalize(&mut (), &len(v), Op::GenerateKey)), format!("TypeError: AesKeyGenParams: length: {text}"));
    }
    // `trunc`: 128.9 -> 128.
    let n = normalize(&mut (), &len(128.9), Op::GenerateKey).unwrap();
    assert!(matches!(n.params, Params::AesKeyGen { length: 128 }));
}

#[test]
fn rsa_keygen_reads_in_blink_order() {
    // Нет ни одного члена: первым сообщается `modulusLength`.
    assert_eq!(
        err(normalize(&mut (), &name("RSA-OAEP"), Op::GenerateKey)),
        "TypeError: RsaHashedKeyGenParams: modulusLength: Missing required property"
    );
    let m = M::default().with("modulusLength", V::Num(2048.0)).with("publicExponent", V::Bytes(vec![1, 0, 1]));
    assert_eq!(
        err(normalize(&mut (), &obj("RSA-OAEP", m.clone()), Op::GenerateKey)),
        "TypeError: RsaHashedKeyGenParams: publicExponent: Missing or not a Uint8Array"
    );
    let m = m.with("publicExponent", V::U8(vec![])).with("hash", V::Obj(M::default().with("name", s("sha-1"))));
    let n = normalize(&mut (), &obj("RSA-OAEP", m), Op::GenerateKey).unwrap();
    // Пустой `publicExponent` — один нулевой байт (`GetBigInteger`).
    match n.params {
        Params::RsaKeyGen { public_exponent, modulus_length: 2048, .. } => assert_eq!(public_exponent, vec![0]),
        p => panic!("{p:?}"),
    }
    assert_eq!(
        err(normalize(&mut (), &obj("RSA-OAEP", M::default().with("modulusLength", V::Num(1.0)).with("publicExponent", V::U8(vec![1]))), Op::GenerateKey)),
        "TypeError: RsaHashedKeyGenParams: hash: Missing or not an AlgorithmIdentifier"
    );
}

#[test]
fn named_curve_and_peer_key() {
    assert_eq!(
        err(normalize(&mut (), &obj("ECDSA", M::default().with("namedCurve", s("P-192"))), Op::GenerateKey)),
        "NotSupportedError: EcKeyGenParams: Unrecognized namedCurve"
    );
    assert_eq!(
        err(normalize(&mut (), &obj("ECDSA", M::default()), Op::ImportKey)),
        "TypeError: EcKeyImportParams: namedCurve: Missing or not a string"
    );
    assert_eq!(
        err(normalize(&mut (), &obj("ECDH", M::default().with("public", V::Other)), Op::DeriveBits)),
        "TypeError: EcdhKeyDeriveParams: public: Must be a CryptoKey"
    );
    assert_eq!(
        err(normalize(&mut (), &obj("ECDH", M::default()), Op::DeriveBits)),
        "TypeError: EcdhKeyDeriveParams: public: Missing required property"
    );
}

#[test]
fn usages_and_format_errors() {
    let bad = ops::parse_usages::<()>(&["encrypt".into(), "bogus".into()]);
    assert!(matches!(bad, Err(Fail::Type(m)) if m == "Invalid keyUsages argument"));
    assert_eq!(ops::parse_format::<()>("pem").unwrap_err(), Fail::Type("Invalid keyFormat argument: pem".into()));
    assert!(ops::parse_format::<()>("jwk").unwrap().is_some());
}

#[test]
fn digest_matches_fips_180() {
    let n = normalize(&mut (), &name("SHA-256"), Op::Digest).unwrap();
    let hex: String = ops::digest(&n, b"abc").iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(hex, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
}

fn aes_gcm_key(usages: &[Usage]) -> CryptoKey {
    let n = normalize(&mut (), &obj("AES-GCM", M::default().with("length", V::Num(128.0))), Op::GenerateKey).unwrap();
    match ops::generate::<()>(&n, true, usages).unwrap() {
        Generated::Key(k) => *k,
        Generated::Pair { .. } => panic!(),
    }
}

#[test]
fn aes_gcm_roundtrip_and_key_checks() {
    let key = aes_gcm_key(&[Usage::Encrypt, Usage::Decrypt]);
    let p = || obj("AES-GCM", M::default().with("iv", V::Bytes(vec![7; 12])).with("additionalData", V::Bytes(b"hdr".to_vec())));
    let enc = normalize(&mut (), &p(), Op::Encrypt).unwrap();
    let ct = ops::encrypt::<()>(&enc, &key, b"secret").unwrap();
    assert_eq!(ct.len(), 6 + 16);
    let dec = normalize(&mut (), &p(), Op::Decrypt).unwrap();
    assert_eq!(ops::decrypt::<()>(&dec, &key, &ct).unwrap(), b"secret");
    // Подмена шифртекста — OperationError.
    let mut bad = ct.clone();
    bad[0] ^= 1;
    assert!(matches!(ops::decrypt::<()>(&dec, &key, &bad), Err(Fail::Dom("OperationError", _))));
    // Ключ без `encrypt` и ключ другого алгоритма — InvalidAccessError с текстами Blink.
    let dec_only = aes_gcm_key(&[Usage::Decrypt]);
    assert_eq!(
        ops::encrypt::<()>(&enc, &dec_only, b"x").unwrap_err(),
        Fail::Dom("InvalidAccessError", "key.usages does not permit this operation".into())
    );
    let cbc = normalize(&mut (), &obj("AES-CBC", M::default().with("iv", V::Bytes(vec![0; 16]))), Op::Encrypt).unwrap();
    assert_eq!(
        ops::encrypt::<()>(&cbc, &key, b"x").unwrap_err(),
        Fail::Dom("InvalidAccessError", "key.algorithm does not match that of operation".into())
    );
}

#[test]
fn hmac_import_sign_verify_rfc4231() {
    let imp = obj("HMAC", M::default().with("hash", s("SHA-256")));
    let n = normalize(&mut (), &imp, Op::ImportKey).unwrap();
    let key = ops::import::<()>(&KeyData::Raw(vec![0x0b; 20]), &n, true, &[Usage::Sign, Usage::Verify]).unwrap();
    let sign = normalize(&mut (), &name("HMAC"), Op::Sign).unwrap();
    let mac = ops::sign::<()>(&sign, &key, b"Hi There").unwrap();
    let hex: String = mac.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(hex, "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7");
    assert!(ops::verify::<()>(&sign, &key, &mac, b"Hi There").unwrap());
    assert!(!ops::verify::<()>(&sign, &key, &mac, b"Hi there").unwrap());
}

#[test]
fn export_checks_and_jwk_json() {
    let n = normalize(&mut (), &obj("AES-GCM", M::default().with("length", V::Num(128.0))), Op::GenerateKey).unwrap();
    let Generated::Key(k) = ops::generate::<()>(&n, false, &[Usage::Encrypt]).unwrap() else { panic!() };
    assert_eq!(
        ops::export::<()>(Some(untra_crypto::KeyFormat::Raw), &k).unwrap_err(),
        Fail::Dom("InvalidAccessError", "key is not extractable".into())
    );
    let kdf = normalize(&mut (), &name("PBKDF2"), Op::ImportKey).unwrap();
    let pk = ops::import::<()>(&KeyData::Raw(b"pw".to_vec()), &kdf, false, &[Usage::DeriveBits]).unwrap();
    assert_eq!(
        ops::export::<()>(Some(untra_crypto::KeyFormat::Raw), &pk).unwrap_err(),
        Fail::Dom("NotSupportedError", "PBKDF2: Unsupported operation: exportKey".into())
    );
    let Generated::Key(k) = ops::generate::<()>(&n, true, &[Usage::Encrypt, Usage::Decrypt]).unwrap() else { panic!() };
    let Exported::Jwk(j) = ops::export::<()>(Some(untra_crypto::KeyFormat::Jwk), &k).unwrap() else { panic!() };
    let json = ops::jwk_to_json(&j);
    assert!(json.starts_with("{\"alg\":\"A128GCM\",\"ext\":true,\"k\":\""), "{json}");
    assert!(json.ends_with("\",\"key_ops\":[\"encrypt\",\"decrypt\"],\"kty\":\"oct\"}"), "{json}");
}

#[test]
fn wrap_unwrap_aes_kw_roundtrip_via_jwk() {
    let kw_n = normalize(&mut (), &obj("AES-KW", M::default().with("length", V::Num(256.0))), Op::GenerateKey).unwrap();
    let Generated::Key(kek) = ops::generate::<()>(&kw_n, true, &[Usage::WrapKey, Usage::UnwrapKey]).unwrap() else { panic!() };
    let g = normalize(&mut (), &obj("AES-GCM", M::default().with("length", V::Num(128.0))), Op::GenerateKey).unwrap();
    let Generated::Key(inner) = ops::generate::<()>(&g, true, &[Usage::Encrypt]).unwrap() else { panic!() };
    let wrap = normalize(&mut (), &name("AES-KW"), Op::WrapKey).unwrap();
    let wrapped = ops::wrap::<()>(Some(untra_crypto::KeyFormat::Raw), &inner, &kek, &wrap).unwrap();
    let unwrap = normalize(&mut (), &name("AES-KW"), Op::UnwrapKey).unwrap();
    let raw = ops::unwrap_bytes::<()>(&unwrap, &kek, &wrapped).unwrap();
    let Exported::Bytes(orig) = ops::export::<()>(Some(untra_crypto::KeyFormat::Raw), &inner).unwrap() else { panic!() };
    assert_eq!(raw, orig);
    // Ключ без `wrapKey` — InvalidAccessError до экспорта.
    assert!(matches!(ops::wrap::<()>(Some(untra_crypto::KeyFormat::Raw), &inner, &inner, &wrap), Err(Fail::Dom("InvalidAccessError", _))));
}

#[test]
fn derive_key_pbkdf2_to_aes() {
    let kdf = normalize(&mut (), &name("PBKDF2"), Op::ImportKey).unwrap();
    let base = ops::import::<()>(&KeyData::Raw(b"password".to_vec()), &kdf, false, &[Usage::DeriveKey, Usage::DeriveBits]).unwrap();
    let alg = obj(
        "PBKDF2",
        M::default().with("salt", V::Bytes(b"salt".to_vec())).with("iterations", V::Num(1.0)).with("hash", s("SHA-1")),
    );
    let n = normalize(&mut (), &alg, Op::DeriveBits).unwrap();
    // RFC 6070: P="password", S="salt", c=1, dkLen=20 — 0c60c80f961f0e71f3a9b524af6012062fe037a6.
    let bits = ops::derive_bits::<()>(&n, &base, Some(160)).unwrap();
    let hex: String = bits.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(hex, "0c60c80f961f0e71f3a9b524af6012062fe037a6");
    let target = || obj("AES-GCM", M::default().with("length", V::Num(128.0)));
    let d = normalize(&mut (), &target(), Op::ImportKey).unwrap();
    let l = normalize(&mut (), &target(), Op::GetKeyLength).unwrap();
    let key = ops::derive_key::<()>(&n, &base, &d, &l, true, &[Usage::Encrypt]).unwrap();
    assert_eq!(key.algorithm().name(), "AES-GCM");
    let Exported::Bytes(raw) = ops::export::<()>(Some(untra_crypto::KeyFormat::Raw), &key).unwrap() else { panic!() };
    assert_eq!(raw.len(), 16);
    assert_eq!(raw, ops::derive_bits::<()>(&n, &base, Some(128)).unwrap());
    // Без `length` у AES-цели «get key length» — TypeError (порядок Blink: после `importKey`).
    let no_len = obj("AES-GCM", M::default());
    assert_eq!(err(normalize(&mut (), &no_len, Op::GetKeyLength)), "TypeError: AesDerivedKeyParams: length: Missing required property");
}

#[test]
fn rsa_oaep_binary_label_roundtrip() {
    let g = normalize(
        &mut (),
        &obj(
            "RSA-OAEP",
            M::default()
                .with("modulusLength", V::Num(1024.0))
                .with("publicExponent", V::U8(vec![1, 0, 1]))
                .with("hash", s("SHA-256")),
        ),
        Op::GenerateKey,
    )
    .unwrap();
    let Generated::Pair { public_key, private_key } = ops::generate::<()>(&g, true, &[Usage::Encrypt, Usage::Decrypt]).unwrap() else {
        panic!()
    };
    let p = obj("RSA-OAEP", M::default().with("label", V::Bytes(vec![0xff, 0x00, 0x80])));
    let enc = normalize(&mut (), &p, Op::Encrypt).unwrap();
    let ct = ops::encrypt::<()>(&enc, &public_key, b"hi").unwrap();
    let dec = normalize(&mut (), &p, Op::Decrypt).unwrap();
    assert_eq!(ops::decrypt::<()>(&dec, &private_key, &ct).unwrap(), b"hi");
}

#[test]
fn ecdh_derive_bits_both_sides_agree() {
    let g = |_: ()| {
        let n = normalize(&mut (), &obj("ECDH", M::default().with("namedCurve", s("P-256"))), Op::GenerateKey).unwrap();
        let Generated::Pair { public_key, private_key } = ops::generate::<()>(&n, true, &[Usage::DeriveBits]).unwrap() else { panic!() };
        (public_key, private_key)
    };
    let (pub_a, priv_a) = g(());
    let (pub_b, priv_b) = g(());
    let derive = |own: &CryptoKey, peer: &CryptoKey| {
        let n = normalize(&mut (), &obj("ECDH", M::default().with("public", V::Key(peer.clone()))), Op::DeriveBits).unwrap();
        ops::derive_bits::<()>(&n, own, Some(256)).unwrap()
    };
    let ab = derive(&priv_a, &pub_b);
    assert_eq!(ab.len(), 32);
    assert_eq!(ab, derive(&priv_b, &pub_a));
}

/// Blink: `ParseUsageMask` принимает `encapsulate*`/`decapsulate*`; `SyntaxError` — в слое алгоритма,
/// после нормализации и `CanBeUsedForAlgorithm`.
#[test]
fn encapsulate_usages_fail_in_algorithm_layer() {
    let u = ops::parse_usages::<()>(&["encapsulateKey".into(), "decapsulateBits".into(), "encrypt".into()]).unwrap();
    assert!(u.unsupported);
    assert_eq!(u.list, vec![Usage::Encrypt]);
    // generateKey("FOO", true, ["encapsulateKey"]): нормализация раньше — NotSupportedError.
    assert_eq!(err(normalize(&mut (), &name("FOO"), Op::GenerateKey)), "NotSupportedError: Algorithm: Unrecognized name");
    // Известный алгоритм: после нормализации — SyntaxError.
    let n = normalize(&mut (), &obj("AES-GCM", M::default().with("length", V::Num(128.0))), Op::GenerateKey).unwrap();
    assert_eq!(
        ops::check_usages::<()>(&u).unwrap_err(),
        Fail::Dom("SyntaxError", "Cannot create a key using the specified key usages.".into())
    );
    assert!(n.id == Id::AesGcm);
    // Обычные usages проходят.
    assert!(ops::check_usages::<()>(&ops::parse_usages::<()>(&["encrypt".into()]).unwrap()).is_ok());
}

#[test]
fn derive_and_unwrap_check_key_before_usages() {
    let u = ops::parse_usages::<()>(&["encapsulateKey".into()]).unwrap();
    // deriveKey: у базового ключа нет `deriveKey` — InvalidAccessError раньше SyntaxError.
    let kdf = normalize(&mut (), &name("PBKDF2"), Op::ImportKey).unwrap();
    let base = ops::import::<()>(&KeyData::Raw(b"pw".to_vec()), &kdf, false, &[Usage::DeriveBits]).unwrap();
    let alg = obj(
        "PBKDF2",
        M::default().with("salt", V::Bytes(vec![1])).with("iterations", V::Num(1.0)).with("hash", s("SHA-1")),
    );
    let n = normalize(&mut (), &alg, Op::DeriveBits).unwrap();
    let first = ops::can_be_used::<()>(&base, &n, Usage::DeriveKey);
    assert_eq!(first.unwrap_err(), Fail::Dom("InvalidAccessError", "key.usages does not permit this operation".into()));
    assert!(ops::check_usages::<()>(&u).is_err());
    // unwrapKey: у ключа нет `unwrapKey` — InvalidAccessError раньше SyntaxError.
    let kw = normalize(&mut (), &obj("AES-KW", M::default().with("length", V::Num(128.0))), Op::GenerateKey).unwrap();
    let Generated::Key(kek) = ops::generate::<()>(&kw, true, &[Usage::WrapKey]).unwrap() else { panic!() };
    let unwrap = normalize(&mut (), &name("AES-KW"), Op::UnwrapKey).unwrap();
    assert_eq!(
        ops::unwrap_bytes::<()>(&unwrap, &kek, &[0; 24]).unwrap_err(),
        Fail::Dom("InvalidAccessError", "key.usages does not permit this operation".into())
    );
}

#[test]
fn unwrapped_jwk_is_parsed_without_coercion() {
    let parse = |t: &str| ops::parse_jwk::<()>(t.as_bytes());
    let j = parse(r#"{"kty":"oct","k":"AA","ext":true,"key_ops":["sign"],"oth":5}"#).expect("jwk");
    assert_eq!((j.kty.as_deref(), j.k.as_deref(), j.ext, j.key_ops), (Some("oct"), Some("AA"), Some(true), Some(vec!["sign".into()])));
    let err = |t: &str| match parse(t) {
        Err(Fail::Dom(n, m)) => format!("{n}: {m}"),
        r => format!("{r:?}"),
    };
    assert_eq!(err(r#"{"kty":"oct","ext":"yes"}"#), "DataError: The JWK member \"ext\" must be a boolean");
    assert_eq!(err(r#"{"kty":5}"#), "DataError: The JWK member \"kty\" must be a string");
    assert_eq!(err(r#"{"kty":null}"#), "DataError: The JWK member \"kty\" must be a string");
    assert_eq!(err("[1]"), "DataError: JWK input could not be parsed");
    assert_eq!(err("nope"), "DataError: JWK input could not be parsed");
}

#[test]
fn jwk_members_are_checked_only_for_their_kty() {
    let parse = |t: &str| ops::parse_jwk::<()>(t.as_bytes());
    let j = parse(r#"{"kty":"oct","k":"AA","x":5,"n":null}"#).expect("лишние члены не проверяются");
    assert_eq!((j.k.as_deref(), j.x), (Some("AA"), None));
    assert!(matches!(parse(r#"{"kty":"oct","k":5}"#), Err(Fail::Dom("DataError", _))));
    assert!(matches!(parse(r#"{"kty":"EC","x":5}"#), Err(Fail::Dom("DataError", _))));
    let dup = parse(r#"{"kty":"x","kty":"oct","k":"A","k":"B"}"#).expect("jwk");
    assert_eq!((dup.kty.as_deref(), dup.k.as_deref()), (Some("oct"), Some("B")));
    for bad in ["{\"kty\":\"oct\"} x", "{\"kty\":\"oct\",}", "{'kty':1}", "[1]", "{\"a\":01}"] {
        assert!(matches!(parse(bad), Err(Fail::Dom("DataError", _))), "{bad}");
    }
    // Предел `base::JSONReader`: 200 вложенных контейнеров (с верхним объектом) — можно, 201 — DataError.
    let nest = |n: usize| format!("{{\"kty\":\"oct\",\"oth\":{}1{}}}", "[".repeat(n - 1), "]".repeat(n - 1));
    assert!(parse(&nest(200)).is_ok());
    assert!(matches!(parse(&nest(201)), Err(Fail::Dom("DataError", _))));
    // скобки внутри строк глубину не меняют
    assert!(parse(&format!("{{\"kty\":\"oct\",\"x\":\"{}\\\"[\"}}", "[".repeat(500))).is_ok());
    assert!(matches!(parse(r#"{"kty":"oct"}{"kty":"oct"}"#), Err(Fail::Dom("DataError", _))));
}

#[test]
fn jwk_json_bom_and_unrepresentable_numbers_like_base_json_reader() {
    let parse = |t: &[u8]| ops::parse_jwk::<()>(t);
    let j = parse(b"\xEF\xBB\xBF{\"kty\":\"oct\",\"k\":\"AA\"}").expect("BOM пропускается");
    assert_eq!(j.k.as_deref(), Some("AA"));
    assert!(matches!(parse(b"\xEF\xBB\xBF\xEF\xBB\xBF{\"kty\":\"oct\"}"), Err(Fail::Dom("DataError", _))));
    for bad in [r#"{"kty":"oct","oth":1e999}"#, r#"{"kty":"oct","oth":-1e999}"#, r#"{"kty":"oct","oth":[1e309]}"#] {
        assert!(matches!(parse(bad.as_bytes()), Err(Fail::Dom("DataError", _))), "{bad}");
    }
    assert!(parse(br#"{"kty":"oct","oth":1e308,"o2":12345678901234567890123}"#).is_ok());
}
