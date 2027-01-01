//! Ошибки слоя алгоритмов: перечисление по `webcrypto/status.cc` Chromium 157.
//! Каждый вариант знает имя `DOMException` и текст сообщения.

use std::fmt;

/// Результат операции.
pub type Result<T> = std::result::Result<T, Error>;

/// Вид исключения (`DOMException.name` или `TypeError`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    DataError,
    InvalidAccessError,
    NotSupportedError,
    OperationError,
    SyntaxError,
    TypeError,
}

impl ErrorKind {
    /// Имя исключения в странице.
    pub fn name(self) -> &'static str {
        match self {
            ErrorKind::DataError => "DataError",
            ErrorKind::InvalidAccessError => "InvalidAccessError",
            ErrorKind::NotSupportedError => "NotSupportedError",
            ErrorKind::OperationError => "OperationError",
            ErrorKind::SyntaxError => "SyntaxError",
            ErrorKind::TypeError => "TypeError",
        }
    }
}

/// Ошибка операции SubtleCrypto.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// Отказ без подробностей (`Status::OperationError`).
    Operation,
    Unsupported,
    UnsupportedImportKeyFormat,
    UnsupportedExportKeyFormat,
    /// Данные ключа не разобрались.
    InvalidKeyData,
    ImportKeyLength,
    JwkMemberMissing(&'static str),
    JwkMemberWrongType(&'static str, &'static str),
    JwkBase64Decode(&'static str),
    JwkExtInconsistent,
    JwkAlgorithmInconsistent,
    JwkUseInconsistent,
    JwkKeyOpsInconsistent,
    JwkUseAndKeyOpsInconsistent,
    JwkDuplicateKeyOps,
    JwkIncorrectKeyType(&'static str),
    JwkIncorrectCrv(&'static str),
    JwkEmptyBigInteger(&'static str),
    JwkBigIntegerHasLeadingZero(&'static str),
    DataTooSmall,
    CreateKeyBadUsages,
    EmptyUsages,
    GenerateAesKeyLength,
    /// AES-192 не поддерживается (crbug 533699).
    Aes192Unsupported,
    ImportAesKeyLength,
    HmacEmptyKey,
    HmacImportBadLength,
    HmacGenerateLengthZero,
    AesCbcIvLength,
    AesCtrCounterLength,
    AesCtrLengthRange,
    AesCtrInputTooLong,
    AesGcmTagLength,
    AesGcmIvLength,
    AesKwDataLength,
    RsaModulusLength,
    RsaPublicExponent,
    RsaOaepLabelUnsupported,
    EcdhPublicKeyWrongType,
    EcdhCurveMismatch,
    EcdhAlgorithmMismatch,
    KdfImportExtractable,
    DeriveLengthNotWholeByte(&'static str),
    DeriveLengthZero(&'static str),
    DeriveLengthTooLarge(&'static str),
    Pbkdf2Iterations,
    UnexpectedKeyType,
    KeyNotExtractable,
    KeyAlgorithmMismatch,
    KeyUsageDenied,
    /// X25519: общий секрет из нулей (точка малого порядка).
    X25519SmallOrder,
}

impl Error {
    pub fn kind(&self) -> ErrorKind {
        use Error::*;
        match self {
            Operation
            | DataTooSmall
            | GenerateAesKeyLength
            | Aes192Unsupported
            | AesCbcIvLength
            | AesCtrCounterLength
            | AesCtrLengthRange
            | AesCtrInputTooLong
            | AesGcmTagLength
            | AesGcmIvLength
            | AesKwDataLength
            | RsaModulusLength
            | RsaPublicExponent
            | RsaOaepLabelUnsupported
            | DeriveLengthNotWholeByte(_)
            | DeriveLengthZero(_)
            | DeriveLengthTooLarge(_)
            | Pbkdf2Iterations
            | X25519SmallOrder => ErrorKind::OperationError,
            Unsupported | UnsupportedImportKeyFormat | UnsupportedExportKeyFormat => {
                ErrorKind::NotSupportedError
            }
            CreateKeyBadUsages | EmptyUsages | KdfImportExtractable => ErrorKind::SyntaxError,
            HmacGenerateLengthZero => ErrorKind::TypeError,
            UnexpectedKeyType
            | KeyNotExtractable
            | KeyAlgorithmMismatch
            | KeyUsageDenied
            | EcdhPublicKeyWrongType
            | EcdhCurveMismatch
            | EcdhAlgorithmMismatch => ErrorKind::InvalidAccessError,
            _ => ErrorKind::DataError,
        }
    }

    /// Имя исключения.
    pub fn name(&self) -> &'static str {
        self.kind().name()
    }

    /// Текст сообщения, как в Chrome.
    pub fn message(&self) -> String {
        use Error::*;
        match self {
            Operation => "The operation failed for an operation-specific reason".into(),
            Unsupported => "The requested operation is unsupported".into(),
            UnsupportedImportKeyFormat => "Unsupported import key format for algorithm".into(),
            UnsupportedExportKeyFormat => "Unsupported export key format for algorithm".into(),
            InvalidKeyData => "Invalid key data".into(),
            ImportKeyLength => "Invalid key length".into(),
            JwkMemberMissing(m) => format!("The required JWK member \"{m}\" was missing"),
            JwkMemberWrongType(m, t) => format!("The JWK member \"{m}\" must be a {t}"),
            JwkBase64Decode(m) => format!(
                "The JWK member \"{m}\" could not be base64url decoded or contained padding"
            ),
            JwkExtInconsistent => "The \"ext\" member of the JWK dictionary is inconsistent \
                with that specified by the Web Crypto call"
                .into(),
            JwkAlgorithmInconsistent => "The JWK \"alg\" member was inconsistent with that \
                specified by the Web Crypto call"
                .into(),
            JwkUseInconsistent => "The JWK \"use\" member was inconsistent with that specified \
                by the Web Crypto call. The JWK usage must be a superset of those requested"
                .into(),
            JwkKeyOpsInconsistent => "The JWK \"key_ops\" member was inconsistent with that \
                specified by the Web Crypto call. The JWK usages must be a superset of those \
                requested"
                .into(),
            JwkUseAndKeyOpsInconsistent => {
                "The JWK \"use\" member and \"key_ops\" member are inconsistent with each other"
                    .into()
            }
            JwkDuplicateKeyOps => {
                "The \"key_ops\" member of the JWK dictionary contains duplicate usages".into()
            }
            JwkIncorrectKeyType(t) => format!("The JWK \"kty\" member was not \"{t}\""),
            JwkIncorrectCrv(c) => format!("The JWK \"crv\" member was not \"{c}\""),
            JwkEmptyBigInteger(m) => format!("The JWK \"{m}\" member was empty."),
            JwkBigIntegerHasLeadingZero(m) => {
                format!("The JWK \"{m}\" member contained a leading zero.")
            }
            DataTooSmall => "The provided data is too small.".into(),
            CreateKeyBadUsages => "Cannot create a key using the specified key usages.".into(),
            EmptyUsages => "Usages cannot be empty when creating a key.".into(),
            GenerateAesKeyLength => "Invalid key length".into(),
            Aes192Unsupported => "192-bit AES keys are not supported".into(),
            ImportAesKeyLength => "AES key data must be 128 or 256 bits".into(),
            HmacEmptyKey => "HMAC key data must not be empty".into(),
            HmacImportBadLength => {
                "Length specified for HMAC key is not in the valid range: (keylen-7, keylen]"
                    .into()
            }
            HmacGenerateLengthZero => "HMAC key length must not be zero".into(),
            AesCbcIvLength => "The iv must be 16 bytes long".into(),
            AesCtrCounterLength => "The counter must be 16 bytes long".into(),
            AesCtrLengthRange => "The \"length\" must be between 1 and 128".into(),
            AesCtrInputTooLong => "The input is too large for the counter length".into(),
            AesGcmTagLength => "The tag length is invalid".into(),
            AesGcmIvLength => "The iv length is not supported".into(),
            AesKwDataLength => {
                "The input data size must be at least 16 bytes and a multiple of 8".into()
            }
            RsaModulusLength => {
                "The modulus length must be a multiple of 8 bits and >= 256 and <= 8192".into()
            }
            RsaPublicExponent => "The \"publicExponent\" must be either 3 or 65537".into(),
            RsaOaepLabelUnsupported => "The label is not supported".into(),
            EcdhPublicKeyWrongType => {
                "The public parameter for ECDH key derivation is not a public EC key".into()
            }
            EcdhCurveMismatch => {
                "The public parameter for ECDH key derivation is for a different named curve"
                    .into()
            }
            EcdhAlgorithmMismatch => {
                "The public parameter for ECDH key derivation is not a ECDH key".into()
            }
            KdfImportExtractable => "Key cannot be extractable".into(),
            DeriveLengthNotWholeByte(a) => {
                format!("The length provided for {a} is not a multiple of 8 bits")
            }
            DeriveLengthZero(a) => format!("The length provided for {a} cannot be zero"),
            DeriveLengthTooLarge(a) => format!("The length provided for {a} is too large"),
            Pbkdf2Iterations => "Iterations must be > 0".into(),
            UnexpectedKeyType => "The key is not of the expected type".into(),
            KeyNotExtractable => "key is not extractable".into(),
            KeyAlgorithmMismatch => "key.algorithm does not match that of operation".into(),
            KeyUsageDenied => "key.usages does not permit this operation".into(),
            X25519SmallOrder => "The shared secret is all zeros".into(),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for Error {}
