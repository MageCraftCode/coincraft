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
}

fn git(args: &[&str]) -> Option<String> {
    let o = std::process::Command::new("git").args(args).output().ok()?;
    o.status
        .success()
        .then(|| String::from_utf8_lossy(&o.stdout).trim().to_owned())
}
