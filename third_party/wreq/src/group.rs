//! # Request Grouping Mechanism
//!
//! This module provides the [`Group`] structure, which defines the logical boundaries
//! for categorizing and segregating outbound requests.
//!
//! ## Concept
//! A `Group` acts as a multi-dimensional identity for a request. In complex networking
//! stack environments, two requests targeting the same destination may belong to
//! distinct logical groups due to different metadata, security contexts, or
//! routing requirements.
//!
//! ## Logical Segregation
//! By assigning requests to different groups, the system ensures:
//! 1. **Contextual Isolation**: Requests are processed and dispatched within their defined logical
//!    partitions.
//! 2. **Deterministic Identity**: The internal `BTreeMap` ensures that the identity of a group is
//!    stable and invariant to the order in which grouping criteria are applied.
//! 3. **Resource Affinity**: Resource management (such as connection pooling) respects these
//!    boundaries, ensuring that resources are never leaked across different request groups.

use std::collections::BTreeMap;

use http::{Uri, Version};
use name::GroupId;

use crate::{conn::net::SocketBindOptions, proxy::Matcher};

macro_rules! impl_group_variants {
    ($($name:ident $(($ty:ty))?,)*) => {
        #[derive(Debug, Clone, Copy, Hash, PartialEq, Eq, PartialOrd, Ord)]
        enum GroupKey {
            $($name,)*
        }

        #[derive(Debug, Clone, Hash, PartialEq, Eq)]
        enum GroupVariant {
            $($name $(($ty))?,)*
        }
    }
}

impl_group_variants! {
    Request(Group),
    Emulate(Group),
    Named(GroupId),
    Uri(Uri),
    Version(Version),
    Proxy(Matcher),
    SocketBind(Option<SocketBindOptions>),
    PrivacyMode(PrivacyMode),
    NetworkAnonymizationKey(NetworkAnonymizationKey),
    ProxySession,
    Http11Required,
}

/// Chrome `net::PrivacyMode` of a request (net/base/privacy_mode.h): part of
/// `ClientSocketPool::GroupId` (client_socket_pool.cc:92-104, prefixes `pm/`,
/// `pmwocc/`), `SpdySessionKey` and `SSLClientSessionCache::Key`.
/// `PRIVACY_MODE_DISABLED` is the absence of the criterion.
#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq)]
enum PrivacyMode {
    /// `PRIVACY_MODE_ENABLED`: no credentials, client certificates allowed.
    Enabled,
    /// `PRIVACY_MODE_ENABLED_WITHOUT_CLIENT_CERTS`.
    EnabledWithoutClientCerts,
}

/// Chrome `net::NetworkAnonymizationKey` (network_anonymization_key.cc:89-108):
/// the top-level site and whether the frame's site differs from it.
#[derive(Debug, Clone, Hash, PartialEq, Eq)]
struct NetworkAnonymizationKey {
    top_frame_site: TopFrameSite,
    is_cross_site: bool,
}

/// `SchemefulSite` of the top-level frame.
#[derive(Debug, Clone, Hash, PartialEq, Eq)]
enum TopFrameSite {
    /// Serialized site (`https://example.com`).
    Site(Box<str>),
    /// Opaque site, told apart by its identity.
    Opaque(u64),
}

/// A logical identifier for request grouping.
///
/// `Group` encapsulates the criteria that define a request's execution context.
/// Requests with non-identical `Group` states are treated as belonging to
/// different logical partitions, preventing unintended interaction or
/// resource sharing between them.
#[derive(Debug, Default, Clone, Hash, PartialEq, Eq)]
pub struct Group(BTreeMap<GroupKey, GroupVariant>);

impl Group {
    /// Creates a new [`Group`] with a custom string or numeric identifier.
    #[inline]
    pub fn new<N: Into<GroupId>>(name: N) -> Self {
        Group(BTreeMap::from([(
            GroupKey::Named,
            GroupVariant::Named(name.into()),
        )]))
    }

    /// Groups the request by a specific target [`Uri`].
    #[inline]
    pub(crate) fn uri(&mut self, uri: Uri) -> &mut Self {
        self.extend(GroupKey::Uri, GroupVariant::Uri(uri))
    }

