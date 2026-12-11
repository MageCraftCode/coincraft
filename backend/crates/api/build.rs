// sqlx::migrate!/#[sqlx::test] embed the migrations at compile time: rebuild when one is added.
fn main() {
    println!("cargo:rerun-if-changed=../../migrations");
    // Docker builds have no .git (.dockerignore): deploy/Dockerfile passes COINCRAFT_COMMIT.
    println!("cargo:rerun-if-env-changed=COINCRAFT_COMMIT");
    // Local builds: rebuild when HEAD or the checked-out branch moves (not for a dirty tree).
    for r in ["HEAD", "HEAD-ref"] {
        let arg = if r == "HEAD" {
            "HEAD".to_owned()
        } else {
            git(&["symbolic-ref", "-q", "HEAD"]).unwrap_or_default()
        };
        if let Some(p) = (!arg.is_empty())
            .then(|| git(&["rev-parse", "--git-path", &arg]))
            .flatten()
        {
            println!("cargo:rerun-if-changed={p}");
        }
    }
    let commit = std::env::var("COINCRAFT_COMMIT")
        .ok()
        .filter(|c| !c.is_empty())
        .or_else(|| {
            let o = std::process::Command::new("git")
                .args(["describe", "--always", "--dirty"])
                .output()
                .ok()?;
            o.status
                .success()
                .then(|| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        })
        .filter(|c| !c.is_empty())
        .unwrap_or_else(|| "dev".into());
    println!("cargo:rustc-env=COINCRAFT_COMMIT={commit}");
    embed_changelog();
}

/// Writes the installed version's CHANGELOG section (header line included) to `$OUT_DIR/changelog_section.md`,
/// empty when there is none (an unreleased build). Docker copies CHANGELOG.md next to `backend/`.
fn embed_changelog() {
    const FILE: &str = "../../../CHANGELOG.md";
    println!("cargo:rerun-if-changed={FILE}");
    println!("cargo:rerun-if-env-changed=SOURCE_DATE_EPOCH");
    let text = std::fs::read_to_string(FILE).unwrap_or_default();
    let head = format!(
        "## [{}]",
        std::env::var("CARGO_PKG_VERSION").unwrap_or_default()
    );
    let section: Vec<&str> = text
        .lines()
        .skip_while(|l| !l.starts_with(&head))
        .enumerate()
        .take_while(|(i, l)| *i == 0 || !l.starts_with("## ["))
        .map(|(_, l)| l)
        .collect();
    let out = std::path::Path::new(&std::env::var("OUT_DIR").unwrap_or_default())
        .join("changelog_section.md");
    std::fs::write(out, section.join("\n")).expect("write changelog section");
    let built = std::env::var("SOURCE_DATE_EPOCH")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .ok()
                .map(|d| d.as_secs())
        })
        .unwrap_or(0);
    println!("cargo:rustc-env=COINCRAFT_BUILD_EPOCH={built}");
}

fn git(args: &[&str]) -> Option<String> {
    let o = std::process::Command::new("git").args(args).output().ok()?;
    o.status
        .success()
        .then(|| String::from_utf8_lossy(&o.stdout).trim().to_owned())
}
