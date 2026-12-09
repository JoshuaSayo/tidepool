//! Tidepool: a lightweight, Docker-free Tidal downloader with a web UI.
//!
//! A native Rust port of [Tidarr](https://github.com/cstaelen/tidarr) (web app)
//! and [tiddl](https://github.com/oskvr37/tiddl) (downloader).

mod auth;
mod config;
mod device_songs;
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
mod direct_dns;
mod download;
mod history;
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
mod laptop;
mod paths;
mod phone;
mod queue;
mod scripts;
mod server;
mod settings;
mod sync;
mod tidal;
mod update;
mod upgrade;

#[cfg(target_os = "android")]
mod android;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::Parser;
use tokio::sync::RwLock;

#[derive(Parser, Debug)]
#[command(name = "tidepool", version, about = "Lightweight Tidal downloader with a web UI (no Docker needed)")]
struct Args {
    /// Folder for settings, login and queue (default: `tidepool-data` next to the program)
    #[arg(long, env = "TIDEPOOL_DATA")]
    data_dir: Option<PathBuf>,
    /// Port for the web UI (default 8484, or PORT)
    #[arg(long)]
    port: Option<u16>,
    /// Address to listen on. Use 0.0.0.0 to reach Tidepool from other devices (default 127.0.0.1, or HOST)
    #[arg(long)]
    host: Option<String>,
    /// Don't open the web UI in the browser at startup
    #[arg(long)]
    no_browser: bool,
}

fn main() -> Result<()> {
    let args = Args::parse();
    let root = args.data_dir.clone().map(|p| paths::expand_home(&p.to_string_lossy())).unwrap_or_else(paths::Paths::default_root);
    let paths = paths::Paths::new(root);
    paths.ensure().with_context(|| format!("creating data folder {}", paths.root.display()))?;
    // Before any thread starts: `.env` values become environment variables.
    settings::load_dotenv(&paths.root.join(".env"));

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,hyper=warn,reqwest=warn,lofty=error".into()),
        )
        .with_target(false)
        .init();

    let _ = rustls::crypto::ring::default_provider().install_default();

    tokio::runtime::Builder::new_multi_thread().enable_all().build()?.block_on(run(args, paths))
}

