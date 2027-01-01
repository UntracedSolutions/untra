// Copyright 2014 The Chromium Authors
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions are
// met:
//
//    * Redistributions of source code must retain the above copyright
// notice, this list of conditions and the following disclaimer.
//    * Redistributions in binary form must reproduce the above
// copyright notice, this list of conditions and the following disclaimer
// in the documentation and/or other materials provided with the
// distribution.
//    * Neither the name of Google LLC nor the names of its
// contributors may be used to endorse or promote products derived from
// this software without specific prior written permission.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
// "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
// LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
// A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
// OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
// SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
// LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
// DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
// THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
// (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
// OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
//
// Untra: таблица кодера HPACK — перенесено из Chromium 157.0.8103.78,
// net/third_party/quiche/src/quiche/http2/hpack/: hpack_header_table.cc
// (`HpackHeaderTable`), hpack_static_table.cc, hpack_constants.cc.

use std::collections::VecDeque;

/// Размер статической таблицы (`kStaticTableSize`).
pub const STATIC_TABLE_SIZE: usize = 61;

/// Накладные расходы записи (`kHpackEntrySizeOverhead`, RFC 7541 §4.1).
const ENTRY_SIZE_OVERHEAD: usize = 32;

/// Статическая таблица RFC 7541, приложение A (`kHpackStaticTable`).
const STATIC_TABLE: [(&[u8], &[u8]); STATIC_TABLE_SIZE] = [
    (b":authority", b""),
    (b":method", b"GET"),
    (b":method", b"POST"),
    (b":path", b"/"),
    (b":path", b"/index.html"),
    (b":scheme", b"http"),
    (b":scheme", b"https"),
    (b":status", b"200"),
    (b":status", b"204"),
    (b":status", b"206"),
    (b":status", b"304"),
    (b":status", b"400"),
    (b":status", b"404"),
    (b":status", b"500"),
    (b"accept-charset", b""),
    (b"accept-encoding", b"gzip, deflate"),
    (b"accept-language", b""),
    (b"accept-ranges", b""),
    (b"accept", b""),
    (b"access-control-allow-origin", b""),
    (b"age", b""),
    (b"allow", b""),
    (b"authorization", b""),
    (b"cache-control", b""),
    (b"content-disposition", b""),
    (b"content-encoding", b""),
    (b"content-language", b""),
    (b"content-length", b""),
    (b"content-location", b""),
    (b"content-range", b""),
    (b"content-type", b""),
    (b"cookie", b""),
    (b"date", b""),
    (b"etag", b""),
    (b"expect", b""),
    (b"expires", b""),
    (b"from", b""),
    (b"host", b""),
    (b"if-match", b""),
    (b"if-modified-since", b""),
    (b"if-none-match", b""),
    (b"if-range", b""),
    (b"if-unmodified-since", b""),
    (b"last-modified", b""),
    (b"link", b""),
    (b"location", b""),
    (b"max-forwards", b""),
    (b"proxy-authenticate", b""),
    (b"proxy-authorization", b""),
    (b"range", b""),
    (b"referer", b""),
    (b"refresh", b""),
    (b"retry-after", b""),
    (b"server", b""),
    (b"set-cookie", b""),
    (b"strict-transport-security", b""),
    (b"transfer-encoding", b""),
    (b"user-agent", b""),
    (b"vary", b""),
    (b"via", b""),
    (b"www-authenticate", b""),
];

/// Запись динамической таблицы (`HpackEntry`).
#[derive(Debug)]
struct Entry {
    name: Box<[u8]>,
    value: Box<[u8]>,
    /// Номер вставки (`added_index`).
    added_index: usize,
}

impl Entry {
    fn size(&self) -> usize {
        entry_size(&self.name, &self.value)
    }
}

/// `HpackEntry::Size`.
fn entry_size(name: &[u8], value: &[u8]) -> usize {
    name.len() + value.len() + ENTRY_SIZE_OVERHEAD
}

/// Таблица кодера HPACK (`HpackHeaderTable`).
///
/// Индексы quiche (`dynamic_index_`, `dynamic_name_index_`) указывают на
/// самую новую запись с таким именем и значением (именем): при вставке
/// дубликата индекс переходит на новую, при вытеснении снимается, только если
/// указывает на вытесняемую. Записи вытесняются от старых к новым, поэтому
/// поиск от новой записи к старой даёт ту же запись.
#[derive(Debug)]
pub struct Table {
    /// От старой к новой: вставка в конец, вытеснение из начала.
    entries: VecDeque<Entry>,
    /// `settings_size_bound_`: последний SETTINGS_HEADER_TABLE_SIZE пира.
    settings_size_bound: usize,
    /// Сумма размеров записей.
    size: usize,
    /// Текущий предел размера.
    max_size: usize,
    /// `dynamic_table_insertions_`.
    insertions: usize,
}

