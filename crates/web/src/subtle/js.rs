//! `SubtleCrypto` и `CryptoKey` для страницы (WebCrypto §14, §13; Blink `subtle_crypto.cc`,
//! `crypto_key.cc`): чтение объектов страницы (`Dict` для `JsObject`), результаты — объекты JS.
//! Методы возвращают `Fallible<T>` — исход `Promise<T>` (bindings/SPEC): ошибка — отклонённый
//! промис, как у Chrome (`RaisesException` у `Promise<T>`); вычисления идут синхронно, момент
//! исполнения промиса задаёт манифест (`pending`).

use super::normalize::{Dict, Fail, Identifier, Normalized, Op, normalize};
use super::ops;
use untra_crypto::{Algorithm, Exported as CryptoExported, Generated as CryptoGenerated, Jwk, KeyData, KeyFormat, Usage};
use untra_js::{BufferKind, Error, Fallible, Gc, JsBuffer, JsObject, JsValue, Scope, Trace, TracedRef, ValueKind, Wrappable, WrapperSlot};

type Cx<'s, 'a> = Scope<'s, 'a>;

/// `AlgorithmIdentifier`: `(object or DOMString)`.
pub enum AlgorithmIdentifier<'s> {
    Name(String),
    Object(JsObject<'s>),
}

/// `(BufferSource or JsonWebKey)` — значение `keyData`.
pub enum KeyDataArg<'s> {
    Buffer(JsBuffer<'s>),
    Jwk(JsObject<'s>),
}

/// `(CryptoKey or CryptoKeyPair)`.
pub enum GeneratedKey<'s> {
    Key(Gc<'s, CryptoKey>),
    Pair { public_key: Gc<'s, CryptoKey>, private_key: Gc<'s, CryptoKey> },
}

/// `(ArrayBuffer or JsonWebKey)`.
pub enum ExportedKey<'s> {
    Bytes(JsBuffer<'s>),
    Jwk(JsObject<'s>),
}

#[derive(Trace)]
pub struct CryptoKey {
    wrapper: WrapperSlot,
    #[no_trace]
    inner: untra_crypto::CryptoKey,
    /// `[SameObject, SaveSameObject]`: объекты строятся при первом чтении.
    algorithm: TracedRef,
    usages: TracedRef,
}

impl Wrappable for CryptoKey {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "CryptoKey"
    }
}

#[derive(Trace)]
pub struct SubtleCrypto {
    wrapper: WrapperSlot,
}

impl Wrappable for SubtleCrypto {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "SubtleCrypto"
    }
}

fn error<'s>(cx: &mut Cx<'s, '_>, f: Fail<JsValue<'s>>) -> Error {
    match f {
        Fail::Type(m) => Error::Type(m),
        Fail::Dom(name, message) => Error::Dom { name, message },
        Fail::Thrown(v) => Error::value(cx, v),
    }
}

/// Преобразование ошибок слоя `Fail<JsValue>` в `Error` страницы.
trait OrThrow<'s, X> {
    fn js(self, cx: &mut Cx<'s, '_>) -> Fallible<X>;
}

impl<'s, X> OrThrow<'s, X> for Result<X, Fail<JsValue<'s>>> {
    fn js(self, cx: &mut Cx<'s, '_>) -> Fallible<X> {
        self.map_err(|f| error(cx, f))
    }
}

/// Байты буфера вида `what`; порядок проверок — Blink `NativeValueImpl`
/// (`native_value_traits_buffer_sources.cc`): общая память, затем меняющая размер.
fn buffer_bytes<'s>(cx: &mut Cx<'s, '_>, b: JsBuffer<'s>, what: &str, allow_shared: bool) -> Result<Vec<u8>, Fail<JsValue<'s>>> {
    if !allow_shared && b.is_shared(cx) {
        return Err(Fail::Type(format!("The provided {what} value must not be shared.")));
    }
    if b.is_resizable(cx) {
        return Err(Fail::Type(format!("The provided {what} value must not be resizable.")));
    }
    Ok(b.to_vec(cx))
}

