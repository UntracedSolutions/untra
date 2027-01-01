//! Привязки `SubtleCrypto` и `CryptoKey` (WebCrypto §14, §13): члены делегируют
//! `untra_web::{SubtleCrypto, CryptoKey}`; объединения привязок переводятся в типы `web`.

use crate::Dom;
use untra_bindings::{
    ArrayBufferOrArrayBufferViewOrJsonWebKey, ArrayBufferOrJsonWebKey, CryptoKeyMethods, CryptoKeyOrCryptoKeyPair,
    JsonWebKey, ObjectOrString, RsaOtherPrimesInfo, SubtleCryptoMethods,
};
use untra_js::{Error, Fallible, Gc, JsBuffer, JsObject, JsValue, Scope};
use untra_web::{AlgorithmIdentifier, CryptoKey, ExportedKey, GeneratedKey, KeyDataArg, SubtleCrypto};

/// `AlgorithmIdentifier` = `(object or DOMString)`.
fn alg(a: ObjectOrString<'_>) -> AlgorithmIdentifier<'_> {
    match a {
        ObjectOrString::Object(o) => AlgorithmIdentifier::Object(o),
        ObjectOrString::String(s) => AlgorithmIdentifier::Name(s),
    }
}

impl SubtleCryptoMethods<Dom> for SubtleCrypto {
    fn encrypt<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        algorithm: ObjectOrString<'s>,
        key: Gc<'s, CryptoKey>,
        data: JsBuffer<'s>,
    ) -> Fallible<JsBuffer<'s>> {
        SubtleCrypto::encrypt(this, cx, alg(algorithm), key, data)
    }
    fn decrypt<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        algorithm: ObjectOrString<'s>,
        key: Gc<'s, CryptoKey>,
        data: JsBuffer<'s>,
    ) -> Fallible<JsBuffer<'s>> {
        SubtleCrypto::decrypt(this, cx, alg(algorithm), key, data)
    }
    fn sign<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        algorithm: ObjectOrString<'s>,
        key: Gc<'s, CryptoKey>,
        data: JsBuffer<'s>,
    ) -> Fallible<JsBuffer<'s>> {
        SubtleCrypto::sign(this, cx, alg(algorithm), key, data)
    }
    fn verify<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        algorithm: ObjectOrString<'s>,
        key: Gc<'s, CryptoKey>,
        signature: JsBuffer<'s>,
        data: JsBuffer<'s>,
    ) -> Fallible<bool> {
        SubtleCrypto::verify(this, cx, alg(algorithm), key, signature, data)
    }
    fn digest<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        algorithm: ObjectOrString<'s>,
        data: JsBuffer<'s>,
    ) -> Fallible<JsBuffer<'s>> {
        SubtleCrypto::digest(this, cx, alg(algorithm), data)
    }
    fn generate_key<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        algorithm: ObjectOrString<'s>,
        extractable: bool,
        key_usages: Vec<String>,
    ) -> Fallible<CryptoKeyOrCryptoKeyPair<'s, Dom>> {
        Ok(match SubtleCrypto::generate_key(this, cx, alg(algorithm), extractable, key_usages)? {
            GeneratedKey::Key(k) => CryptoKeyOrCryptoKeyPair::CryptoKey(k),
            GeneratedKey::Pair { public_key, private_key } => {
                CryptoKeyOrCryptoKeyPair::CryptoKeyPair(untra_bindings::CryptoKeyPair {
                    public_key: Some(public_key),
                    private_key: Some(private_key),
                })
            }
        })
    }
    fn derive_key<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        algorithm: ObjectOrString<'s>,
        base_key: Gc<'s, CryptoKey>,
        derived_key_type: ObjectOrString<'s>,
        extractable: bool,
        key_usages: Vec<String>,
    ) -> Fallible<Gc<'s, CryptoKey>> {
        SubtleCrypto::derive_key(this, cx, alg(algorithm), base_key, alg(derived_key_type), extractable, key_usages)
    }
    fn derive_bits<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        algorithm: ObjectOrString<'s>,
        base_key: Gc<'s, CryptoKey>,
        length: Option<u32>,
    ) -> Fallible<JsBuffer<'s>> {
        SubtleCrypto::derive_bits(this, cx, alg(algorithm), base_key, length)
    }
    fn import_key<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        format: String,
        key_data: ArrayBufferOrArrayBufferViewOrJsonWebKey<'s>,
        algorithm: ObjectOrString<'s>,
        extractable: bool,
        key_usages: Vec<String>,
    ) -> Fallible<Gc<'s, CryptoKey>> {
        let data = match key_data {
            ArrayBufferOrArrayBufferViewOrJsonWebKey::ArrayBuffer(b)
            | ArrayBufferOrArrayBufferViewOrJsonWebKey::ArrayBufferView(b) => KeyDataArg::Buffer(b),
            ArrayBufferOrArrayBufferViewOrJsonWebKey::JsonWebKey(j) => KeyDataArg::Jwk(jwk_to_js(cx, *j)?),
        };
        SubtleCrypto::import_key(this, cx, format, data, alg(algorithm), extractable, key_usages)
    }
    fn export_key<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        format: String,
        key: Gc<'s, CryptoKey>,
    ) -> Fallible<ArrayBufferOrJsonWebKey<'s>> {
        Ok(match SubtleCrypto::export_key(this, cx, format, key)? {
            ExportedKey::Bytes(b) => ArrayBufferOrJsonWebKey::ArrayBuffer(b),
            ExportedKey::Jwk(o) => ArrayBufferOrJsonWebKey::JsonWebKey(Box::new(jwk_from_js(cx, o)?)),
        })
    }
    fn wrap_key<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        format: String,
        key: Gc<'s, CryptoKey>,
        wrapping_key: Gc<'s, CryptoKey>,
        wrap_algorithm: ObjectOrString<'s>,
    ) -> Fallible<JsBuffer<'s>> {
        SubtleCrypto::wrap_key(this, cx, format, key, wrapping_key, alg(wrap_algorithm))
    }
    fn unwrap_key<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        format: String,
        wrapped_key: JsBuffer<'s>,
        unwrapping_key: Gc<'s, CryptoKey>,
        unwrap_algorithm: ObjectOrString<'s>,
        unwrapped_key_algorithm: ObjectOrString<'s>,
        extractable: bool,
        key_usages: Vec<String>,
    ) -> Fallible<Gc<'s, CryptoKey>> {
        SubtleCrypto::unwrap_key(
            this,
            cx,
            format,
            wrapped_key,
            unwrapping_key,
            alg(unwrap_algorithm),
            alg(unwrapped_key_algorithm),
            extractable,
            key_usages,
        )
    }
}