impl Table {
    pub fn new(max_size: usize, capacity: usize) -> Table {
        Table {
            entries: VecDeque::with_capacity(capacity),
            settings_size_bound: max_size,
            size: 0,
            max_size,
            insertions: 0,
        }
    }

    pub fn settings_size_bound(&self) -> usize {
        self.settings_size_bound
    }

    #[cfg(test)]
    pub fn max_size(&self) -> usize {
        self.max_size
    }

    /// Номер на проводе по номеру вставки записи.
    fn wire_index(&self, e: &Entry) -> usize {
        self.insertions - e.added_index + STATIC_TABLE_SIZE
    }

    /// `GetByName`: сначала статическая таблица (первая запись с именем),
    /// затем самая новая запись динамической.
    pub fn get_by_name(&self, name: &[u8]) -> Option<usize> {
        if let Some(i) = STATIC_TABLE.iter().position(|(n, _)| *n == name) {
            return Some(1 + i);
        }
        self.entries.iter().rev().find(|e| &*e.name == name).map(|e| self.wire_index(e))
    }

    /// `GetByNameAndValue`.
    pub fn get_by_name_and_value(&self, name: &[u8], value: &[u8]) -> Option<usize> {
        if let Some(i) = STATIC_TABLE.iter().position(|(n, v)| *n == name && *v == value) {
            return Some(1 + i);
        }
        self.entries
            .iter()
            .rev()
            .find(|e| &*e.name == name && &*e.value == value)
            .map(|e| self.wire_index(e))
    }

    /// `SetMaxSize`.
    pub fn set_max_size(&mut self, max_size: usize) {
        debug_assert!(max_size <= self.settings_size_bound);
        self.max_size = max_size;
        if self.size > self.max_size {
            let n = self.eviction_count_to_reclaim(self.size - self.max_size);
            self.evict(n);
            debug_assert!(self.size <= self.max_size);
        }
    }

    /// `SetSettingsHeaderTableSize`.
    pub fn set_settings_header_table_size(&mut self, settings_size: usize) {
        self.settings_size_bound = settings_size;
        self.set_max_size(settings_size);
    }

    /// `EvictionCountForEntry`.
    fn eviction_count_for_entry(&self, name: &[u8], value: &[u8]) -> usize {
        let available_size = self.max_size - self.size;
        let entry_size = entry_size(name, value);
        if entry_size <= available_size {
            return 0;
        }
        self.eviction_count_to_reclaim(entry_size - available_size)
    }

    /// `EvictionCountToReclaim`.
    fn eviction_count_to_reclaim(&self, mut reclaim_size: usize) -> usize {
        let mut count = 0;
        for e in &self.entries {
            if reclaim_size == 0 {
                break;
            }
            reclaim_size -= reclaim_size.min(e.size());
            count += 1;
        }
        count
    }

    /// `Evict`: самые старые записи.
    fn evict(&mut self, count: usize) {
        for _ in 0..count {
            let e = self.entries.pop_front().expect("evict from empty table");
            self.size -= e.size();
        }
    }

    /// `TryAddEntry`: не влезающая и в пустую таблицу запись не добавляется
    /// (таблица при этом опустошена).
    pub fn try_add_entry(&mut self, name: &[u8], value: &[u8]) {
        let n = self.eviction_count_for_entry(name, value);
        self.evict(n);

        let entry_size = entry_size(name, value);
        if entry_size > self.max_size - self.size {
            debug_assert!(self.entries.is_empty());
            debug_assert_eq!(0, self.size);
            return;
        }

        self.entries.push_back(Entry {
            name: name.into(),
            value: value.into(),
            added_index: self.insertions,
        });
        self.insertions += 1;
        self.size += entry_size;
    }
}

#[cfg(test)]
impl Table {
    /// Число записей динамической таблицы.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Размер динамической таблицы в байтах.
    pub fn size(&self) -> usize {
        self.size
    }

    /// Самая новая запись.
    pub fn newest(&self) -> Option<(&[u8], &[u8])> {
        self.entries.back().map(|e| (&*e.name, &*e.value))
    }
}