impl<'s, 'a> Dict<Cx<'s, 'a>> for JsObject<'s> {
    type Thrown = JsValue<'s>;

    fn bytes(&self, cx: &mut Cx<'s, 'a>, name: &str) -> Result<Option<Option<Vec<u8>>>, Fail<JsValue<'s>>> {
        let v = self.get(cx, name).map_err(Fail::Thrown)?;
        if v.is_undefined() {
            return Ok(None);
        }
        let Some(b) = v.as_buffer() else { return Ok(Some(None)) };
        if b.kind() != BufferKind::ArrayBuffer {
            return buffer_bytes(cx, b, "ArrayBufferView", false).map(|b| Some(Some(b)));
        }
        // `SharedArrayBuffer` — не `BufferSource` (Blink `GetOptionalBufferSource`: `IsArrayBuffer`).
        if b.is_shared(cx) {
            return Ok(Some(None));
        }
        buffer_bytes(cx, b, "ArrayBuffer", false).map(|b| Some(Some(b)))
    }

    fn uint8_array(&self, cx: &mut Cx<'s, 'a>, name: &str) -> Result<Option<Vec<u8>>, Fail<JsValue<'s>>> {
        let v = self.get(cx, name).map_err(Fail::Thrown)?;
        let Some(b) = v.as_buffer().filter(|b| b.kind() == BufferKind::Uint8) else { return Ok(None) };
        // `GetUint8Array` Blink берёт `MaybeShared<DOMUint8Array>`.
        buffer_bytes(cx, b, "Uint8Array", true).map(Some)
    }

    fn number(&self, cx: &mut Cx<'s, 'a>, name: &str) -> Result<Option<f64>, JsValue<'s>> {
        let v = self.get(cx, name)?;
        if v.is_undefined() {
            return Ok(None);
        }
        Ok(Some(v.to_number(cx).unwrap_or(f64::NAN)))
    }

    fn string(&self, cx: &mut Cx<'s, 'a>, name: &str) -> Result<Option<String>, JsValue<'s>> {
        let v = self.get(cx, name)?;
        if v.is_undefined() {
            return Ok(None);
        }
        v.to_string(cx).map(Some)
    }

    fn object(&self, cx: &mut Cx<'s, 'a>, name: &str) -> Result<Option<Self>, JsValue<'s>> {
        Ok(self.get(cx, name)?.as_object())
    }

    fn key(&self, cx: &mut Cx<'s, 'a>, name: &str) -> Result<Option<Option<untra_crypto::CryptoKey>>, JsValue<'s>> {
        let v = self.get(cx, name)?;
        if v.is_undefined() {
            return Ok(None);
        }
        Ok(Some(v.downcast::<CryptoKey>(cx).map(|k| k.inner.clone())))
    }
}

fn ident<'s>(a: AlgorithmIdentifier<'s>) -> Identifier<JsObject<'s>> {
    match a {
        AlgorithmIdentifier::Name(s) => Identifier::Name(s),
        AlgorithmIdentifier::Object(o) => Identifier::Object(o),
    }
}

fn norm<'s>(cx: &mut Cx<'s, '_>, a: AlgorithmIdentifier<'s>, op: Op) -> Fallible<Normalized> {
    normalize(cx, &ident(a), op).js(cx)
}

fn array_buffer<'s>(cx: &mut Cx<'s, '_>, bytes: Vec<u8>) -> Fallible<JsBuffer<'s>> {
    JsBuffer::new(cx, BufferKind::ArrayBuffer, bytes).ok_or_else(|| Error::Range("Array buffer allocation failed".into()))
}

fn new_key<'s>(cx: &mut Cx<'s, '_>, inner: untra_crypto::CryptoKey) -> Gc<'s, CryptoKey> {
    Gc::new(cx, CryptoKey { wrapper: WrapperSlot::new(), inner, algorithm: TracedRef::empty(), usages: TracedRef::empty() })
}

fn usages_of(names: &[String]) -> Fallible<ops::Usages> {
    ops::parse_usages(names).map_err(|f: Fail<JsValue<'_>>| match f {
        Fail::Type(m) => Error::Type(m),
        Fail::Dom(name, message) => Error::Dom { name, message },
        Fail::Thrown(_) => unreachable!("разбор имён не бросает"),
    })
}

