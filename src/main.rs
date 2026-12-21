use std::env;
use std::io::{self, Read};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tracing::info;
use tracing_subscriber::EnvFilter;

use herder_bot::config::{
    AppConfig, ConfigOverrides, RuntimeBackend, SessionMode, SharedContainer,
};
use herder_bot::orchestrator::Orchestrator;
use herder_bot::server::build_router;
use herder_bot::store::Store;
use herder_bot::tui::run_tui;

#[derive(Debug, Parser)]
#[command(
    name = "herder-bot",
    version,
    about = "Herder Bot — 基于 Herdr / Herdr App (hc) 的多 Agent 单聊/群聊 Web & TUI 协作中心"
)]
struct Cli {
    /// 配置文件路径（默认读取当前目录下的 herder-bot.toml）
    #[arg(short, long, global = true)]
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

    /// 指定运行后端：herdr（Herdr 0.9）| hc（Herdr App）| mock
    #[arg(long)]
    runtime: Option<String>,

    /// 快捷启用 Herdr App (`hc`) 后端（等价于 --runtime hc）
    #[arg(long, default_value_t = false)]
    hc: bool,

    /// 快捷启用内置 Mock 运行时（等价于 --runtime mock）
    #[arg(long, default_value_t = false)]
    mock: bool,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// 启动本地 Web 与 API 守护服务（不传子命令时的默认行为）
    Serve,
    /// 打开终端版群聊与审批 TUI 弹窗面板（适配 Herdr plugin popup）
    Tui {
        /// Herder Bot 服务地址（默认 http://127.0.0.1:3789 或 HERDER_BOT_URL）
        #[arg(long)]
        url: Option<String>,
    },
    /// 供 Herdr 插件事件钩子回调：转发 pane.agent_status_changed 到本地服务
    NotifyEvent {
        /// Herder Bot 服务地址（默认 http://127.0.0.1:3789 或 HERDER_BOT_URL）
        #[arg(long)]
        url: Option<String>,
        /// 事件名称（默认读取 HERDR_PLUGIN_EVENT）
        #[arg(long)]
        event: Option<String>,
        /// 事件 JSON（默认读取 HERDR_PLUGIN_EVENT_JSON 或 stdin）
        #[arg(long)]
        event_json: Option<String>,
        /// 显式指定 pane_id（默认读取事件 JSON 或 HERDR_PANE_ID）
        #[arg(long)]
        pane_id: Option<String>,
        /// 显式指定 agent_status（默认读取事件 JSON）
        #[arg(long)]
        status: Option<String>,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Some(Commands::Tui { url }) => {
            let target_url = resolve_service_url(url, cli.config.as_deref());
            run_tui(target_url).await
        }
        Some(Commands::NotifyEvent {
            url,
            event,
            event_json,
            pane_id,
            status,
        }) => {
            let target_url = resolve_service_url(url, cli.config.as_deref());
            run_notify_event(&target_url, event, event_json, pane_id, status).await
        }
        Some(Commands::Serve) | None => run_server(cli).await,
    }
}

fn resolve_service_url(explicit: Option<String>, config_path: Option<&std::path::Path>) -> String {
    if let Some(u) = explicit.filter(|s| !s.trim().is_empty()) {
        return u;
    }
    if let Ok(u) = env::var("HERDER_BOT_URL") {
        if !u.trim().is_empty() {
            return u;
        }
    }
    if let Ok((cfg, _)) = AppConfig::load(config_path, &ConfigOverrides::default()) {
        return format!("http://{}:{}", cfg.server.host, cfg.server.port);
    }
    "http://127.0.0.1:3789".into()
}

