use std::sync::Arc;

use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::config::{builtin_templates, RuntimeBackend, SessionMode, SharedContainer};
use crate::models::{BotKind, RoomKind, SenderType, WsEvent};
use crate::orchestrator::{HerdrEventCallback, Orchestrator};

const INDEX_HTML: &str = include_str!("../web/index.html");
const STYLES_CSS: &str = include_str!("../web/styles.css");
const APP_JS: &str = include_str!("../web/app.js");

pub type AppState = Arc<Orchestrator>;

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(serve_index))
        .route("/styles.css", get(serve_css))
        .route("/app.js", get(serve_js))
        .route("/ws", get(ws_handler))
        .route("/api/health", get(api_health))
        .route("/api/config", get(api_get_config))
        .route("/api/config/session-mode", post(api_switch_session_mode))
        .route("/api/templates", get(api_templates))
        .route("/api/bots", get(api_list_bots).post(api_create_bot))
        .route("/api/bots/{id}", delete(api_delete_bot))
        .route("/api/bots/{id}/start", post(api_start_bot))
        .route("/api/bots/{id}/stop", post(api_stop_bot))
        .route("/api/bots/{id}/terminal", get(api_read_terminal))
        .route("/api/bots/{id}/keys", post(api_send_keys))
        .route("/api/rooms", get(api_list_rooms).post(api_create_room))
        .route("/api/rooms/{id}/members", post(api_add_member))
        .route("/api/rooms/{id}/members/{bot_id}", delete(api_remove_member))
        .route(
            "/api/rooms/{id}/messages",
            get(api_list_messages).post(api_post_message),
        )
        .route("/api/approvals", get(api_list_approvals))
        .route("/api/approvals/{id}/resolve", post(api_resolve_approval))
        .route("/api/events/herdr", post(api_herdr_event))
        .with_state(state)
}

async fn serve_index() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], INDEX_HTML)
}

async fn serve_css() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], STYLES_CSS)
}

async fn serve_js() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "application/javascript; charset=utf-8")],
        APP_JS,
    )
}

async fn ws_handler(ws: WebSocketUpgrade, State(state): State<AppState>) -> Response {
    ws.on_upgrade(move |socket| handle_ws_connection(socket, state))
}

async fn handle_ws_connection(socket: WebSocket, state: AppState) {
    let (mut sender, mut receiver) = socket.split();
    let mut rx = state.subscribe();

    let send_task = tokio::spawn(async move {
        while let Ok(event) = rx.recv().await {
            if let Ok(text) = serde_json::to_string(&event) {
                if sender.send(WsMessage::Text(text.into())).await.is_err() {
                    break;
                }
            }
        }
    });

    while let Some(Ok(msg)) = receiver.next().await {
        if matches!(msg, WsMessage::Close(_)) {
            break;
        }
    }

    send_task.abort();
}

async fn api_health(State(state): State<AppState>) -> impl IntoResponse {
    let health = state.health().await;
    Json(health)
}

async fn api_get_config(State(state): State<AppState>) -> impl IntoResponse {
    let cfg = state.app_config();
    Json(json!({
        "server": cfg.server,
        "herdr": cfg.herdr,
        "config_path": state.config_path.as_ref().map(|p| p.display().to_string()),
    }))
}

#[derive(Debug, Deserialize)]
struct SwitchSessionModeRequest {
    session_mode: String,
    session_name: Option<String>,
    shared_container: Option<String>,
    runtime: Option<String>,
    #[serde(default)]
    persist: bool,
}

