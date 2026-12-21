use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex, RwLock};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use chrono::Utc;
use tokio::sync::{broadcast, Mutex as AsyncMutex};
use tracing::{error, info};
use uuid::Uuid;

use crate::config::{AppConfig, HerdrConfig, RuntimeBackend, SessionMode, SharedContainer};
use crate::hc::HcRuntime;
use crate::herdr::{
    extract_incremental_reply, HerdrCliRuntime, HerdrRuntime, LiveAgentBinding, MockHerdrRuntime,
    PromptOutcome, RuntimeHealth,
};
use crate::models::{
    ApprovalRecord, ApprovalStatus, BotRecord, BotStatus, MessageRecord, RoomKind, RoomRecord,
    SenderType, TerminalSnapshot, WsEvent,
};
use crate::router::route_message;
use crate::store::Store;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct HerdrEventCallback {
    #[serde(default, alias = "type")]
    pub event: Option<String>,
    pub pane_id: Option<String>,
    pub workspace_id: Option<String>,
    pub agent_name: Option<String>,
    pub bot_id: Option<String>,
    #[serde(alias = "status")]
    pub agent_status: String,
    pub terminal_snapshot: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct HerdrEventOutcome {
    pub matched_bot_id: Option<String>,
    pub status: BotStatus,
    pub approval_id: Option<String>,
}

pub struct Orchestrator {
    pub store: Arc<Store>,
    pub config: RwLock<AppConfig>,
    pub config_path: Option<PathBuf>,
    runtime: RwLock<Arc<dyn HerdrRuntime>>,
    events_tx: broadcast::Sender<WsEvent>,
    /// 单 Bot 维度的串行锁，确保同一 Bot 顺序处理、不同 Bot 完全并行
    bot_locks: StdMutex<HashMap<String, Arc<AsyncMutex<()>>>>,
    /// 记录每个 Bot 最近活跃关联的 room_id，便于 blocked 弹窗自动关联聊天窗口
    active_bot_room: StdMutex<HashMap<String, String>>,
}

fn build_runtime(kind: RuntimeBackend) -> Arc<dyn HerdrRuntime> {
    match kind {
        RuntimeBackend::Herdr => Arc::new(HerdrCliRuntime::new()),
        RuntimeBackend::Hc => Arc::new(HcRuntime::new()),
        RuntimeBackend::Mock => Arc::new(MockHerdrRuntime::new(220)),
    }
}

impl Orchestrator {
    pub fn new(
        store: Arc<Store>,
        config: AppConfig,
        config_path: Option<PathBuf>,
        custom_runtime: Option<Arc<dyn HerdrRuntime>>,
    ) -> Arc<Self> {
        let runtime: Arc<dyn HerdrRuntime> = custom_runtime.unwrap_or_else(|| build_runtime(config.herdr.runtime));
        let (events_tx, _) = broadcast::channel(512);

        Arc::new(Self {
            store,
            config: RwLock::new(config),
            config_path,
            runtime: RwLock::new(runtime),
            events_tx,
            bot_locks: StdMutex::new(HashMap::new()),
            active_bot_room: StdMutex::new(HashMap::new()),
        })
    }

    fn active_runtime(&self) -> Arc<dyn HerdrRuntime> {
        self.runtime.read().unwrap().clone()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<WsEvent> {
        self.events_tx.subscribe()
    }

    pub fn broadcast(&self, event: WsEvent) {
        let _ = self.events_tx.send(event);
    }

    pub fn herdr_config(&self) -> HerdrConfig {
        self.config.read().unwrap().herdr.clone()
    }

    pub fn app_config(&self) -> AppConfig {
        self.config.read().unwrap().clone()
    }

    pub async fn health(&self) -> RuntimeHealth {
        let cfg = self.herdr_config();
        self.active_runtime().health_check(&cfg).await
    }

    /// 运行时切换 Herdr 会话模式（isolated <-> shared_default）及运行后端（herdr <-> hc）并清空旧会话绑定
    pub async fn switch_session_mode(
        &self,
        session_mode: SessionMode,
        session_name: Option<String>,
        shared_container: Option<SharedContainer>,
        persist_to_file: bool,
    ) -> Result<HerdrConfig> {
        self.switch_runtime_and_session(
            session_mode,
            session_name,
            shared_container,
            None,
            persist_to_file,
        )
        .await
    }

    pub async fn switch_runtime_and_session(
        &self,
        session_mode: SessionMode,
        session_name: Option<String>,
        shared_container: Option<SharedContainer>,
        runtime_override: Option<RuntimeBackend>,
        persist_to_file: bool,
    ) -> Result<HerdrConfig> {
        let updated_herdr = {
            let mut cfg = self.config.write().unwrap();
            cfg.herdr.session_mode = session_mode;
            if let Some(name) = session_name {
                if !name.trim().is_empty() {
                    cfg.herdr.session_name = name.trim().to_string();
                }
            }
            if let Some(container) = shared_container {
                cfg.herdr.shared_container = container;
            }
            if let Some(rt) = runtime_override {
                cfg.herdr.runtime = rt;
            }
            cfg.validate()?;
            cfg.herdr.clone()
        };

        if let Some(rt_kind) = runtime_override {
            *self.runtime.write().unwrap() = build_runtime(rt_kind);
        }

        self.store.reset_all_bot_bindings()?;
        for bot in self.store.list_bots()? {
            self.broadcast(WsEvent::BotStatus { bot });
        }

        if persist_to_file {
            if let Some(ref path) = self.config_path {
                // 仅增量更新配置文件中的会话模式与显式切换的后端字段，避免将 CLI/ENV 临时覆盖的 port/data_dir/mock 写脏配置
                let mut doc: toml::Value = if path.exists() {
                    let existing = fs::read_to_string(path)
                        .with_context(|| format!("读取配置文件失败: {}", path.display()))?;
                    toml::from_str(&existing)
                        .with_context(|| format!("解析原配置文件失败: {}", path.display()))?
                } else {
                    toml::Value::try_from(self.app_config())?
                };
                if let Some(root) = doc.as_table_mut() {
                    let herdr_tbl = root
                        .entry("herdr")
                        .or_insert_with(|| toml::Value::Table(toml::map::Map::new()));
                    if let Some(tbl) = herdr_tbl.as_table_mut() {
                        tbl.insert(
                            "session_mode".into(),
                            toml::Value::String(updated_herdr.session_mode.as_str().into()),
                        );
                        tbl.insert(
                            "session_name".into(),
                            toml::Value::String(updated_herdr.session_name.clone()),
                        );
                        tbl.insert(
                            "shared_container".into(),
                            toml::Value::String(updated_herdr.shared_container.as_str().into()),
                        );
                        if let Some(rt) = runtime_override {
                            if rt != RuntimeBackend::Mock {
                                tbl.insert(
                                    "runtime".into(),
                                    toml::Value::String(rt.as_str().into()),
                                );
                            }
                        }
                    }
                }
                let toml_str = toml::to_string_pretty(&doc)?;
                fs::write(path, toml_str)
                    .with_context(|| format!("写回配置文件失败: {}", path.display()))?;
            }
        }

        self.broadcast(WsEvent::ConfigUpdated {
            session_mode: updated_herdr.session_mode.as_str().into(),
            session_name: updated_herdr.session_name.clone(),
            shared_container: updated_herdr.shared_container.as_str().into(),
            runtime_mode: updated_herdr.runtime.as_str().into(),
        });

        Ok(updated_herdr)
    }

    /// 接收 Herdr 插件 `pane.agent_status_changed` 事件回调：毫秒级同步状态并在 blocked 时立即推送审批弹窗
    pub async fn handle_herdr_status_event(
        &self,
        payload: HerdrEventCallback,
    ) -> Result<HerdrEventOutcome> {
        let new_status = BotStatus::parse(&payload.agent_status);
        let bots = self.store.list_bots()?;

        // 1. 优先通过 bot_id / agent_name / 已绑定的 pane_id 查找 Bot
        let mut matched = if let Some(ref bid) = payload.bot_id {
            bots.iter().find(|b| b.id == *bid).cloned()
        } else {
            None
        };

        if matched.is_none() {
            if let Some(ref aname) = payload.agent_name {
                matched = bots.iter().find(|b| b.agent_name == *aname).cloned();
            }
        }

        if matched.is_none() {
            if let Some(ref pid) = payload.pane_id {
                matched = bots
                    .iter()
                    .find(|b| b.pane_id.as_deref() == Some(pid.as_str()))
                    .cloned();
            }
        }

        // 2. 若仅带 pane_id 且数据库尚未绑定，尝试向运行时反查该 pane 的 agent_name
        if matched.is_none() {
            if let Some(ref pid) = payload.pane_id {
                let cfg = self.herdr_config();
                if let Ok(live_agents) = self.active_runtime().list_agents(&cfg).await {
                    if let Some(live) = live_agents.into_iter().find(|a| a.pane_id == *pid) {
                        if let Some(ref live_name) = live.name {
                            matched = bots.iter().find(|b| b.agent_name == *live_name).cloned();
                        }
                    }
                }
            }
        }

        let Some(bot) = matched else {
            return Ok(HerdrEventOutcome {
                matched_bot_id: None,
                status: new_status,
                approval_id: None,
            });
        };

        let pane_id = payload.pane_id.as_deref().or(bot.pane_id.as_deref());
        let ws_id = payload
            .workspace_id
            .as_deref()
            .or(bot.workspace_id.as_deref());
        let updated = self.store.update_bot_binding(
            &bot.id,
            pane_id,
            ws_id,
            bot.tab_id.as_deref(),
            new_status,
        )?;
        self.broadcast(WsEvent::BotStatus {
            bot: updated.clone(),
        });

        let mut approval_id = None;
        if new_status == BotStatus::Blocked {
            let apr = self
                .capture_blocked_approval_with_snapshot(
                    &updated,
                    None,
                    payload.terminal_snapshot.as_deref(),
                )
                .await?;
            approval_id = Some(apr.id);
        } else if bot.status == BotStatus::Blocked {
            let resolved = self
                .store
                .auto_resolve_pending_for_bot(&bot.id, "Herdr 事件通知终端已离开 blocked")?;
            for apr in resolved {
                self.broadcast(WsEvent::ApprovalResolved { approval: apr });
            }
        }

        Ok(HerdrEventOutcome {
            matched_bot_id: Some(updated.id),
            status: new_status,
            approval_id,
        })
    }

    /// 手动启动（或确保在线）某个 Bot
    pub async fn start_bot(self: &Arc<Self>, bot_id: &str) -> Result<BotRecord> {
        let bot = self
            .store
            .get_bot(bot_id)?
            .ok_or_else(|| anyhow::anyhow!("Bot '{}' 不存在", bot_id))?;
        let lock = self.bot_lock(bot_id);
        let _guard = lock.lock().await;

        let starting = self.store.update_bot_status(bot_id, BotStatus::Starting)?;
        self.broadcast(WsEvent::BotStatus { bot: starting });

        let cfg = self.herdr_config();
        match self.active_runtime().ensure_bot_running(&cfg, &bot, &bot.cwd).await {
            Ok(binding) => {
                let updated = self.store.update_bot_binding(
                    bot_id,
                    Some(&binding.pane_id),
                    Some(&binding.workspace_id),
                    Some(&binding.tab_id),
                    binding.status,
                )?;
                self.broadcast(WsEvent::BotStatus {
                    bot: updated.clone(),
                });
                if binding.status == BotStatus::Blocked {
                    let _ = self.capture_blocked_approval(&updated, None).await;
                }
                Ok(updated)
            }
            Err(err) => {
                let failed = self.store.update_bot_status(bot_id, BotStatus::Error)?;
                self.broadcast(WsEvent::BotStatus { bot: failed });
                Err(err)
            }
        }
    }

    /// 向正在运行的 Bot 发送 Ctrl+C 中断
    pub async fn stop_bot(&self, bot_id: &str) -> Result<BotRecord> {
        let bot = self
            .store
            .get_bot(bot_id)?
            .ok_or_else(|| anyhow::anyhow!("Bot '{}' 不存在", bot_id))?;
        let cfg = self.herdr_config();
        let keys = vec!["ctrl+c".to_string()];
        let _ = self
            .active_runtime()
            .send_keys(&cfg, &bot.agent_name, bot.pane_id.as_deref(), &keys)
            .await;
        let updated = self.store.update_bot_status(bot_id, BotStatus::Idle)?;
        self.broadcast(WsEvent::BotStatus {
            bot: updated.clone(),
        });
        Ok(updated)
    }

    /// 读取 Bot 对应的真实 Herdr 终端输出
    pub async fn read_bot_terminal(
        &self,
        bot_id: &str,
        source: &str,
        lines: usize,
    ) -> Result<TerminalSnapshot> {
        let mut bot = self
            .store
            .get_bot(bot_id)?
            .ok_or_else(|| anyhow::anyhow!("Bot '{}' 不存在", bot_id))?;
        let cfg = self.herdr_config();
        let session_target = match cfg.session_mode {
            SessionMode::Isolated => format!("session:{}", cfg.session_name),
            SessionMode::SharedDefault => format!(
                "default/{}:{}",
                cfg.shared_container.as_str(),
                match cfg.shared_container {
                    SharedContainer::Workspace => &cfg.workspace_label,
                    SharedContainer::Tab => &cfg.tab_label,
                }
            ),
        };

        // 顺带刷新在线状态
        if let Ok(Some(live)) = self.active_runtime().get_agent(&cfg, &bot.agent_name).await {
            if live.status != bot.status || bot.pane_id.as_deref() != Some(live.pane_id.as_str()) {
                if let Ok(updated) = self.store.update_bot_binding(
                    &bot.id,
                    Some(&live.pane_id),
                    Some(&live.workspace_id),
                    Some(&live.tab_id),
                    live.status,
                ) {
                    bot = updated;
                }
            }
        }

        let (text, truncated, resolved_source) = match self
            .active_runtime()
            .read_terminal(
                &cfg,
                &bot.agent_name,
                bot.pane_id.as_deref(),
                source,
                lines.clamp(20, 400),
            )
            .await
        {
            Ok(out) => (out.text, out.truncated, out.source),
            Err(err) => (
                format!(
                    "[未连接到该 Bot 的 Herdr 终端]\n原因: {}\n提示: 点击「启动 Bot」或在聊天中呼叫 @{} 后将自动创建 Herdr 终端。",
                    err, bot.id
                ),
                false,
                source.to_string(),
            ),
        };

        Ok(TerminalSnapshot {
            bot_id: bot.id,
            agent_name: bot.agent_name,
            pane_id: bot.pane_id,
            workspace_id: bot.workspace_id,
            tab_id: bot.tab_id,
            status: bot.status,
            source: resolved_source,
            text,
            truncated,
            session_mode: cfg.session_mode.as_str().into(),
            session_target,
            updated_at: Utc::now().to_rfc3339(),
        })
    }

    /// 手动向 Bot 终端发送按键或输入文本
    pub async fn send_terminal_input(
        &self,
        bot_id: &str,
        keys: Option<Vec<String>>,
        text: Option<String>,
        press_enter: bool,
    ) -> Result<()> {
        let bot = self
            .store
            .get_bot(bot_id)?
            .ok_or_else(|| anyhow::anyhow!("Bot '{}' 不存在", bot_id))?;
        let cfg = self.herdr_config();

        if let Some(text_val) = text {
            let pane_id = bot
                .pane_id
                .as_deref()
                .ok_or_else(|| anyhow::anyhow!("Bot '{}' 尚未绑定 pane_id", bot_id))?;
            self.active_runtime()
                .send_text(&cfg, pane_id, &text_val, press_enter)
                .await?;
        } else if let Some(keys_val) = keys {
            self.active_runtime()
                .send_keys(&cfg, &bot.agent_name, bot.pane_id.as_deref(), &keys_val)
                .await?;
        } else {
            bail!("必须提供 keys 或 text");
        }
        Ok(())
    }

    /// 用户在单聊或群聊发送消息：持久化并并行派发给命中的所有目标 Bot
    pub async fn post_user_message(
        self: &Arc<Self>,
        room_id: &str,
        content: &str,
    ) -> Result<(MessageRecord, Vec<String>)> {
        let trimmed = content.trim();
        if trimmed.is_empty() {
            bail!("消息内容不能为空");
        }

        let room = self
            .store
            .get_room(room_id)?
            .ok_or_else(|| anyhow::anyhow!("会话 '{}' 不存在", room_id))?;
        let bots = self.store.list_bots()?;
        let decision = route_message(&room, &bots, trimmed);

        let user_msg = self.store.insert_message(
            &room.id,
            SenderType::User,
            "user",
            "你",
            trimmed,
            &decision.target_bot_ids,
            serde_json::json!({
                "is_broadcast": decision.is_broadcast,
                "unknown_mentions": decision.unknown_mentions,
            }),
        )?;
        self.broadcast(WsEvent::MessageCreated {
            message: user_msg.clone(),
        });
        if let Ok(Some(updated_room)) = self.store.get_room(&room.id) {
            self.broadcast(WsEvent::RoomUpdated { room: updated_room });
        }

        // 群聊未命中任何 Bot 时，给出友好引导提示
        if room.kind == RoomKind::Group && decision.target_bot_ids.is_empty() {
            let available = room
                .member_ids
                .iter()
                .map(|id| format!("@{}", id))
                .collect::<Vec<_>>()
                .join(" ");
            let hint = if !decision.unknown_mentions.is_empty() {
                format!(
                    "未在当前群聊中找到成员：{}。可呼叫的群成员：{}（或使用 @all）。",
                    decision
                        .unknown_mentions
                        .iter()
                        .map(|m| format!("@{}", m))
                        .collect::<Vec<_>>()
                        .join(" "),
                    if available.is_empty() {
                        "（暂无成员，请先在右上角添加群成员）".into()
                    } else {
                        available
                    }
                )
            } else {
                format!(
                    "群聊采用显式路由，本条消息未 @ 任何 Bot。如需触发回复请使用 {} 或 @all。",
                    if available.is_empty() {
                        "（请先添加群成员）".into()
                    } else {
                        available
                    }
                )
            };

            let sys_msg = self.store.insert_message(
                &room.id,
                SenderType::System,
                "system",
                "路由提示",
                &hint,
                &[],
                serde_json::json!({"kind": "routing_hint"}),
            )?;
            self.broadcast(WsEvent::MessageCreated { message: sys_msg });
            return Ok((user_msg, vec![]));
        }

        // 对命中的每个 Bot 独立 spawn，实现同一消息多 Bot 真正并行执行
        let targets = decision.target_bot_ids.clone();
        for bot_id in &targets {
            let orch = Arc::clone(self);
            let r = room.clone();
            let bid = bot_id.clone();
            let msg = user_msg.clone();
            tokio::spawn(async move {
                if let Err(err) = orch.dispatch_single_bot(r, bid.clone(), msg).await {
                    error!(bot_id = %bid, error = %err, "Bot 派发执行失败");
                }
            });
        }

        Ok((user_msg, targets))
    }

    async fn dispatch_single_bot(
        self: Arc<Self>,
        room: RoomRecord,
        bot_id: String,
        trigger_msg: MessageRecord,
    ) -> Result<()> {
        let bot = match self.store.get_bot(&bot_id)? {
            Some(b) => b,
            None => bail!("Bot '{}' 不存在", bot_id),
        };

        self.broadcast(WsEvent::DispatchUpdate {
            room_id: room.id.clone(),
            bot_id: bot.id.clone(),
            bot_name: bot.display_name.clone(),
            phase: "queued".into(),
            detail: Some("排队等待 Bot 空闲".into()),
        });

        let lock = self.bot_lock(&bot_id);
        let _guard = lock.lock().await;

        {
            let mut map = self.active_bot_room.lock().unwrap();
            map.insert(bot_id.clone(), room.id.clone());
        }

        let cfg = self.herdr_config();
        let target_cwd = if !room.cwd.trim().is_empty() {
            room.cwd.clone()
        } else {
            bot.cwd.clone()
        };

        // 1. 确保 Herdr Agent 启动在线
        self.broadcast(WsEvent::DispatchUpdate {
            room_id: room.id.clone(),
            bot_id: bot.id.clone(),
            bot_name: bot.display_name.clone(),
            phase: "starting".into(),
            detail: Some("准备 Herdr 终端与 Agent...".into()),
        });
        let starting_bot = self.store.update_bot_status(&bot.id, BotStatus::Starting)?;
        self.broadcast(WsEvent::BotStatus { bot: starting_bot });

        let binding = match self.active_runtime().ensure_bot_running(&cfg, &bot, &target_cwd).await {
            Ok(b) => b,
            Err(err) => {
                let err_bot = self.store.update_bot_status(&bot.id, BotStatus::Error)?;
                self.broadcast(WsEvent::BotStatus { bot: err_bot });
                self.emit_bot_error(&room.id, &bot, &format!("启动 Herdr Agent 失败：{}", err))?;
                return Err(err);
            }
        };

        let mut live_bot = self.store.update_bot_binding(
            &bot.id,
            Some(&binding.pane_id),
            Some(&binding.workspace_id),
            Some(&binding.tab_id),
            binding.status,
        )?;
        self.broadcast(WsEvent::BotStatus {
            bot: live_bot.clone(),
        });

        // 如果启动时就遇到审批弹窗，先交由人类确认
        if binding.status == BotStatus::Blocked {
            self.handle_blocked_and_wait(&cfg, &live_bot, &room.id, cfg.prompt_timeout_ms)
                .await?;
        }

        // 2. 构造增量上下文 Prompt + 回执文件路径
        let delta_messages =
            self.store
                .list_delta_messages_for_bot(&room.id, &bot.id, trigger_msg.id, 16)?;
        let receipt_path = self.prepare_receipt_path(&bot.id)?;
        let prompt = build_agent_prompt(&room, &live_bot, &delta_messages, &trigger_msg, &receipt_path);

        // 3. 发送前抓取终端快照作为增量 diff 基线
        let before_snapshot = self
            .active_runtime()
            .read_terminal(
                &cfg,
                &live_bot.agent_name,
                Some(&binding.pane_id),
                "recent-unwrapped",
                120,
            )
            .await
            .map(|o| o.text)
            .unwrap_or_default();

        live_bot = self.store.update_bot_status(&bot.id, BotStatus::Working)?;
        self.broadcast(WsEvent::BotStatus {
            bot: live_bot.clone(),
        });
        self.broadcast(WsEvent::DispatchUpdate {
            room_id: room.id.clone(),
            bot_id: bot.id.clone(),
            bot_name: bot.display_name.clone(),
            phase: "working".into(),
            detail: Some("正在思考与执行...".into()),
        });

        let outcome = match self
            .active_runtime()
            .send_prompt(&cfg, &binding, &prompt, cfg.prompt_timeout_ms)
            .await
        {
            Ok(o) => o,
            Err(err) => {
                let err_bot = self.store.update_bot_status(&bot.id, BotStatus::Error)?;
                self.broadcast(WsEvent::BotStatus { bot: err_bot });
                self.emit_bot_error(&room.id, &bot, &format!("发送任务到 Herdr 失败：{}", err))?;
                return Err(err);
            }
        };

        // 4. 若执行期间进入 blocked，弹窗通知人类确认并等待收敛
        let final_status = match outcome {
            PromptOutcome::Settled(st) => st,
            PromptOutcome::Blocked => {
                self.handle_blocked_and_wait(&cfg, &live_bot, &room.id, cfg.prompt_timeout_ms)
                    .await?
            }
        };

        // 5. 提取干净回复（优先回执文件，否则终端增量输出）
        let reply_text = self
            .extract_reply(&cfg, &binding, &before_snapshot, &receipt_path)
            .await;

        let settled_bot = self.store.update_bot_status(&bot.id, final_status)?;
        self.broadcast(WsEvent::BotStatus { bot: settled_bot });

        let bot_msg = self.store.insert_message(
            &room.id,
            SenderType::Bot,
            &bot.id,
            &bot.display_name,
            &reply_text,
            &[],
            serde_json::json!({
                "kind": bot.kind.as_str(),
                "role": bot.role,
                "pane_id": binding.pane_id,
                "trigger_message_id": trigger_msg.id,
            }),
        )?;
        let _ = self.store.mark_bot_seen(&room.id, &bot.id, bot_msg.id);

        self.broadcast(WsEvent::MessageCreated { message: bot_msg });
        if let Ok(Some(updated_room)) = self.store.get_room(&room.id) {
            self.broadcast(WsEvent::RoomUpdated { room: updated_room });
        }
        self.broadcast(WsEvent::DispatchUpdate {
            room_id: room.id.clone(),
            bot_id: bot.id.clone(),
            bot_name: bot.display_name.clone(),
            phase: "done".into(),
            detail: None,
        });

        Ok(())
    }

    async fn handle_blocked_and_wait(
        &self,
        cfg: &HerdrConfig,
        bot: &BotRecord,
        room_id: &str,
        timeout_ms: u64,
    ) -> Result<BotStatus> {
        let blocked_bot = self.store.update_bot_status(&bot.id, BotStatus::Blocked)?;
        self.broadcast(WsEvent::BotStatus {
            bot: blocked_bot.clone(),
        });
        self.broadcast(WsEvent::DispatchUpdate {
            room_id: room_id.to_string(),
            bot_id: bot.id.clone(),
            bot_name: bot.display_name.clone(),
            phase: "blocked".into(),
            detail: Some("等待用户确认放行...".into()),
        });

        self.capture_blocked_approval(&blocked_bot, Some(room_id))
            .await?;

        // 等待用户点击弹窗放行后终端恢复并收敛
        let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            tokio::time::sleep(Duration::from_millis(400)).await;
            if let Ok(Some(live)) = self.active_runtime().get_agent(cfg, &bot.agent_name).await {
                if live.status != BotStatus::Blocked {
                    let resolved = self
                        .store
                        .auto_resolve_pending_for_bot(&bot.id, "终端状态已离开 blocked")?;
                    for apr in resolved {
                        self.broadcast(WsEvent::ApprovalResolved { approval: apr });
                    }
                    if matches!(live.status, BotStatus::Idle | BotStatus::Done) {
                        return Ok(live.status);
                    }
                    // 回到 working 后继续等待本次任务完成
                    let remain = deadline
                        .saturating_duration_since(tokio::time::Instant::now())
                        .as_millis() as u64;
                    if remain == 0 {
                        return Ok(live.status);
                    }
                    let settled = self
                        .active_runtime()
                        .wait_settled(cfg, &bot.agent_name, remain)
                        .await
                        .unwrap_or(BotStatus::Idle);
                    if settled == BotStatus::Blocked {
                        self.capture_blocked_approval(&blocked_bot, Some(room_id))
                            .await?;
                        continue;
                    }
                    return Ok(settled);
                }
            }
            if tokio::time::Instant::now() >= deadline {
                return Ok(BotStatus::Blocked);
            }
        }
    }

    /// 用户在 Web 审批弹窗点击确认/拒绝/自定义输入
    pub async fn resolve_approval(
        &self,
        approval_id: &str,
        action: &str,
        custom_keys: Option<Vec<String>>,
        custom_text: Option<String>,
    ) -> Result<ApprovalRecord> {
        let approval = self
            .store
            .get_approval(approval_id)?
            .ok_or_else(|| anyhow::anyhow!("审批单 '{}' 不存在", approval_id))?;

        let bot = self
            .store
            .get_bot(&approval.bot_id)?
            .ok_or_else(|| anyhow::anyhow!("关联 Bot '{}' 不存在", approval.bot_id))?;
        let cfg = self.herdr_config();

        let rt = self.active_runtime();
        let (status, resolution_label) = match action {
            "approve" | "enter" => {
                rt.send_keys(
                    &cfg,
                    &bot.agent_name,
                    bot.pane_id.as_deref(),
                    &["enter".into()],
                )
                .await?;
                (ApprovalStatus::Resolved, "用户点击确认放行（Enter）".to_string())
            }
            "approve_y" => {
                rt.send_keys(
                    &cfg,
                    &bot.agent_name,
                    bot.pane_id.as_deref(),
                    &["y".into(), "enter".into()],
                )
                .await?;
                (ApprovalStatus::Resolved, "用户点击确认放行（y + Enter）".to_string())
            }
            "reject" | "esc" => {
                rt.send_keys(
                    &cfg,
                    &bot.agent_name,
                    bot.pane_id.as_deref(),
                    &["esc".into()],
                )
                .await?;
                (ApprovalStatus::Resolved, "用户拒绝/取消操作（Esc）".to_string())
            }
            "reject_n" => {
                rt.send_keys(
                    &cfg,
                    &bot.agent_name,
                    bot.pane_id.as_deref(),
                    &["n".into(), "enter".into()],
                )
                .await?;
                (ApprovalStatus::Resolved, "用户拒绝操作（n + Enter）".to_string())
            }
            "custom_keys" => {
                let keys = custom_keys.unwrap_or_default();
                if keys.is_empty() {
                    bail!("custom_keys 不能为空");
                }
                rt.send_keys(&cfg, &bot.agent_name, bot.pane_id.as_deref(), &keys)
                    .await?;
                (
                    ApprovalStatus::Resolved,
                    format!("用户发送按键：{}", keys.join(" ")),
                )
            }
            "custom_text" => {
                let text = custom_text.unwrap_or_default();
                let pane_id = bot
                    .pane_id
                    .as_deref()
                    .or(approval.pane_id.as_deref())
                    .ok_or_else(|| anyhow::anyhow!("未找到 pane_id"))?;
                rt.send_text(&cfg, pane_id, &text, true).await?;
                (
                    ApprovalStatus::Resolved,
                    format!("用户发送文本并回车：{}", text),
                )
            }
            "dismiss" => (ApprovalStatus::Dismissed, "用户关闭提醒（未发送按键）".to_string()),
            other => bail!("不支持的审批动作: {}", other),
        };

        let updated = self
            .store
            .resolve_approval(approval_id, status, &resolution_label)?;
        self.broadcast(WsEvent::ApprovalResolved {
            approval: updated.clone(),
        });

        // 在对应聊天室追加一条透明的审计提示
        if let Some(ref room_id) = updated.room_id {
            if let Ok(sys_msg) = self.store.insert_message(
                room_id,
                SenderType::System,
                "approval",
                "审批中心",
                &format!("@{} 阻塞确认已处理：{}", bot.id, resolution_label),
                &[],
                serde_json::json!({
                    "kind": "approval_resolved",
                    "approval_id": updated.id,
                    "bot_id": bot.id,
                }),
            ) {
                self.broadcast(WsEvent::MessageCreated { message: sys_msg });
            }
        }

        // 立即刷新一次 Bot 状态
        if let Ok(Some(live)) = self.active_runtime().get_agent(&cfg, &bot.agent_name).await {
            if let Ok(b) = self.store.update_bot_status(&bot.id, live.status) {
                self.broadcast(WsEvent::BotStatus { bot: b });
            }
        }

        Ok(updated)
    }

    async fn capture_blocked_approval(
        &self,
        bot: &BotRecord,
        room_id_override: Option<&str>,
    ) -> Result<ApprovalRecord> {
        self.capture_blocked_approval_with_snapshot(bot, room_id_override, None)
            .await
    }

    async fn capture_blocked_approval_with_snapshot(
        &self,
        bot: &BotRecord,
        room_id_override: Option<&str>,
        snapshot_override: Option<&str>,
    ) -> Result<ApprovalRecord> {
        let cfg = self.herdr_config();
        let snapshot = match snapshot_override.filter(|s| !s.trim().is_empty()) {
            Some(s) => s.to_string(),
            None => self
                .active_runtime()
                .read_terminal(&cfg, &bot.agent_name, bot.pane_id.as_deref(), "visible", 80)
                .await
                .map(|o| o.text)
                .unwrap_or_else(|_| "（未能读取 visible 终端画面，请展开右侧实时终端查看）".into()),
        };

        let inferred_room = room_id_override.map(String::from).or_else(|| {
            self.active_bot_room
                .lock()
                .unwrap()
                .get(&bot.id)
                .cloned()
        });

        let (approval, is_new) = self.store.upsert_pending_approval(
            &bot.id,
            inferred_room.as_deref(),
            bot.pane_id.as_deref(),
            &snapshot,
        )?;

        if is_new {
            info!(bot_id = %bot.id, approval_id = %approval.id, "检测到 Herdr Agent 进入 blocked，推送 Web 确认弹窗");
            self.broadcast(WsEvent::ApprovalRequired {
                approval: approval.clone(),
            });
            if let Some(ref rid) = inferred_room {
                if let Ok(sys_msg) = self.store.insert_message(
                    rid,
                    SenderType::System,
                    "approval",
                    "审批提醒",
                    &format!(
                        "@{} 进入 blocked 状态，正在等待你的确认放行（可点击弹窗或顶部待处理提醒）。",
                        bot.id
                    ),
                    &[],
                    serde_json::json!({
                        "kind": "approval_required",
                        "approval_id": approval.id,
                        "bot_id": bot.id,
                    }),
                ) {
                    self.broadcast(WsEvent::MessageCreated { message: sys_msg });
                }
            }
        }

        Ok(approval)
    }

    async fn extract_reply(
        &self,
        cfg: &HerdrConfig,
        binding: &LiveAgentBinding,
        before_snapshot: &str,
        receipt_path: &Path,
    ) -> String {
        if let Ok(content) = fs::read_to_string(receipt_path) {
            let trimmed = content.trim().to_string();
            let _ = fs::remove_file(receipt_path);
            if !trimmed.is_empty() {
                return trimmed;
            }
        }

        match self
            .active_runtime()
            .read_terminal(
                cfg,
                &binding.agent_name,
                Some(&binding.pane_id),
                "recent-unwrapped",
                180,
            )
            .await
        {
            Ok(out) => {
                let marker = receipt_path.file_name().and_then(|n| n.to_str());
                extract_incremental_reply(before_snapshot, &out.text, marker)
            }
            Err(err) => format!("（任务已结束，但读取终端输出失败：{}）", err),
        }
    }

    fn emit_bot_error(&self, room_id: &str, bot: &BotRecord, detail: &str) -> Result<()> {
        let msg = self.store.insert_message(
            room_id,
            SenderType::System,
            &bot.id,
            &format!("{}（异常）", bot.display_name),
            detail,
            &[],
            serde_json::json!({"kind": "bot_error", "bot_id": bot.id}),
        )?;
        self.broadcast(WsEvent::MessageCreated { message: msg });
        self.broadcast(WsEvent::DispatchUpdate {
            room_id: room_id.to_string(),
            bot_id: bot.id.clone(),
            bot_name: bot.display_name.clone(),
            phase: "error".into(),
            detail: Some(detail.to_string()),
        });
        Ok(())
    }

    fn prepare_receipt_path(&self, bot_id: &str) -> Result<PathBuf> {
        let data_dir = self.config.read().unwrap().server.data_dir.clone();
        let receipts_dir = PathBuf::from(data_dir).join("receipts");
        fs::create_dir_all(&receipts_dir)?;
        let abs = fs::canonicalize(&receipts_dir).unwrap_or(receipts_dir);
        Ok(abs.join(format!("{}-{}.md", bot_id, &Uuid::new_v4().to_string()[..8])))
    }

    fn bot_lock(&self, bot_id: &str) -> Arc<AsyncMutex<()>> {
        let mut map = self.bot_locks.lock().unwrap();
        map.entry(bot_id.to_string())
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone()
    }

    /// 启动后台巡检任务：实时同步 Herdr 状态变化并在发现 blocked 时主动弹窗
    pub fn spawn_watcher(self: &Arc<Self>) {
        let orch = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                let cfg = orch.herdr_config();
                let interval = cfg.poll_interval_ms.max(400);
                tokio::time::sleep(Duration::from_millis(interval)).await;

                if let Err(err) = orch.poll_once(&cfg).await {
                    tracing::debug!(error = %err, "herdr watcher poll skipped");
                }
            }
        });
    }

    async fn poll_once(&self, cfg: &HerdrConfig) -> Result<()> {
        let live_agents = self.active_runtime().list_agents(cfg).await?;
        let live_map: HashMap<String, _> = live_agents
            .into_iter()
            .filter_map(|a| a.name.clone().map(|n| (n, a)))
            .collect();

        let bots = self.store.list_bots()?;
        for bot in bots {
            if let Some(live) = live_map.get(&bot.agent_name) {
                let changed = live.status != bot.status
                    || bot.pane_id.as_deref() != Some(live.pane_id.as_str());
                if changed {
                    let updated = self.store.update_bot_binding(
                        &bot.id,
                        Some(&live.pane_id),
                        Some(&live.workspace_id),
                        Some(&live.tab_id),
                        live.status,
                    )?;
                    self.broadcast(WsEvent::BotStatus {
                        bot: updated.clone(),
                    });
                    if live.status == BotStatus::Blocked {
                        let _ = self.capture_blocked_approval(&updated, None).await;
                    } else if bot.status == BotStatus::Blocked {
                        if let Ok(resolved) = self
                            .store
                            .auto_resolve_pending_for_bot(&bot.id, "终端状态已自动恢复")
                        {
                            for apr in resolved {
                                self.broadcast(WsEvent::ApprovalResolved { approval: apr });
                            }
                        }
                    }
                } else if live.status == BotStatus::Blocked {
                    // 持续处于 blocked 时确保存在 pending 审批
                    let _ = self.capture_blocked_approval(&bot, None).await;
                }
            } else if !matches!(bot.status, BotStatus::Offline | BotStatus::Starting | BotStatus::Error) {
                let updated = self
                    .store
                    .update_bot_binding(&bot.id, None, None, None, BotStatus::Offline)?;
                self.broadcast(WsEvent::BotStatus { bot: updated });
            }
        }
        Ok(())
    }
}