fn format_of(s: &str) -> Fallible<Option<KeyFormat>> {
    ops::parse_format::<JsValue<'_>>(s).map_err(|f| match f {
        Fail::Type(m) => Error::Type(m),
        _ => unreachable!("разбор формата — только TypeError"),
    })
}

/// `ToBoolean` значения словаря.
fn truthy<'s>(cx: &mut Cx<'s, '_>, v: JsValue<'s>) -> bool {
    match v.kind(cx) {
        ValueKind::Undefined | ValueKind::Null => false,
        ValueKind::Boolean => v.as_bool().unwrap_or(false),
        ValueKind::Number => v.to_number(cx).map(|n| n != 0.0 && !n.is_nan()).unwrap_or(false),
        ValueKind::String => v.to_string(cx).map(|s| !s.is_empty()).unwrap_or(false),
        ValueKind::BigInt => v.to_string(cx).map(|s| s != "0").unwrap_or(false),
        _ => true,
    }
}

fn jwk_string<'s>(cx: &mut Cx<'s, '_>, o: JsObject<'s>, name: &'static str) -> Fallible<Option<String>> {
    let v = o.get(cx, name).map_err(|e| Error::value(cx, e))?;
    if v.is_undefined() {
        return Ok(None);
    }
    v.to_string(cx).map(Some).map_err(|e| Error::value(cx, e))
}

/// `JsonWebKey` (WebIDL §3.2.17: члены по алфавиту; `oth` читается и отбрасывается, как у Chrome при
/// остальных алгоритмах — многопростые RSA не поддержаны).
fn jwk_from_object<'s>(cx: &mut Cx<'s, '_>, o: JsObject<'s>) -> Fallible<Jwk> {
    let mut j = Jwk { alg: jwk_string(cx, o, "alg")?, crv: jwk_string(cx, o, "crv")?, d: jwk_string(cx, o, "d")?, ..Jwk::default() };
    j.dp = jwk_string(cx, o, "dp")?;
    j.dq = jwk_string(cx, o, "dq")?;
    j.e = jwk_string(cx, o, "e")?;
    let ext = o.get(cx, "ext").map_err(|e| Error::value(cx, e))?;
    if !ext.is_undefined() {
        j.ext = Some(truthy(cx, ext));
    }
    j.k = jwk_string(cx, o, "k")?;
    let ops_v = o.get(cx, "key_ops").map_err(|e| Error::value(cx, e))?;
    if !ops_v.is_undefined() {
        j.key_ops = Some(string_sequence(cx, ops_v)?);
    }
    j.kty = jwk_string(cx, o, "kty")?;
    j.n = jwk_string(cx, o, "n")?;
    o.get(cx, "oth").map_err(|e| Error::value(cx, e))?;
    j.p = jwk_string(cx, o, "p")?;
    jwk_string(cx, o, "priv")?;
    jwk_string(cx, o, "pub")?;
    j.q = jwk_string(cx, o, "q")?;
    j.qi = jwk_string(cx, o, "qi")?;
    j.use_ = jwk_string(cx, o, "use")?;
    j.x = jwk_string(cx, o, "x")?;
    j.y = jwk_string(cx, o, "y")?;
    Ok(j)
}

/// `sequence<DOMString>` из массива (по `length` и индексам).
fn string_sequence<'s>(cx: &mut Cx<'s, '_>, v: JsValue<'s>) -> Fallible<Vec<String>> {
    let Some(o) = v.as_object() else {
        return Err(Error::Type("The provided value cannot be converted to a sequence.".into()));
    };
    let len = o.get(cx, "length").map_err(|e| Error::value(cx, e))?;
    let len = len.to_number(cx).map_err(|e| Error::value(cx, e))?;
    let mut out = Vec::new();
    for i in 0..(len.max(0.0) as u64) {
        let item = o.get(cx, &i.to_string()).map_err(|e| Error::value(cx, e))?;
        out.push(item.to_string(cx).map_err(|e| Error::value(cx, e))?);
    }
    Ok(out)
}

