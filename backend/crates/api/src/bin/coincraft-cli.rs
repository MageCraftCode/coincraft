use clap::{Parser, Subcommand};
use coincraft::{AppState, cli, error::AppError};
use std::io::{IsTerminal, Read};
use time::{Date, Duration};

fn date_arg(s: &str) -> Result<Date, String> {
    coincraft::dates::parse_iso(s).ok_or_else(|| format!("`{s}` is not a YYYY-MM-DD date"))
}

#[derive(Parser)]
#[command(name = "coincraft-cli", about = "CoinCraft administration")]
struct Args {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Create an admin. Pipe the password on stdin (first line) from a variable or a file,
    /// so it never shows on screen; a terminal on stdin is refused.
    CreateAdmin {
        #[arg(long)]
        email: String,
        /// Succeed without changes when the email already exists.
        #[arg(long)]
        if_missing: bool,
    },
    /// Set a new password for a user (a locked-out admin, say) and revoke all their sessions and
    /// API tokens; TOTP stays. Pipe the password on stdin (first line); a terminal is refused.
    ResetPassword {
        #[arg(long)]
        email: String,
    },
    /// Turn off two-factor for a user who lost the authenticator and the recovery codes (works
    /// without the KEK): deletes the seed and recovery codes, revokes sessions and API tokens, and
    /// notifies the user. Asks you to type the email again to confirm.
    DisableTotp { email: String },
    /// Allow a deleted OIDC identity to link again. Pipe the exact subject on stdin without a newline.
    ClearDeletedOidcIdentity {
        #[arg(long)]
        issuer: String,
    },
    /// Re-wrap every stored credential with the newest KEK version.
    RotateKek,
    /// Fetch FX rates now from the configured source (same as the hourly job).
    FxFetch {
        /// Also write the raw response bodies here (rates only; no token, no headers).
        #[arg(long)]
        record: Option<std::path::PathBuf>,
    },
    /// Backfill FX rates from FROM (YYYY-MM-DD, at most 400 days back) to today, in 31-day chunks;
    /// manual rows are kept.
    FxBackfill {
        #[arg(value_parser = date_arg)]
        from: Date,
    },
    /// Look up BCCR indicator codes (name, last date and value) with the stored token; never prints it.
    FxProbe {
        #[arg(required = true, num_args = 1..=200)]
        codes: Vec<String>,
    },
    /// GET a window from the import source and write ANONYMIZED fixtures to `--out`.
    ImportRecord {
        #[arg(long)]
        email: String,
        #[arg(long, value_parser = date_arg)]
        from: Date,
        #[arg(long, value_parser = date_arg)]
        to: Date,
        #[arg(long)]
        out: std::path::PathBuf,
    },
    /// GET everything from the import source and print counts only.
    ImportCensus {
        #[arg(long)]
        email: String,
    },
    /// Run the full import in the foreground; prints status, error and counts only.
    Import {
        #[arg(long)]
        email: String,
        /// Merge a source category into another: FROM=INTO (source ids). Repeatable.
        #[arg(long = "merge", value_parser = parse_merge)]
        merges: Vec<coincraft::importer::run::Merge>,
    },
    /// Read-only capture of bank mail from Gmail into `--out` (default ~/.config/coincraft/mail_captures).
    /// The app password is typed at a no-echo prompt, or (unattended) read from a 0600 `KEY=value` file you own
    /// with `--password-from <PATH> --key <NAME>`; prints counts and flag differences only.
    MailCapture {
        #[arg(long)]
        user: String,
        #[arg(long, value_parser = date_arg)]
        since: Date,
        #[arg(long, value_parser = date_arg)]
        until: Option<Date>,
        #[arg(long, default_value = "imap.gmail.com")]
        host: String,
        #[arg(long)]
        out: Option<std::path::PathBuf>,
        /// Env-style file holding the app password (mode 0600, owned by you); needs --key.
        #[arg(long, requires = "key")]
        password_from: Option<std::path::PathBuf>,
        /// Name of the line in --password-from to use.
        #[arg(long, requires = "password_from")]
        key: Option<String>,
    },
    /// Print `count<TAB>domain<TAB>subject` for a capture directory (local terminal only).
    MailCensus { dir: std::path::PathBuf },
    /// Run the parsers over every `*.eml` in a capture directory; prints counts per template/outcome and per unparsed domain.
    /// `--families` also prints unparsed subject stems, which may contain names or merchants: local terminal only.
    MailClassify {
        dir: std::path::PathBuf,
        #[arg(long)]
        families: bool,
    },
    /// Run it yourself, not through a third-party tool (candidates print real names). Anonymize raw .eml captures into `--out` using a TOML map (`seed`, emails, names, numbers, merchants).
    /// The seed lives in the map so reruns are byte-identical. Prints per-file residual counts and
    /// review candidates (terminal only); when 4-digit runs were left it writes only `*.residual` files and exits 3.
    MailAnonymize {
        inputs: Vec<std::path::PathBuf>,
        #[arg(long)]
        map: std::path::PathBuf,
        #[arg(long)]
        out: std::path::PathBuf,
        /// Write normal output even when digit runs were left (default: only `*.residual` files).
        #[arg(long)]
        allow_residual: bool,
    },
    /// Print the OpenAPI spec (JSON) of the HTTP API; needs no database or secrets.
    Openapi,
    /// Run all migrations as the DB owner, then set the app role's password from its secret file.
    Migrate,
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(coincraft::log_filter())
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .init();
    if let Err(e) = run(Args::parse()).await {
        eprintln!("coincraft-cli: {e}");
        std::process::exit(1);
    }
}

