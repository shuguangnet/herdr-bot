use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::models::{is_valid_bot_id, BotKind, BotTemplate};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionMode {
    /// 独立命名 Herdr session（通过 `--session <session_name>` 隔离）
    Isolated,
    /// 复用默认 Herdr session（新建或复用专用 workspace/tab）
    SharedDefault,
}

impl SessionMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            SessionMode::Isolated => "isolated",
            SessionMode::SharedDefault => "shared_default",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "isolated" => Ok(SessionMode::Isolated),
            "shared_default" | "shared" | "default" => Ok(SessionMode::SharedDefault),
            other => bail!(
                "无效的 session_mode '{}'，仅支持 'isolated' 或 'shared_default'",
                other
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SharedContainer {
    Workspace,
    Tab,
}

impl SharedContainer {
    pub fn as_str(&self) -> &'static str {
        match self {
            SharedContainer::Workspace => "workspace",
            SharedContainer::Tab => "tab",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "workspace" => Ok(SharedContainer::Workspace),
            "tab" => Ok(SharedContainer::Tab),
            other => bail!(
                "无效的 shared_container '{}'，仅支持 'workspace' 或 'tab'",
                other
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeBackend {
    /// Herdr 0.9+ CLI (`herdr`)
    Herdr,
    /// Herdr App / Herdr Core CLI (`hc`)
    Hc,
    /// 内置 Mock 运行时（离线测试 / 演示）
    Mock,
}

impl RuntimeBackend {
    pub fn as_str(&self) -> &'static str {
        match self {
            RuntimeBackend::Herdr => "herdr",
            RuntimeBackend::Hc => "hc",
            RuntimeBackend::Mock => "mock",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "herdr" => Ok(RuntimeBackend::Herdr),
            "hc" | "herdr_app" | "herdr-app" | "core" => Ok(RuntimeBackend::Hc),
            "mock" => Ok(RuntimeBackend::Mock),
            other => bail!(
                "无效的 runtime '{}'，仅支持 'herdr'、'hc' 或 'mock'",
                other
            ),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default)]
    pub server: ServerConfig,
    #[serde(default)]
    pub herdr: HerdrConfig,
    #[serde(default = "default_bot_profiles")]
    pub bots: Vec<BotProfileConfig>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            server: ServerConfig::default(),
            herdr: HerdrConfig::default(),
            bots: default_bot_profiles(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerConfig {
    #[serde(default = "default_host")]
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default = "default_data_dir")]
    pub data_dir: String,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            host: default_host(),
            port: default_port(),
            data_dir: default_data_dir(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HerdrConfig {
    #[serde(default = "default_herdr_binary")]
    pub binary: String,
    #[serde(default = "default_hc_binary")]
    pub hc_binary: String,
    #[serde(default = "default_session_mode")]
    pub session_mode: SessionMode,
    #[serde(default = "default_session_name")]
    pub session_name: String,
    #[serde(default = "default_true")]
    pub auto_start_server: bool,
    #[serde(default = "default_shared_container")]
    pub shared_container: SharedContainer,
    #[serde(default = "default_workspace_label")]
    pub workspace_label: String,
    #[serde(default = "default_tab_label")]
    pub tab_label: String,
    #[serde(default = "default_cwd")]
    pub default_cwd: String,
    #[serde(default = "default_start_timeout_ms")]
    pub start_timeout_ms: u64,
    #[serde(default = "default_prompt_timeout_ms")]
    pub prompt_timeout_ms: u64,
    #[serde(default = "default_poll_interval_ms")]
    pub poll_interval_ms: u64,
    #[serde(default = "default_runtime_backend")]
    pub runtime: RuntimeBackend,
}

impl Default for HerdrConfig {
    fn default() -> Self {
        Self {
            binary: default_herdr_binary(),
            hc_binary: default_hc_binary(),
            session_mode: default_session_mode(),
            session_name: default_session_name(),
            auto_start_server: true,
            shared_container: default_shared_container(),
            workspace_label: default_workspace_label(),
            tab_label: default_tab_label(),
            default_cwd: default_cwd(),
            start_timeout_ms: default_start_timeout_ms(),
            prompt_timeout_ms: default_prompt_timeout_ms(),
            poll_interval_ms: default_poll_interval_ms(),
            runtime: default_runtime_backend(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BotProfileConfig {
    pub id: String,
    pub display_name: String,
    #[serde(default = "default_role")]
    pub role: String,
    pub kind: BotKind,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub system_prompt: String,
    #[serde(default)]
    pub extra_args: Vec<String>,
    #[serde(default)]
    pub cwd: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ConfigOverrides {
    pub host: Option<String>,
    pub port: Option<u16>,
    pub data_dir: Option<String>,
    pub session_mode: Option<SessionMode>,
    pub session_name: Option<String>,
    pub shared_container: Option<SharedContainer>,
    pub runtime: Option<RuntimeBackend>,
}

impl AppConfig {
    /// 从 TOML 字符串解析并校验配置
    pub fn from_toml_str(content: &str) -> Result<Self> {
        let cfg: AppConfig = toml::from_str(content).context("解析 TOML 配置失败")?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// 加载配置文件（若路径不存在则回退到内置默认配置），并应用环境变量和 CLI 覆盖
    pub fn load(path: Option<&Path>, cli_overrides: &ConfigOverrides) -> Result<(Self, Option<PathBuf>)> {
        let env_path = env::var("HERDER_BOT_CONFIG").ok().map(PathBuf::from);
        let chosen_path = path
            .map(PathBuf::from)
            .or(env_path)
            .unwrap_or_else(|| PathBuf::from("herder-bot.toml"));

        let (mut cfg, loaded_from) = if chosen_path.exists() {
            let raw = fs::read_to_string(&chosen_path)
                .with_context(|| format!("读取配置文件失败: {}", chosen_path.display()))?;
            (Self::from_toml_str(&raw)?, Some(chosen_path))
        } else if path.is_some() {
            bail!("指定的配置文件不存在: {}", chosen_path.display());
        } else {
            (AppConfig::default(), None)
        };

        cfg.apply_env_overrides()?;
        cfg.apply_overrides(cli_overrides);
        cfg.resolve_paths()?;
        cfg.validate()?;
        Ok((cfg, loaded_from))
    }

    pub fn apply_env_overrides(&mut self) -> Result<()> {
        if let Ok(v) = env::var("HERDER_BOT_HOST") {
            if !v.trim().is_empty() {
                self.server.host = v;
            }
        }
        if let Ok(v) = env::var("HERDER_BOT_PORT") {
            if !v.trim().is_empty() {
                self.server.port = v
                    .parse::<u16>()
                    .with_context(|| format!("无效的 HERDER_BOT_PORT: {}", v))?;
            }
        }
        if let Ok(v) = env::var("HERDER_BOT_DATA_DIR") {
            if !v.trim().is_empty() {
                self.server.data_dir = v;
            }
        }
        if let Ok(v) = env::var("HERDER_BOT_SESSION_MODE") {
            if !v.trim().is_empty() {
                self.herdr.session_mode = SessionMode::parse(&v)?;
            }
        }
        if let Ok(v) = env::var("HERDER_BOT_SESSION_NAME") {
            if !v.trim().is_empty() {
                self.herdr.session_name = v;
            }
        }
        if let Ok(v) = env::var("HERDER_BOT_SHARED_CONTAINER") {
            if !v.trim().is_empty() {
                self.herdr.shared_container = SharedContainer::parse(&v)?;
            }
        }
        if let Ok(v) = env::var("HERDER_BOT_RUNTIME") {
            if !v.trim().is_empty() {
                self.herdr.runtime = RuntimeBackend::parse(&v)?;
            }
        }
        Ok(())
    }

    pub fn apply_overrides(&mut self, overrides: &ConfigOverrides) {
        if let Some(ref host) = overrides.host {
            self.server.host = host.clone();
        }
        if let Some(port) = overrides.port {
            self.server.port = port;
        }
        if let Some(ref data_dir) = overrides.data_dir {
            self.server.data_dir = data_dir.clone();
        }
        if let Some(mode) = overrides.session_mode {
            self.herdr.session_mode = mode;
        }
        if let Some(ref name) = overrides.session_name {
            self.herdr.session_name = name.clone();
        }
        if let Some(container) = overrides.shared_container {
            self.herdr.shared_container = container;
        }
        if let Some(runtime) = overrides.runtime {
            self.herdr.runtime = runtime;
        }
    }

    pub fn resolve_paths(&mut self) -> Result<()> {
        let base = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let default_cwd_path = Path::new(&self.herdr.default_cwd);
        if !default_cwd_path.is_absolute() {
            let joined = base.join(default_cwd_path);
            let canonical = fs::canonicalize(&joined).unwrap_or(joined);
            self.herdr.default_cwd = canonical.to_string_lossy().to_string();
        }
        Ok(())
    }

    pub fn validate(&self) -> Result<()> {
        if self.server.port == 0 {
            bail!("server.port 不能为 0");
        }
        if self.herdr.binary.trim().is_empty() {
            bail!("herdr.binary 不能为空");
        }
        if self.herdr.hc_binary.trim().is_empty() {
            bail!("herdr.hc_binary 不能为空");
        }
        if self.herdr.session_mode == SessionMode::Isolated
            && self.herdr.session_name.trim().is_empty()
        {
            bail!("isolated 模式下 herdr.session_name 不能为空");
        }
        if self.herdr.workspace_label.trim().is_empty() {
            bail!("herdr.workspace_label 不能为空");
        }
        if self.herdr.tab_label.trim().is_empty() {
            bail!("herdr.tab_label 不能为空");
        }
        if self.herdr.poll_interval_ms < 200 {
            bail!("herdr.poll_interval_ms 不能小于 200ms");
        }

        let mut seen = std::collections::HashSet::new();
        for bot in &self.bots {
            if !is_valid_bot_id(&bot.id) {
                bail!(
                    "无效的 Bot ID '{}'：必须以小写字母开头，仅含小写字母/数字/下划线/短横线，且长度 <= 32",
                    bot.id
                );
            }
            if !seen.insert(bot.id.clone()) {
                bail!("配置中存在重复的 Bot ID: '{}'", bot.id);
            }
            if bot.display_name.trim().is_empty() {
                bail!("Bot '{}' 的 display_name 不能为空", bot.id);
            }
        }
        Ok(())
    }
}

/// 6 种受支持工具的一键添加模板（agy / claude / codex / opencode / pi / omp）
pub fn builtin_templates() -> Vec<BotTemplate> {
    vec![
        BotTemplate {
            kind: BotKind::Agy,
            default_id_prefix: "lead-agy".into(),
            default_display_name: "Lead (AGY)".into(),
            default_role: "lead".into(),
            description: "主控决策与架构拆解（Antigravity CLI）".into(),
            default_system_prompt:
                "你是团队主控（Lead/AGY）。负责需求澄清、任务拆解、契约设计与结果汇总。".into(),
            accent_color: "#6366f1".into(),
            badge: "LEAD".into(),
        },
        BotTemplate {
            kind: BotKind::Opencode,
            default_id_prefix: "coder-opencode".into(),
            default_display_name: "Coder (OpenCode)".into(),
            default_role: "coder".into(),
            description: "主力编码实现与自动化验证（OpenCode）".into(),
            default_system_prompt:
                "你是编码工程师（Coder/OpenCode）。按契约做最小改动、运行测试并汇报结果。".into(),
            accent_color: "#10b981".into(),
            badge: "CODER".into(),
        },
        BotTemplate {
            kind: BotKind::Omp,
            default_id_prefix: "coder-omp".into(),
            default_display_name: "Coder (OMP)".into(),
            default_role: "coder".into(),
            description: "并行编码实现与多方案对照（OMP）".into(),
            default_system_prompt:
                "你是编码工程师（Coder/OMP）。专注代码质量、边界处理与测试验证。".into(),
            accent_color: "#14b8a6".into(),
            badge: "CODER".into(),
        },
        BotTemplate {
            kind: BotKind::Pi,
            default_id_prefix: "coder-pi".into(),
            default_display_name: "Coder (Pi)".into(),
            default_role: "coder".into(),
            description: "轻量高速编码与脚本排查（Pi）".into(),
            default_system_prompt:
                "你是编码工程师（Coder/Pi）。高效定位问题、实施最小改动并给出验证输出。".into(),
            accent_color: "#0ea5e9".into(),
            badge: "CODER".into(),
        },
        BotTemplate {
            kind: BotKind::Codex,
            default_id_prefix: "rev-codex".into(),
            default_display_name: "Reviewer (Codex)".into(),
            default_role: "reviewer".into(),
            description: "独立代码审查：逻辑正确性、并发边界与测试覆盖（Codex）".into(),
            default_system_prompt:
                "你是独立代码审查员（Reviewer/Codex）。只读审查代码与 diff，区分阻断项与优化建议。"
                    .into(),
            accent_color: "#f59e0b".into(),
            badge: "REVIEW".into(),
        },
        BotTemplate {
            kind: BotKind::Claude,
            default_id_prefix: "rev-claude".into(),
            default_display_name: "Reviewer (Claude)".into(),
            default_role: "reviewer".into(),
            description: "独立代码审查：架构契约、安全边界与可维护性（Claude Code）".into(),
            default_system_prompt:
                "你是独立代码审查员（Reviewer/Claude）。只读审查架构一致性、契约匹配与安全风险。"
                    .into(),
            accent_color: "#ec4899".into(),
            badge: "REVIEW".into(),
        },
    ]
}

/// 沿用 herdr-team 角色模板的默认初始 Bot 阵容
pub fn default_bot_profiles() -> Vec<BotProfileConfig> {
    vec![
        BotProfileConfig {
            id: "lead".into(),
            display_name: "Lead (AGY)".into(),
            role: "lead".into(),
            kind: BotKind::Agy,
            description: "主控决策：需求澄清、架构拆解、契约设计与结果汇总".into(),
            system_prompt: "你是团队主控（Lead）。负责需求澄清、任务拆解、契约设计与结果汇总，表达简洁结构化。".into(),
            extra_args: vec![],
            cwd: None,
        },
        BotProfileConfig {
            id: "coder-opencode".into(),
            display_name: "Coder (OpenCode)".into(),
            role: "coder".into(),
            kind: BotKind::Opencode,
            description: "主编码工程师：按契约实现改动并运行验证".into(),
            system_prompt: "你是编码工程师（Coder/OpenCode）。请按契约做最小改动、运行必要验证，并汇报改动文件与结果。".into(),
            extra_args: vec![],
            cwd: None,
        },
        BotProfileConfig {
            id: "coder-omp".into(),
            display_name: "Coder (OMP)".into(),
            role: "coder".into(),
            kind: BotKind::Omp,
            description: "备选/并行编码工程师：适合并行开发或切换实现方案".into(),
            system_prompt: "你是编码工程师（Coder/OMP）。专注高质量代码实现与验证，输出简洁结论与文件清单。".into(),
            extra_args: vec![],
            cwd: None,
        },
        BotProfileConfig {
            id: "rev-codex".into(),
            display_name: "Reviewer (Codex)".into(),
            role: "reviewer".into(),
            kind: BotKind::Codex,
            description: "独立代码审查：逻辑边界、并发状态机缺陷与测试覆盖".into(),
            system_prompt: "你是独立代码审查员（Reviewer/Codex）。只读审查代码与 diff，明确区分阻断项与优化建议。".into(),
            extra_args: vec![],
            cwd: None,
        },
        BotProfileConfig {
            id: "rev-claude".into(),
            display_name: "Reviewer (Claude)".into(),
            role: "reviewer".into(),
            kind: BotKind::Claude,
            description: "独立代码审查：架构一致性、契约匹配与安全边界".into(),
            system_prompt: "你是独立代码审查员（Reviewer/Claude）。只读审查架构一致性、契约匹配与隐性副作用。".into(),
            extra_args: vec![],
            cwd: None,
        },
    ]
}

fn default_host() -> String {
    "127.0.0.1".into()
}
fn default_port() -> u16 {
    3789
}
fn default_data_dir() -> String {
    ".herder-bot".into()
}
fn default_herdr_binary() -> String {
    env::var("HERDR_BIN_PATH")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "herdr".into())
}
fn default_hc_binary() -> String {
    "hc".into()
}
fn default_session_mode() -> SessionMode {
    SessionMode::Isolated
}
fn default_session_name() -> String {
    "herdr-bot".into()
}
fn default_shared_container() -> SharedContainer {
    SharedContainer::Workspace
}
fn default_workspace_label() -> String {
    "herdr-bot".into()
}
fn default_tab_label() -> String {
    "herdr-bot".into()
}
fn default_cwd() -> String {
    ".".into()
}
fn default_start_timeout_ms() -> u64 {
    45_000
}
fn default_prompt_timeout_ms() -> u64 {
    300_000
}
fn default_poll_interval_ms() -> u64 {
    1_200
}
fn default_runtime_backend() -> RuntimeBackend {
    RuntimeBackend::Herdr
}
fn default_role() -> String {
    "coder".into()
}
fn default_true() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_default_config_and_herdr_team_roles() {
        let cfg = AppConfig::from_toml_str("").expect("空配置应回退到默认值");
        assert_eq!(cfg.server.host, "127.0.0.1");
        assert_eq!(cfg.server.port, 3789);
        assert_eq!(cfg.herdr.session_mode, SessionMode::Isolated);
        assert_eq!(cfg.herdr.session_name, "herdr-bot");
        assert_eq!(cfg.herdr.shared_container, SharedContainer::Workspace);
        assert_eq!(cfg.bots.len(), 5);
        assert_eq!(cfg.bots[0].id, "lead");
        assert_eq!(cfg.bots[0].kind, BotKind::Agy);
        assert_eq!(cfg.bots[1].kind, BotKind::Opencode);
        assert_eq!(cfg.bots[2].kind, BotKind::Omp);
        assert_eq!(cfg.bots[3].kind, BotKind::Codex);
        assert_eq!(cfg.bots[4].kind, BotKind::Claude);
    }

    #[test]
    fn parse_shared_default_session_mode_toml() {
        let raw = r#"
[server]
host = "0.0.0.0"
port = 4001

[herdr]
session_mode = "shared_default"
shared_container = "tab"
tab_label = "bot-deck"
poll_interval_ms = 500

[[bots]]
id = "pi-helper"
display_name = "Pi Helper"
role = "coder"
kind = "pi"
extra_args = ["--fast"]
"#;
        let cfg = AppConfig::from_toml_str(raw).expect("应成功解析 shared_default 配置");
        assert_eq!(cfg.server.host, "0.0.0.0");
        assert_eq!(cfg.server.port, 4001);
        assert_eq!(cfg.herdr.session_mode, SessionMode::SharedDefault);
        assert_eq!(cfg.herdr.shared_container, SharedContainer::Tab);
        assert_eq!(cfg.herdr.tab_label, "bot-deck");
        assert_eq!(cfg.bots.len(), 1);
        assert_eq!(cfg.bots[0].kind, BotKind::Pi);
        assert_eq!(cfg.bots[0].extra_args, vec!["--fast"]);
    }

    #[test]
    fn reject_invalid_bot_id_and_duplicate_ids() {
        let bad_id = r#"
[[bots]]
id = "Bad_Upper"
display_name = "Bad"
kind = "codex"
"#;
        assert!(AppConfig::from_toml_str(bad_id).is_err());

        let dup_id = r#"
[[bots]]
id = "coder"
display_name = "A"
kind = "opencode"

[[bots]]
id = "coder"
display_name = "B"
kind = "omp"
"#;
        assert!(AppConfig::from_toml_str(dup_id).is_err());
    }

    #[test]
    fn reject_empty_session_name_in_isolated_mode() {
        let bad = r#"
[herdr]
session_mode = "isolated"
session_name = "   "
"#;
        assert!(AppConfig::from_toml_str(bad).is_err());
    }

    #[test]
    fn overrides_take_precedence() {
        let mut cfg = AppConfig::default();
        let overrides = ConfigOverrides {
            host: Some("127.0.0.1".into()),
            port: Some(4567),
            data_dir: Some("/tmp/hb-test".into()),
            session_mode: Some(SessionMode::SharedDefault),
            session_name: Some("custom-session".into()),
            shared_container: Some(SharedContainer::Tab),
            runtime: Some(RuntimeBackend::Mock),
        };
        cfg.apply_overrides(&overrides);
        cfg.validate().unwrap();
        assert_eq!(cfg.server.port, 4567);
        assert_eq!(cfg.herdr.session_mode, SessionMode::SharedDefault);
        assert_eq!(cfg.herdr.shared_container, SharedContainer::Tab);
        assert_eq!(cfg.herdr.runtime, RuntimeBackend::Mock);
    }

    #[test]
    fn builtin_templates_cover_all_six_kinds() {
        let templates = builtin_templates();
        let kinds: Vec<&str> = templates.iter().map(|t| t.kind.as_str()).collect();
        for required in ["agy", "claude", "codex", "opencode", "pi", "omp"] {
            assert!(
                kinds.contains(&required),
                "缺少内置模板: {}",
                required
            );
        }
    }
}
