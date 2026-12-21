use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 受支持的 6 种 Phase 1 Agent 工具类型
pub const SUPPORTED_KINDS: &[&str] = &["agy", "claude", "codex", "opencode", "pi", "omp"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotKind {
    Agy,
    Claude,
    Codex,
    Opencode,
    Pi,
    Omp,
}

impl BotKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            BotKind::Agy => "agy",
            BotKind::Claude => "claude",
            BotKind::Codex => "codex",
            BotKind::Opencode => "opencode",
            BotKind::Pi => "pi",
            BotKind::Omp => "omp",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "agy" => Some(BotKind::Agy),
            "claude" => Some(BotKind::Claude),
            "codex" => Some(BotKind::Codex),
            "opencode" => Some(BotKind::Opencode),
            "pi" => Some(BotKind::Pi),
            "omp" => Some(BotKind::Omp),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotStatus {
    Offline,
    Starting,
    Idle,
    Working,
    Blocked,
    Done,
    Unknown,
    Error,
}

impl BotStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            BotStatus::Offline => "offline",
            BotStatus::Starting => "starting",
            BotStatus::Idle => "idle",
            BotStatus::Working => "working",
            BotStatus::Blocked => "blocked",
            BotStatus::Done => "done",
            BotStatus::Unknown => "unknown",
            BotStatus::Error => "error",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "offline" => BotStatus::Offline,
            "starting" => BotStatus::Starting,
            "idle" => BotStatus::Idle,
            "working" => BotStatus::Working,
            "blocked" => BotStatus::Blocked,
            "done" => BotStatus::Done,
            "error" => BotStatus::Error,
            _ => BotStatus::Unknown,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BotTemplate {
    pub kind: BotKind,
    pub default_id_prefix: String,
    pub default_display_name: String,
    pub default_role: String,
    pub description: String,
    pub default_system_prompt: String,
    pub accent_color: String,
    pub badge: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BotRecord {
    pub id: String,
    pub display_name: String,
    pub role: String,
    pub kind: BotKind,
    pub description: String,
    pub system_prompt: String,
    pub extra_args: Vec<String>,
    pub cwd: String,
    pub agent_name: String,
    pub pane_id: Option<String>,
    pub workspace_id: Option<String>,
    pub tab_id: Option<String>,
    pub status: BotStatus,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoomKind {
    Dm,
    Group,
}

impl RoomKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            RoomKind::Dm => "dm",
            RoomKind::Group => "group",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw {
            "dm" => RoomKind::Dm,
            _ => RoomKind::Group,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoomRecord {
    pub id: String,
    pub kind: RoomKind,
    pub name: String,
    pub cwd: String,
    pub dm_bot_id: Option<String>,
    pub member_ids: Vec<String>,
    pub last_message_preview: Option<String>,
    pub last_message_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SenderType {
    User,
    Bot,
    System,
}

impl SenderType {
    pub fn as_str(&self) -> &'static str {
        match self {
            SenderType::User => "user",
            SenderType::Bot => "bot",
            SenderType::System => "system",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw {
            "user" => SenderType::User,
            "bot" => SenderType::Bot,
            _ => SenderType::System,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MessageRecord {
    pub id: i64,
    pub room_id: String,
    pub sender_type: SenderType,
    pub sender_id: String,
    pub sender_name: String,
    pub content: String,
    pub mentions: Vec<String>,
    pub meta: Value,
    pub created_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalStatus {
    Pending,
    Resolved,
    Dismissed,
}

impl ApprovalStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            ApprovalStatus::Pending => "pending",
            ApprovalStatus::Resolved => "resolved",
            ApprovalStatus::Dismissed => "dismissed",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw {
            "pending" => ApprovalStatus::Pending,
            "resolved" => ApprovalStatus::Resolved,
            _ => ApprovalStatus::Dismissed,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalRecord {
    pub id: String,
    pub bot_id: String,
    pub bot_display_name: String,
    pub room_id: Option<String>,
    pub pane_id: Option<String>,
    pub terminal_snapshot: String,
    pub status: ApprovalStatus,
    pub resolution: Option<String>,
    pub created_at: String,
    pub resolved_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TerminalSnapshot {
    pub bot_id: String,
    pub agent_name: String,
    pub pane_id: Option<String>,
    pub workspace_id: Option<String>,
    pub tab_id: Option<String>,
    pub status: BotStatus,
    pub source: String,
    pub text: String,
    pub truncated: bool,
    pub session_mode: String,
    pub session_target: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WsEvent {
    MessageCreated {
        message: MessageRecord,
    },
    BotStatus {
        bot: BotRecord,
    },
    DispatchUpdate {
        room_id: String,
        bot_id: String,
        bot_name: String,
        phase: String,
        detail: Option<String>,
    },
    ApprovalRequired {
        approval: ApprovalRecord,
    },
    ApprovalResolved {
        approval: ApprovalRecord,
    },
    RoomUpdated {
        room: RoomRecord,
    },
    ConfigUpdated {
        session_mode: String,
        session_name: String,
        shared_container: String,
        runtime_mode: String,
    },
}

/// 校验 Bot ID / Herdr agent 名称格式（符合 Herdr 规则 `^[a-z][a-z0-9_-]{0,31}$`）
pub fn is_valid_bot_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.is_empty() || bytes.len() > 32 {
        return false;
    }
    if !bytes[0].is_ascii_lowercase() {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
}

/// 生成合法的 Herdr agent_name（长度 <= 32）
pub fn derive_agent_name(bot_id: &str) -> String {
    let clean: String = bot_id
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let prefixed = format!("hb-{}", clean.trim_start_matches('-'));
    prefixed.chars().take(32).collect()
}
