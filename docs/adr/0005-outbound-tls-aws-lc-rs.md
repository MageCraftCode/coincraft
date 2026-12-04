# ADR 0005 — Outbound TLS on aws-lc-rs

Every outbound TLS client in the backend uses rustls with the `aws-lc-rs` crypto provider, not `ring`.
`ring` cannot do the hybrid post-quantum key exchange `X25519MLKEM768`; aws-lc-rs can, and rustls
(`prefer-post-quantum`) sends it first. Servers without it still negotiate X25519 or P-256, so nothing
that works today stops working. The point is that traffic recorded now cannot be decrypted later by a
quantum computer; certificates and signatures are unchanged (out of scope).

## Decision
- Features: `reqwest` `rustls-tls-webpki-roots-no-provider`, `lettre` `tokio1-rustls` + `aws-lc-rs` +
  `webpki-roots`, `rustls`/`tokio-rustls` `aws_lc_rs`. Root certificates stay the Mozilla set
  (`webpki-roots`); the OIDC custom CA file still works through `add_root_certificate`.
- `tls::http_client()` is the only way to build a `reqwest` client: reqwest panics without an installed
  provider, and the function installs aws-lc-rs once. `clippy.toml` forbids `reqwest::Client::new` and `::builder`
  elsewhere; a test in `tls.rs` rejects `Client::default` (clippy cannot name it). lettre uses the installed
  default provider if there is one, otherwise the aws-lc-rs one its feature selects; the IMAP client builds
  its config with aws-lc-rs explicitly.
- `deny.toml` bans the `ring` crate so a new dependency cannot bring the old provider back silently.
- Tests: the ClientHello sent by `http_client()` and by lettre carries an X25519MLKEM768 key share; the
  IMAP config lists it first.
- No crypto of our own; aws-lc-rs is the same library family Amazon and rustls ship by default.

## Consequences
- The release build compiles `aws-lc-sys` (C, needs a C compiler; the Rust builder image has one) and
  the image grows a little.
- The ClientHello is about 1.2 KB larger. A very old server or middlebox that mishandles large hellos
  may fail; after deploying, check mail send, IMAP read, FX rates and Web Push.
- aws-lc-rs also verifies P-521 signatures, which `ring` did not; roots are unchanged.
- The database connection is not covered: sqlx is built without TLS and talks plain inside the compose
  network.
