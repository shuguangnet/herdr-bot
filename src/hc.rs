use std::env;
use std::process::Stdio;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use async_trait::async_trait;
use serde_json::Value;
use tokio::process::Command;
use tracing::{debug, info, warn};

use crate::config::HerdrConfig;
use crate::herdr::{HerdrRuntime, LiveAgentBinding, LiveAgentInfo, PromptOutcome, ReadOutput, RuntimeHealth};
use crate::models::{BotRecord, BotStatus};

/// Herdr App / Herdr Core (`hc`) 后端运行时实现
pub struct HcRuntime;

impl HcRuntime {
    pub fn new() -> Self {
        Self
    }

    async fn exec_hc(&self, cfg: &HerdrConfig, args: &[String]) -> Result<Value> {
        let mut cmd = Command::new(&cfg.hc_binary);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        debug!(binary = %cfg.hc_binary, args = ?args, "executing hc command");
        let output = cmd
            .output()
            .await
            .with_context(|| format!("执行 {} 失败（请确认 hc 已安装在 PATH 中）", cfg.hc_binary))?;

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
            bail!("hc 命令失败 ({}): {}", args.join(" "), err_msg);
        }

        if stdout.is_empty() {
            return Ok(Value::Null);
        }

        serde_json::from_str(&stdout).or_else(|_| Ok(serde_json::json!({ "raw": stdout })))
    }

    async fn ensure_core_running(&self, cfg: &HerdrConfig) -> Result<()> {
        if self
            .exec_hc(cfg, &["server".into(), "status".into(), "--json".into()])
            .await
            .is_ok()
        {
            return Ok(());
        }

        if cfg.auto_start_server {
            info!("Herdr Core (hc) 尚未运行，尝试自动执行 hc server start");
            let _ = self
                .exec_hc(cfg, &["server".into(), "start".into()])
                .await;
            for _ in 0..16 {
                tokio::time::sleep(Duration::from_millis(250)).await;
                if self
                    .exec_hc(cfg, &["server".into(), "status".into(), "--json".into()])
                    .await
                    .is_ok()
                {
                    return Ok(());
                }
            }
        }

        bail!("无法连接 Herdr Core (hc) 服务，请先执行 `hc server start` 或启动 Herdr App")
    }

    fn timeout_to_seconds(timeout_ms: u64) -> u64 {
        if timeout_ms >= 1000 {
            timeout_ms.div_ceil(1000)
        } else {
            1
        }
    }

    /// 将 Bot 的 kind 解析为本机可执行路径，供 `hc run` 启动
    fn resolve_kind_binary(kind: &str) -> Result<String> {
        if let Ok(path_var) = env::var("PATH") {
            for dir in env::split_paths(&path_var) {
                let candidate = dir.join(kind);
                if candidate.is_file() {
                    return Ok(candidate.to_string_lossy().to_string());
                }
            }
        }
        // 回退直接交由 /usr/bin/env 解析
        Ok(kind.to_string())
    }
}