    /// Groups the request by its required HTTP [`Version`].
    #[inline]
    pub(crate) fn version(&mut self, version: Option<Version>) -> &mut Self {
        self.extend(GroupKey::Version, version.map(GroupVariant::Version))
    }

    /// Groups the request based on its proxy [`Matcher`] criteria.
    #[inline]
    pub(crate) fn proxy(&mut self, proxy: Option<Matcher>) -> &mut Self {
        self.extend(GroupKey::Proxy, proxy.map(GroupVariant::Proxy))
    }

    /// Groups the request by its resolved socket bind options.
    #[inline]
    pub(crate) fn socket_bind(&mut self, opts: Option<SocketBindOptions>) -> &mut Self {
        self.extend(GroupKey::SocketBind, GroupVariant::SocketBind(opts))
    }

    /// Groups the request by Chrome privacy mode (`URLRequestHttpJob::DeterminePrivacyMode`):
    /// a request without credentials gets its own connections, HTTP/2 sessions
    /// and TLS sessions. `send_client_certs` — `PRIVACY_MODE_ENABLED`,
    /// otherwise `PRIVACY_MODE_ENABLED_WITHOUT_CLIENT_CERTS`.
    #[inline]
    pub fn privacy_mode_enabled(&mut self, send_client_certs: bool) -> &mut Self {
        let mode = if send_client_certs {
            PrivacyMode::Enabled
        } else {
            PrivacyMode::EnabledWithoutClientCerts
        };
        self.extend(GroupKey::PrivacyMode, GroupVariant::PrivacyMode(mode))
    }

    /// Groups the request by its `NetworkAnonymizationKey`: the serialized
    /// schemeful site of the top-level frame and whether the requesting
    /// frame's site differs from it (`CreateFromFrameSite`).
    #[inline]
    pub fn network_anonymization_key(&mut self, top_frame_site: &str, is_cross_site: bool) -> &mut Self {
        self.nak(TopFrameSite::Site(top_frame_site.into()), is_cross_site)
    }

    /// [`Group::network_anonymization_key`] with an opaque top-level site,
    /// `id` — its identity (one per opaque origin).
    #[inline]
    pub fn network_anonymization_key_opaque(&mut self, id: u64, is_cross_site: bool) -> &mut Self {
        self.nak(TopFrameSite::Opaque(id), is_cross_site)
    }

    #[inline]
    fn nak(&mut self, top_frame_site: TopFrameSite, is_cross_site: bool) -> &mut Self {
        let key = NetworkAnonymizationKey {
            top_frame_site,
            is_cross_site,
        };
        self.extend(
            GroupKey::NetworkAnonymizationKey,
            GroupVariant::NetworkAnonymizationKey(key),
        )
    }

    /// The group of the connection to the HTTPS proxy itself: the
    /// `NetworkAnonymizationKey` of the request, no privacy mode and
    /// `SessionUsage::kProxy` (connect_job_params_factory.cc:165-203).
    pub(crate) fn for_proxy(&self) -> Group {
        let nak = self.find(GroupKey::NetworkAnonymizationKey).cloned();
        let mut group = Group::default();
        group
            .extend(GroupKey::ProxySession, GroupVariant::ProxySession)
            .extend(GroupKey::NetworkAnonymizationKey, nak);
        group
    }

    /// The group without the privacy mode; `None` — it has none.
    pub(crate) fn without_privacy_mode(&self) -> Option<Group> {
        self.without(GroupKey::PrivacyMode)
    }

    /// The group of the connections to a server that requires HTTP/1.1
    /// (`HttpServerProperties::RequiresHTTP11`): never its HTTP/2 session.
    pub(crate) fn http_11_required(&self) -> Group {
        let mut group = self.clone();
        group.extend(GroupKey::Http11Required, GroupVariant::Http11Required);
        group
    }

    /// The group without the HTTP version; `None` — it has none.
    pub(crate) fn without_version(&self) -> Option<Group> {
        self.without(GroupKey::Http11Required)
            .or_else(|| self.without(GroupKey::Version))
    }

    /// The criterion of the group or of its nested request group.
    fn find(&self, key: GroupKey) -> Option<&GroupVariant> {
        self.0.get(&key).or_else(|| match self.0.get(&GroupKey::Request) {
            Some(GroupVariant::Request(nested)) => nested.find(key),
            _ => None,
        })
    }

