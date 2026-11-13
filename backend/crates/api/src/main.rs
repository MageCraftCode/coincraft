use std::env;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(coincraft::log_filter())
        .init();
    let bind = env::var("BIND").unwrap_or_else(|_| "127.0.0.1:8088".into());
    let static_dir = env::var("STATIC_DIR").unwrap_or_else(|_| "../frontend/build".into());

    // Lazy: server starts even if DB is down; /api/health reports it.
    // Missing/bad key or password files stop startup with a message naming the var and path.
    let state = match coincraft::app_pool_from_env().and_then(coincraft::AppState::from_env) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("CoinCraft: {e}");
            std::process::exit(1);
        }
    };
    if let Err(e) = coincraft::check_app_role(&state.pool).await {
        eprintln!("CoinCraft: {e}");
        std::process::exit(1);
    }
    if !std::path::Path::new(&static_dir)
        .join("index.html")
        .exists()
    {
        tracing::warn!(%static_dir, "index.html not found in STATIC_DIR (default depends on cwd)");
    }
    // Orphaned attachment files (entry deleted, upload abandoned): at startup, then daily.
    let sweeper = state.clone();
    tokio::spawn(async move {
        let mut every = tokio::time::interval(std::time::Duration::from_secs(24 * 3600));
        loop {
            every.tick().await;
            match coincraft::files::sweep(&sweeper).await {
                Ok(n) => tracing::info!(removed = n, "attachment sweep"),
                Err(e) => tracing::warn!(error = ?e, "attachment sweep failed"),
            }
            match coincraft::routes::exports::sweep(&sweeper).await {
                Ok(n) => tracing::info!(removed = n, "export sweep"),
                Err(e) => tracing::warn!(error = ?e, "export sweep failed"),
            }
        }
    });
    // FX rates: hourly, fetching only while today's rate is missing (fx::tick decides).
    let fx = state.clone();
    tokio::spawn(async move {
        let mut every = tokio::time::interval(std::time::Duration::from_secs(3600));
        every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            every.tick().await;
            coincraft::fx::tick(&fx).await;
        }
    });
    if let Err(e) = coincraft::notify::push::vapid(&state).await {
        tracing::warn!(error = ?e, "vapid key not ready, retried on first push");
    }
    let nt = state.clone();
    tokio::spawn(async move {
        let mut every = tokio::time::interval(std::time::Duration::from_secs(
            coincraft::notify::tick_secs(),
        ));
        every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            every.tick().await;
            coincraft::notify::tick(&nt).await;
        }
    });
    // Bank mail: every 5 minutes, one run per source that is active, in dry run or paused.
    let mail = state.clone();
    tokio::spawn(async move {
        let mut every = tokio::time::interval(std::time::Duration::from_secs(300));
        every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            every.tick().await;
            coincraft::bank_import::tick(&mail).await;
        }
    });
    let listener = tokio::net::TcpListener::bind(&bind).await?;
    tracing::info!(%bind, %static_dir, "CoinCraft listening");
    axum::serve(
        listener,
        coincraft::app(state, &static_dir)
            .into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .await?;
    Ok(())
}