impl Default for HcRuntime {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl HerdrRuntime for HcRuntime {
    async fn health_check(&self, cfg: &HerdrConfig) -> RuntimeHealth {
        match self
            .exec_hc(cfg, &["ls".into(), "--json".into()])
            .await
        {
            Ok(resp) => {
                let count = resp
                    .get("terminals")
                    .and_then(Value::as_array)
                    .map(|a| a.len())
                    .unwrap_or(0);
                RuntimeHealth {
                    ok: true,
                    runtime: "hc".into(),
                    session_mode: cfg.session_mode.as_str().into(),
                    session_target: "herdr-app (hc core)".into(),
                    detail: format!("已连接 Herdr App / Core (`hc`)，当前 {} 个活跃终端", count),
                }
            }
            Err(err) => RuntimeHealth {
                ok: false,
                runtime: "hc".into(),
                session_mode: cfg.session_mode.as_str().into(),
                session_target: "herdr-app (hc core)".into(),
                detail: format!(
                    "Herdr Core (`hc`) 尚未就绪（{}）；启动 Bot 时将{}",
                    err,
                    if cfg.auto_start_server {
                        "自动尝试 `hc server start`"
                    } else {
                        "尝试连接"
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
        self.ensure_core_running(cfg).await?;

        // 若该名称的 live 终端已存在则直接复用
        if let Ok(Some(live)) = self.get_agent(cfg, &bot.agent_name).await {
            if live.status != BotStatus::Offline {
                return Ok(LiveAgentBinding {
                    agent_name: bot.agent_name.clone(),
                    pane_id: live.pane_id,
                    workspace_id: live.workspace_id,
                    tab_id: live.tab_id,
                    status: live.status,
                });
            }
            // 若旧终端已结束（finished），先清理名称再重建
            let _ = self
                .exec_hc(cfg, &["rm".into(), bot.agent_name.clone()])
                .await;
        }

        let kind_bin = Self::resolve_kind_binary(bot.kind.as_str())?;
        let path_env = env::var("PATH").unwrap_or_default();

        let mut args = vec![
            "run".into(),
            "--bg".into(),
            "--json".into(),
            "--no-notify".into(),
            "--no-parent".into(),
            "--outlive-parent".into(),
            "--name".into(),
            bot.agent_name.clone(),
            "--cwd".into(),
            cwd.to_string(),
            "--label".into(),
            "herder_bot=1".into(),
            "--label".into(),
            format!("bot_id={}", bot.id),
            "--label".into(),
            format!("kind={}", bot.kind.as_str()),
            "--".into(),
            "/usr/bin/env".into(),
            format!("PATH={}", path_env),
            kind_bin,
        ];
        args.extend(bot.extra_args.iter().cloned());

        let resp = self.exec_hc(cfg, &args).await?;
        let address = resp
            .get("address")
            .or_else(|| resp.get("terminal").and_then(|t| t.get("address")))
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("hc run 响应中缺少 terminal address: {}", resp))?
            .to_string();

        // 等待 Agent 进入 idle/done，或检测到启动期 blocked 交由审批弹窗接管
        let deadline = tokio::time::Instant::now() + Duration::from_millis(cfg.start_timeout_ms);
        loop {
            if let Ok(Some(info)) = self.get_agent(cfg, &bot.agent_name).await {
                match info.status {
                    BotStatus::Blocked => {
                        warn!(bot = %bot.id, "hc 终端启动遇到 blocked，将转交审批弹窗");
                        return Ok(LiveAgentBinding {
                            agent_name: bot.agent_name.clone(),
                            pane_id: info.pane_id,
                            workspace_id: info.workspace_id,
                            tab_id: info.tab_id,
                            status: BotStatus::Blocked,
                        });
                    }
                    BotStatus::Idle | BotStatus::Done => {
                        tokio::time::sleep(Duration::from_millis(400)).await;
                        return Ok(LiveAgentBinding {
                            agent_name: bot.agent_name.clone(),
                            pane_id: info.pane_id,
                            workspace_id: info.workspace_id,
                            tab_id: info.tab_id,
                            status: info.status,
                        });
                    }
                    BotStatus::Offline | BotStatus::Error => {
                        bail!("hc 终端 '{}' 启动后异常退出", bot.agent_name);
                    }
                    _ => {}
                }
            }

            if tokio::time::Instant::now() >= deadline {
                return Ok(LiveAgentBinding {
                    agent_name: bot.agent_name.clone(),
                    pane_id: address,
                    workspace_id: "hc".into(),
                    tab_id: "hc".into(),
                    status: BotStatus::Unknown,
                });
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    async fn send_prompt(
        &self,
        cfg: &HerdrConfig,
        binding: &LiveAgentBinding,
        prompt: &str,
        timeout_ms: u64,
    ) -> Result<PromptOutcome> {
        let timeout_sec = Self::timeout_to_seconds(timeout_ms).to_string();
        let args = vec![
            "send".into(),
            "--json".into(),
            "--wait".into(),
            "--timeout".into(),
            timeout_sec,
            binding.agent_name.clone(),
            prompt.to_string(),
        ];

        match self.exec_hc(cfg, &args).await {
            Ok(resp) => Ok(parse_hc_send_outcome(&resp)),
            Err(err) => {
                let msg = err.to_string();
                if msg.contains("blocked") {
                    return Ok(PromptOutcome::Blocked);
                }
                if let Ok(Some(live)) = self.get_agent(cfg, &binding.agent_name).await {
                    if live.status == BotStatus::Blocked {
                        return Ok(PromptOutcome::Blocked);
                    }
                    if matches!(live.status, BotStatus::Idle | BotStatus::Done) {
                        return Ok(PromptOutcome::Settled(live.status));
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
        let timeout_sec = Self::timeout_to_seconds(timeout_ms).to_string();
        let resp = self
            .exec_hc(
                cfg,
                &[
                    "wait".into(),
                    "--json".into(),
                    "--timeout".into(),
                    timeout_sec,
                    agent_name.to_string(),
                ],
            )
            .await?;
        Ok(parse_hc_wait_status(&resp))
    }

    async fn get_agent(
        &self,
        cfg: &HerdrConfig,
        agent_name: &str,
    ) -> Result<Option<LiveAgentInfo>> {
        let resp = match self
            .exec_hc(cfg, &["get".into(), "--json".into(), agent_name.to_string()])
            .await
        {
            Ok(v) => v,
            Err(_) => return Ok(None),
        };
        Ok(parse_hc_terminal(&resp))
    }

    async fn list_agents(&self, cfg: &HerdrConfig) -> Result<Vec<LiveAgentInfo>> {
        let resp = self
            .exec_hc(cfg, &["ls".into(), "--all".into(), "--json".into()])
            .await?;
        let terminals = resp
            .get("terminals")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(terminals
            .iter()
            .filter_map(parse_hc_terminal)
            .filter(|a| a.status != BotStatus::Offline)
            .collect())
    }

    async fn read_terminal(
        &self,
        cfg: &HerdrConfig,
        agent_name: &str,
        pane_id: Option<&str>,
        source: &str,
        lines: usize,
    ) -> Result<ReadOutput> {
        let target = pane_id.unwrap_or(agent_name);
        let history_lines = if source == "visible" { 0 } else { lines };
        let resp = self
            .exec_hc(
                cfg,
                &[
                    "read".into(),
                    "--json".into(),
                    "--lines".into(),
                    history_lines.to_string(),
                    target.to_string(),
                ],
            )
            .await?;
        let text = resp
            .get("text")
            .and_then(Value::as_str)
            .or_else(|| resp.get("raw").and_then(Value::as_str))
            .unwrap_or("")
            .to_string();
        let complete = resp
            .get("complete")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        Ok(ReadOutput {
            text,
            truncated: !complete,
            source: source.to_string(),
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
        let target = pane_id.unwrap_or(agent_name);
        if keys.len() == 1
            && keys[0].eq_ignore_ascii_case("ctrl+c")
            && self
                .exec_hc(cfg, &["interrupt".into(), target.to_string()])
                .await
                .is_ok()
        {
            return Ok(());
        }
        let mut args = vec!["keys".into(), "--json".into(), target.to_string()];
        args.extend(keys.iter().cloned());
        self.exec_hc(cfg, &args).await?;
        Ok(())
    }

    async fn send_text(
        &self,
        cfg: &HerdrConfig,
        pane_id: &str,
        text: &str,
        _press_enter: bool,
    ) -> Result<()> {
        self.exec_hc(
            cfg,
            &[
                "send".into(),
                "--json".into(),
                "--force".into(),
                pane_id.to_string(),
                text.to_string(),
            ],
        )
        .await?;
        Ok(())
    }
}

pub fn parse_hc_terminal(v: &Value) -> Option<LiveAgentInfo> {
    let address = v.get("address").and_then(Value::as_str)?.to_string();
    let state = v.get("state").and_then(Value::as_str).unwrap_or("live");
    let status = if state != "live" {
        BotStatus::Offline
    } else if let Some(st_obj) = v.get("status").and_then(Value::as_object) {
        let s = st_obj
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        BotStatus::parse(s)
    } else if let Some(s) = v.get("status").and_then(Value::as_str) {
        BotStatus::parse(s)
    } else {
        BotStatus::Unknown
    };

    let app = v
        .get("status")
        .and_then(|s| s.get("app"))
        .and_then(Value::as_str)
        .or_else(|| {
            v.get("labels")
                .and_then(|l| l.get("kind"))
                .and_then(Value::as_str)
        })
        .map(String::from);

    Some(LiveAgentInfo {
        name: v.get("name").and_then(Value::as_str).map(String::from),
        pane_id: address,
        workspace_id: "hc".into(),
        tab_id: "hc".into(),
        status,
        cwd: v.get("cwd").and_then(Value::as_str).map(String::from),
        agent: app,
    })
}

pub fn parse_hc_send_outcome(resp: &Value) -> PromptOutcome {
    if let Some(wait_obj) = resp.get("wait") {
        let st = parse_hc_wait_status(wait_obj);
        return if st == BotStatus::Blocked {
            PromptOutcome::Blocked
        } else {
            PromptOutcome::Settled(st)
        };
    }
    PromptOutcome::Settled(BotStatus::Done)
}

pub fn parse_hc_wait_status(resp: &Value) -> BotStatus {
    if let Some(st) = resp.get("status").and_then(Value::as_str) {
        return BotStatus::parse(st);
    }
    match resp.get("reason").and_then(Value::as_str) {
        Some("exit") => BotStatus::Offline,
        Some("timeout") => BotStatus::Working,
        _ => BotStatus::Done,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_hc_terminal_live_blocked_and_finished() {
        let live_blocked = serde_json::json!({
            "address": "t12",
            "name": "hb-rev-claude",
            "state": "live",
            "cwd": "/Users/dev/app",
            "status": {
                "state": "blocked",
                "app": "claude",
                "kind": "permission",
                "msg": "Allow bash?"
            },
            "labels": { "kind": "claude" }
        });
        let info = parse_hc_terminal(&live_blocked).unwrap();
        assert_eq!(info.pane_id, "t12");
        assert_eq!(info.name.as_deref(), Some("hb-rev-claude"));
        assert_eq!(info.status, BotStatus::Blocked);
        assert_eq!(info.agent.as_deref(), Some("claude"));

        let finished = serde_json::json!({
            "address": "t13",
            "name": "hb-coder-omp",
            "state": "finished",
            "status": null
        });
        let info2 = parse_hc_terminal(&finished).unwrap();
        assert_eq!(info2.status, BotStatus::Offline);
    }

    #[test]
    fn parse_hc_send_outcome_handles_blocked_and_done() {
        let blocked = serde_json::json!({
            "turn": 3,
            "wait": {
                "terminal": "t12",
                "ended": true,
                "reason": "status",
                "status": "blocked",
                "turn": 3,
                "children": []
            }
        });
        assert_eq!(parse_hc_send_outcome(&blocked), PromptOutcome::Blocked);

        let done = serde_json::json!({
            "turn": 4,
            "wait": {
                "terminal": "t12",
                "ended": true,
                "reason": "status",
                "status": "idle",
                "turn": 4,
                "children": []
            }
        });
        assert_eq!(
            parse_hc_send_outcome(&done),
            PromptOutcome::Settled(BotStatus::Idle)
        );
    }
}
