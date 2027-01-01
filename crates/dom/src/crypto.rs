//! `Crypto` (WebCrypto §10): `getRandomValues`, `randomUUID`. Случайность — от ОС
//! (`untra_web::os_random`, крейт `getrandom`): страница сама просит случайные байты, в отпечаток они не
//! входят (единственное место `untra-dom`, где значение не из профиля и не
//! детерминировано). `subtle` — `untra_web::SubtleCrypto` (привязки — `subtle.rs`).

use crate::Dom;
use untra_bindings::CryptoMethods;
use untra_js::{BufferKind, Error, Fallible, Gc, JsBuffer, Member, Scope, Trace, Wrappable, WrapperSlot};
use untra_web::SubtleCrypto;

/// Предел `getRandomValues` (WebCrypto: «more than 65536 bytes» — `QuotaExceededError`).
const MAX_BYTES: usize = 65536;

#[derive(Trace)]
pub struct Crypto {
    wrapper: WrapperSlot,
    /// `subtle` (`[SameObject]`): создаётся первым обращением.
    subtle: Member<SubtleCrypto>,
}

impl Crypto {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>) -> Gc<'s, Crypto> {
        Gc::new(cx, Crypto { wrapper: WrapperSlot::new(), subtle: Member::empty() })
    }
}

impl Wrappable for Crypto {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "Crypto"
    }
}

/// Байты криптографически стойкого генератора ОС. Отказ ОС — паника: страница
/// не должна получить предсказуемые байты. Им же пользуется WebRTC (`webrtc.rs`): учётные
/// данные ICE, отпечаток DTLS и номер сессии SDP — случайность самого Chrome.
pub(crate) fn random_bytes(n: usize) -> Vec<u8> {
    let mut out = vec![0u8; n];
    if n == 0 {
        return out;
    }
    untra_web::os_random(&mut out);
    out
}

impl CryptoMethods<Dom> for Crypto {
    fn subtle<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, SubtleCrypto> {
        if let Some(s) = this.subtle.get(cx) {
            return s;
        }
        let s = SubtleCrypto::new(cx);
        this.subtle.set(cx, Some(s));
        s
    }
    /// WebCrypto «getRandomValues»: только целочисленный типизированный массив
    /// (иначе `TypeMismatchError`), не больше 65536 байт (`QuotaExceededError`);
    /// возвращает тот же объект. Тексты — Chrome 157 (`./x chrome`).
    fn get_random_values<'s>(
        _this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        array: JsBuffer<'s>,
    ) -> Fallible<JsBuffer<'s>> {
        let kind = array.kind();
        let integer = matches!(
            kind,
            BufferKind::Int8
                | BufferKind::Uint8
                | BufferKind::Uint8Clamped
                | BufferKind::Int16
                | BufferKind::Uint16
                | BufferKind::Int32
                | BufferKind::Uint32
                | BufferKind::BigInt64
                | BufferKind::BigUint64
        );
        if !integer {
            return Err(Error::Dom {
                name: "TypeMismatchError",
                message: format!(
                    "The provided ArrayBufferView is of type '{}', which is not an integer array type.",
                    kind.name()
                ),
            });
        }
        let len = array.byte_length(cx);
        if len > MAX_BYTES {
            return Err(Error::Dom {
                name: "QuotaExceededError",
                message: format!(
                    "The ArrayBufferView's byte length ({len}) exceeds the number of bytes of entropy available via this API ({MAX_BYTES})."
                ),
            });
        }
        array.write(cx, &random_bytes(len));
        Ok(array)
    }

    /// WebCrypto «randomUUID»: UUID версии 4 (RFC 9562 §5.4) строчными.
    fn random_uuid<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        uuid_v4(&random_bytes(16))
    }
}

/// Случайный UUID (Blink `CreateCanonicalUuidString`: ключи и номера записей истории).
pub(crate) fn new_uuid() -> String {
    uuid_v4(&random_bytes(16))
}

/// UUID версии 4 из 16 байт: версия `0100`, вариант `10`.
fn uuid_v4(b: &[u8]) -> String {
    let mut b: [u8; 16] = b.try_into().expect("16 байт");
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

#[cfg(test)]
mod tests {
    #[test]
    fn uuid_bits() {
        assert_eq!(super::uuid_v4(&[0xff; 16]), "ffffffff-ffff-4fff-bfff-ffffffffffff");
        assert_eq!(super::uuid_v4(&[0; 16]), "00000000-0000-4000-8000-000000000000");
    }
}
