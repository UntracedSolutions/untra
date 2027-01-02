//! untra-web: объекты платформы вне дерева DOM (ADR 024): URL, кодировки, Headers, Blob, FormData, Request, Response.
#![forbid(unsafe_code)]

mod blob;
mod blob_url;
mod body;
mod codec;
mod data_url;
mod encoding;
mod fetch;
mod fetcher;
mod form_data;
pub mod idb;
mod headers;
mod integrity;
pub mod orb;
mod request;
mod response;
mod search_params;
mod storage;
mod storage_backend;
mod subtle;
mod streams;
mod url_object;
mod wasm_streaming;

pub use blob_url::{BlobUrlRegistry, clear_blob_urls, download_body, set_blob_registry};
pub use blob::{Blob, BlobReadError, DownloadBody, normalize_type};
pub use body::{BodyInit, Extracted, Unread, cancel_body_reads};
pub use encoding::{TextDecoder, TextEncoder};
pub use blob_url::{blob_url_exists, load_blob};
pub use fetch::{
    Environment, RequestData, ResponseData, build_response, set_environment,
};
pub use fetcher::{
    BodyEvent, Cancel, Done, Drain, Failure, FetchController, Fetcher, Handle, Head, NetRequest, NetResponse, OnBody, OnProgress, Taken,
    Progress, Referrer, RequestSource, Tainting, clear_fetcher, document_base_url, fetch, response_data,
    fetch_sync, set_fetcher, start, start_keepalive, start_stream,
};
pub use form_data::{FormData, FormEntries, FormEntry};
pub use headers::{Guard, Headers};
pub use request::{InitData, Request, RequestInput};
pub use response::Response;
pub use search_params::UrlSearchParams;
pub use storage::{Denial, QUOTA, Storage, StorageArea, StorageNamespace, access_denied};
pub use storage_backend::{MemoryBackend, OVER_QUOTA_ALLOWANCE, OriginMap, StorageBackend};
pub use streams::{
    OsFamily,
    AbortSignals, ByteLengthQueuingStrategy, CompressionStream, CountQueuingStrategy,
    CrossRealmPort, receive_readable, receive_transform, receive_writable, set_cross_realm_port,
    transfer_readable, transfer_transform, transfer_writable,
    DecompressionStream, ReadableByteStreamController,
    ReadableStream, ReadableStreamByobReader, ReadableStreamByobRequest,
    ReadableStreamDefaultController, ReadableStreamDefaultReader, TextDecoderStream,
    TextEncoderStream, TransformStream,
    TransformStreamDefaultController, WritableStream, WritableStreamDefaultController,
    WritableStreamDefaultWriter, set_abort_signals,
};
pub use subtle::{AlgorithmIdentifier, CryptoKey, ExportedKey, GeneratedKey, KeyDataArg, SubtleCrypto};
pub use fetcher::{UNSENT_LATENCY, keepalive_fits};
pub use url_object::{ObjectUrlSource, Url};
pub use wasm_streaming::{WasmSink, cancel_wasm_streams, stream_wasm_response};

/// Байты криптографически стойкого генератора ОС (`getrandom`); отказ ОС — паника:
/// странице нельзя отдать предсказуемые байты. Общий источник для встраивателя (`crypto`, WebRTC).
pub fn os_random(buf: &mut [u8]) {
    getrandom::getrandom(buf).expect("случайные байты ОС");
}
