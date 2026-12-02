# Releases

Versions are date-based: `YYYY.MM.PATCH`, tagged `vYYYY.MM.PATCH` (`v2026.12.0`). `main` always holds the current release. The reasoning is in [ADR 0003](https://github.com/MageCraftCode/coincraft/blob/main/docs/adr/0003-release-branches.md).

## Cycle

1. One release branch is open at a time: `release/YYYY.MM` (`release/2026.12`). If a second release ships in the same month, it is `release/YYYY.MM.1` and is opened only after the first is in `main`.
2. Feature and fix branches (`feat/`, `fix/`, `docs/`, `chore/`) start from the open release and open their pull request against it. If no release is open and it is not a hotfix, branch from `main`.
3. Every PR adds a line under `[Unreleased]` in `CHANGELOG.md`. A PR that adds a migration says so in its title and in the changelog's *Upgrading* note.
4. Nobody commits or pushes directly to `main` or `release/*`. Merges are merge commits; never rebase or force-push.
5. `just check` is green before every push.

## Closing a release

1. Run the full `just check` on the release tip.
2. Rename `[Unreleased]` in `CHANGELOG.md` to `[YYYY.MM.PATCH] - date` and leave a new empty `[Unreleased]` above it.
3. Make the version in the backend crates, `Cargo.lock` and `frontend/package.json` match the changelog heading.
4. Merge `main` into the release (picks up any hotfix) and re-run `just check` if that changed anything.
5. Open the release PR against `main` and merge it with a merge commit.
6. Tag the merge commit on `main`: `git tag -a vYYYY.MM.PATCH`, and push the tag.
7. Deploy from that tag (see [Install](install.md), *Upgrades*): production deploys only from a `v*` tag on `main`.

## Hotfix

1. Branch `hotfix/<name>` from `main`; PR to `main`; merge commit.
2. Tag the next patch (`v2026.12.1`), add its changelog section, deploy from the tag.
3. Merge `main` into the open release the same day, so the fix is not lost.

## Reverting

- A bad change in an open release: revert its merge commit in a new PR into that release (`git revert -m 1 <merge>`).
- A bad release already deployed: follow [Install, rollback](install.md) (previous image plus the pre-upgrade backup). The code fix goes out as a hotfix; do not move or delete a published tag.

## Staging (planned)

A staging stack to test the release tip before it reaches `main` is planned, not built yet. It will never send mail, Telegram or push, and never touch the bank mailbox.