async fn api_switch_session_mode(
    State(state): State<AppState>,
    Json(req): Json<SwitchSessionModeRequest>,
) -> Result<Json<Value>, ApiError> {
    let mode = SessionMode::parse(&req.session_mode).map_err(ApiError::bad_request)?;
    let container = match req.shared_container {
        Some(ref c) if !c.trim().is_empty() => {
            Some(SharedContainer::parse(c).map_err(ApiError::bad_request)?)
        }
        _ => None,
    };
    let runtime_override = match req.runtime {
        Some(ref r) if !r.trim().is_empty() => {
            Some(RuntimeBackend::parse(r).map_err(ApiError::bad_request)?)
        }
        _ => None,
    };

    let updated = state
        .switch_runtime_and_session(mode, req.session_name, container, runtime_override, req.persist)
        .await
        .map_err(ApiError::internal)?;
    let health = state.health().await;
    Ok(Json(json!({ "herdr": updated, "health": health })))
}

async fn api_templates() -> impl IntoResponse {
    Json(builtin_templates())
}

async fn api_list_bots(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let bots = state.store.list_bots().map_err(ApiError::internal)?;
    Ok(Json(json!({ "bots": bots })))
}

#[derive(Debug, Deserialize)]
struct CreateBotRequest {
    kind: String,
    id: Option<String>,
    display_name: Option<String>,
    role: Option<String>,
    description: Option<String>,
    system_prompt: Option<String>,
    #[serde(default)]
    extra_args: Vec<String>,
    cwd: Option<String>,
}

async fn api_create_bot(
    State(state): State<AppState>,
    Json(req): Json<CreateBotRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let kind = BotKind::parse(&req.kind).ok_or_else(|| {
        ApiError::bad_request(anyhow::anyhow!(
            "不支持的工具类型 '{}'，仅支持: agy, claude, codex, opencode, pi, omp",
            req.kind
        ))
    })?;

    let templates = builtin_templates();
    let tpl = templates
        .into_iter()
        .find(|t| t.kind == kind)
        .expect("all 6 kinds have builtin templates");

    // 未指定 ID 时基于模板前缀自动分配唯一 ID（支持一键添加多个同类 Bot）
    let bot_id = match req.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(custom) => custom.to_ascii_lowercase(),
        None => {
            let existing = state.store.list_bots().map_err(ApiError::internal)?;
            let mut candidate = tpl.default_id_prefix.clone();
            let mut idx = 2;
            while existing.iter().any(|b| b.id == candidate) {
                candidate = format!("{}-{}", tpl.default_id_prefix, idx);
                idx += 1;
            }
            candidate
        }
    };

    let display_name = req
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or_else(|| {
            if bot_id == tpl.default_id_prefix {
                tpl.default_display_name.clone()
            } else {
                format!("{} ({})", tpl.default_display_name, bot_id)
            }
        });

    let role = req
        .role
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&tpl.default_role)
        .to_string();
    let description = req
        .description
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&tpl.description)
        .to_string();
    let system_prompt = req
        .system_prompt
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&tpl.default_system_prompt)
        .to_string();
    let default_cwd = state.herdr_config().default_cwd;
    let cwd = req
        .cwd
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&default_cwd)
        .to_string();

    let bot = state
        .store
        .create_bot(
            &bot_id,
            &display_name,
            &role,
            kind,
            &description,
            &system_prompt,
            &req.extra_args,
            &cwd,
        )
        .map_err(ApiError::bad_request)?;
    let dm_room = state
        .store
        .ensure_dm_room_for_bot(&bot.id)
        .map_err(ApiError::internal)?;

    state.broadcast(WsEvent::BotStatus { bot: bot.clone() });
    state.broadcast(WsEvent::RoomUpdated {
        room: dm_room.clone(),
    });

    Ok((
        StatusCode::CREATED,
        Json(json!({ "bot": bot, "dm_room": dm_room })),
    ))
}