fn set<'s>(cx: &mut Cx<'s, '_>, o: JsObject<'s>, key: &str, v: JsValue<'s>) -> Fallible<()> {
    o.create_data_property(cx, key, v).map_err(|e| Error::value(cx, e))?;
    Ok(())
}

fn jwk_to_object<'s>(cx: &mut Cx<'s, '_>, j: &Jwk) -> Fallible<JsObject<'s>> {
    let o = JsObject::object(cx);
    let strings: [(&str, &Option<String>); 8] =
        [("alg", &j.alg), ("crv", &j.crv), ("d", &j.d), ("dp", &j.dp), ("dq", &j.dq), ("e", &j.e), ("k", &j.k), ("kty", &j.kty)];
    // Порядок — ключи `base::Value::Dict` (по алфавиту); `ext`/`key_ops` встают между `e`/`k`.
    for (name, v) in &strings[..6] {
        if let Some(v) = v {
            let s = JsValue::string(cx, v);
            set(cx, o, name, s)?;
        }
    }
    if let Some(e) = j.ext {
        let b = JsValue::boolean(cx, e);
        set(cx, o, "ext", b)?;
    }
    if let Some(v) = &j.k {
        let s = JsValue::string(cx, v);
        set(cx, o, "k", s)?;
    }
    if let Some(ops_) = &j.key_ops {
        let items: Vec<JsValue<'s>> = ops_.iter().map(|s| JsValue::string(cx, s)).collect();
        let a = JsObject::array(cx, &items);
        set(cx, o, "key_ops", a.into())?;
    }
    let tail: [(&str, &Option<String>); 8] =
        [("kty", &j.kty), ("n", &j.n), ("p", &j.p), ("q", &j.q), ("qi", &j.qi), ("use", &j.use_), ("x", &j.x), ("y", &j.y)];
    for (name, v) in tail {
        if let Some(v) = v {
            let s = JsValue::string(cx, v);
            set(cx, o, name, s)?;
        }
    }
    Ok(o)
}

fn hash_object<'s>(cx: &mut Cx<'s, '_>, name: &str) -> Fallible<JsValue<'s>> {
    let h = JsObject::object(cx);
    let n = JsValue::string(cx, name);
    set(cx, h, "name", n)?;
    Ok(h.into())
}

/// `WebCryptoKeyAlgorithm::WriteToDictionary`.
fn algorithm_object<'s>(cx: &mut Cx<'s, '_>, a: &Algorithm) -> Fallible<JsObject<'s>> {
    let o = JsObject::object(cx);
    let n = JsValue::string(cx, a.name());
    set(cx, o, "name", n)?;
    match a {
        Algorithm::Aes { length, .. } => {
            let l = JsValue::number(cx, f64::from(*length));
            set(cx, o, "length", l)?;
        }
        Algorithm::Hmac { hash, length } => {
            let h = hash_object(cx, hash.name())?;
            set(cx, o, "hash", h)?;
            let bits = length.unwrap_or((hash.block_len() * 8) as u32);
            let l = JsValue::number(cx, f64::from(bits));
            set(cx, o, "length", l)?;
        }
        Algorithm::Rsa { hash, modulus_length, public_exponent, .. } => {
            let m = JsValue::number(cx, f64::from(*modulus_length));
            set(cx, o, "modulusLength", m)?;
            let e = JsBuffer::new(cx, BufferKind::Uint8, public_exponent.clone())
                .ok_or_else(|| Error::Range("Array buffer allocation failed".into()))?;
            set(cx, o, "publicExponent", e.into())?;
            let h = hash_object(cx, hash.name())?;
            set(cx, o, "hash", h)?;
        }
        Algorithm::Ec { curve, .. } => {
            let c = JsValue::string(cx, curve.name());
            set(cx, o, "namedCurve", c)?;
        }
        _ => {}
    }
    Ok(o)
}

impl CryptoKey {
    pub fn inner(&self) -> &untra_crypto::CryptoKey {
        &self.inner
    }