impl CryptoKeyMethods<Dom> for CryptoKey {
    fn type_<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        CryptoKey::key_type(this, cx)
    }
    fn extractable<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        CryptoKey::extractable(this, cx)
    }
    /// Отказ — только исключение V8 при создании объекта (атрибут без `RaisesException`).
    fn algorithm<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsObject<'s> {
        CryptoKey::algorithm(this, cx).expect("CryptoKey.algorithm: объект не создан")
    }
    fn usages<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsObject<'s> {
        CryptoKey::usages(this, cx).expect("CryptoKey.usages: массив не создан")
    }
}

/// Поля `JsonWebKey` вида `DOMString` (имя JS, поле словаря).
macro_rules! jwk_strings {
    ($m:ident) => {
        $m!("kty", kty);
        $m!("use", use_);
        $m!("alg", alg);
        $m!("crv", crv);
        $m!("x", x);
        $m!("y", y);
        $m!("d", d);
        $m!("n", n);
        $m!("e", e);
        $m!("p", p);
        $m!("q", q);
        $m!("dp", dp);
        $m!("dq", dq);
        $m!("qi", qi);
        $m!("k", k);
        $m!("pub", pub_);
        $m!("priv", priv_);
    };
}

fn put<'s>(cx: &mut Scope<'s, '_>, o: JsObject<'s>, key: &str, v: JsValue<'s>) -> Fallible<()> {
    o.create_data_property(cx, key, v).map_err(|e| Error::value(cx, e))?;
    Ok(())
}

fn strings<'s>(cx: &mut Scope<'s, '_>, items: &[String]) -> JsValue<'s> {
    let v: Vec<JsValue<'s>> = items.iter().map(|s| JsValue::string(cx, s)).collect();
    JsObject::array(cx, &v).into()
}

