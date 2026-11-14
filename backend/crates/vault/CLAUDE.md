# vault — envelope encryption (ADR 0001)
- No custom primitives: XChaCha20-Poly1305 from RustCrypto only; randomness from getrandom only.
- Never log, Debug-print or return key material or plaintext. Plaintext lives in `Zeroizing`.
- Any change to AAD layout, algorithms or key file format needs a new ADR and a migration path
  for existing rows.
- Pure crate: no IO, no DB. Callers own storage.
