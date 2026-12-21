use std::collections::HashMap;
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use async_trait::async_trait;
use chrono::Utc;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::process::Command;
use tracing::{debug, info, warn};

use crate::config::{HerdrConfig, SessionMode, SharedContainer};
use crate::models::{BotRecord, BotStatus};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeHealth {
    pub ok: bool,
    pub runtime: String,
    pub session_mode: String,
    pub session_target: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveAgentBinding {
    pub agent_name: String,
    pub pane_id: String,
    pub workspace_id: String,
    pub tab_id: String,
    pub status: BotStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveAgentInfo {
    pub name: Option<String>,
    pub pane_id: String,
    pub workspace_id: String,
    pub tab_id: String,
    pub status: BotStatus,
    pub cwd: Option<String>,
    pub agent: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReadOutput {
    pub text: String,
    pub truncated: bool,
    pub source: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptOutcome {
    Settled(BotStatus),
    Blocked,
}

#[async_trait]
pub trait HerdrRuntime: Send + Sync {
    async fn health_check(&self, cfg: &HerdrConfig) -> RuntimeHealth;
    async fn ensure_bot_running(
        &self,
        cfg: &HerdrConfig,
        bot: &BotRecord,
        cwd: &str,
    ) -> Result<LiveAgentBinding>;
    async fn send_prompt(
        &self,
        cfg: &HerdrConfig,
        binding: &LiveAgentBinding,
        prompt: &str,
        timeout_ms: u64,
    ) -> Result<PromptOutcome>;
    async fn wait_settled(
        &self,
        cfg: &HerdrConfig,
        agent_name: &str,
        timeout_ms: u64,
    ) -> Result<BotStatus>;
    async fn get_agent(&self, cfg: &HerdrConfig, agent_name: &str)
        -> Result<Option<LiveAgentInfo>>;
    async fn list_agents(&self, cfg: &HerdrConfig) -> Result<Vec<LiveAgentInfo>>;
    async fn read_terminal(
        &self,
        cfg: &HerdrConfig,
        agent_name: &str,
        pane_id: Option<&str>,
        source: &str,
        lines: usize,
    ) -> Result<ReadOutput>;
    async fn send_keys(
        &self,
        cfg: &HerdrConfig,
        agent_name: &str,
        pane_id: Option<&str>,
        keys: &[String],
    ) -> Result<()>;
    async fn send_text(
        &self,
        cfg: &HerdrConfig,
        pane_id: &str,
        text: &str,
        press_enter: bool,
    ) -> Result<()>;
}

/// 真实 Herdr CLI 桥接层：同时支持 `isolated` 与 `shared_default` 两种会话模式
pub struct HerdrCliRuntime;

impl HerdrCliRuntime {
    pub fn new() -> Self {
        Self
    }

    fn base_args(cfg: &HerdrConfig) -> Vec<String> {
        match cfg.session_mode {
            SessionMode::Isolated => vec!["--session".into(), cfg.session_name.clone()],
            SessionMode::SharedDefault => vec![],
        }
    }

    fn session_target_label(cfg: &HerdrConfig) -> String {
        match cfg.session_mode {
            SessionMode::Isolated => format!("session:{}", cfg.session_name),
            SessionMode::SharedDefault => format!(
                "default/{}:{}",
                cfg.shared_container.as_str(),
                match cfg.shared_container {
                    SharedContainer::Workspace => &cfg.workspace_label,
                    SharedContainer::Tab => &cfg.tab_label,
                }
            ),
        }
    }

    async fn exec_herdr(&self, cfg: &HerdrConfig, args: &[String]) -> Result<Value> {
        let mut full_args = Self::base_args(cfg);
        full_args.extend(args.iter().cloned());

        let mut cmd = Command::new(&cfg.binary);
        cmd.args(&full_args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        // 独立会话模式清除可能继承的父终端 Herdr 上下文，避免误连默认会话
        if cfg.session_mode == SessionMode::Isolated {
            cmd.env_remove("HERDR_ENV")
                .env_remove("HERDR_WORKSPACE_ID")
                .env_remove("HERDR_TAB_ID")
                .env_remove("HERDR_PANE_ID")
                .env_remove("HERDR_SOCKET");
        }

        debug!(binary = %cfg.binary, args = ?full_args, "executing herdr command");
        let output = cmd
            .output()
            .await
            .with_context(|| format!("执行 {} 失败（请确认 herdr 已安装在 PATH 中）", cfg.binary))?;

        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();

        if !output.status.success() {
            let err_msg = if !stderr.is_empty() {
                stderr
            } else if !stdout.is_empty() {
                stdout
            } else {
                format!("exit code {:?}", output.status.code())
            };
            bail!("herdr 命令失败 ({}): {}", full_args.join(" "), err_msg);
        }

        if stdout.is_empty() {
            return Ok(Value::Null);
        }

        serde_json::from_str(&stdout).or_else(|_| Ok(serde_json::json!({ "raw": stdout })))
    }

    async fn ensure_server_ready(&self, cfg: &HerdrConfig) -> Result<()> {
        if self.exec_herdr(cfg, &["workspace".into(), "list".into()]).await.is_ok() {
            return Ok(());
        }

        if cfg.session_mode == SessionMode::Isolated && cfg.auto_start_server {
            info!(session = %cfg.session_name, "独立 Herdr session 未运行，后台自动启动 headless server");
            let mut cmd = std::process::Command::new(&cfg.binary);
            cmd.args(["--session", &cfg.session_name, "server"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .env_remove("HERDR_ENV")
                .env_remove("HERDR_WORKSPACE_ID")
                .env_remove("HERDR_TAB_ID")
                .env_remove("HERDR_PANE_ID")
                .env_remove("HERDR_SOCKET");
            let _child = cmd
                .spawn()
                .with_context(|| format!("无法后台启动 herdr --session {} server", cfg.session_name))?;

            for _ in 0..24 {
                tokio::time::sleep(Duration::from_millis(250)).await;
                if self
                    .exec_herdr(cfg, &["workspace".into(), "list".into()])
                    .await
                    .is_ok()
                {
                    return Ok(());
                }
            }
            bail!(
                "已拉起 herdr --session {} server，但等待就绪超时",
                cfg.session_name
            );
        }

        bail!(
            "无法连接到 Herdr server（当前模式: {}）。若使用 shared_default 请先启动默认 Herdr；若使用 isolated 请确认 herdr 可执行。",
            Self::session_target_label(cfg)
        )
    }

    /// 根据会话模式与容器配置，为 Bot 分配一个干净的新 shell pane（全程 `--no-focus`）
    async fn allocate_shell_pane(
        &self,
        cfg: &HerdrConfig,
        bot: &BotRecord,
        cwd: &str,
    ) -> Result<(String, String, String)> {
        let ws_resp = self
            .exec_herdr(cfg, &["workspace".into(), "list".into()])
            .await?;
        let workspaces = extract_array(&ws_resp, "workspaces");

        let use_dedicated_workspace = cfg.session_mode == SessionMode::Isolated
            || cfg.shared_container == SharedContainer::Workspace;

        if use_dedicated_workspace {
            let existing_ws = workspaces.iter().find(|w| {
                w.get("label")
                    .and_then(Value::as_str)
                    .map(|l| l == cfg.workspace_label)
                    .unwrap_or(false)
            });

            if let Some(ws) = existing_ws {
                let ws_id = ws
                    .get("workspace_id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow!("workspace_id 缺失"))?
                    .to_string();

                // 先检查该 workspace 里是否已经有一个空闲的裸 shell pane（无 agent）
                let panes_resp = self
                    .exec_herdr(
                        cfg,
                        &["pane".into(), "list".into(), "--workspace".into(), ws_id.clone()],
                    )
                    .await?;
                let panes = extract_array(&panes_resp, "panes");
                if let Some(free_pane) = panes.iter().find(|p| {
                    p.get("agent").map(|a| a.is_null()).unwrap_or(true)
                        && p.get("label")
                            .and_then(Value::as_str)
                            .map(|l| l.is_empty() || l == bot.id)
                            .unwrap_or(true)
                }) {
                    if let (Some(pid), Some(tid)) = (
                        free_pane.get("pane_id").and_then(Value::as_str),
                        free_pane.get("tab_id").and_then(Value::as_str),
                    ) {
                        // 标记这个 pane 对应的 tab 名称
                        let _ = self
                            .exec_herdr(
                                cfg,
                                &["tab".into(), "rename".into(), tid.into(), bot.id.clone()],
                            )
                            .await;
                        return Ok((ws_id, tid.to_string(), pid.to_string()));
                    }
                }

                // 否则在专用 workspace 内新建一个专属 Tab
                let tab_resp = self
                    .exec_herdr(
                        cfg,
                        &[
                            "tab".into(),
                            "create".into(),
                            "--workspace".into(),
                            ws_id.clone(),
                            "--cwd".into(),
                            cwd.into(),
                            "--label".into(),
                            bot.id.clone(),
                            "--no-focus".into(),
                        ],
                    )
                    .await?;
                let tab_id = extract_nested_str(&tab_resp, &["result", "tab", "tab_id"])
                    .or_else(|| extract_nested_str(&tab_resp, &["tab", "tab_id"]))
                    .ok_or_else(|| anyhow!("tab create 响应中缺少 tab_id: {}", tab_resp))?;
                let pane_id = extract_nested_str(&tab_resp, &["result", "root_pane", "pane_id"])
                    .or_else(|| extract_nested_str(&tab_resp, &["root_pane", "pane_id"]))
                    .ok_or_else(|| anyhow!("tab create 响应中缺少 root_pane.pane_id: {}", tab_resp))?;
                return Ok((ws_id, tab_id, pane_id));
            } else {
                // 创建专用 workspace（不抢焦点）
                let create_resp = self
                    .exec_herdr(
                        cfg,
                        &[
                            "workspace".into(),
                            "create".into(),
                            "--cwd".into(),
                            cwd.into(),
                            "--label".into(),
                            cfg.workspace_label.clone(),
                            "--no-focus".into(),
                        ],
                    )
                    .await?;
                let ws_id = extract_nested_str(&create_resp, &["result", "workspace", "workspace_id"])
                    .or_else(|| extract_nested_str(&create_resp, &["workspace", "workspace_id"]))
                    .ok_or_else(|| anyhow!("workspace create 缺少 workspace_id: {}", create_resp))?;
                let tab_id = extract_nested_str(&create_resp, &["result", "tab", "tab_id"])
                    .or_else(|| extract_nested_str(&create_resp, &["tab", "tab_id"]))
                    .ok_or_else(|| anyhow!("workspace create 缺少 tab_id: {}", create_resp))?;
                let pane_id = extract_nested_str(&create_resp, &["result", "root_pane", "pane_id"])
                    .or_else(|| extract_nested_str(&create_resp, &["root_pane", "pane_id"]))
                    .ok_or_else(|| anyhow!("workspace create 缺少 root_pane.pane_id: {}", create_resp))?;
                let _ = self
                    .exec_herdr(
                        cfg,
                        &["tab".into(), "rename".into(), tab_id.clone(), bot.id.clone()],
                    )
                    .await;
                return Ok((ws_id, tab_id, pane_id));
            }
        }

        // shared_default + tab 模式：在已有工作区创建/复用专用 tab，再拆分 pane
        let target_ws_id = workspaces
            .iter()
            .find(|w| {
                w.get("label")
                    .and_then(Value::as_str)
                    .map(|l| l == cfg.workspace_label)
                    .unwrap_or(false)
            })
            .or_else(|| workspaces.first())
            .and_then(|w| w.get("workspace_id").and_then(Value::as_str))
            .map(String::from);

        let ws_id = match target_ws_id {
            Some(id) => id,
            None => {
                let create_resp = self
                    .exec_herdr(
                        cfg,
                        &[
                            "workspace".into(),
                            "create".into(),
                            "--cwd".into(),
                            cwd.into(),
                            "--label".into(),
                            cfg.workspace_label.clone(),
                            "--no-focus".into(),
                        ],
                    )
                    .await?;
                extract_nested_str(&create_resp, &["result", "workspace", "workspace_id"])
                    .ok_or_else(|| anyhow!("无法获取 workspace_id"))?
            }
        };

        let tabs_resp = self
            .exec_herdr(
                cfg,
                &["tab".into(), "list".into(), "--workspace".into(), ws_id.clone()],
            )
            .await?;
        let tabs = extract_array(&tabs_resp, "tabs");
        if let Some(tab) = tabs.iter().find(|t| {
            t.get("label")
                .and_then(Value::as_str)
                .map(|l| l == cfg.tab_label)
                .unwrap_or(false)
        }) {
            let tab_id = tab
                .get("tab_id")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("tab_id 缺失"))?
                .to_string();
            let panes_resp = self
                .exec_herdr(
                    cfg,
                    &["pane".into(), "list".into(), "--workspace".into(), ws_id.clone()],
                )
                .await?;
            let tab_panes: Vec<&Value> = extract_array(&panes_resp, "panes")
                .into_iter()
                .filter(|p| p.get("tab_id").and_then(Value::as_str) == Some(tab_id.as_str()))
                .collect();

            if let Some(free_pane) = tab_panes
                .iter()
                .find(|p| p.get("agent").map(|a| a.is_null()).unwrap_or(true))
            {
                if let Some(pid) = free_pane.get("pane_id").and_then(Value::as_str) {
                    return Ok((ws_id, tab_id, pid.to_string()));
                }
            }

            if let Some(anchor) = tab_panes.last().and_then(|p| p.get("pane_id").and_then(Value::as_str)) {
                let direction = if tab_panes.len() % 2 == 1 { "right" } else { "down" };
                let split_resp = self
                    .exec_herdr(
                        cfg,
                        &[
                            "pane".into(),
                            "split".into(),
                            anchor.into(),
                            "--direction".into(),
                            direction.into(),
                            "--cwd".into(),
                            cwd.into(),
                            "--no-focus".into(),
                        ],
                    )
                    .await?;
                let new_pane = extract_nested_str(&split_resp, &["result", "pane", "pane_id"])
                    .or_else(|| extract_nested_str(&split_resp, &["pane", "pane_id"]))
                    .ok_or_else(|| anyhow!("pane split 缺少 pane_id: {}", split_resp))?;
                return Ok((ws_id, tab_id, new_pane));
            }
        }

        // 未找到专用 tab 则新建一个
        let tab_resp = self
            .exec_herdr(
                cfg,
                &[
                    "tab".into(),
                    "create".into(),
                    "--workspace".into(),
                    ws_id.clone(),
                    "--cwd".into(),
                    cwd.into(),
                    "--label".into(),
                    cfg.tab_label.clone(),
                    "--no-focus".into(),
                ],
            )
            .await?;
        let tab_id = extract_nested_str(&tab_resp, &["result", "tab", "tab_id"])
            .ok_or_else(|| anyhow!("tab create 缺少 tab_id: {}", tab_resp))?;
        let pane_id = extract_nested_str(&tab_resp, &["result", "root_pane", "pane_id"])
            .ok_or_else(|| anyhow!("tab create 缺少 root_pane.pane_id: {}", tab_resp))?;
        Ok((ws_id, tab_id, pane_id))
    }
}

impl Default for HerdrCliRuntime {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl HerdrRuntime for HerdrCliRuntime {
    async fn health_check(&self, cfg: &HerdrConfig) -> RuntimeHealth {
        let session_target = Self::session_target_label(cfg);
        match self.exec_herdr(cfg, &["workspace".into(), "list".into()]).await {
            Ok(resp) => {
                let ws_count = extract_array(&resp, "workspaces").len();
                RuntimeHealth {
                    ok: true,
                    runtime: "herdr".into(),
                    session_mode: cfg.session_mode.as_str().into(),
                    session_target,
                    detail: format!("已连接 Herdr server（当前 {} 个 workspace）", ws_count),
                }
            }
            Err(err) => RuntimeHealth {
                ok: false,
                runtime: "herdr".into(),
                session_mode: cfg.session_mode.as_str().into(),
                session_target,
                detail: format!(
                    "Herdr server 尚未就绪（{}）；发送首条消息或启动 Bot 时将{}",
                    err,
                    if cfg.session_mode == SessionMode::Isolated && cfg.auto_start_server {
                        "自动拉起独立 headless server"
                    } else {
                        "尝试连接目标 session"
                    }
                ),
            },
        }
    }

    async fn ensure_bot_running(
        &self,
        cfg: &HerdrConfig,
        bot: &BotRecord,
        cwd: &str,
    ) -> Result<LiveAgentBinding> {
        self.ensure_server_ready(cfg).await?;

        // 1. 先检查该 Bot 的 agent_name 是否已经在线
        if let Ok(Some(live)) = self.get_agent(cfg, &bot.agent_name).await {
            return Ok(LiveAgentBinding {
                agent_name: bot.agent_name.clone(),
                pane_id: live.pane_id,
                workspace_id: live.workspace_id,
                tab_id: live.tab_id,
                status: live.status,
            });
        }

        // 2. 分配专用 workspace / tab / pane（全程 --no-focus）
        let (workspace_id, tab_id, pane_id) = self.allocate_shell_pane(cfg, bot, cwd).await?;

        // 3. 启动对应的 CLI Agent
        let mut args = vec![
            "agent".into(),
            "start".into(),
            bot.agent_name.clone(),
            "--kind".into(),
            bot.kind.as_str().into(),
            "--pane".into(),
            pane_id.clone(),
            "--timeout".into(),
            cfg.start_timeout_ms.to_string(),
        ];
        if !bot.extra_args.is_empty() {
            args.push("--".into());
            args.extend(bot.extra_args.iter().cloned());
        }

        match self.exec_herdr(cfg, &args).await {
            Ok(resp) => {
                let status = extract_nested_str(&resp, &["result", "agent", "agent_status"])
                    .or_else(|| extract_nested_str(&resp, &["result", "agent_status"]))
                    .map(|s| BotStatus::parse(&s))
                    .unwrap_or(BotStatus::Idle);
                Ok(LiveAgentBinding {
                    agent_name: bot.agent_name.clone(),
                    pane_id,
                    workspace_id,
                    tab_id,
                    status,
                })
            }
            Err(err) => {
                let err_str = err.to_string();
                if err_str.contains("agent_not_ready") || err_str.contains("blocked") {
                    warn!(bot = %bot.id, "agent start 遇到启动期阻塞确认，将转交 Web 审批弹窗");
                    return Ok(LiveAgentBinding {
                        agent_name: bot.agent_name.clone(),
                        pane_id,
                        workspace_id,
                        tab_id,
                        status: BotStatus::Blocked,
                    });
                }
                Err(err)
            }
        }
    }

    async fn send_prompt(
        &self,
        cfg: &HerdrConfig,
        binding: &LiveAgentBinding,
        prompt: &str,
        timeout_ms: u64,
    ) -> Result<PromptOutcome> {
        let args = vec![
            "agent".into(),
            "prompt".into(),
            binding.agent_name.clone(),
            prompt.to_string(),
            "--wait".into(),
            "--timeout".into(),
            timeout_ms.to_string(),
        ];

        match self.exec_herdr(cfg, &args).await {
            Ok(resp) => {
                let status = extract_nested_str(&resp, &["result", "agent", "agent_status"])
                    .or_else(|| extract_nested_str(&resp, &["result", "agent_status"]))
                    .or_else(|| extract_nested_str(&resp, &["result", "status"]))
                    .map(|s| BotStatus::parse(&s))
                    .unwrap_or(BotStatus::Done);
                if status == BotStatus::Blocked {
                    Ok(PromptOutcome::Blocked)
                } else {
                    Ok(PromptOutcome::Settled(status))
                }
            }
            Err(err) => {
                let msg = err.to_string();
                if msg.contains("agent_blocked") || msg.contains("\"blocked\"") {
                    return Ok(PromptOutcome::Blocked);
                }
                // 若 stalled 或超时，复查真实状态以防刚好进入 blocked 或已快速完成
                if msg.contains("agent_prompt_stalled") || msg.contains("timeout") {
                    if let Ok(Some(live)) = self.get_agent(cfg, &binding.agent_name).await {
                        if live.status == BotStatus::Blocked {
                            return Ok(PromptOutcome::Blocked);
                        }
                        if matches!(live.status, BotStatus::Idle | BotStatus::Done) {
                            return Ok(PromptOutcome::Settled(live.status));
                        }
                    }
                }
                Err(err)
            }
        }
    }

    async fn wait_settled(
        &self,
        cfg: &HerdrConfig,
        agent_name: &str,
        timeout_ms: u64,
    ) -> Result<BotStatus> {
        let args = vec![
            "agent".into(),
            "wait".into(),
            agent_name.to_string(),
            "--timeout".into(),
            timeout_ms.to_string(),
        ];
        let resp = self.exec_herdr(cfg, &args).await?;
        let status = extract_nested_str(&resp, &["result", "agent", "agent_status"])
            .or_else(|| extract_nested_str(&resp, &["result", "agent_status"]))
            .or_else(|| extract_nested_str(&resp, &["result", "status"]))
            .map(|s| BotStatus::parse(&s))
            .unwrap_or(BotStatus::Idle);
        Ok(status)
    }

    async fn get_agent(
        &self,
        cfg: &HerdrConfig,
        agent_name: &str,
    ) -> Result<Option<LiveAgentInfo>> {
        let resp = match self
            .exec_herdr(cfg, &["agent".into(), "get".into(), agent_name.into()])
            .await
        {
            Ok(v) => v,
            Err(_) => return Ok(None),
        };
        let obj = resp
            .get("result")
            .and_then(|r| r.get("agent").or(Some(r)))
            .unwrap_or(&resp);
        Ok(parse_agent_info(obj))
    }

    async fn list_agents(&self, cfg: &HerdrConfig) -> Result<Vec<LiveAgentInfo>> {
        let resp = self.exec_herdr(cfg, &["agent".into(), "list".into()]).await?;
        let arr = extract_array(&resp, "agents");
        Ok(arr.into_iter().filter_map(parse_agent_info).collect())
    }

    async fn read_terminal(
        &self,
        cfg: &HerdrConfig,
        agent_name: &str,
        pane_id: Option<&str>,
        source: &str,
        lines: usize,
    ) -> Result<ReadOutput> {
        let normalized_source = match source {
            "visible" | "recent" | "recent-unwrapped" | "detection" => source,
            _ => "recent-unwrapped",
        };
        let args = vec![
            "agent".into(),
            "read".into(),
            agent_name.to_string(),
            "--source".into(),
            normalized_source.into(),
            "--lines".into(),
            lines.to_string(),
        ];

        let resp = match self.exec_herdr(cfg, &args).await {
            Ok(v) => v,
            Err(agent_err) => {
                if let Some(pid) = pane_id {
                    let pane_source = if normalized_source == "detection" {
                        "visible"
                    } else {
                        normalized_source
                    };
                    self.exec_herdr(
                        cfg,
                        &[
                            "pane".into(),
                            "read".into(),
                            pid.to_string(),
                            "--source".into(),
                            pane_source.into(),
                            "--lines".into(),
                            lines.to_string(),
                        ],
                    )
                    .await
                    .with_context(|| format!("读取 agent 与 pane 终端均失败: {}", agent_err))?
                } else {
                    return Err(agent_err);
                }
            }
        };

        let result = resp.get("result").unwrap_or(&resp);
        let text = result
            .get("text")
            .and_then(Value::as_str)
            .or_else(|| result.get("raw").and_then(Value::as_str))
            .unwrap_or("")
            .to_string();
        let truncated = result
            .get("truncated")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        Ok(ReadOutput {
            text,
            truncated,
            source: normalized_source.into(),
        })
    }

    async fn send_keys(
        &self,
        cfg: &HerdrConfig,
        agent_name: &str,
        pane_id: Option<&str>,
        keys: &[String],
    ) -> Result<()> {
        if keys.is_empty() {
            bail!("keys 不能为空");
        }
        let mut args = vec!["agent".into(), "send-keys".into(), agent_name.to_string()];
        args.extend(keys.iter().cloned());
        if let Err(agent_err) = self.exec_herdr(cfg, &args).await {
            if let Some(pid) = pane_id {
                let mut pane_args = vec!["pane".into(), "send-keys".into(), pid.to_string()];
                pane_args.extend(keys.iter().cloned());
                self.exec_herdr(cfg, &pane_args)
                    .await
                    .with_context(|| format!("send-keys 失败: {}", agent_err))?;
            } else {
                return Err(agent_err);
            }
        }
        Ok(())
    }

    async fn send_text(
        &self,
        cfg: &HerdrConfig,
        pane_id: &str,
        text: &str,
        press_enter: bool,
    ) -> Result<()> {
        self.exec_herdr(
            cfg,
            &[
                "pane".into(),
                "send-text".into(),
                pane_id.to_string(),
                text.to_string(),
            ],
        )
        .await?;
        if press_enter {
            self.exec_herdr(
                cfg,
                &[
                    "pane".into(),
                    "send-keys".into(),
                    pane_id.to_string(),
                    "enter".into(),
                ],
            )
            .await?;
        }
        Ok(())
    }
}

/// 内置 Mock 运行时：用于单元测试、离线演示与完整端到端验证（支持模拟并行执行与 blocked 确认流）
pub struct MockHerdrRuntime {
    agents: Mutex<HashMap<String, MockAgentState>>,
    step_delay_ms: u64,
}

#[derive(Debug, Clone)]
struct MockAgentState {
    info: LiveAgentInfo,
    terminal_lines: Vec<String>,
    pending_reply_after_unblock: Option<String>,
}

impl MockHerdrRuntime {
    pub fn new(step_delay_ms: u64) -> Self {
        Self {
            agents: Mutex::new(HashMap::new()),
            step_delay_ms,
        }
    }
}

#[async_trait]
impl HerdrRuntime for MockHerdrRuntime {
    async fn health_check(&self, cfg: &HerdrConfig) -> RuntimeHealth {
        RuntimeHealth {
            ok: true,
            runtime: "mock".into(),
            session_mode: cfg.session_mode.as_str().into(),
            session_target: HerdrCliRuntime::session_target_label(cfg),
            detail: "Mock 运行时已就绪（发送包含 [block] 或 审批 的消息可模拟 blocked 弹窗）".into(),
        }
    }

    async fn ensure_bot_running(
        &self,
        _cfg: &HerdrConfig,
        bot: &BotRecord,
        cwd: &str,
    ) -> Result<LiveAgentBinding> {
        let mut map = self.agents.lock().unwrap();
        let idx = map.len() + 1;
        let state = map.entry(bot.agent_name.clone()).or_insert_with(|| {
            let pane_id = format!("w1:p{}", idx);
            let tab_id = format!("w1:t{}", idx);
            MockAgentState {
                info: LiveAgentInfo {
                    name: Some(bot.agent_name.clone()),
                    pane_id: pane_id.clone(),
                    workspace_id: "w1".into(),
                    tab_id: tab_id.clone(),
                    status: BotStatus::Idle,
                    cwd: Some(cwd.into()),
                    agent: Some(bot.kind.as_str().into()),
                },
                terminal_lines: vec![
                    format!(
                        "[{}] Herdr Mock Terminal started: kind={} name={} cwd={}",
                        Utc::now().format("%H:%M:%S"),
                        bot.kind.as_str(),
                        bot.agent_name,
                        cwd
                    ),
                    format!("{} > ready for prompt.", bot.display_name),
                ],
                pending_reply_after_unblock: None,
            }
        });

        Ok(LiveAgentBinding {
            agent_name: bot.agent_name.clone(),
            pane_id: state.info.pane_id.clone(),
            workspace_id: state.info.workspace_id.clone(),
            tab_id: state.info.tab_id.clone(),
            status: state.info.status,
        })
    }

    async fn send_prompt(
        &self,
        _cfg: &HerdrConfig,
        binding: &LiveAgentBinding,
        prompt: &str,
        _timeout_ms: u64,
    ) -> Result<PromptOutcome> {
        let should_block = prompt.contains("[block]")
            || prompt.contains("需要审批")
            || prompt.contains("模拟审批");

        {
            let mut map = self.agents.lock().unwrap();
            if let Some(st) = map.get_mut(&binding.agent_name) {
                st.info.status = BotStatus::Working;
                let preview: String = prompt.replace('\n', " ").chars().take(120).collect();
                st.terminal_lines.push(format!("$ prompt> {}", preview));
                st.terminal_lines.push("... processing in mock agent ...".into());
            }
        }

        if self.step_delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(self.step_delay_ms)).await;
        }

        let summary_input = extract_latest_user_request(prompt);

        if should_block {
            let mut map = self.agents.lock().unwrap();
            if let Some(st) = map.get_mut(&binding.agent_name) {
                st.info.status = BotStatus::Blocked;
                st.terminal_lines.push("┌──────────────────────────────────────────────┐".into());
                st.terminal_lines.push("│  Approval Required (Herdr Blocked Dialog)    │".into());
                st.terminal_lines.push(format!("│  Agent: {:<36} │", binding.agent_name));
                st.terminal_lines.push("│  Action: Run workspace command / apply edit  │".into());
                st.terminal_lines.push("│  Confirm? [y/N] (Enter to allow, Esc cancel) │".into());
                st.terminal_lines.push("└──────────────────────────────────────────────┘".into());
                st.pending_reply_after_unblock = Some(format!(
                    "[{}] 已获得人工确认并完成处理：{}",
                    binding.agent_name, summary_input
                ));
            }
            return Ok(PromptOutcome::Blocked);
        }

        {
            let mut map = self.agents.lock().unwrap();
            if let Some(st) = map.get_mut(&binding.agent_name) {
                st.info.status = BotStatus::Done;
                st.terminal_lines.push(format!(
                    "[{}] 收到并处理完成：{}",
                    binding.agent_name, summary_input
                ));
            }
        }

        Ok(PromptOutcome::Settled(BotStatus::Done))
    }

    async fn wait_settled(
        &self,
        _cfg: &HerdrConfig,
        agent_name: &str,
        timeout_ms: u64,
    ) -> Result<BotStatus> {
        let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            let status = {
                let map = self.agents.lock().unwrap();
                map.get(agent_name).map(|s| s.info.status)
            };
            match status {
                Some(BotStatus::Idle) | Some(BotStatus::Done) => return Ok(status.unwrap()),
                None => bail!("mock agent '{}' 不存在", agent_name),
                _ => {}
            }
            if tokio::time::Instant::now() >= deadline {
                return Ok(BotStatus::Blocked);
            }
            tokio::time::sleep(Duration::from_millis(120)).await;
        }
    }

    async fn get_agent(
        &self,
        _cfg: &HerdrConfig,
        agent_name: &str,
    ) -> Result<Option<LiveAgentInfo>> {
        let map = self.agents.lock().unwrap();
        Ok(map.get(agent_name).map(|s| s.info.clone()))
    }

    async fn list_agents(&self, _cfg: &HerdrConfig) -> Result<Vec<LiveAgentInfo>> {
        let map = self.agents.lock().unwrap();
        Ok(map.values().map(|s| s.info.clone()).collect())
    }

    async fn read_terminal(
        &self,
        _cfg: &HerdrConfig,
        agent_name: &str,
        _pane_id: Option<&str>,
        source: &str,
        lines: usize,
    ) -> Result<ReadOutput> {
        let map = self.agents.lock().unwrap();
        let st = map
            .get(agent_name)
            .ok_or_else(|| anyhow!("mock agent '{}' 尚未启动", agent_name))?;
        let total = st.terminal_lines.len();
        let start = total.saturating_sub(lines);
        Ok(ReadOutput {
            text: st.terminal_lines[start..].join("\n"),
            truncated: start > 0,
            source: source.into(),
        })
    }

    async fn send_keys(
        &self,
        _cfg: &HerdrConfig,
        agent_name: &str,
        _pane_id: Option<&str>,
        keys: &[String],
    ) -> Result<()> {
        let mut map = self.agents.lock().unwrap();
        let st = map
            .get_mut(agent_name)
            .ok_or_else(|| anyhow!("mock agent '{}' 尚未启动", agent_name))?;
        let joined = keys.join(" ");
        st.terminal_lines.push(format!("[user keys] {}", joined));

        if st.info.status == BotStatus::Blocked {
            let rejected = keys.iter().any(|k| {
                let low = k.to_ascii_lowercase();
                low == "esc" || low == "n" || low == "ctrl+c"
            });
            if rejected {
                st.info.status = BotStatus::Idle;
                st.terminal_lines
                    .push(format!("[{}] 用户已取消本次敏感操作。", agent_name));
                st.pending_reply_after_unblock = None;
            } else {
                st.info.status = BotStatus::Done;
                if let Some(reply) = st.pending_reply_after_unblock.take() {
                    st.terminal_lines.push(reply);
                } else {
                    st.terminal_lines
                        .push(format!("[{}] 审批已放行并执行完毕。", agent_name));
                }
            }
        } else if keys.iter().any(|k| k.eq_ignore_ascii_case("ctrl+c")) {
            st.info.status = BotStatus::Idle;
            st.terminal_lines.push("^C interrupted".into());
        }
        Ok(())
    }

    async fn send_text(
        &self,
        _cfg: &HerdrConfig,
        pane_id: &str,
        text: &str,
        press_enter: bool,
    ) -> Result<()> {
        let mut map = self.agents.lock().unwrap();
        let st = map
            .values_mut()
            .find(|s| s.info.pane_id == pane_id)
            .ok_or_else(|| anyhow!("mock pane '{}' 不存在", pane_id))?;
        st.terminal_lines.push(format!(
            "[user text] {}{}",
            text,
            if press_enter { " ↵" } else { "" }
        ));
        if st.info.status == BotStatus::Blocked {
            st.info.status = BotStatus::Done;
            if let Some(reply) = st.pending_reply_after_unblock.take() {
                st.terminal_lines.push(reply);
            }
        }
        Ok(())
    }
}

fn extract_latest_user_request(prompt: &str) -> String {
    if let Some((_, tail)) = prompt.rsplit_once("[当前指令]") {
        let first = tail
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with('['))
            .unwrap_or("已收到请求");
        return first.chars().take(120).collect();
    }
    prompt
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("已收到请求")
        .chars()
        .take(120)
        .collect()
}

fn extract_array<'a>(resp: &'a Value, key: &str) -> Vec<&'a Value> {
    if let Some(arr) = resp
        .get("result")
        .and_then(|r| r.get(key))
        .and_then(Value::as_array)
    {
        return arr.iter().collect();
    }
    if let Some(arr) = resp.get("result").and_then(Value::as_array) {
        return arr.iter().collect();
    }
    if let Some(arr) = resp.get(key).and_then(Value::as_array) {
        return arr.iter().collect();
    }
    if let Some(arr) = resp.as_array() {
        return arr.iter().collect();
    }
    vec![]
}

fn extract_nested_str(val: &Value, path: &[&str]) -> Option<String> {
    let mut cur = val;
    for key in path {
        cur = cur.get(*key)?;
    }
    cur.as_str().map(String::from)
}

fn parse_agent_info(v: &Value) -> Option<LiveAgentInfo> {
    let pane_id = v.get("pane_id").and_then(Value::as_str)?.to_string();
    let workspace_id = v
        .get("workspace_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let tab_id = v
        .get("tab_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let status_str = v
        .get("agent_status")
        .or_else(|| v.get("state"))
        .or_else(|| v.get("status"))
        .and_then(Value::as_str)
        .unwrap_or("unknown");

    Some(LiveAgentInfo {
        name: v.get("name").and_then(Value::as_str).map(String::from),
        pane_id,
        workspace_id,
        tab_id,
        status: BotStatus::parse(status_str),
        cwd: v.get("cwd").and_then(Value::as_str).map(String::from),
        agent: v
            .get("agent")
            .or_else(|| v.get("display_agent"))
            .and_then(Value::as_str)
            .map(String::from),
    })
}

/// 剥离 ANSI 转义序列，保留干净可读文本
pub fn strip_ansi(input: &str) -> String {
    let re = Regex::new(r"\x1B\[[0-?]*[ -/]*[@-~]|\x1B\][^\x07]*\x07").unwrap();
    re.replace_all(input, "").replace('\r', "")
}

/// 从发送前后的终端快照中提取本轮新增输出
pub fn extract_incremental_reply(before: &str, after: &str) -> String {
    let clean_before = strip_ansi(before);
    let clean_after = strip_ansi(after);

    let before_lines: Vec<&str> = clean_before.lines().collect();
    let after_lines: Vec<&str> = clean_after.lines().collect();

    // 寻找 before 尾部与 after 的最长重叠锚点
    let mut overlap_end = 0usize;
    if !before_lines.is_empty() {
        let anchor_len = before_lines.len().min(6);
        let anchor = &before_lines[before_lines.len() - anchor_len..];
        if let Some(pos) = after_lines.windows(anchor_len).rposition(|w| w == anchor) {
            overlap_end = pos + anchor_len;
        }
    }

    let delta = if overlap_end < after_lines.len() {
        after_lines[overlap_end..].join("\n")
    } else {
        clean_after
    };

    let filtered: Vec<&str> = delta
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty())
        .collect();

    if filtered.is_empty() {
        "（Bot 已完成执行，但终端暂无新增文本输出，可点开右侧实时终端查看完整画面。）".into()
    } else {
        filtered.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incremental_reply_strips_ansi_and_extracts_delta() {
        let before = "line1\nline2\nready >";
        let after = "line1\nline2\nready >\n\x1b[32mDone:\x1b[0m all tests passed\n";
        let delta = extract_incremental_reply(before, after);
        assert_eq!(delta, "Done: all tests passed");
    }

    #[test]
    fn herdr_base_args_switches_between_isolated_and_shared() {
        let mut cfg = HerdrConfig {
            session_mode: SessionMode::Isolated,
            session_name: "my-bot-sess".into(),
            ..Default::default()
        };
        assert_eq!(
            HerdrCliRuntime::base_args(&cfg),
            vec!["--session", "my-bot-sess"]
        );

        cfg.session_mode = SessionMode::SharedDefault;
        assert!(HerdrCliRuntime::base_args(&cfg).is_empty());
    }
}
