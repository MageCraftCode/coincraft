# ADR 0002 — Web Push without `web-push-native`

- Status: accepted (M6b, Task 5)
- Code: `backend/crates/api/src/notify/push.rs`

## Context
Web Push needs message encryption (RFC 8291) and VAPID authentication (RFC 8292). The usual
crate, `web-push-native` 0.5, pulls `jwt-simple` → `superboring` → `rsa` 0.9 and
`crypto-bigint` 0.5. `cargo audit` flags both: RUSTSEC-2023-0071 (Marvin timing attack on
`rsa`, no fixed version) and RUSTSEC-2026-0387 (`crypto-bigint` < 0.7.6). VAPID only needs
ES256, so `rsa` would be dead weight with a known advisory, and the repo rule is to ignore no
advisory.

## Decision
Do not depend on `web-push-native`. Compose the two RFCs in about 100 lines from audited
RustCrypto crates: `p256` 0.14 (`ecdh`, `ecdsa`), `aes-gcm` 0.11, `hkdf` 0.13, `sha2` 0.11
(already in the tree through `hkdf`), `getrandom` for salt and keys, and the existing `base64`.
`cargo deny` and `cargo audit` stay clean with no ignores.

### Composed here (no primitive is written by us)
- RFC 8291 / RFC 8188 `aes128gcm`, one record (`rs` 4096):
  `ecdh = ECDH(as_private, ua_public)`;
  `ikm = HKDF(salt = auth_secret, ikm = ecdh, info = "WebPush: info\0" ‖ ua_public ‖ as_public, 32)`;
  `cek = HKDF(salt, ikm, "Content-Encoding: aes128gcm\0", 16)`;
  `nonce = HKDF(salt, ikm, "Content-Encoding: nonce\0", 12)`;
  body = `salt ‖ rs ‖ 65 ‖ as_public ‖ AES-128-GCM(cek, nonce, plaintext ‖ 0x02)`.
  A fresh ephemeral key and a random 16-byte salt per request. Payloads that do not fit one
  record are refused.
- RFC 8292 VAPID: ES256 JWT `{aud: endpoint origin, exp: now + 12 h, sub}` signed with the
  instance key, sent as `Authorization: vapid t=<jwt>, k=<public key b64url>`. `sub` is
  `PUBLIC_URL` when https, else `mailto:coincraft@localhost` .
- The instance key is a random P-256 scalar stored through `vault` (`vapid_private`,
  `owner_id` NULL), created once under `pg_advisory_xact_lock`.

### From libraries
P-256 ECDH and ECDSA, HKDF-SHA256, AES-128-GCM, SHA-256, the CSPRNG.

## Verification
- `rfc8291_appendix_a_vector`: the RFC's fixed salt, keys, auth secret and plaintext give
  exactly the RFC's 86-octet header and ciphertext.
- `push_payload_decrypts`: a test-only receiver (the RFC's decrypt side) opens what a stub push
  service received, over a real HTTP request.
- `vapid_jwt_verifies`: signature verifies with the published key, `exp` within 24 h,
  `aud` equals the endpoint origin.

## Consequences
- Push endpoints are limited to 500 characters (shared `url_ok`); real endpoints are about 200.
- We own the glue, so any change to it must keep the Appendix A test green.
- Push endpoints go through the same SSRF guard as FX fetches (`fx::pinned_client`).
- SMTP uses `lettre` (rustls + aws-lc-rs, see ADR 0005); its `quoted_printable` dependency is 0BSD, added to the
  license allow list in `backend/deny.toml`.
