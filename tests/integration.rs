use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{json, Value};
use tempfile::tempdir;
use tower::ServiceExt;

use herder_bot::config::{AppConfig, ConfigOverrides, RuntimeBackend, SessionMode, SharedContainer};
use herder_bot::herdr::MockHerdrRuntime;
use herder_bot::models::{ApprovalStatus, BotStatus, SenderType};
use herder_bot::orchestrator::Orchestrator;
use herder_bot::server::build_router;
use herder_bot::store::Store;

fn build_test_orchestrator(step_delay_ms: u64) -> (Arc<Orchestrator>, tempfile::TempDir) {
    let dir = tempdir().unwrap();
    let cfg_path = dir.path().join("herder-bot.toml");
    let mut cfg = AppConfig::default();
    cfg.server.data_dir = dir.path().join("data").to_string_lossy().to_string();
    cfg.herdr.default_cwd = dir.path().to_string_lossy().to_string();
    cfg.herdr.runtime = RuntimeBackend::Mock;
    std::fs::write(&cfg_path, toml::to_string_pretty(&cfg).unwrap()).unwrap();

    let store = Arc::new(Store::open_in_memory().unwrap());
    store
        .seed_defaults(&cfg.bots, &cfg.herdr.default_cwd)
        .unwrap();

    let mock_rt = Arc::new(MockHerdrRuntime::new(step_delay_ms));
    let orch = Orchestrator::new(store, cfg, Some(cfg_path), Some(mock_rt));
    (orch, dir)
}

#[tokio::test]
async fn config_file_load_and_runtime_session_mode_switch() {
    let (orch, _dir) = build_test_orchestrator(20);
    let cfg_path = orch.config_path.clone().unwrap();

    // 初始为 isolated
    assert_eq!(orch.herdr_config().session_mode, SessionMode::Isolated);

    // 切换到 shared_default + tab 并持久化写回配置文件
    let updated = orch
        .switch_session_mode(
            SessionMode::SharedDefault,
            None,
            Some(SharedContainer::Tab),
            true,
        )
        .await
        .unwrap();
    assert_eq!(updated.session_mode, SessionMode::SharedDefault);
    assert_eq!(updated.shared_container, SharedContainer::Tab);

    // 从磁盘重新加载验证持久化生效，且不会把临时覆盖的 runtime=mock / port 污染到磁盘原配置
    let (reloaded, _) = AppConfig::load(Some(&cfg_path), &ConfigOverrides::default()).unwrap();
    assert_eq!(reloaded.herdr.session_mode, SessionMode::SharedDefault);
    assert_eq!(reloaded.herdr.shared_container, SharedContainer::Tab);
    assert_eq!(reloaded.server.port, 3789);
}

#[tokio::test]
async fn persist_session_mode_does_not_leak_cli_mock_overrides_to_toml() {
    let dir = tempdir().unwrap();
    let cfg_path = dir.path().join("herder-bot.toml");
    let raw = r#"
[server]
host = "127.0.0.1"
port = 3789
data_dir = ".herder-bot"

[herdr]
session_mode = "isolated"
session_name = "herdr-bot"
"#;
    std::fs::write(&cfg_path, raw).unwrap();

    // 模拟以 `--mock --port 3799 --data-dir /tmp/test` 临时启动
    let overrides = ConfigOverrides {
        port: Some(3799),
        data_dir: Some(dir.path().join("tmp-data").to_string_lossy().to_string()),
        runtime: Some(RuntimeBackend::Mock),
        ..Default::default()
    };
    let (cfg, loaded_path) = AppConfig::load(Some(&cfg_path), &overrides).unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    store
        .seed_defaults(&cfg.bots, &cfg.herdr.default_cwd)
        .unwrap();
    let orch = Orchestrator::new(store, cfg, loaded_path, Some(Arc::new(MockHerdrRuntime::new(10))));

    // 持久化切换 session_mode 后，磁盘原文件的 port/data_dir/runtime 不应被污染
    orch.switch_session_mode(
        SessionMode::SharedDefault,
        None,
        Some(SharedContainer::Workspace),
        true,
    )
    .await
    .unwrap();

    let (disk_cfg, _) = AppConfig::load(Some(&cfg_path), &ConfigOverrides::default()).unwrap();
    assert_eq!(disk_cfg.herdr.session_mode, SessionMode::SharedDefault);
    assert_eq!(disk_cfg.server.port, 3789);
    assert_eq!(disk_cfg.server.data_dir, ".herder-bot");
    assert_eq!(disk_cfg.herdr.runtime, RuntimeBackend::Herdr);
}