async fn api_delete_bot(
    State(state): State<AppState>,
    Path(bot_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    state
        .store
        .delete_bot(&bot_id)
        .map_err(ApiError::bad_request)?;
    Ok(Json(json!({ "deleted": bot_id })))
}

async fn api_start_bot(
    State(state): State<AppState>,
    Path(bot_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let bot = state.start_bot(&bot_id).await.map_err(ApiError::internal)?;
    Ok(Json(json!({ "bot": bot })))
}

async fn api_stop_bot(
    State(state): State<AppState>,
    Path(bot_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let bot = state.stop_bot(&bot_id).await.map_err(ApiError::internal)?;
    Ok(Json(json!({ "bot": bot })))
}

#[derive(Debug, Deserialize)]
struct TerminalQuery {
    #[serde(default = "default_terminal_source")]
    source: String,
    #[serde(default = "default_terminal_lines")]
    lines: usize,
}

fn default_terminal_source() -> String {
    "recent-unwrapped".into()
}
fn default_terminal_lines() -> usize {
    140
}

async fn api_read_terminal(
    State(state): State<AppState>,
    Path(bot_id): Path<String>,
    Query(q): Query<TerminalQuery>,
) -> Result<Json<Value>, ApiError> {
    let snapshot = state
        .read_bot_terminal(&bot_id, &q.source, q.lines)
        .await
        .map_err(ApiError::bad_request)?;
    Ok(Json(json!({ "terminal": snapshot })))
}

#[derive(Debug, Deserialize)]
struct SendKeysRequest {
    keys: Option<Vec<String>>,
    text: Option<String>,
    #[serde(default = "default_true")]
    press_enter: bool,
}

fn default_true() -> bool {
    true
}

async fn api_send_keys(
    State(state): State<AppState>,
    Path(bot_id): Path<String>,
    Json(req): Json<SendKeysRequest>,
) -> Result<Json<Value>, ApiError> {
    state
        .send_terminal_input(&bot_id, req.keys, req.text, req.press_enter)
        .await
        .map_err(ApiError::bad_request)?;
    Ok(Json(json!({ "ok": true })))
}

async fn api_list_rooms(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let rooms = state.store.list_rooms().map_err(ApiError::internal)?;
    Ok(Json(json!({ "rooms": rooms })))
}

#[derive(Debug, Deserialize)]
struct CreateRoomRequest {
    name: String,
    cwd: Option<String>,
    #[serde(default)]
    member_ids: Vec<String>,
}

async fn api_create_room(
    State(state): State<AppState>,
    Json(req): Json<CreateRoomRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let default_cwd = state.herdr_config().default_cwd;
    let cwd = req
        .cwd
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&default_cwd)
        .to_string();

    let room = state
        .store
        .create_group_room(&req.name, &cwd, &req.member_ids)
        .map_err(ApiError::bad_request)?;

    let member_hint = if room.member_ids.is_empty() {
        "当前群暂无 Bot，可点击右上角「群成员」添加。".to_string()
    } else {
        format!(
            "群聊已创建！已加入成员：{}。输入 @ 触发补全，或在同一条消息中 @多个Bot 并行呼叫。",
            room.member_ids
                .iter()
                .map(|m| format!("@{}", m))
                .collect::<Vec<_>>()
                .join(" ")
        )
    };
    let sys_msg = state
        .store
        .insert_message(
            &room.id,
            SenderType::System,
            "system",
            "系统",
            &member_hint,
            &[],
            json!({"kind": "room_created"}),
        )
        .map_err(ApiError::internal)?;

    state.broadcast(WsEvent::RoomUpdated { room: room.clone() });
    state.broadcast(WsEvent::MessageCreated { message: sys_msg });

    Ok((StatusCode::CREATED, Json(json!({ "room": room }))))
}

#[derive(Debug, Deserialize)]
struct AddMemberRequest {
    bot_id: String,
}

async fn api_add_member(
    State(state): State<AppState>,
    Path(room_id): Path<String>,
    Json(req): Json<AddMemberRequest>,
) -> Result<Json<Value>, ApiError> {
    let room = state
        .store
        .add_room_member(&room_id, &req.bot_id)
        .map_err(ApiError::bad_request)?;
    if room.kind == RoomKind::Group {
        let sys_msg = state
            .store
            .insert_message(
                &room.id,
                SenderType::System,
                "system",
                "系统",
                &format!("已将 @{} 拉入群聊。", req.bot_id),
                &[],
                json!({"kind": "member_added", "bot_id": req.bot_id}),
            )
            .map_err(ApiError::internal)?;
        state.broadcast(WsEvent::MessageCreated { message: sys_msg });
    }
    state.broadcast(WsEvent::RoomUpdated { room: room.clone() });
    Ok(Json(json!({ "room": room })))
}

async fn api_remove_member(
    State(state): State<AppState>,
    Path((room_id, bot_id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let room = state
        .store
        .remove_room_member(&room_id, &bot_id)
        .map_err(ApiError::bad_request)?;
    let sys_msg = state
        .store
        .insert_message(
            &room.id,
            SenderType::System,
            "system",
            "系统",
            &format!("已将 @{} 移出群聊。", bot_id),
            &[],
            json!({"kind": "member_removed", "bot_id": bot_id}),
        )
        .map_err(ApiError::internal)?;
    state.broadcast(WsEvent::MessageCreated { message: sys_msg });
    state.broadcast(WsEvent::RoomUpdated { room: room.clone() });
    Ok(Json(json!({ "room": room })))
}

#[derive(Debug, Deserialize)]
struct MessageQuery {
    #[serde(default = "default_msg_limit")]
    limit: usize,
}

fn default_msg_limit() -> usize {
    120
}

async fn api_list_messages(
    State(state): State<AppState>,
    Path(room_id): Path<String>,
    Query(q): Query<MessageQuery>,
) -> Result<Json<Value>, ApiError> {
    let messages = state
        .store
        .list_messages(&room_id, q.limit.clamp(1, 500))
        .map_err(ApiError::internal)?;
    Ok(Json(json!({ "messages": messages })))
}

#[derive(Debug, Deserialize)]
struct PostMessageRequest {
    content: String,
}

async fn api_post_message(
    State(state): State<AppState>,
    Path(room_id): Path<String>,
    Json(req): Json<PostMessageRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let (message, dispatched_bot_ids) = state
        .post_user_message(&room_id, &req.content)
        .await
        .map_err(ApiError::bad_request)?;
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({
            "message": message,
            "dispatched_bot_ids": dispatched_bot_ids,
        })),
    ))
}

#[derive(Debug, Deserialize)]
struct ApprovalsQuery {
    #[serde(default)]
    pending: bool,
}

async fn api_list_approvals(
    State(state): State<AppState>,
    Query(q): Query<ApprovalsQuery>,
) -> Result<Json<Value>, ApiError> {
    let approvals = state
        .store
        .list_approvals(q.pending)
        .map_err(ApiError::internal)?;
    Ok(Json(json!({ "approvals": approvals })))
}

#[derive(Debug, Deserialize)]
struct ResolveApprovalRequest {
    action: String,
    keys: Option<Vec<String>>,
    text: Option<String>,
}

async fn api_resolve_approval(
    State(state): State<AppState>,
    Path(approval_id): Path<String>,
    Json(req): Json<ResolveApprovalRequest>,
) -> Result<Json<Value>, ApiError> {
    let approval = state
        .resolve_approval(&approval_id, &req.action, req.keys, req.text)
        .await
        .map_err(ApiError::bad_request)?;
    Ok(Json(json!({ "approval": approval })))
}

async fn api_herdr_event(
    State(state): State<AppState>,
    Json(payload): Json<HerdrEventCallback>,
) -> Result<Json<Value>, ApiError> {
    let outcome = state
        .handle_herdr_status_event(payload)
        .await
        .map_err(ApiError::internal)?;
    Ok(Json(json!({ "ok": true, "outcome": outcome })))
}

#[derive(Debug, Serialize)]
struct ErrorBody {
    error: String,
}

struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    fn bad_request(err: anyhow::Error) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: err.to_string(),
        }
    }

    fn internal(err: anyhow::Error) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: err.to_string(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(ErrorBody {
                error: self.message,
            }),
        )
            .into_response()
    }
}