    /// `type`.
    pub fn key_type<'s>(this: Gc<'s, Self>, _cx: &mut Cx<'s, '_>) -> String {
        this.inner.key_type().name().into()
    }

    pub fn extractable<'s>(this: Gc<'s, Self>, _cx: &mut Cx<'s, '_>) -> bool {
        this.inner.extractable()
    }

    /// `algorithm` — один и тот же объект при каждом чтении.
    pub fn algorithm<'s>(this: Gc<'s, Self>, cx: &mut Cx<'s, '_>) -> Fallible<JsObject<'s>> {
        if let Some(v) = this.algorithm.get(cx).and_then(JsValue::as_object) {
            return Ok(v);
        }
        let o = algorithm_object(cx, this.inner.algorithm())?;
        this.algorithm.set(cx, Some(o.into()));
        Ok(o)
    }

    /// `usages` — массив имён в порядке Blink (`kKeyUsageMappings`); один и тот же объект.
    pub fn usages<'s>(this: Gc<'s, Self>, cx: &mut Cx<'s, '_>) -> Fallible<JsObject<'s>> {
        if let Some(v) = this.usages.get(cx).and_then(JsValue::as_object) {
            return Ok(v);
        }
        let items: Vec<JsValue<'s>> = this.inner.usages().iter().map(|u| JsValue::string(cx, u.name())).collect();
        let a = JsObject::array(cx, &items);
        this.usages.set(cx, Some(a.into()));
        Ok(a)
    }
}

fn gen_out<'s>(cx: &mut Cx<'s, '_>, g: CryptoGenerated) -> GeneratedKey<'s> {
    match g {
        CryptoGenerated::Key(k) => GeneratedKey::Key(new_key(cx, *k)),
        CryptoGenerated::Pair { public_key, private_key } => {
            GeneratedKey::Pair { public_key: new_key(cx, *public_key), private_key: new_key(cx, *private_key) }
        }
    }
}

impl SubtleCrypto {
    pub fn new<'s>(cx: &mut Cx<'s, '_>) -> Gc<'s, SubtleCrypto> {
        Gc::new(cx, SubtleCrypto { wrapper: WrapperSlot::new() })
    }