async fn run(args: Args) -> Result<(), Box<dyn std::error::Error>> {
    if matches!(args.cmd, Cmd::Openapi) {
        println!("{}", coincraft::openapi().to_pretty_json()?);
        return Ok(());
    }
    match &args.cmd {
        Cmd::MailCapture {
            user,
            since,
            until,
            host,
            out,
            password_from,
            key,
        } => {
            if password_from.is_none() && !std::io::stdin().is_terminal() {
                return Err(
                    "stdin is not a terminal: the app password is typed at a prompt".into(),
                );
            }
            let out = match out {
                Some(o) => o.clone(),
                None => bank_mail::capture::default_out(std::env::var_os("HOME"))?,
            };
            bank_mail::capture::refuse_in_repo(&out, &std::env::current_dir()?)?;
            let pw = match (password_from, key) {
                (Some(path), Some(key)) => bank_mail::secret_file::read_password(path, key)?,
                _ => secrecy::SecretString::from(rpassword::prompt_password("App password: ")?),
            };
            let mut s = bank_mail::connect_tls(host).await?;
            s.login(user, &pw).await?;
            let q = bank_mail::senders::search_query(*since, *until);
            let rep = bank_mail::capture(&mut s, &q, &out).await?;
            // report first: a dropped connection at logout must not hide flag diffs
            let code = report(&rep);
            if let Err(e) = s.logout().await {
                eprintln!("coincraft-cli: logout failed: {e}");
            }
            if code != 0 {
                std::process::exit(code);
            }
            return Ok(());
        }
        Cmd::MailCensus { dir } => {
            for (dom, subj, n) in bank_mail::census::census(dir)? {
                println!("{n}\t{dom}\t{subj}");
            }
            return Ok(());
        }
        Cmd::MailClassify { dir, families } => {
            print!("{}", bank_mail::parse::coverage(dir)?.render(*families));
            return Ok(());
        }
        Cmd::MailAnonymize {
            inputs,
            map,
            out,
            allow_residual,
        } => {
            let text = std::fs::read_to_string(map)
                .map_err(|e| format!("cannot read map {}: {e}", map.display()))?;
            // the toml error would quote the offending line, i.e. real values
            let map: bank_mail::anonymize::Map =
                toml::from_str(&text).map_err(|_| "map is not valid TOML or lacks `seed`")?;
            let b = bank_mail::anonymize::anonymize_files(inputs, &map, out, *allow_residual)?;
            for (name, r) in &b.files {
                println!(
                    "{name}: {} digit runs left, {} review candidates",
                    r.digit_runs,
                    r.candidates.len()
                );
                for c in &r.candidates {
                    println!("  candidate: {c}");
                }
            }
            if b.leftover > 0 && !allow_residual {
                eprintln!(
                    "coincraft-cli: {} unreviewed digit runs left; wrote only *.residual files",
                    b.leftover
                );
                std::process::exit(3);
            }
            return Ok(());
        }
        _ => {}
    }
    if matches!(args.cmd, Cmd::Migrate) {
        let var = |k: &str, d: &str| std::env::var(k).unwrap_or_else(|_| d.into());
        let url = std::env::var("DATABASE_URL").map_err(|_| "DATABASE_URL not set")?;
        cli::migrate(
            &url,
            &var("COINCRAFT_DB_OWNER_USER", "coincraft_owner"),
            var(
                "COINCRAFT_DB_OWNER_PASSWORD_FILE",
                "/run/secrets/coincraft_db_owner_password",
            )
            .as_ref(),
            var(
                "COINCRAFT_DB_APP_PASSWORD_FILE",
                "/run/secrets/coincraft_db_app_password",
            )
            .as_ref(),
        )
        .await?;
        println!("migrated");
        return Ok(());
    }
    if matches!(
        args.cmd,
        Cmd::CreateAdmin { .. } | Cmd::ResetPassword { .. }
    ) && std::io::stdin().is_terminal()
    {
        return Err("stdin is a terminal: pipe the password on stdin".into());
    }
    // The only command that works with a lost KEK: it never decrypts, so it must not need the file.
    let st = if matches!(args.cmd, Cmd::DisableTotp { .. }) {
        coincraft::app_pool_from_env().and_then(AppState::from_env_without_kek)?
    } else {
        coincraft::app_pool_from_env().and_then(AppState::from_env)?
    };
    coincraft::check_app_role(&st.pool).await?;
    match args.cmd {
        Cmd::CreateAdmin { email, if_missing } => {
            let mut pw = zeroize::Zeroizing::new(String::new());
            std::io::stdin().read_line(&mut pw)?;
            let pw = pw.trim_end_matches(['\r', '\n']);
            match cli::create_admin(&st, &email, pw, if_missing).await {
                Ok(cli::CreateAdmin::Created(id)) => println!("admin created: {id}"),
                Ok(cli::CreateAdmin::Exists) => println!("admin exists"),
                Err(AppError::Conflict("email_taken")) => return Err("email already exists".into()),
                Err(AppError::Conflict("user_not_admin")) => {
                    return Err("user exists but is not admin".into());
                }
                Err(AppError::Validation(code)) => return Err(code.into()),
                Err(e) => return Err(format!("{e:?}").into()),
            }
        }
        Cmd::ResetPassword { email } => {
            let mut pw = zeroize::Zeroizing::new(String::new());
            std::io::stdin().read_line(&mut pw)?;
            let pw = pw.trim_end_matches(['\r', '\n']);
            match cli::reset_password(&st, &email, pw).await {
                Ok(id) => println!("password reset: {id}"),
                Err(AppError::NotFound) => return Err("no user with that email".into()),
                Err(AppError::Validation(code)) => return Err(code.into()),
                Err(e) => return Err(format!("{e:?}").into()),
            }
        }
        Cmd::DisableTotp { email } => {
            eprintln!("Type the email to confirm: ");
            let mut typed = String::new();
            std::io::stdin().read_line(&mut typed)?;
            match cli::disable_totp(&st, &email, &typed).await {
                Ok(cli::DisableTotp::Disabled(id)) => println!("two-factor disabled: {id}"),
                Ok(cli::DisableTotp::NotEnabled(id)) => {
                    println!("two-factor was not enabled: {id}; nothing changed");
                }
                Err(AppError::NotFound) => {
                    return Err("no such user, or the confirmation did not match".into());
                }
                Err(AppError::Validation(code)) => return Err(code.into()),
                Err(e) => return Err(format!("{e:?}").into()),
            }
        }
        Cmd::ClearDeletedOidcIdentity { issuer } => {
            if std::io::stdin().is_terminal() {
                return Err("stdin is a terminal: pipe the exact provider subject on stdin".into());
            }
            let mut subject = String::new();
            std::io::stdin().take(256).read_to_string(&mut subject)?;
            match cli::clear_deleted_oidc_identity(&st, &issuer, &subject).await {
                Ok(true) => println!("retained OIDC identity cleared"),
                Ok(false) => println!("no matching retained OIDC identity"),
                Err(AppError::Validation(_)) => return Err("invalid OIDC issuer or subject".into()),
                Err(e) => return Err(format!("{e:?}").into()),
            }
        }
        Cmd::RotateKek => {
            let n = coincraft::secrets::rotate_all(&st)
                .await
                .map_err(|e| format!("{e:?}"))?;
            println!("re-wrapped {n} secrets");
        }
        Cmd::FxFetch { record } => {
            let n = coincraft::fx::run_for(&st, coincraft::fx::cr_today(), record.as_deref())
                .await
                .map_err(|e| e.name())?;
            println!("fetched {n} rates");
        }
        Cmd::FxBackfill { from } => {
            let today = coincraft::fx::cr_today();
            if from > today || (today - from).whole_days() > 400 {
                return Err("from must be within the last 400 days, not in the future".into());
            }
            let (mut start, mut n) = (from, 0);
            while start <= today {
                let end = (start + Duration::days(30)).min(today);
                n += coincraft::fx::run_from(&st, start, end, None)
                    .await
                    .map_err(|e| e.name())?;
                start = end + Duration::days(1);
            }
            println!("stored {n} rates");
        }
        Cmd::FxProbe { codes } => {
            for (i, code) in codes.iter().enumerate() {
                if i > 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                }
                match coincraft::fx::probe(&st, code, coincraft::fx::cr_today()).await {
                    Ok(line) => println!("{line}"),
                    Err(coincraft::fx::FxError::NoToken) => {
                        return Err("no stored BCCR token".into());
                    }
                    Err(e) => println!("{code}\terror {}", e.name()),
                }
            }
        }
        Cmd::ImportRecord {
            email,
            from,
            to,
            out,
        } => {
            let src = import_source(&st, &email).await?;
            coincraft::importer::record::record(&src, from, to, &out, os_seed())
                .await
                .map_err(|e| e.code())?;
            println!("anonymized fixtures written");
        }
        Cmd::ImportCensus { email } => {
            let src = import_source(&st, &email).await?;
            let lines = coincraft::importer::record::census(&src, coincraft::fx::cr_today())
                .await
                .map_err(|e| e.code())?;
            println!("{}", lines.join("\n"));
        }
        Cmd::Import { email, merges } => {
            let id = user_id(&st, &email).await?;
            let run_id = coincraft::importer::run::begin(&st, id)
                .await
                .map_err(|e| format!("{e:?}"))?;
            coincraft::importer::run::run(st.clone(), id, run_id, merges).await;
            let (status, error, counts) = coincraft::importer::run::outcome(&st, id, run_id)
                .await
                .map_err(|e| format!("{e:?}"))?;
            println!(
                "status: {status}\nerror: {}\ncounts: {counts}",
                error.unwrap_or_default()
            );
            if status != "done" {
                return Err(format!("import ended {status}").into());
            }
        }
        Cmd::Openapi
        | Cmd::Migrate
        | Cmd::MailCapture { .. }
        | Cmd::MailCensus { .. }
        | Cmd::MailClassify { .. }
        | Cmd::MailAnonymize { .. } => {} // answered above, before the app pool
    }
    Ok(())
}