#[tokio::test]
async fn one_click_add_all_six_bot_kinds_and_dm_chat() {
    let (orch, _dir) = build_test_orchestrator(20);
    let app = build_router(Arc::clone(&orch));

    // 一键添加 6 种受支持工具（包括已存在 kind 时自动递增 ID）
    for kind in ["agy", "claude", "codex", "opencode", "pi", "omp"] {
        let req = Request::builder()
            .method("POST")
            .uri("/api/bots")
            .header("content-type", "application/json")
            .body(Body::from(json!({ "kind": kind }).to_string()))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED, "kind={} 创建失败", kind);
    }

    let bots = orch.store.list_bots().unwrap();
    assert!(bots.iter().any(|b| b.id == "coder-pi"));
    // 默认 5 个 + 新增 6 个 = 11 个
    assert_eq!(bots.len(), 11);

    // 在 pi 的 1v1 单聊直接发消息（无需 @）
    let (_, targets) = orch
        .post_user_message("dm-coder-pi", "检查下 Cargo.toml")
        .await
        .unwrap();
    assert_eq!(targets, vec!["coder-pi"]);

    tokio::time::sleep(Duration::from_millis(180)).await;
    let msgs = orch.store.list_messages("dm-coder-pi", 20).unwrap();
    assert!(
        msgs.iter()
            .any(|m| m.sender_type == SenderType::Bot && m.sender_id == "coder-pi"),
        "单聊未收到 coder-pi 回复"
    );
}

#[tokio::test]
async fn group_parallel_mentions_run_concurrently() {
    // 每个 Bot 模拟 250ms 耗时；3 个 Bot 并行总耗时应远小于 750ms
    let (orch, _dir) = build_test_orchestrator(250);
    let room = orch
        .store
        .create_group_room(
            "并行测试群",
            "/tmp",
            &[
                "coder-opencode".into(),
                "rev-codex".into(),
                "rev-claude".into(),
            ],
        )
        .unwrap();

    let start = Instant::now();
    let (_, targets) = orch
        .post_user_message(
            &room.id,
            "请 @coder-opencode @rev-codex @rev-claude 并行审查这个改动",
        )
        .await
        .unwrap();
    assert_eq!(
        targets,
        vec!["coder-opencode", "rev-codex", "rev-claude"]
    );

    // 等待全部 3 条 Bot 回复到达
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let msgs = orch.store.list_messages(&room.id, 50).unwrap();
        let bot_senders: Vec<String> = msgs
            .iter()
            .filter(|m| m.sender_type == SenderType::Bot)
            .map(|m| m.sender_id.clone())
            .collect();
        if bot_senders.len() == 3 {
            assert!(bot_senders.contains(&"coder-opencode".to_string()));
            assert!(bot_senders.contains(&"rev-codex".to_string()));
            assert!(bot_senders.contains(&"rev-claude".to_string()));
            break;
        }
        assert!(
            Instant::now() < deadline,
            "等待并行 Bot 回复超时，当前仅收到 {:?}",
            bot_senders
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }

    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_millis(650),
        "3 个 Bot 应并行执行（耗时 {:?}，超出并行预期阈值）",
        elapsed
    );
}

#[tokio::test]
async fn blocked_state_triggers_approval_and_resumes_after_user_confirm() {
    let (orch, _dir) = build_test_orchestrator(40);
    let (_, targets) = orch
        .post_user_message("dm-rev-codex", "请执行敏感操作 [block]")
        .await
        .unwrap();
    assert_eq!(targets, vec!["rev-codex"]);

    // 等待进入 blocked 并生成 pending 审批单
    let deadline = Instant::now() + Duration::from_secs(3);
    let approval = loop {
        let pending = orch.store.list_approvals(true).unwrap();
        if let Some(first) = pending.into_iter().find(|a| a.bot_id == "rev-codex") {
            break first;
        }
        assert!(Instant::now() < deadline, "未检测到 blocked 审批单");
        tokio::time::sleep(Duration::from_millis(40)).await;
    };

    assert_eq!(approval.status, ApprovalStatus::Pending);
    assert!(approval.terminal_snapshot.contains("Approval Required"));
    let bot = orch.store.get_bot("rev-codex").unwrap().unwrap();
    assert_eq!(bot.status, BotStatus::Blocked);

    // 模拟用户在 Web 审批弹窗点击「确认放行 (y + Enter)」
    let resolved = orch
        .resolve_approval(&approval.id, "approve_y", None, None)
        .await
        .unwrap();
    assert_eq!(resolved.status, ApprovalStatus::Resolved);

    // 放行后原任务应自动恢复并产出 Bot 最终回复
    let deadline2 = Instant::now() + Duration::from_secs(3);
    loop {
        let msgs = orch.store.list_messages("dm-rev-codex", 30).unwrap();
        if let Some(reply) = msgs
            .iter()
            .find(|m| m.sender_type == SenderType::Bot && m.sender_id == "rev-codex")
        {
            assert!(reply.content.contains("已获得人工确认并完成处理"));
            break;
        }
        assert!(Instant::now() < deadline2, "审批放行后未收到 Bot 最终回复");
        tokio::time::sleep(Duration::from_millis(40)).await;
    }

    // 顺带验证实时终端读取接口
    let snap = orch
        .read_bot_terminal("rev-codex", "recent-unwrapped", 80)
        .await
        .unwrap();
    assert!(snap.text.contains("Approval Required"));
    assert!(snap.text.contains("[user keys] y enter"));
}

