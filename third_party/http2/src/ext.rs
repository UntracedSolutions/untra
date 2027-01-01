//! Extensions specific to the HTTP/2 protocol.

use crate::hpack::BytesStr;

use bytes::Bytes;
use std::fmt;

/// Represents the `:protocol` pseudo-header used by
/// the [Extended CONNECT Protocol].
///
/// [Extended CONNECT Protocol]: https://datatracker.ietf.org/doc/html/rfc8441#section-4
#[derive(Clone, Eq, PartialEq)]
pub struct Protocol {
    value: BytesStr,
}

impl Protocol {
    /// Converts a static string to a protocol name.
    pub const fn from_static(value: &'static str) -> Self {
        Self {
            value: BytesStr::from_static(value),
        }
    }

    /// Returns a str representation of the header.
    pub fn as_str(&self) -> &str {
        self.value.as_str()
    }

    pub(crate) fn try_from(bytes: Bytes) -> Result<Self, std::str::Utf8Error> {
        Ok(Self {
            value: BytesStr::try_from(bytes)?,
        })
    }
}

impl<'a> From<&'a str> for Protocol {
    fn from(value: &'a str) -> Self {
        Self {
            value: BytesStr::from(value),
        }
    }
}

impl AsRef<[u8]> for Protocol {
    fn as_ref(&self) -> &[u8] {
        self.value.as_ref()
    }
}

impl fmt::Debug for Protocol {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        self.value.fmt(f)
    }
}

/// Untra: priority of the HEADERS frame of one request, set as a request
/// extension (`Request::extensions_mut().insert(..)`).
///
/// The dependency is built like Chromium's `net::Http2PriorityDependencies`:
/// the new stream depends on the most recently opened, still open stream of
/// the same urgency; if there is none, on the most recent of the nearest more
/// urgent level; otherwise on stream 0. Streams sent without this extension
/// use the connection-wide `headers_stream_dependency` and are not tracked.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StreamPriority {
    urgency: u8,
    weight: u8,
    exclusive: bool,
}

impl StreamPriority {
    /// `urgency`: 0 is the most urgent (RFC 9218 urgency, SPDY priority);
    /// `weight`: wire value in `[0, 255]` (weight − 1).
    pub const fn new(urgency: u8, weight: u8, exclusive: bool) -> Self {
        Self {
            urgency,
            weight,
            exclusive,
        }
    }

    /// Urgency of the request (0 is the most urgent).
    pub const fn urgency(&self) -> u8 {
        self.urgency
    }

    /// Wire weight (weight − 1).
    pub const fn weight(&self) -> u8 {
        self.weight
    }

    /// Whether the dependency is exclusive.
    pub const fn is_exclusive(&self) -> bool {
        self.exclusive
    }
}

/// Untra: changes the priority of a request after it is sent, like Chromium's
/// `SpdyStream::SetPriority` → `SpdySession::UpdateStreamPriority`. Set as a
/// request extension next to its `StreamPriority`; the caller keeps a clone.
///
/// Until the HEADERS frame of the stream is written, `set` replaces the
/// priority it is written with. After, the stream moves in the dependency
/// graph of the connection (`Http2PriorityDependencies::OnStreamUpdate`) and the PRIORITY
/// frames of the change are queued; a closed stream is not changed. A handle
/// sent with several requests in turn (redirects) follows the latest one.
#[derive(Clone, Debug, Default)]
pub struct PriorityHandle {
    link: std::sync::Arc<crate::proto::PriorityLink>,
}

impl PriorityHandle {
    /// A handle not bound to a stream yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// New priority of the request.
    pub fn set(&self, priority: StreamPriority) {
        self.link.set(priority);
    }

    pub(crate) fn link(&self) -> &crate::proto::PriorityLink {
        &self.link
    }
}
