# Test data: cryptography vectors

| Files | Source | Version | License |
|---|---|---|---|
| `gcm.rs` | Selection of NIST CAVP vectors (`gcmDecrypt`/`gcmEncryptExtIV`) from BoringSSL `crypto/cipher/test/nist_cavp` (file header) | BoringSSL revision at generation time: unknown (currently pinned: `5b83e5d1abf0`) | terms for the vectors: unknown; they were copied from the BoringSSL tree ([`LICENSE-BoringSSL`](../../../../third_party/btls-sys/LICENSE-BoringSSL)) |
| `wycheproof.rs` | Generated from BoringSSL `third_party/wycheproof_testvectors` (file header) | unknown | Apache-2.0 (file header; [`LICENSE-Wycheproof`](LICENSE-Wycheproof)) |

The generator scripts are not in the tree.
