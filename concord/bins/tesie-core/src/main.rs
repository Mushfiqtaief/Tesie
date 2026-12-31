#![deny(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

mod relay;
mod runtime;
mod server;

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use clap::Parser;
use serde_json::json;
use tokio::net::TcpListener;
use tracing::{error, info};

#[derive(Debug, Parser)]
#[command(name = "tesie-core", version, about = "Lean proxy relay core for Tesie")]
struct Args {
    /// Working directory.
    #[arg(short = 'd', long = "directory")]
    directory: Option<PathBuf>,

    /// Path to YAML configuration file.
    #[arg(short = 'f', short_alias = 'c', long = "config")]
    config: Option<PathBuf>,

    /// Validate configuration and exit.
    #[arg(short = 't', long = "test")]
    test: bool,

    /// Override external controller listen address (e.g. 127.0.0.1:29090).
    #[arg(long = "ext-ctl")]
    ext_ctl: Option<String>,

    /// Override controller bearer secret.
    #[arg(long = "secret")]
    secret: Option<String>,
}

fn resolve_config_path(args: &Args) -> PathBuf {
    if let Some(cfg) = &args.config {
        return cfg.clone();
    }
    if let Some(dir) = &args.directory {
        return dir.join("config.yaml");
    }
    PathBuf::from("config.yaml")
}

fn init_logging(level: &str) {
    let parsed = match level.trim().to_ascii_lowercase().as_str() {
        "trace" => tracing::Level::TRACE,
        "debug" => tracing::Level::DEBUG,
        "warn" | "warning" => tracing::Level::WARN,
        "error" => tracing::Level::ERROR,
        "silent" | "off" => tracing::Level::ERROR,
        _ => tracing::Level::INFO,
    };
    let _ = tracing_subscriber::fmt()
        .with_max_level(parsed)
        .with_target(false)
        .try_init();
}

fn main() -> ExitCode {
    let args = Args::parse();
    let config_path = resolve_config_path(&args);
    let home_dir = args
        .directory
        .clone()
        .or_else(|| config_path.parent().filter(|p| !p.as_os_str().is_empty()).map(PathBuf::from));

    let yaml = match std::fs::read_to_string(&config_path) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("failed to read config {}: {err}", config_path.display());
            return ExitCode::FAILURE;
        }
    };

    if args.test {
        match runtime::validate_yaml(&yaml, home_dir.as_deref()) {
            Ok(warnings) => {
                println!("{}", json!({ "warnings": warnings }));
                return ExitCode::SUCCESS;
            }
            Err(err) => {
                eprintln!("{err}");
                return ExitCode::FAILURE;
            }
        }
    }

    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("failed to build tokio runtime: {err}");
            return ExitCode::FAILURE;
        }
    };

    rt.block_on(async move {
        let initial_cfg = match runtime::parse_config_yaml(&yaml) {
            Ok(c) => c,
            Err(err) => {
                eprintln!("invalid config {}: {err}", config_path.display());
                return ExitCode::FAILURE;
            }
        };
        init_logging(&initial_cfg.log_level);

        let ctl_addr = args
            .ext_ctl
            .clone()
            .unwrap_or_else(|| initial_cfg.external_controller.clone());
        let secret = args
            .secret
            .clone()
            .unwrap_or_else(|| initial_cfg.secret.clone());

        let state = match runtime::CoreState::from_yaml(
            &yaml,
            home_dir,
            secret,
        ) {
            Ok(s) => Arc::new(s),
            Err(err) => {
                error!(error = %err, "failed to initialize TesieCore state");
                return ExitCode::FAILURE;
            }
        };

        let listener = match TcpListener::bind(&ctl_addr).await {
            Ok(l) => l,
            Err(err) => {
                error!(addr = %ctl_addr, error = %err, "failed to bind controller listener");
                return ExitCode::FAILURE;
            }
        };
        let bound_addr = listener
            .local_addr()
            .map(|a| a.to_string())
            .unwrap_or_else(|_| ctl_addr.clone());

        info!(
            addr = %bound_addr,
            proxies = state.proxy_count(),
            version = env!("CARGO_PKG_VERSION"),
            "TesieCore ready"
        );

        let pool = Arc::new(relay::TesieRelayPool::new());
        server::serve(listener, state, pool).await;
        ExitCode::SUCCESS
    })
}