async fn run(args: Args, paths: paths::Paths) -> Result<()> {
    tracing::info!("---------------------");
    tracing::info!("🌊 TIDEPOOL v{}", env!("CARGO_PKG_VERSION"));
    tracing::info!("---------------------");
    tracing::info!("📁 Data folder: {}", paths.root.display());

    let mut output = vec![format!("Data folder: {}", paths.root.display())];
    if !paths.config_toml.exists() {
        std::fs::write(&paths.config_toml, config::default_config_toml())?;
        tracing::info!("✅ Created default config {}", paths.config_toml.display());
        output.push(format!("Created default config {}", paths.config_toml.display()));
    }
    let loaded = config::load(&paths.config_toml);
    for e in &loaded.errors {
        tracing::warn!("⚠️ {e}");
    }
    let cfg = loaded.config;
    tracing::info!("🎵 Library folder: {}", cfg.download.download_path().display());
    output.push(format!("Library folder: {}", cfg.download.download_path().display()));
    match download::ffmpeg_path() {
        Some(p) => tracing::info!("🎬 ffmpeg: {}", p.display()),
        None => {
            tracing::info!("🎬 ffmpeg not found: audio works without it, videos are saved as .ts");
            output.push("ffmpeg not found: videos are saved as .ts".into());
        }
    }

    let http = reqwest::Client::builder()
        .user_agent(concat!("tidepool/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(90));
    #[cfg(target_os = "android")]
    let http = http.tls_certs_only(android::root_certificates()).dns_resolver(Arc::new(android::Resolver::new()));
    let http = http.build()?;

    let auth = auth::AuthStore::load(paths.auth_json.clone(), http.clone());
    let a = auth.get().await;
    if a.is_logged_in() {
        tracing::info!("🔑 Logged in to Tidal (user {})", a.user_id.as_deref().unwrap_or("?"));
    } else {
        tracing::info!("🔑 Not logged in to Tidal yet: open the web UI to sign in");
    }
    // Keep the Tidal token fresh in the background.
    {
        let auth = auth.clone();
        tokio::spawn(async move {
            loop {
                if auth.get().await.is_logged_in() {
                    if let Err(e) = auth.ensure_fresh(3600).await {
                        tracing::warn!("Token refresh failed: {e:#}");
                    }
                }
                tokio::time::sleep(Duration::from_secs(30 * 60)).await;
            }
        });
    }

    let api = tidal::TidalApi::new(http.clone(), auth.clone());
    let config = Arc::new(RwLock::new(cfg));
    let history = Arc::new(history::History::load(paths.history_file.clone(), settings::flag("ENABLE_HISTORY")));
    let queue = queue::Queue::new(paths.clone(), api.clone(), http.clone(), config.clone(), history.clone());
    queue.load(false).await;
    tracing::info!("✅ Queue loaded");
    let sync = sync::SyncList::load(paths.sync_file.clone(), queue.clone());
    sync.start_cron().await;

    let phone = phone::Phone::load(paths.root.join("phone.json"), config.clone());
    phone.start().await;
    let laptop = laptop::Laptop::load(paths.root.join("laptop.json"), http.clone(), config.clone(), queue.clone());
    laptop.start();
    let upgrade = upgrade::Upgrade::load(paths.root.join("upgrade.json"), api.clone(), queue.clone(), config.clone());
    update::clean_up();
    // Restart with the same options (the new version adds --no-browser).
    let restart_args: Vec<String> = std::env::args().skip(1).filter(|a| a != "--no-browser").collect();
    let updater = update::Updater::load(paths.root.join("update.json"), http.clone(), queue.clone(), restart_args);
    updater.start();

    let security = server::security::Security::new(&paths.root, paths.api_key_file.clone());
    if security.auth_active() {
        tracing::info!("🔒 Password protection is on");
    }
    let base_path = server::normalize_base_path(&settings::env("URL_BASE"));
    let state = Arc::new(server::AppState {
        index_html: server::assets::index_html(&base_path),
        paths,
        auth,
        api,
        http,
        config,
        queue,
        history,
        sync,
        phone,
        laptop,
        upgrade,
        updater,
        security,
        base_path: base_path.clone(),
        startup_output: output.join("\n"),
    });

    let port = args.port.or_else(|| settings::env("PORT").parse().ok()).unwrap_or(8484);
    let host = args.host.clone().or_else(|| Some(settings::env("HOST")).filter(|h| !h.is_empty())).unwrap_or_else(|| "127.0.0.1".into());
    let addr: SocketAddr = format!("{host}:{port}").parse().with_context(|| format!("invalid address {host}:{port}"))?;
    // Right after an update the old version may still hold the port for a moment.
    let tries = if std::env::var_os("TIDEPOOL_RESTARTED").is_some() { 40 } else { 1 };
    let mut bound = None;
    for i in 0..tries {
        match tokio::net::TcpListener::bind(addr).await {
            Ok(l) => {
                bound = Some(Ok(l));
                break;
            }
            Err(e) => {
                bound = Some(Err(e));
                if i + 1 < tries {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
            }
        }
    }
    let listener =
        bound.expect("at least one try").with_context(|| format!("could not listen on {addr} (is Tidepool already running?)"))?;
    let shown_host = if host == "0.0.0.0" { "localhost" } else { host.as_str() };
    let url = format!("http://{shown_host}:{port}{base_path}/");
    tracing::info!("⚡️ Tidepool is running at {url}");
    if !args.no_browser && !settings::flag("NO_BROWSER") {
        let u = url.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            if let Err(e) = open::that_detached(&u) {
                tracing::info!("Open {u} in your browser ({e})");
            }
        });
    }

    let shutdown = async {
        // Ctrl+C in a console; SIGTERM when the Android app (or a service manager) stops Tidepool.
        #[cfg(unix)]
        {
            let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("SIGTERM handler");
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
        }
        #[cfg(not(unix))]
        let _ = tokio::signal::ctrl_c().await;
        tracing::info!("👋 Shutting down");
        // Live-update connections never end on their own: don't wait for them.
        tokio::spawn(async {
            tokio::time::sleep(Duration::from_secs(2)).await;
            std::process::exit(0);
        });
    };
    let app = server::router(state);
    if base_path.is_empty() {
        axum::serve(listener, app).with_graceful_shutdown(shutdown).await?;
    } else {
        use tower::Layer;
        let svc = axum::middleware::from_fn_with_state(base_path, server::strip_base).layer(app);
        axum::serve(listener, axum::ServiceExt::<axum::extract::Request>::into_make_service(svc)).with_graceful_shutdown(shutdown).await?;
    }
    Ok(())
}