/// Словарь `JsonWebKey` привязок — объект для `untra_web` (`KeyDataArg::Jwk`; читается он сам).
fn jwk_to_js<'s>(cx: &mut Scope<'s, '_>, j: JsonWebKey) -> Fallible<JsObject<'s>> {
    let o = JsObject::object(cx);
    macro_rules! s {
        ($name:literal, $f:ident) => {
            if let Some(v) = &j.$f {
                let v = JsValue::string(cx, v);
                put(cx, o, $name, v)?;
            }
        };
    }
    jwk_strings!(s);
    if let Some(ops) = &j.key_ops {
        let v = strings(cx, ops);
        put(cx, o, "key_ops", v)?;
    }
    if let Some(ext) = j.ext {
        let v = JsValue::boolean(cx, ext);
        put(cx, o, "ext", v)?;
    }
    if let Some(oth) = &j.oth {
        let mut items = Vec::with_capacity(oth.len());
        for info in oth {
            let e = JsObject::object(cx);
            for (name, f) in [("r", &info.r), ("d", &info.d), ("t", &info.t)] {
                if let Some(v) = f {
                    let v = JsValue::string(cx, v);
                    put(cx, e, name, v)?;
                }
            }
            items.push(e.into());
        }
        let a = JsObject::array(cx, &items);
        put(cx, o, "oth", a.into())?;
    }
    Ok(o)
}

fn read<'s>(cx: &mut Scope<'s, '_>, o: JsObject<'s>, key: &str) -> Fallible<Option<JsValue<'s>>> {
    let v = o.get(cx, key).map_err(|e| Error::value(cx, e))?;
    Ok((!v.is_undefined()).then_some(v))
}

fn read_string<'s>(cx: &mut Scope<'s, '_>, o: JsObject<'s>, key: &str) -> Fallible<Option<String>> {
    match read(cx, o, key)? {
        Some(v) => Ok(Some(v.to_string(cx).map_err(|e| Error::value(cx, e))?)),
        None => Ok(None),
    }
}

fn read_list<'s>(cx: &mut Scope<'s, '_>, o: JsObject<'s>, key: &str) -> Fallible<Option<Vec<JsValue<'s>>>> {
    let Some(a) = read(cx, o, key)?.and_then(JsValue::as_object) else { return Ok(None) };
    let len = a.get(cx, "length").map_err(|e| Error::value(cx, e))?;
    let len = len.to_number(cx).map_err(|e| Error::value(cx, e))? as usize;
    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        out.push(a.get(cx, &i.to_string()).map_err(|e| Error::value(cx, e))?);
    }
    Ok(Some(out))
}

/// Объект JWK из `untra_web` (`ExportedKey::Jwk`, свой объект движка) — словарь привязок;
/// привязки строят из него объект страницы (члены словаря по порядку IDL, как Blink).
fn jwk_from_js<'s>(cx: &mut Scope<'s, '_>, o: JsObject<'s>) -> Fallible<JsonWebKey> {
    let mut key_ops = None;
    if let Some(items) = read_list(cx, o, "key_ops")? {
        let mut ops = Vec::with_capacity(items.len());
        for v in items {
            ops.push(v.to_string(cx).map_err(|e| Error::value(cx, e))?);
        }
        key_ops = Some(ops);
    }
    let ext = read(cx, o, "ext")?.and_then(JsValue::as_bool);
    let mut oth = None;
    if let Some(items) = read_list(cx, o, "oth")? {
        let mut list = Vec::with_capacity(items.len());
        for v in items {
            let Some(e) = v.as_object() else { continue };
            list.push(RsaOtherPrimesInfo {
                r: read_string(cx, e, "r")?,
                d: read_string(cx, e, "d")?,
                t: read_string(cx, e, "t")?,
            });
        }
        oth = Some(list);
    }
    Ok(JsonWebKey {
        kty: read_string(cx, o, "kty")?,
        use_: read_string(cx, o, "use")?,
        key_ops,
        alg: read_string(cx, o, "alg")?,
        ext,
        crv: read_string(cx, o, "crv")?,
        x: read_string(cx, o, "x")?,
        y: read_string(cx, o, "y")?,
        d: read_string(cx, o, "d")?,
        n: read_string(cx, o, "n")?,
        e: read_string(cx, o, "e")?,
        p: read_string(cx, o, "p")?,
        q: read_string(cx, o, "q")?,
        dp: read_string(cx, o, "dp")?,
        dq: read_string(cx, o, "dq")?,
        qi: read_string(cx, o, "qi")?,
        oth,
        k: read_string(cx, o, "k")?,
        pub_: read_string(cx, o, "pub")?,
        priv_: read_string(cx, o, "priv")?,
    })
}
