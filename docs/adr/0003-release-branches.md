# ADR 0003 — Release branches and date-based versions

- Status: accepted
- Docs: `docs/book/src/releases.md`, root `CLAUDE.md`

## Context
Every merged PR went straight to `main`, and production was deployed from whatever `main` held. A change
could reach `main` before a batch of related work was finished or tested together, and there was no named
version for users to pin or report. Versions were `0.0.x` placeholders.

## Decision
- `main` is the current release, tagged `vYYYY.MM.PATCH` (`v2026.12.0`). The scheme is date-based.
- Work goes into one open `release/YYYY.MM[.PATCH]` branch. Feature and fix branches start from it and PR back
  into it. Hotfixes start from `main`, get a patch tag, and `main` is then merged into the open release.
- No direct commits or pushes to `main` or `release/*`. Merge commits only, no rebase or force-push.
- `just check` before each push and on the release tip before it merges to `main`. Production deploys only
  from a `v*` tag on `main`.

## Alternatives rejected
- **PR straight to `main` (status quo):** no place to test a batch together, and `main` is not always
  deployable as one coherent version.
- **Commits straight to the release branch:** loses per-change review and CI, and makes a single change hard to
  revert.
- **SemVer `0.MINOR` numbering:** the app has no public API contract to version; the number would carry no
  meaning, while a date tells a user how old their install is.

## Consequences
- One extra merge per release (release to `main`), plus `main` merged back after a hotfix.
- Only one release is open at a time, so work waits for the next release if one is closing.
- Staging for the release tip is planned, not built yet.