/// Prints counts and flag differences (ids only, no subjects); returns the exit code.
fn report(r: &bank_mail::CaptureReport) -> i32 {
    println!(
        "matched {} fetched {} skipped {}",
        r.matched, r.fetched, r.skipped_existing
    );
    if let Some(e) = &r.error {
        eprintln!("coincraft-cli: capture stopped early: {e}");
    }
    if !r.flags_verified {
        eprintln!("coincraft-cli: flags NOT verified");
    } else if r.flag_diffs.is_empty() {
        println!("flags unchanged {0}/{0}", r.matched);
    }
    for d in &r.flag_diffs {
        let what = if d.vanished { "vanished" } else { "changed" };
        println!("flags {what} {}: {:?} -> {:?}", d.msgid, d.before, d.after);
    }
    i32::from(r.error.is_some() || !r.flags_verified || !r.flag_diffs.is_empty()) * 2
}

fn parse_merge(s: &str) -> Result<coincraft::importer::run::Merge, String> {
    let (from, into) = s.split_once('=').ok_or("expected FROM=INTO")?;
    Ok(coincraft::importer::run::Merge {
        from: from.into(),
        into: into.into(),
    })
}

async fn user_id(st: &AppState, email: &str) -> Result<uuid::Uuid, Box<dyn std::error::Error>> {
    Ok(sqlx::query_scalar!(
        "SELECT id FROM app_user WHERE email = $1",
        email.trim().to_lowercase()
    )
    .fetch_optional(&st.pool)
    .await?
    .ok_or("unknown user")?)
}

async fn import_source(
    st: &AppState,
    email: &str,
) -> Result<coincraft::importer::Source, Box<dyn std::error::Error>> {
    let id = user_id(st, email).await?;
    Ok(coincraft::importer::Source::for_user(st, id)
        .await
        .map_err(|e| e.code())?)
}

/// Unpredictable and never stored or printed: the anonymization cannot be replayed.
fn os_seed() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish()
}

#[cfg(test)]
mod tests {
    use bank_mail::{CaptureReport, FlagDiff};

    #[test]
    fn report_exit_codes() {
        let mut r = CaptureReport::default();
        assert_eq!(super::report(&r), 2, "unverified flags are never exit 0");
        r.flags_verified = true;
        assert_eq!(super::report(&r), 0);
        r.error = Some("read timeout".into());
        assert_eq!(super::report(&r), 2);
        r.error = None;
        r.flag_diffs.push(FlagDiff {
            msgid: 1,
            before: Default::default(),
            after: (vec!["\\Seen".into()], vec![]),
            vanished: false,
        });
        assert_eq!(super::report(&r), 2);
    }
}
