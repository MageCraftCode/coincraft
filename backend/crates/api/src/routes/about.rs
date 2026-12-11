//! What the About tab shows a signed-in user: the installed version, its CHANGELOG section (embedded at
//! build time) and whether the database answers. Only an ok/failing state: no connection detail, no config.
use crate::{AppState, COMMIT, dates, error::AppError, session::AuthUser, state::fmt_local};
use axum::{Json, extract::State};
use regex::Regex;
use serde::Serialize;
use std::{sync::LazyLock, time::Duration};
use time::OffsetDateTime;
use utoipa::ToSchema;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const SECTION: &str = include_str!(concat!(env!("OUT_DIR"), "/changelog_section.md"));
/// Fixed at build time, not operator settings.
const DOCS_URL: &str = "https://github.com/MageCraftCode/coincraft/tree/main/docs/book/src";
const REPO_URL: &str = "https://github.com/MageCraftCode/coincraft";
/// Headings the app shows; "Upgrading" and "For contributors" are for operators, not this card.
const KINDS: [&str; 6] = [
    "added",
    "changed",
    "deprecated",
    "removed",
    "fixed",
    "security",
];

#[derive(Serialize, ToSchema)]
pub struct NoteGroup {
    /// `added`, `changed`, `deprecated`, `removed`, `fixed` or `security`.
    kind: String,
    /// Plain text; only `**bold**` and `` `code` `` marks remain. English.
    items: Vec<String>,
}

#[derive(Serialize, ToSchema)]
pub struct Notes {
    /// `dd/MM/yy`.
    released: String,
    groups: Vec<NoteGroup>,
}

#[derive(Serialize, ToSchema)]
pub struct AboutOut {
    version: &'static str,
    /// Build commit (`git describe` at build time, or `dev`).
    commit: &'static str,
    /// `dd/MM/yy HH:mm` in the user's timezone.
    build_date: String,
    /// `ok` or `failing`.
    database: &'static str,
    /// `dd/MM/yy HH:mm` in the user's timezone: when the database was checked.
    checked_at: String,
    docs_url: &'static str,
    repo_url: &'static str,
    /// The installed version's CHANGELOG section; none for a build without one (an unreleased version).
    notes: Option<Notes>,
}

static LINK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[([^\]]+)\]\([^)]*\)").expect("static regex"));

/// Reads the embedded `## [version] - YYYY-MM-DD` section: its Keep a Changelog groups and bullets.
fn parse_notes(section: &str) -> Option<Notes> {
    let mut lines = section.lines();
    let released = lines
        .next()?
        .rsplit_once(" - ")
        .and_then(|(_, d)| dates::parse_iso(d.trim()))
        .map(dates::fmt_dmy)?;
    let mut groups: Vec<NoteGroup> = vec![];
    let mut keep = false;
    for line in lines {
        if let Some(h) = line.strip_prefix("### ") {
            let kind = h.trim().to_lowercase();
            keep = KINDS.contains(&kind.as_str());
            if keep {
                groups.push(NoteGroup {
                    kind,
                    items: vec![],
                });
            }
        } else if let (true, Some(g)) = (keep, groups.last_mut()) {
            if let Some(item) = line.strip_prefix("- ") {
                g.items
                    .push(LINK.replace_all(item.trim(), "$1").into_owned());
            } else if line.starts_with(' ') && !line.trim().is_empty() {
                // A wrapped bullet continues on an indented line.
                if let Some(last) = g.items.last_mut() {
                    last.push(' ');
                    last.push_str(&LINK.replace_all(line.trim(), "$1"));
                }
            }
        }
    }
    groups.retain(|g| !g.items.is_empty());
    Some(Notes { released, groups })
}

#[utoipa::path(get, path = "/about", responses((status = 200, body = AboutOut)))]
pub async fn about(State(st): State<AppState>, u: AuthUser) -> Result<Json<AboutOut>, AppError> {
    let up = tokio::time::timeout(
        Duration::from_secs(3),
        sqlx::query!("SELECT 1 AS one").fetch_one(&st.pool),
    )
    .await
    .is_ok_and(|r| r.is_ok());
    let built = std::env!("COINCRAFT_BUILD_EPOCH")
        .parse()
        .ok()
        .and_then(|s| OffsetDateTime::from_unix_timestamp(s).ok())
        .map_or_else(String::new, |t| fmt_local(t, &u.timezone));
    Ok(Json(AboutOut {
        version: VERSION,
        commit: COMMIT,
        build_date: built,
        database: if up { "ok" } else { "failing" },
        checked_at: fmt_local(OffsetDateTime::now_utc(), &u.timezone),
        docs_url: DOCS_URL,
        repo_url: REPO_URL,
        notes: parse_notes(SECTION),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{call, login, make_user, state};
    use axum::http::{Method, StatusCode};
    use sqlx::PgPool;

    const PW: &str = "correct horse battery staple";

    #[test]
    fn parses_groups_links_and_skips_operator_sections() {
        let s = "## [1.2.3] - 2026-12-08\n\n### Added\n\n- One **bold** and `code`.\n- Two with [a link](docs/x.md#y)\n  wrapped.\n\n### Upgrading\n\n- Run it.\n\n### Fixed\n\n- Gone.";
        let n = parse_notes(s).unwrap();
        assert_eq!(n.released, "08/12/26");
        let g: Vec<_> = n
            .groups
            .iter()
            .map(|g| (g.kind.as_str(), g.items.len()))
            .collect();
        assert_eq!(g, [("added", 2), ("fixed", 1)]);
        assert_eq!(n.groups[0].items[0], "One **bold** and `code`.");
        assert_eq!(n.groups[0].items[1], "Two with a link wrapped.");
        assert!(parse_notes("").is_none());
    }

    #[test]
    fn the_installed_version_has_its_section() {
        // Fails when Cargo.toml is bumped before CHANGELOG [Unreleased] is renamed: ship both together.
        let n = parse_notes(SECTION).expect("CHANGELOG has a section for this crate version");
        assert!(!n.groups.is_empty());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn about_needs_a_session_and_leaks_no_connection_detail(pool: PgPool) {
        let st = state(pool);
        let app = || crate::app(st.clone(), "/nonexistent");
        assert_eq!(
            call(app(), Method::GET, "/api/about", None, None).await.0,
            StatusCode::UNAUTHORIZED
        );
        make_user(&st, "a@x.io", PW, false).await;
        let c = login(app(), "a@x.io", PW).await;
        let (s, _, b) = call(app(), Method::GET, "/api/about", Some(&c), None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(
            (b["version"].as_str(), b["database"].as_str()),
            (Some(VERSION), Some("ok"))
        );
        assert!(
            b["notes"]["groups"]
                .as_array()
                .is_some_and(|g| !g.is_empty())
        );
        let keys: Vec<_> = b.as_object().unwrap().keys().map(String::as_str).collect();
        let mut want = [
            "version",
            "commit",
            "build_date",
            "database",
            "checked_at",
            "docs_url",
            "repo_url",
            "notes",
        ];
        want.sort_unstable();
        let mut keys = keys;
        keys.sort_unstable();
        assert_eq!(keys, want);
        // The CHANGELOG text legitimately says PostgreSQL: scan the fields that carry server state.
        let mut state = b.clone();
        state.as_object_mut().unwrap().remove("notes");
        let text = state.to_string().to_lowercase();
        for secret in [
            "postgres",
            "password",
            "secret",
            "localhost",
            "127.0.0.1",
            "5433",
            "database_url",
        ] {
            assert!(!text.contains(secret), "{secret} in {text}");
        }
    }
}