    pub fn digest<'s>(_this: Gc<'s, Self>, cx: &mut Cx<'s, '_>, algorithm: AlgorithmIdentifier<'s>, data: JsBuffer<'s>) -> Fallible<JsBuffer<'s>> {
        let n = norm(cx, algorithm, Op::Digest)?;
        let data = data.to_vec(cx);
        array_buffer(cx, ops::digest(&n, &data))
    }

    pub fn generate_key<'s>(
        _this: Gc<'s, Self>,
        cx: &mut Cx<'s, '_>,
        algorithm: AlgorithmIdentifier<'s>,
        extractable: bool,
        key_usages: Vec<String>,
    ) -> Fallible<GeneratedKey<'s>> {
        let usages = usages_of(&key_usages)?;
        let n = norm(cx, algorithm, Op::GenerateKey)?;
        ops::check_usages(&usages).js(cx)?;
        let g = ops::generate(&n, extractable, &usages.list).js(cx)?;
        Ok(gen_out(cx, g))
    }

    pub fn import_key<'s>(
        _this: Gc<'s, Self>,
        cx: &mut Cx<'s, '_>,
        format: String,
        key_data: KeyDataArg<'s>,
        algorithm: AlgorithmIdentifier<'s>,
        extractable: bool,
        key_usages: Vec<String>,
    ) -> Fallible<Gc<'s, CryptoKey>> {
        // Объединение `(BufferSource or JsonWebKey)` преобразуется привязками до тела метода: геттеры
        // словаря исполняются раньше разбора формата, usages и алгоритма.
        let key_data = match key_data {
            KeyDataArg::Jwk(o) => Err(jwk_from_object(cx, o)?),
            KeyDataArg::Buffer(b) => Ok(b),
        };
        let format = format_of(&format)?;
        let usages = usages_of(&key_usages)?;
        let n = norm(cx, algorithm, Op::ImportKey)?;
        let data = match (format, key_data) {
            (Some(KeyFormat::Jwk), Err(j)) => KeyData::Jwk(Box::new(j)),
            (Some(KeyFormat::Jwk), Ok(_)) => {
                return Err(Error::Type("Key data must be an object for JWK import".into()));
            }
            (_, Err(_)) => return Err(Error::Type("Key data must be a BufferSource for non-JWK formats".into())),
            (Some(KeyFormat::Raw), Ok(b)) => KeyData::Raw(b.to_vec(cx)),
            (Some(KeyFormat::Pkcs8), Ok(b)) => KeyData::Pkcs8(b.to_vec(cx)),
            (Some(KeyFormat::Spki), Ok(b)) => KeyData::Spki(b.to_vec(cx)),
            (None, Ok(_)) => return Err(unsupported_import()),
        };
        ops::check_usages(&usages).js(cx)?;
        let key = ops::import(&data, &n, extractable, &usages.list).js(cx)?;
        Ok(new_key(cx, key))
    }

    pub fn export_key<'s>(_this: Gc<'s, Self>, cx: &mut Cx<'s, '_>, format: String, key: Gc<'s, CryptoKey>) -> Fallible<ExportedKey<'s>> {
        let format = format_of(&format)?;
        match ops::export(format, key.inner()).js(cx)? {
            CryptoExported::Bytes(b) => Ok(ExportedKey::Bytes(array_buffer(cx, b)?)),
            CryptoExported::Jwk(j) => Ok(ExportedKey::Jwk(jwk_to_object(cx, &j)?)),
        }
    }

    pub fn encrypt<'s>(
        _this: Gc<'s, Self>,
        cx: &mut Cx<'s, '_>,
        algorithm: AlgorithmIdentifier<'s>,
        key: Gc<'s, CryptoKey>,
        data: JsBuffer<'s>,
    ) -> Fallible<JsBuffer<'s>> {
        let n = norm(cx, algorithm, Op::Encrypt)?;
        let data = data.to_vec(cx);
        let out = ops::encrypt(&n, key.inner(), &data).js(cx)?;
        array_buffer(cx, out)
    }

    pub fn decrypt<'s>(
        _this: Gc<'s, Self>,
        cx: &mut Cx<'s, '_>,
        algorithm: AlgorithmIdentifier<'s>,
        key: Gc<'s, CryptoKey>,
        data: JsBuffer<'s>,
    ) -> Fallible<JsBuffer<'s>> {
        let n = norm(cx, algorithm, Op::Decrypt)?;
        let data = data.to_vec(cx);
        let out = ops::decrypt(&n, key.inner(), &data).js(cx)?;
        array_buffer(cx, out)
    }

    pub fn sign<'s>(
        _this: Gc<'s, Self>,
        cx: &mut Cx<'s, '_>,
        algorithm: AlgorithmIdentifier<'s>,
        key: Gc<'s, CryptoKey>,
        data: JsBuffer<'s>,
    ) -> Fallible<JsBuffer<'s>> {
        let n = norm(cx, algorithm, Op::Sign)?;
        let data = data.to_vec(cx);
        let out = ops::sign(&n, key.inner(), &data).js(cx)?;
        array_buffer(cx, out)
    }

    /// Chrome называет реализацию `verifySignature` (`ImplementedAs`).
    pub fn verify<'s>(
        _this: Gc<'s, Self>,
        cx: &mut Cx<'s, '_>,
        algorithm: AlgorithmIdentifier<'s>,
        key: Gc<'s, CryptoKey>,
        signature: JsBuffer<'s>,
        data: JsBuffer<'s>,
    ) -> Fallible<bool> {
        let n = norm(cx, algorithm, Op::Verify)?;
        let signature = signature.to_vec(cx);
        let data = data.to_vec(cx);
        ops::verify(&n, key.inner(), &signature, &data).js(cx)
    }

    pub fn derive_bits<'s>(
        _this: Gc<'s, Self>,
        cx: &mut Cx<'s, '_>,
        algorithm: AlgorithmIdentifier<'s>,
        base_key: Gc<'s, CryptoKey>,
        length: Option<u32>,
    ) -> Fallible<JsBuffer<'s>> {
        let n = norm(cx, algorithm, Op::DeriveBits)?;
        let out = ops::derive_bits(&n, base_key.inner(), length).js(cx)?;
        array_buffer(cx, out)
    }

    pub fn derive_key<'s>(
        _this: Gc<'s, Self>,
        cx: &mut Cx<'s, '_>,
        algorithm: AlgorithmIdentifier<'s>,
        base_key: Gc<'s, CryptoKey>,
        derived_key_type: AlgorithmIdentifier<'s>,
        extractable: bool,
        key_usages: Vec<String>,
    ) -> Fallible<Gc<'s, CryptoKey>> {
        let usages = usages_of(&key_usages)?;
        let n = norm(cx, algorithm, Op::DeriveBits)?;
        let derived_import = match &derived_key_type {
            AlgorithmIdentifier::Name(s) => AlgorithmIdentifier::Name(s.clone()),
            AlgorithmIdentifier::Object(o) => AlgorithmIdentifier::Object(*o),
        };
        let derived = norm(cx, derived_import, Op::ImportKey)?;
        let length_alg = norm(cx, derived_key_type, Op::GetKeyLength)?;
        ops::can_be_used(base_key.inner(), &n, Usage::DeriveKey).js(cx)?;
        ops::check_usages(&usages).js(cx)?;
        let key = ops::derive_key(&n, base_key.inner(), &derived, &length_alg, extractable, &usages.list).js(cx)?;
        Ok(new_key(cx, key))
    }

    pub fn wrap_key<'s>(
        _this: Gc<'s, Self>,
        cx: &mut Cx<'s, '_>,
        format: String,
        key: Gc<'s, CryptoKey>,
        wrapping_key: Gc<'s, CryptoKey>,
        wrap_algorithm: AlgorithmIdentifier<'s>,
    ) -> Fallible<JsBuffer<'s>> {
        let format = format_of(&format)?;
        let n = norm(cx, wrap_algorithm, Op::WrapKey)?;
        let out = ops::wrap(format, key.inner(), wrapping_key.inner(), &n).js(cx)?;
        array_buffer(cx, out)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn unwrap_key<'s>(
        _this: Gc<'s, Self>,
        cx: &mut Cx<'s, '_>,
        format: String,
        wrapped_key: JsBuffer<'s>,
        unwrapping_key: Gc<'s, CryptoKey>,
        unwrap_algorithm: AlgorithmIdentifier<'s>,
        unwrapped_key_algorithm: AlgorithmIdentifier<'s>,
        extractable: bool,
        key_usages: Vec<String>,
    ) -> Fallible<Gc<'s, CryptoKey>> {
        let format = format_of(&format)?;
        let usages = usages_of(&key_usages)?;
        let n = norm(cx, unwrap_algorithm, Op::UnwrapKey)?;
        let key_alg = norm(cx, unwrapped_key_algorithm, Op::ImportKey)?;
        let wrapped = wrapped_key.to_vec(cx);
        let bytes = ops::unwrap_bytes(&n, unwrapping_key.inner(), &wrapped).js(cx)?;
        let data = match format {
            Some(KeyFormat::Jwk) => KeyData::Jwk(Box::new(parse_jwk_bytes(cx, &bytes)?)),
            Some(KeyFormat::Raw) => KeyData::Raw(bytes),
            Some(KeyFormat::Pkcs8) => KeyData::Pkcs8(bytes),
            Some(KeyFormat::Spki) => KeyData::Spki(bytes),
            None => return Err(unsupported_import()),
        };
        ops::check_usages(&usages).js(cx)?;
        let key = ops::import(&data, &key_alg, extractable, &usages.list).js(cx)?;
        Ok(new_key(cx, key))
    }
}

fn unsupported_import() -> Error {
    match ops::from_crypto::<JsValue<'_>>(untra_crypto::Error::UnsupportedImportKeyFormat) {
        Fail::Dom(name, message) => Error::Dom { name, message },
        _ => unreachable!(),
    }
}

/// Развёрнутые байты `jwk`: UTF-8 JSON-словарь (иначе `DataError`), разбор без кода страницы.
fn parse_jwk_bytes<'s>(cx: &mut Cx<'s, '_>, bytes: &[u8]) -> Fallible<Jwk> {
    ops::parse_jwk::<JsValue<'s>>(bytes).js(cx)
}