fn build_agent_prompt(
    room: &RoomRecord,
    bot: &BotRecord,
    delta_messages: &[MessageRecord],
    trigger_msg: &MessageRecord,
    receipt_path: &Path,
) -> String {
    let mut parts = Vec::new();
    if !bot.system_prompt.trim().is_empty() {
        parts.push(format!("[角色设定]\n{}", bot.system_prompt.trim()));
    }

    if room.kind == RoomKind::Group {
        parts.push(format!(
            "[当前群聊] {}（成员：{}）",
            room.name,
            room.member_ids
                .iter()
                .map(|m| format!("@{}", m))
                .collect::<Vec<_>>()
                .join(", ")
        ));
        let history: Vec<String> = delta_messages
            .iter()
            .filter(|m| m.id != trigger_msg.id && m.sender_type != SenderType::System)
            .map(|m| format!("- {}：{}", m.sender_name, m.content))
            .collect();
        if !history.is_empty() {
            parts.push(format!("[群聊增量上下文]\n{}", history.join("\n")));
        }
    }

    parts.push(format!("[当前指令]\n{}", trigger_msg.content));
    parts.push(format!(
        "[输出回执约定]\n请直接用中文回复用户，并将最终回复正文包裹在 <herder_reply> 和 </herder_reply> 之间（思考过程不要放入标签内）；若回复较长，也可将完整 Markdown 写入 {} 并在终端输出简短结论。",
        receipt_path.display()
    ));

    parts.join("\n\n")
}
