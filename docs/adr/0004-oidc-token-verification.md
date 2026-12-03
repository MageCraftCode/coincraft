# ADR 0004 — OIDC token verification

Use the upstream `openidconnect` library for discovery, authorization code exchange and
ID token verification. CoinCraft acts as a relying party. RSA verification uses the
provider's public keys from its discovery metadata. CoinCraft keeps no RSA private key
and performs no RSA signing or decryption for OIDC.

Upstream 4.1 depends on RSA 0.9, which is covered by RUSTSEC-2023-0071. That advisory
concerns timing leakage from private-key operations. The two dependency scanners
have an exception for this specific advisory while CoinCraft uses only public-key
verification. Remove the exception when upstream ships RSA 0.10 or later. Review
the exception again before adding any RSA private-key operation.

[Upstream OIDC dependency issue](https://github.com/ramosbugs/openidconnect-rs/issues/140)
and [RustSec advisory](https://rustsec.org/advisories/RUSTSEC-2023-0071.html).
