//! IndexedDB (W3C IndexedDB 3; Blink `modules/indexeddb`, сторона браузера Chrome —
//! `content/browser/indexed_db`). Разбиение как у Chrome (ADR 073): движок страницы извлекает
//! ключи и ключи индексов из значений ([`key_path`]), сериализует значения и разносит события;
//! база — у брокера ([`IdbHost`]: соединения, очередь открытия и удаления, планирование и
//! откат транзакций, курсоры) поверх постоянного хранилища ([`IdbBackend`]: память здесь,
//! диск — крейт `untra-storage`).

mod backend;
mod engine;
mod ident_tables;
mod key;
mod key_path;

pub use backend::{Change, DbImage, IdbBackend, IndexMeta, MemoryIdbBackend, Record, StoreImage};
pub use engine::{
    ClientId, ConnId, CursorId, CursorPos, DbMeta, Direction, Durability, IdbHost, Message, Mode, Op, Response, Source,
    StoreMeta, TxId, Value, What,
};
pub use key::{IdbKey, KeyRange, MAX_ARRAY_SIZE, MAX_DEPTH, cmp};
pub use key_path::{
    Extracted, IndexKey, KeyError, KeyPath, KeyValue, Shape, can_inject, extract_key, index_keys, inject_key, is_valid_path, value_to_key,
};

/// `DOMException` IndexedDB: имя и текст (Blink и сторона браузера Chrome).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DomError {
    pub name: &'static str,
    pub message: String,
}

impl DomError {
    pub fn new(name: &'static str, message: impl Into<String>) -> Self {
        DomError { name, message: message.into() }
    }

    pub fn data(message: impl Into<String>) -> Self {
        Self::new("DataError", message)
    }

    pub fn constraint(message: impl Into<String>) -> Self {
        Self::new("ConstraintError", message)
    }
}

impl From<DomError> for untra_js::Error {
    fn from(e: DomError) -> Self {
        untra_js::Error::Dom { name: e.name, message: e.message }
    }
}

/// `IDBDatabase::kNotValidKeyErrorMessage`.
pub const NOT_VALID_KEY: &str = "The parameter is not a valid key.";
