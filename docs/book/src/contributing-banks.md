# Adding a bank parser

Two routes exist for a bank CoinCraft does not know. **No code:** the [AI assistant](user-guide/assistant.md) proposes a declarative pattern from sample emails of your own mailbox (a pattern is data, never code; `backend/crates/bank_mail/src/pattern.rs`). **A built-in parser** is a code contribution, described here.

## Where things live
All in the `bank_mail` crate, `backend/crates/bank_mail`:
- `src/parse/<bank>.rs`: one module per bank with its templates (see `bac.rs`, `promerica.rs`, `davibank.rs`). `src/parse/mod.rs` lists the templates in `TEMPLATES`; a mail is routed by **sender domain and subject regex** to the first match, and a mail that matches none is `Unparsed`, never guessed. Helpers for money, dates and labelled HTML fields are in `src/parse/`.
- `tests/fixtures/<bank>/<kind>-<n>.fixture.txt` (the raw mail) with `<kind>-<n>.expected.toml` beside it: template name, kind, bank, hint (`card:1234`), amount, currency, time, merchant and a transaction key.
- `tests/<bank>.rs`: a `fixtures!` list that runs each fixture through `classify` and compares it with its `.expected.toml` (harness in `tests/common/mod.rs`).

## Tools: capture, classify, anonymize
None of these needs the database or the app running; run them from `backend/` as `cargo run -q --bin coincraft-cli -- <command>` (or `coincraft-cli` from the image). They are for **your own** mailbox only, and their output stays on your machine.
- `mail-capture --user <your-gmail-address> --since 2026-01-01 [--until DATE] [--out DIR]` reads Gmail read-only over IMAP and writes one `.eml` per mail into `DIR` (default `~/.config/coincraft/mail_captures`). The app password is typed at a no-echo prompt, or read from a mode-0600 `KEY=value` file with `--password-from FILE --key NAME`.
- `mail-census DIR` prints `count`, sender domain and subject for each capture (terminal only: subjects can contain names).
- `mail-classify DIR [--families]` runs the built-in parsers over every `.eml` and prints counts per template and outcome and the unparsed sender domains; `--families` also prints unparsed subject stems (terminal only).
- `mail-anonymize INPUT.eml... --map map.toml --out OUTDIR [--allow-residual]` turns captures into fixtures. Run it yourself, never through a third-party tool or service. The map is a TOML file that **stays private** (it names the real values):
```toml
seed = 12345                                   # makes reruns byte-identical
emails = ["<your real address>"]               # real addresses to replace
names = ["Real Holder Name"]                   # real names to replace
numbers = [["4111 2222 3333 4444", "8888 1111"]]   # [real, fake] pairs for account or card numbers
merchants = [["REAL SHOP SA", "COMERCIO DE PRUEBA"]]  # [real, fake] pairs
```
It also replaces every digit run of 5 or more digits that is not an amount, date or time, and prints, in the terminal only, how many 4-digit runs were left and the capitalised word groups it could not judge (candidate names, merchants or banks). If 4-digit runs were left it writes only `*.residual` files and exits with status 3: fix the map, or pass `--allow-residual` once you have checked by eye. Read the candidates list and the output yourself before committing.

## The fixture and its expected file
Each mail becomes two files in `backend/crates/bank_mail/tests/fixtures/<bank>/`: `<kind>-<n>.fixture.txt` (the scrubbed raw mail) and `<kind>-<n>.expected.toml`. For a mail that books a movement:
```toml
template = "bac.purchase"        # the id of the template that must match
kind = "Expense"                 # Expense | Refund | Income | CardPayment | InternalTransfer
bank = "BAC"
hint = "card:0000"               # card:<last 4> | account:<digits> | none
amount = "18500.00"
currency = "CRC"
occurred_at = "2026-11-12T15:10:00Z"   # UTC
merchant = "COMERCIO DE PRUEBA"
txn_key = "auth:900001"          # the bank's reference, used to deduplicate
# payer = "..."                  # only for incoming transfers
```
For a mail that must **not** book anything (one-time codes, advisories, rejected transfers) the file is just `ignored = "<template id>"`. Which fields exist is defined by `struct Expected` in `tests/common/mod.rs`.

## Writing the parser
A template is a row of `{ id, domain, subject regex, parse function }` added through the module's `templates()` (see how `bac.rs` does it), and the parse function returns `Outcome::Txn`, `Outcome::Ignored` (with a reason) or `Outcome::Error`. `TEMPLATES` in `src/parse/mod.rs` chains each bank's `templates()`; a mail is routed to the **first** row whose domain equals the sender domain and whose subject regex matches, so keep subject regexes specific and put more specific rows before broader ones. Add the bank's module (`mod <bank>;`), extend `TEMPLATES`, and add a `tests/<bank>.rs` with the `fixtures!` list as in `tests/bac.rs`.

## Steps
1. `mail-capture` your own bank alerts, `mail-census` and `mail-classify` them to see what is unparsed.
2. `mail-anonymize` into `tests/fixtures/<bank>/`, write each `.expected.toml`, and check by eye that no real name, address, card digit or merchant survived.
3. Add the parser and its tests, then run `cargo test -p bank_mail` from `backend/` (no database needed). Cover each mail kind you support, plus one mail that must **not** parse.
4. `just leak-check` runs on commit. Fixture sender addresses and fake numbers can trip it; add a scoped, justified line per fixture directory to `.leak-allow`, never a global one.
5. Open the pull request. What gates it: `just fmt`, `just lint` and `just test` (the last needs the dev database) are the minimum for backend changes, and the maintainer runs the full `just check` in review, see [Contributing](contributing.md). `cargo test -p bank_mail` alone is enough while you iterate.

Open an issue first with the bank and the kinds of mail you plan to cover; the project has a single maintainer, so expect review to take a while.
