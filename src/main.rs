use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use clap::Parser;
use tokio::net::TcpListener;
use tracing::info;
use tracing_subscriber::EnvFilter;

use herder_bot::config::{
    AppConfig, ConfigOverrides, RuntimeBackend, SessionMode, SharedContainer,
};
use herder_bot::orchestrator::Orchestrator;
use herder_bot::server::build_router;
use herder_bot::store::Store;

#[derive(Debug, Parser)]
#[command(
    name = "herder-bot",
    version,
    about = "Herder Bot (Phase 1 MVP) — 基于 Herdr 的多 Agent 单聊/群聊本地 Web 协作中心"
)]
struct Cli {
    /// 配置文件路径（默认读取当前目录下的 herder-bot.toml）
    #[arg(short, long)]
    config: Option<PathBuf>,

    /// 监听地址（覆盖配置文件 server.host）
    #[arg(long)]
    host: Option<String>,

    /// 监听端口（覆盖配置文件 server.port）
    #[arg(short, long)]
    port: Option<u16>,

    /// SQLite 与回执文件目录（覆盖配置文件 server.data_dir）
    #[arg(long)]
    data_dir: Option<String>,

    /// Herdr 会话模式：isolated（独立 session）或 shared_default（复用默认 session）
    #[arg(long)]
    session_mode: Option<String>,

    /// isolated 模式使用的 session 名称（默认 herdr-bot）
    #[arg(long)]
    session_name: Option<String>,

    /// shared_default 模式使用的专用容器类型：workspace 或 tab
    #[arg(long)]
    shared_container: Option<String>,

    /// 使用内置 Mock 运行时（离线演示 / 无需真实 CLI 凭证时调试）
    #[arg(long, default_value_t = false)]
    mock: bool,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();

    let overrides = ConfigOverrides {
        host: cli.host,
        port: cli.port,
        data_dir: cli.data_dir,
        session_mode: match cli.session_mode {
            Some(ref m) => Some(SessionMode::parse(m)?),
            None => None,
        },
        session_name: cli.session_name,
        shared_container: match cli.shared_container {
            Some(ref c) => Some(SharedContainer::parse(c)?),
            None => None,
        },
        runtime: if cli.mock {
            Some(RuntimeBackend::Mock)
        } else {
            None
        },
    };

    let (cfg, loaded_path) = AppConfig::load(cli.config.as_deref(), &overrides)?;

    let db_path = PathBuf::from(&cfg.server.data_dir).join("herder_bot.db");
    let store = Arc::new(Store::open(&db_path)?);
    store.seed_defaults(&cfg.bots, &cfg.herdr.default_cwd)?;

    let addr: SocketAddr = format!("{}:{}", cfg.server.host, cfg.server.port)
        .parse()
        .with_context(|| format!("无效监听地址 {}:{}", cfg.server.host, cfg.server.port))?;

    let session_summary = match cfg.herdr.session_mode {
        SessionMode::Isolated => format!("isolated (--session {})", cfg.herdr.session_name),
        SessionMode::SharedDefault => format!(
            "shared_default ({} = {})",
            cfg.herdr.shared_container.as_str(),
            match cfg.herdr.shared_container {
                SharedContainer::Workspace => &cfg.herdr.workspace_label,
                SharedContainer::Tab => &cfg.herdr.tab_label,
            }
        ),
    };

    let orchestrator = Orchestrator::new(store, cfg.clone(), loaded_path.clone(), None);
    orchestrator.spawn_watcher();

    let app = build_router(orchestrator);
    let listener = TcpListener::bind(addr)
        .await
        .with_context(|| format!("绑定监听端口 {} 失败", addr))?;

    info!(
        url = %format!("http://{}", addr),
        runtime = %cfg.herdr.runtime.as_str(),
        session = %session_summary,
        config = ?loaded_path,
        "Herder Bot 已启动"
    );
    println!("\n  Herder Bot Web UI: http://{}", addr);
    println!("  Herdr Session Mode: {} [runtime={}]", session_summary, cfg.herdr.runtime.as_str());
    println!("  SQLite Store:       {}\n", db_path.display());

    axum::serve(listener, app).await?;
    Ok(())
}