#[tokio::test]
async fn group_member_management_and_routing_hint_via_http_api() {
    let (orch, _dir) = build_test_orchestrator(20);
    let app = build_router(Arc::clone(&orch));

    // 新建空群聊
    let create_req = Request::builder()
        .method("POST")
        .uri("/api/rooms")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({ "name": "API 测试群", "member_ids": ["lead"] }).to_string(),
        ))
        .unwrap();
    let create_resp = app.clone().oneshot(create_req).await.unwrap();
    assert_eq!(create_resp.status(), StatusCode::CREATED);
    let body = axum::body::to_bytes(create_resp.into_body(), 1024 * 64)
        .await
        .unwrap();
    let created: Value = serde_json::from_slice(&body).unwrap();
    let room_id = created["room"]["id"].as_str().unwrap().to_string();

    // 动态添加成员
    let add_req = Request::builder()
        .method("POST")
        .uri(format!("/api/rooms/{}/members", room_id))
        .header("content-type", "application/json")
        .body(Body::from(json!({ "bot_id": "coder-omp" }).to_string()))
        .unwrap();
    let add_resp = app.clone().oneshot(add_req).await.unwrap();
    assert_eq!(add_resp.status(), StatusCode::OK);

    // 群聊中未 @ 任何人，应返回空派发列表并插入路由提示系统消息
    let msg_req = Request::builder()
        .method("POST")
        .uri(format!("/api/rooms/{}/messages", room_id))
        .header("content-type", "application/json")
        .body(Body::from(json!({ "content": "普通闲聊不呼叫 bot" }).to_string()))
        .unwrap();
    let msg_resp = app.clone().oneshot(msg_req).await.unwrap();
    assert_eq!(msg_resp.status(), StatusCode::ACCEPTED);
    let msg_body = axum::body::to_bytes(msg_resp.into_body(), 1024 * 64)
        .await
        .unwrap();
    let parsed: Value = serde_json::from_slice(&msg_body).unwrap();
    assert_eq!(parsed["dispatched_bot_ids"].as_array().unwrap().len(), 0);

    let msgs = orch.store.list_messages(&room_id, 20).unwrap();
    assert!(msgs.iter().any(|m| m.sender_type == SenderType::System && m.content.contains("@lead")));
}

#[tokio::test]
async fn herdr_blocked_event_callback_pushes_approval_immediately() {
    let (orch, _dir) = build_test_orchestrator(10);
    // 预先给 rev-claude 绑定一个 pane_id
    orch.store
        .update_bot_binding("rev-claude", Some("w1:p9"), Some("w1"), Some("w1:t2"), BotStatus::Working)
        .unwrap();

    let mut rx = orch.subscribe();
    let app = build_router(Arc::clone(&orch));

    // 模拟 Herdr 插件钩子收到 pane.agent_status_changed -> blocked 后回调本地 API
    let req = Request::builder()
        .method("POST")
        .uri("/api/events/herdr")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "event": "pane.agent_status_changed",
                "pane_id": "w1:p9",
                "workspace_id": "w1",
                "agent_status": "blocked",
                "terminal_snapshot": "Trust this folder? [y/N]"
            })
            .to_string(),
        ))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), 1024 * 64)
        .await
        .unwrap();
    let parsed: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(parsed["outcome"]["matched_bot_id"], "rev-claude");
    assert!(parsed["outcome"]["approval_id"].as_str().is_some());

    // 确认 WebSocket 广播中立刻收到了 ApprovalRequired 事件
    let mut saw_approval_ws = false;
    while let Ok(evt) = rx.try_recv() {
        if let herder_bot::models::WsEvent::ApprovalRequired { approval } = evt {
            assert_eq!(approval.bot_id, "rev-claude");
            assert!(approval.terminal_snapshot.contains("Trust this folder?"));
            saw_approval_ws = true;
        }
    }
    assert!(saw_approval_ws, "未通过 WebSocket 立即推送 ApprovalRequired");

    // 后续收到 idle 事件时应自动关闭 pending 审批
    let req_idle = Request::builder()
        .method("POST")
        .uri("/api/events/herdr")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "event": "pane.agent_status_changed",
                "pane_id": "w1:p9",
                "agent_status": "idle"
            })
            .to_string(),
        ))
        .unwrap();
    let resp_idle = app.clone().oneshot(req_idle).await.unwrap();
    assert_eq!(resp_idle.status(), StatusCode::OK);
    assert!(orch.store.list_approvals(true).unwrap().is_empty());
}

#[tokio::test]
async fn runtime_switch_between_herdr_and_hc_via_api() {
    let (orch, _dir) = build_test_orchestrator(10);
    let cfg_path = orch.config_path.clone().unwrap();
    let app = build_router(Arc::clone(&orch));

    let req = Request::builder()
        .method("POST")
        .uri("/api/config/session-mode")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "runtime": "hc",
                "session_mode": "isolated",
                "persist": true
            })
            .to_string(),
        ))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), 1024 * 64)
        .await
        .unwrap();
    let parsed: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(parsed["herdr"]["runtime"], "hc");
    assert_eq!(parsed["health"]["runtime"], "hc");

    let (disk_cfg, _) = AppConfig::load(Some(&cfg_path), &ConfigOverrides::default()).unwrap();
    assert_eq!(disk_cfg.herdr.runtime, RuntimeBackend::Hc);
}
