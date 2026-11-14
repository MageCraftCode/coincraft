# bank_mail — read-only mail reader
- Read-only IMAP by construction: only LOGIN, EXAMINE, UID SEARCH X-GM-RAW, UID FETCH (BODY.PEEK[] / FLAGS /
  X-GM-LABELS / X-GM-MSGID / INTERNALDATE), LOGOUT exist in code. `no_forbidden_command_strings` greps the
  source; never add another command, never write a non-PEEK body fetch.
- TLS on 993 only, webpki-roots, no plaintext fallback. Passwords are `SecretString`; errors never echo them.
- Never log or print bodies, addresses, subjects or passwords: counts and ids only.
- Fixtures are raw IMAP transport bytes, never a mail client's rendering.
- Parsers declare their money format per template; no catch-all: unknown bank mail is stored unparsed.
- Captures hold real financial data: never inside the repo.
- `mail-anonymize` prints real names as review candidates: it runs only on the user's machine and its output is reviewed by a person before commit. `*.residual` outputs are git-ignored; never rename them to commit.
- Anonymized output is `<stem>.fixture.txt` (`*.eml` is leak-check-forbidden); parser fixtures live as `*.fixture.txt`, raw captures stay `<msgid>.eml` outside the repo.
- `mail-capture` refuses `--out` inside the repo it runs from and a missing/empty HOME; a failed run still reports flags (exit 2 if unverified, changed, vanished or stopped early).
- Unattended `mail-capture` reads the password from a 0600 `KEY=value` file owned by the user (`--password-from`/`--key`); never an argument or env var.
- `ParsedTxn.hint` says what its digits are: `Hint::Card(last4)` (purchases, card-paid services, card payments applied to a card), `Hint::Account(tail)` (SINPE/transfers; for a card payment by funds request the SOURCE account), `Hint::None` (the mail names no account). Account mapping goes by variant, never by guessing from the digits.
- Fixtures marked synthetic (see the fixture dir README) are hand-edited; never swap a real corpus pair in for them.