async fn run_notify_event(
    base_url: &str,
    event_arg: Option<String>,
    event_json_arg: Option<String>,
    pane_id_arg: Option<String>,
    status_arg: Option<String>,
) -> Result<()> {
    let raw_json = event_json_arg
        .or_else(|| env::var("HERDR_PLUGIN_EVENT_JSON").ok())
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            if atty_is_piped() {
                let mut buf = String::new();
                if io::stdin().read_to_string(&mut buf).is_ok() && !buf.trim().is_empty() {
                    return Some(buf);
                }
            }
            None
        });

    let parsed: Value = raw_json
        .as_deref()
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .unwrap_or_else(|| json!({}));

    let event_name = event_arg
        .or_else(|| env::var("HERDR_PLUGIN_EVENT").ok())
        .or_else(|| {
            parsed
                .get("event")
                .or_else(|| parsed.get("type"))
                .and_then(Value::as_str)
                .map(String::from)
        })
        .unwrap_or_else(|| "pane.agent_status_changed".into());

    let data = parsed.get("data").unwrap_or(&parsed);

    let pane_id = pane_id_arg
        .or_else(|| data.get("pane_id").and_then(Value::as_str).map(String::from))
        .or_else(|| env::var("HERDR_PANE_ID").ok())
        .filter(|s| !s.trim().is_empty());

    let workspace_id = data
        .get("workspace_id")
        .and_then(Value::as_str)
        .map(String::from)
        .or_else(|| env::var("HERDR_WORKSPACE_ID").ok())
        .filter(|s| !s.trim().is_empty());

    let agent_name = data
        .get("agent_name")
        .or_else(|| data.get("name"))
        .and_then(Value::as_str)
        .map(String::from);

    let bot_id = data
        .get("bot_id")
        .and_then(Value::as_str)
        .map(String::from);

    let agent_status = status_arg
        .or_else(|| {
            data.get("agent_status")
                .or_else(|| data.get("status"))
                .and_then(Value::as_str)
                .map(String::from)
        })
        .unwrap_or_else(|| "unknown".into());

    let payload = json!({
        "event": event_name,
        "pane_id": pane_id,
        "workspace_id": workspace_id,
        "agent_name": agent_name,
        "bot_id": bot_id,
        "agent_status": agent_status,
    });

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()?;
    let url = format!("{}/api/events/herdr", base_url.trim_end_matches('/'));
    let resp = client
        .post(&url)
        .json(&payload)
        .send()
        .await
        .with_context(|| format!("回调 Herder Bot 事件接口失败: {}", url))?;

    if !resp.status().is_success() {
        let code = resp.status();
        let body = resp.text().await.unwrap_or_default();
        anyhow::bail!("事件回调返回错误 {}: {}", code, body);
    }

    Ok(())
}

fn atty_is_piped() -> bool {
    !std::io::IsTerminal::is_terminal(&io::stdin())
}

async fn run_server(cli: Cli) -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let runtime_override = if cli.mock {
        Some(RuntimeBackend::Mock)
    } else if cli.hc {
        Some(RuntimeBackend::Hc)
    } else if let Some(ref rt) = cli.runtime {
        Some(RuntimeBackend::parse(rt)?)
    } else {
        None
    };

    // 在 Herdr 插件托管环境且未显式指定 data_dir 时，优先使用 HERDR_PLUGIN_STATE_DIR / CONFIG_DIR
    let plugin_data_dir = cli.data_dir.clone().or_else(|| {
        if env::var("HERDER_BOT_DATA_DIR").is_ok() {
            return None;
        }
        env::var("HERDR_PLUGIN_STATE_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
    });

    let overrides = ConfigOverrides {
        host: cli.host,
        port: cli.port,
        data_dir: plugin_data_dir,
        session_mode: match cli.session_mode {
            Some(ref m) => Some(SessionMode::parse(m)?),
            None => None,
        },
        session_name: cli.session_name,
        shared_container: match cli.shared_container {
            Some(ref c) => Some(SharedContainer::parse(c)?),
            None => None,
        },
        runtime: runtime_override,
    };

    let (cfg, loaded_path) = AppConfig::load(cli.config.as_deref(), &overrides)?;

    let db_path = PathBuf::from(&cfg.server.data_dir).join("herder_bot.db");
    let store = Arc::new(Store::open(&db_path)?);
    store.seed_defaults(&cfg.bots, &cfg.herdr.default_cwd)?;

    let addr: SocketAddr = format!("{}:{}", cfg.server.host, cfg.server.port)
        .parse()
        .with_context(|| format!("无效监听地址 {}:{}", cfg.server.host, cfg.server.port))?;

    let session_summary = match cfg.herdr.runtime {
        RuntimeBackend::Hc => "herdr-app (hc core)".to_string(),
        _ => match cfg.herdr.session_mode {
            SessionMode::Isolated => format!("isolated (--session {})", cfg.herdr.session_name),
            SessionMode::SharedDefault => format!(
                "shared_default ({} = {})",
                cfg.herdr.shared_container.as_str(),
                match cfg.herdr.shared_container {
                    SharedContainer::Workspace => &cfg.herdr.workspace_label,
                    SharedContainer::Tab => &cfg.herdr.tab_label,
                }
            ),
        },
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
    println!(
        "  Herdr Session Mode: {} [runtime={}]",
        session_summary,
        cfg.herdr.runtime.as_str()
    );
    println!("  SQLite Store:       {}\n", db_path.display());

    axum::serve(listener, app).await?;
    Ok(())
}