    fn without(&self, key: GroupKey) -> Option<Group> {
        self.find(key)?;
        let mut group = self.clone();
        group.remove(key);
        Some(group)
    }

    fn remove(&mut self, key: GroupKey) {
        self.0.remove(&key);
        if let Some(GroupVariant::Request(nested)) = self.0.get_mut(&GroupKey::Request) {
            nested.remove(key);
        }
    }

    /// Creates a nested request group.
    #[inline]
    pub(crate) fn request(&mut self, group: Group) -> &mut Self {
        self.extend(GroupKey::Request, GroupVariant::Request(group))
    }

    /// Groups the request by its emulation-layer characteristics.
    #[inline]
    pub(crate) fn emulate(&mut self, group: Group) -> &mut Self {
        self.extend(GroupKey::Emulate, GroupVariant::Emulate(group))
    }

    #[inline]
    fn extend<T: Into<Option<GroupVariant>>>(&mut self, id: GroupKey, entry: T) -> &mut Self {
        if let Some(entry) = entry.into() {
            self.0.insert(id, entry);
        }
        self
    }
}

impl From<u64> for Group {
    #[inline]
    fn from(value: u64) -> Self {
        Group::new(value)
    }
}

impl From<&'static str> for Group {
    #[inline]
    fn from(value: &'static str) -> Self {
        Group::new(value)
    }
}

impl From<String> for Group {
    #[inline]
    fn from(value: String) -> Self {
        Group::new(value)
    }
}

impl From<Box<str>> for Group {
    #[inline]
    fn from(value: Box<str>) -> Self {
        Group::new(value)
    }
}

mod name {

    /// A group identifier that can be a string or a numeric tag.
    #[derive(Debug, Clone, PartialEq, Eq, Hash)]
    pub enum GroupId {
        Borrowed(&'static str),
        Owned(Box<str>),
        Number(u64),
    }

    impl From<&'static str> for GroupId {
        #[inline]
        fn from(value: &'static str) -> Self {
            Self::Borrowed(value)
        }
    }

    impl From<String> for GroupId {
        #[inline]
        fn from(value: String) -> Self {
            Self::Owned(value.into_boxed_str())
        }
    }

    impl From<Box<str>> for GroupId {
        #[inline]
        fn from(value: Box<str>) -> Self {
            Self::Owned(value)
        }
    }

    impl From<u64> for GroupId {
        #[inline]
        fn from(value: u64) -> Self {
            Self::Number(value)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::hash::{DefaultHasher, Hash, Hasher};

    use super::*;

    #[test]
    fn test_group_identity_invariance() {
        let mut g1 = Group::default();
        g1.extend(GroupKey::Named, GroupVariant::Named("worker".into()));
        g1.extend(GroupKey::Version, GroupVariant::Version(Version::HTTP_2));

        let mut g2 = Group::default();
        g2.extend(GroupKey::Version, GroupVariant::Version(Version::HTTP_2));
        g2.extend(GroupKey::Named, GroupVariant::Named("worker".into()));

        let mut h1 = DefaultHasher::new();
        g1.hash(&mut h1);

        let mut h2 = DefaultHasher::new();
        g2.hash(&mut h2);

        assert_eq!(
            h1.finish(),
            h2.finish(),
            "Request groups must maintain identical hashes regardless of criteria insertion order"
        );
    }

    fn request(privacy: bool, top: &str) -> Group {
        let mut inner = Group::default();
        if privacy {
            inner.privacy_mode_enabled(true);
        }
        inner.network_anonymization_key(top, false);
        let mut outer = Group::default();
        outer.version(Some(Version::HTTP_11)).request(inner);
        outer
    }

    #[test]
    fn chrome_criteria_split_groups() {
        let (a, b) = ("https://a.test", "https://b.test");
        assert_ne!(request(false, a), request(true, a));
        assert_ne!(request(false, a), request(false, b));
        assert_eq!(request(true, a).without_privacy_mode(), Some(request(false, a)));
        assert_eq!(request(false, a).without_privacy_mode(), None);
        assert_ne!(request(true, a).without_version(), Some(request(true, a)));
        // The proxy session: by the top-level site, not by the privacy mode.
        assert_eq!(request(true, a).for_proxy(), request(false, a).for_proxy());
        assert_ne!(request(false, a).for_proxy(), request(false, b).for_proxy());
    }
}
