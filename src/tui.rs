use std::io;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::{Frame, Terminal};
use serde_json::{json, Value};

use crate::herdr::RuntimeHealth;
use crate::models::{
    ApprovalRecord, BotRecord, BotStatus, MessageRecord, RoomKind, RoomRecord, SenderType,
    TerminalSnapshot,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TuiFocus {
    Rooms,
    Input,
    Approval,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RightView {
    Chat,
    Terminal,
}

#[derive(Debug, Clone)]
pub struct TuiState {
    pub base_url: String,
    pub health: Option<RuntimeHealth>,
    pub bots: Vec<BotRecord>,
    pub rooms: Vec<RoomRecord>,
    pub messages: Vec<MessageRecord>,
    pub approvals: Vec<ApprovalRecord>,
    pub terminal: Option<TerminalSnapshot>,
    pub selected_room_idx: usize,
    pub focus: TuiFocus,
    pub right_view: RightView,
    pub input: String,
    pub msg_scroll_from_bottom: u16,
    pub status_hint: String,
    pub approval_dismissed: bool,
    pub should_quit: bool,
}

impl TuiState {
    pub fn new(base_url: String) -> Self {
        Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            health: None,
            bots: Vec::new(),
            rooms: Vec::new(),
            messages: Vec::new(),
            approvals: Vec::new(),
            terminal: None,
            selected_room_idx: 0,
            focus: TuiFocus::Rooms,
            right_view: RightView::Chat,
            input: String::new(),
            msg_scroll_from_bottom: 0,
            status_hint: "就绪：↑↓ 选会话 · i/Tab 输入 · t 实时终端 · p 审批 · q 退出".into(),
            approval_dismissed: false,
            should_quit: false,
        }
    }

    pub fn active_room(&self) -> Option<&RoomRecord> {
        self.rooms.get(self.selected_room_idx)
    }

    pub fn active_bot_for_terminal(&self) -> Option<&BotRecord> {
        let room = self.active_room()?;
        if room.kind == RoomKind::Dm {
            if let Some(ref bid) = room.dm_bot_id {
                return self.bots.iter().find(|b| &b.id == bid);
            }
        }
        if let Some(first) = room.member_ids.first() {
            return self.bots.iter().find(|b| &b.id == first);
        }
        self.bots.first()
    }

    pub fn pending_approval(&self) -> Option<&ApprovalRecord> {
        self.approvals.first()
    }

    pub fn select_next_room(&mut self) {
        if !self.rooms.is_empty() {
            self.selected_room_idx = (self.selected_room_idx + 1) % self.rooms.len();
            self.msg_scroll_from_bottom = 0;
        }
    }

    pub fn select_prev_room(&mut self) {
        if !self.rooms.is_empty() {
            self.selected_room_idx = if self.selected_room_idx == 0 {
                self.rooms.len() - 1
            } else {
                self.selected_room_idx - 1
            };
            self.msg_scroll_from_bottom = 0;
        }
    }
}

/// 启动 `herder-bot tui` 终端弹窗界面
pub async fn run_tui(base_url: String) -> Result<()> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()?;
    let mut app = TuiState::new(base_url);
    refresh_all(&client, &mut app).await;

    enable_raw_mode().context("无法开启终端 raw mode")?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let res = event_loop(&mut terminal, &client, &mut app).await;

    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;

    res
}

async fn event_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    client: &reqwest::Client,
    app: &mut TuiState,
) -> Result<()> {
    let mut last_refresh = Instant::now();

    loop {
        terminal.draw(|f| render_tui(f, app))?;
        if app.should_quit {
            break;
        }

        if event::poll(Duration::from_millis(120))? {
            if let Event::Key(key) = event::read()? {
                if key.kind == KeyEventKind::Press {
                    handle_key(client, app, key).await;
                }
            }
        }

        if last_refresh.elapsed() >= Duration::from_millis(1200) {
            refresh_all(client, app).await;
            last_refresh = Instant::now();
        }
    }

    Ok(())
}

async fn handle_key(client: &reqwest::Client, app: &mut TuiState, key: KeyEvent) {
    // Ctrl+C 随时安全退出 popup
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
        app.should_quit = true;
        return;
    }

    // 审批浮层优先拦截按键
    if app.focus == TuiFocus::Approval {
        if let Some(apr) = app.pending_approval().cloned() {
            match key.code {
                KeyCode::Esc => {
                    app.approval_dismissed = true;
                    app.focus = TuiFocus::Rooms;
                    app.status_hint = "已暂收起审批窗（按 p 可随时重新打开）".into();
                }
                KeyCode::Enter | KeyCode::Char('a') => {
                    resolve_approval_via_api(client, app, &apr.id, "approve", None).await;
                }
                KeyCode::Char('d') => {
                    resolve_approval_via_api(
                        client,
                        app,
                        &apr.id,
                        "custom_keys",
                        Some(vec!["down".into(), "enter".into()]),
                    )
                    .await;
                }
                KeyCode::Char('y') => {
                    resolve_approval_via_api(client, app, &apr.id, "approve_y", None).await;
                }
                KeyCode::Char('x') => {
                    resolve_approval_via_api(client, app, &apr.id, "reject", None).await;
                }
                KeyCode::Char('n') => {
                    resolve_approval_via_api(client, app, &apr.id, "reject_n", None).await;
                }
                _ => {}
            }
            return;
        } else {
            app.focus = TuiFocus::Rooms;
        }
    }

    match app.focus {
        TuiFocus::Input => match key.code {
            KeyCode::Esc => {
                app.focus = TuiFocus::Rooms;
            }
            KeyCode::Tab => {
                app.focus = TuiFocus::Rooms;
            }
            KeyCode::Backspace => {
                app.input.pop();
            }
            KeyCode::Enter => {
                let text = app.input.trim().to_string();
                if !text.is_empty() {
                    if let Some(room) = app.active_room().cloned() {
                        app.input.clear();
                        send_message_via_api(client, app, &room.id, &text).await;
                    }
                }
            }
            KeyCode::Char(ch) => {
                app.input.push(ch);
            }
            _ => {}
        },
        TuiFocus::Rooms => match key.code {
            KeyCode::Char('q') | KeyCode::Esc => {
                app.should_quit = true;
            }
            KeyCode::Down | KeyCode::Char('j') => {
                app.select_next_room();
                refresh_active_room(client, app).await;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                app.select_prev_room();
                refresh_active_room(client, app).await;
            }
            KeyCode::Char('i') | KeyCode::Enter | KeyCode::Tab => {
                app.right_view = RightView::Chat;
                app.focus = TuiFocus::Input;
            }
            KeyCode::Char('t') => {
                app.right_view = match app.right_view {
                    RightView::Chat => RightView::Terminal,
                    RightView::Terminal => RightView::Chat,
                };
                if app.right_view == RightView::Terminal {
                    refresh_terminal(client, app).await;
                }
            }
            KeyCode::Char('p') => {
                if app.pending_approval().is_some() {
                    app.approval_dismissed = false;
                    app.focus = TuiFocus::Approval;
                } else {
                    app.status_hint = "当前没有待处理的 blocked 审批单".into();
                }
            }
            KeyCode::Char('r') => {
                refresh_all(client, app).await;
                app.status_hint = "已手动刷新状态与消息".into();
            }
            KeyCode::PageUp => {
                app.msg_scroll_from_bottom = app.msg_scroll_from_bottom.saturating_add(5);
            }
            KeyCode::PageDown => {
                app.msg_scroll_from_bottom = app.msg_scroll_from_bottom.saturating_sub(5);
            }
            _ => {}
        },
        TuiFocus::Approval => {}
    }
}

async fn refresh_all(client: &reqwest::Client, app: &mut TuiState) {
    let base = app.base_url.clone();
    if let Ok(resp) = client.get(format!("{}/api/health", base)).send().await {
        if let Ok(h) = resp.json::<RuntimeHealth>().await {
            app.health = Some(h);
        }
    } else {
        app.status_hint = format!("无法连接 {}，请确认 herder-bot 服务已启动", base);
        return;
    }

    if let Ok(resp) = client.get(format!("{}/api/bots", base)).send().await {
        if let Ok(v) = resp.json::<Value>().await {
            if let Ok(bots) = serde_json::from_value::<Vec<BotRecord>>(v["bots"].clone()) {
                app.bots = bots;
            }
        }
    }

    let prev_room_id = app.active_room().map(|r| r.id.clone());
    if let Ok(resp) = client.get(format!("{}/api/rooms", base)).send().await {
        if let Ok(v) = resp.json::<Value>().await {
            if let Ok(rooms) = serde_json::from_value::<Vec<RoomRecord>>(v["rooms"].clone()) {
                app.rooms = rooms;
                if let Some(prev_id) = prev_room_id {
                    if let Some(idx) = app.rooms.iter().position(|r| r.id == prev_id) {
                        app.selected_room_idx = idx;
                    } else {
                        app.selected_room_idx = 0;
                    }
                } else if app.selected_room_idx >= app.rooms.len() {
                    app.selected_room_idx = 0;
                }
            }
        }
    }

    if let Ok(resp) = client
        .get(format!("{}/api/approvals?pending=true", base))
        .send()
        .await
    {
        if let Ok(v) = resp.json::<Value>().await {
            if let Ok(aprs) =
                serde_json::from_value::<Vec<ApprovalRecord>>(v["approvals"].clone())
            {
                let had_pending = !app.approvals.is_empty();
                app.approvals = aprs;
                if !app.approvals.is_empty() && !had_pending && !app.approval_dismissed {
                    app.focus = TuiFocus::Approval;
                } else if app.approvals.is_empty() && app.focus == TuiFocus::Approval {
                    app.focus = TuiFocus::Rooms;
                    app.approval_dismissed = false;
                }
            }
        }
    }

    refresh_active_room(client, app).await;
    if app.right_view == RightView::Terminal {
        refresh_terminal(client, app).await;
    }
}

async fn refresh_active_room(client: &reqwest::Client, app: &mut TuiState) {
    let Some(room_id) = app.active_room().map(|r| r.id.clone()) else {
        app.messages.clear();
        return;
    };
    if let Ok(resp) = client
        .get(format!(
            "{}/api/rooms/{}/messages?limit=80",
            app.base_url, room_id
        ))
        .send()
        .await
    {
        if let Ok(v) = resp.json::<Value>().await {
            if let Ok(msgs) = serde_json::from_value::<Vec<MessageRecord>>(v["messages"].clone()) {
                app.messages = msgs;
            }
        }
    }
}

async fn refresh_terminal(client: &reqwest::Client, app: &mut TuiState) {
    let Some(bot_id) = app.active_bot_for_terminal().map(|b| b.id.clone()) else {
        app.terminal = None;
        return;
    };
    if let Ok(resp) = client
        .get(format!(
            "{}/api/bots/{}/terminal?source=recent-unwrapped&lines=120",
            app.base_url, bot_id
        ))
        .send()
        .await
    {
        if let Ok(v) = resp.json::<Value>().await {
            if let Ok(snap) = serde_json::from_value::<TerminalSnapshot>(v["terminal"].clone()) {
                app.terminal = Some(snap);
            }
        }
    }
}

async fn send_message_via_api(
    client: &reqwest::Client,
    app: &mut TuiState,
    room_id: &str,
    content: &str,
) {
    match client
        .post(format!("{}/api/rooms/{}/messages", app.base_url, room_id))
        .json(&json!({ "content": content }))
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => {
            app.status_hint = "消息已发送，等待 Bot 响应...".into();
            refresh_active_room(client, app).await;
        }
        Ok(resp) => {
            app.status_hint = format!("发送失败 (HTTP {})", resp.status());
        }
        Err(err) => {
            app.status_hint = format!("发送失败: {}", err);
        }
    }
}

async fn resolve_approval_via_api(
    client: &reqwest::Client,
    app: &mut TuiState,
    approval_id: &str,
    action: &str,
    keys: Option<Vec<String>>,
) {
    let body = match keys {
        Some(k) => json!({ "action": action, "keys": k }),
        None => json!({ "action": action }),
    };
    match client
        .post(format!(
            "{}/api/approvals/{}/resolve",
            app.base_url, approval_id
        ))
        .json(&body)
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => {
            app.status_hint = format!("已提交审批动作: {}", action);
            app.focus = TuiFocus::Rooms;
            refresh_all(client, app).await;
        }
        Ok(resp) => {
            app.status_hint = format!("审批提交失败 (HTTP {})", resp.status());
        }
        Err(err) => {
            app.status_hint = format!("审批提交失败: {}", err);
        }
    }
}

/// 渲染 TUI 界面（独立于 TTY，便于 TestBackend 单元测试）
pub fn render_tui(frame: &mut Frame, app: &TuiState) {
    let root = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(8),
            Constraint::Length(1),
        ])
        .split(frame.area());

    render_header(frame, root[0], app);

    let body = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(28), Constraint::Min(30)])
        .split(root[1]);

    render_room_list(frame, body[0], app);
    match app.right_view {
        RightView::Chat => render_chat_pane(frame, body[1], app),
        RightView::Terminal => render_terminal_pane(frame, body[1], app),
    }

    render_footer(frame, root[2], app);

    if app.focus == TuiFocus::Approval {
        if let Some(apr) = app.pending_approval() {
            render_approval_popup(frame, frame.area(), apr);
        }
    }
}

fn render_header(frame: &mut Frame, area: Rect, app: &TuiState) {
    let target = app
        .health
        .as_ref()
        .map(|h| format!("{} [{}]", h.session_target, h.runtime))
        .unwrap_or_else(|| "connecting...".into());

    let mut spans = vec![
        Span::styled(
            " Herder Bot ",
            Style::default()
                .fg(Color::Black)
                .bg(Color::Rgb(7, 193, 96))
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(format!("  {}  ", target)),
    ];

    if !app.approvals.is_empty() {
        spans.push(Span::styled(
            format!(" ⚠ {} 项阻塞待确认 (按 p) ", app.approvals.len()),
            Style::default()
                .fg(Color::Black)
                .bg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ));
    }

    let header = Paragraph::new(Line::from(spans)).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::DarkGray)),
    );
    frame.render_widget(header, area);
}

fn render_room_list(frame: &mut Frame, area: Rect, app: &TuiState) {
    let items: Vec<ListItem> = app
        .rooms
        .iter()
        .map(|r| {
            let (badge, color) = if r.kind == RoomKind::Group {
                (format!("[群:{}]", r.member_ids.len()), Color::Cyan)
            } else {
                let st = r
                    .dm_bot_id
                    .as_deref()
                    .and_then(|id| app.bots.iter().find(|b| b.id == id))
                    .map(|b| b.status)
                    .unwrap_or(BotStatus::Offline);
                match st {
                    BotStatus::Idle | BotStatus::Done => ("●".into(), Color::Green),
                    BotStatus::Working | BotStatus::Starting => ("◐".into(), Color::LightBlue),
                    BotStatus::Blocked => ("!".into(), Color::Yellow),
                    BotStatus::Error => ("×".into(), Color::Red),
                    _ => ("○".into(), Color::DarkGray),
                }
            };
            ListItem::new(Line::from(vec![
                Span::styled(format!("{} ", badge), Style::default().fg(color)),
                Span::raw(r.name.clone()),
            ]))
        })
        .collect();

    let border_color = if app.focus == TuiFocus::Rooms {
        Color::Rgb(7, 193, 96)
    } else {
        Color::DarkGray
    };
    let list = List::new(items)
        .block(
            Block::default()
                .title(" 会话列表 ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(border_color)),
        )
        .highlight_style(
            Style::default()
                .bg(Color::Rgb(45, 55, 72))
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("▸ ");

    let mut list_state = ListState::default();
    if !app.rooms.is_empty() {
        list_state.select(Some(app.selected_room_idx));
    }
    frame.render_stateful_widget(list, area, &mut list_state);
}

fn render_chat_pane(frame: &mut Frame, area: Rect, app: &TuiState) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(5), Constraint::Length(3)])
        .split(area);

    let title = app
        .active_room()
        .map(|r| {
            if r.kind == RoomKind::Group {
                format!(" {} ({}) · 群聊 ", r.name, r.member_ids.len())
            } else {
                format!(" {} · 1v1 单聊 ", r.name)
            }
        })
        .unwrap_or_else(|| " 聊天 ".into());

    let mut lines: Vec<Line> = Vec::new();
    for m in &app.messages {
        let (prefix, style) = match m.sender_type {
            SenderType::User => (
                "你: ".to_string(),
                Style::default()
                    .fg(Color::Rgb(149, 236, 105))
                    .add_modifier(Modifier::BOLD),
            ),
            SenderType::Bot => (
                format!("{}: ", m.sender_name),
                Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
            ),
            SenderType::System => (
                "[系统] ".to_string(),
                Style::default().fg(Color::DarkGray),
            ),
        };
        let mut msg_lines = m.content.lines();
        if let Some(first) = msg_lines.next() {
            lines.push(Line::from(vec![
                Span::styled(prefix, style),
                Span::raw(first.to_string()),
            ]));
            for cont in msg_lines {
                lines.push(Line::from(format!("  {}", cont)));
            }
        }
        lines.push(Line::from(""));
    }

    if lines.is_empty() {
        lines.push(Line::from(Span::styled(
            "暂无消息。按 i 或 Tab 进入输入框发送消息（群聊使用 @bot 或 @all 并行呼叫）。",
            Style::default().fg(Color::DarkGray),
        )));
    }

    let inner_height = chunks[0].height.saturating_sub(2) as usize;
    let max_scroll = lines.len().saturating_sub(inner_height);
    let scroll_y = max_scroll.saturating_sub(app.msg_scroll_from_bottom as usize) as u16;

    let msg_widget = Paragraph::new(lines)
        .wrap(Wrap { trim: false })
        .scroll((scroll_y, 0))
        .block(
            Block::default()
                .title(title)
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::DarkGray)),
        );
    frame.render_widget(msg_widget, chunks[0]);

    let input_border = if app.focus == TuiFocus::Input {
        Color::Rgb(7, 193, 96)
    } else {
        Color::DarkGray
    };
    let input_title = if app.focus == TuiFocus::Input {
        " 输入中 (Enter 发送 / Esc 退出输入) "
    } else {
        " 按 i 或 Tab 输入消息 "
    };
    let input_widget = Paragraph::new(app.input.as_str()).block(
        Block::default()
            .title(input_title)
            .borders(Borders::ALL)
            .border_style(Style::default().fg(input_border)),
    );
    frame.render_widget(input_widget, chunks[1]);
}

fn render_terminal_pane(frame: &mut Frame, area: Rect, app: &TuiState) {
    let (title, body) = match &app.terminal {
        Some(t) => (
            format!(
                " 实时终端: @{} ({} · pane={}) [按 t 返回聊天] ",
                t.bot_id,
                t.status.as_str(),
                t.pane_id.as_deref().unwrap_or("未启动")
            ),
            t.text.as_str(),
        ),
        None => (" 实时终端 [按 t 返回聊天] ".into(), "正在加载终端输出..."),
    };

    let lines: Vec<Line> = body.lines().map(|l| Line::from(l.to_string())).collect();
    let inner_h = area.height.saturating_sub(2) as usize;
    let scroll_y = lines.len().saturating_sub(inner_h) as u16;

    let term = Paragraph::new(lines)
        .wrap(Wrap { trim: false })
        .scroll((scroll_y, 0))
        .block(
            Block::default()
                .title(title)
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Cyan)),
        );
    frame.render_widget(term, area);
}

fn render_footer(frame: &mut Frame, area: Rect, app: &TuiState) {
    let footer = Paragraph::new(Line::from(vec![
        Span::styled(" ", Style::default()),
        Span::styled(app.status_hint.clone(), Style::default().fg(Color::Gray)),
    ]));
    frame.render_widget(footer, area);
}

fn render_approval_popup(frame: &mut Frame, full: Rect, apr: &ApprovalRecord) {
    let popup = centered_rect(82, 72, full);
    frame.render_widget(Clear, popup);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(5), Constraint::Length(3)])
        .split(popup);

    let title = format!(
        " ⚠ 终端阻塞确认 · {} (@{}, pane={}) ",
        apr.bot_display_name,
        apr.bot_id,
        apr.pane_id.as_deref().unwrap_or("unknown")
    );
    let snap_lines: Vec<Line> = apr
        .terminal_snapshot
        .lines()
        .map(|l| Line::from(l.to_string()))
        .collect();
    let inner_h = chunks[0].height.saturating_sub(2) as usize;
    let scroll_y = snap_lines.len().saturating_sub(inner_h) as u16;

    let snapshot = Paragraph::new(snap_lines)
        .wrap(Wrap { trim: false })
        .scroll((scroll_y, 0))
        .block(
            Block::default()
                .title(title)
                .borders(Borders::ALL)
                .border_style(
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                ),
        );
    frame.render_widget(snapshot, chunks[0]);

    let actions = Paragraph::new(Line::from(vec![
        Span::styled(" [a/Enter] ", Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)),
        Span::raw("确认  "),
        Span::styled("[d] ", Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
        Span::raw("↓+Enter  "),
        Span::styled("[y] ", Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)),
        Span::raw("y+Enter  "),
        Span::styled("[x] ", Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)),
        Span::raw("Esc取消  "),
        Span::styled("[n] ", Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)),
        Span::raw("n+Enter  "),
        Span::styled("[Esc] ", Style::default().fg(Color::DarkGray)),
        Span::raw("收起"),
    ]))
    .block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::Yellow)),
    );
    frame.render_widget(actions, chunks[1]);
}

fn centered_rect(percent_x: u16, percent_y: u16, r: Rect) -> Rect {
    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(r);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(vertical[1])[1]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::ApprovalStatus;
    use ratatui::backend::TestBackend;

    fn buffer_to_string(terminal: &Terminal<TestBackend>) -> String {
        let buf = terminal.backend().buffer();
        let mut out = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                let cell = &buf[(x, y)];
                if cell.skip {
                    continue;
                }
                out.push_str(cell.symbol());
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn tui_renders_group_chat_and_approval_popup() {
        let mut app = TuiState::new("http://127.0.0.1:3789".into());
        app.health = Some(RuntimeHealth {
            ok: true,
            runtime: "herdr".into(),
            session_mode: "isolated".into(),
            session_target: "session:herdr-bot".into(),
            detail: "ok".into(),
        });
        app.rooms.push(RoomRecord {
            id: "grp-1".into(),
            kind: RoomKind::Group,
            name: "herdr-team".into(),
            cwd: "/tmp".into(),
            dm_bot_id: None,
            member_ids: vec!["lead".into(), "coder-omp".into()],
            last_message_preview: None,
            last_message_at: None,
            created_at: String::new(),
            updated_at: String::new(),
        });
        app.messages.push(MessageRecord {
            id: 1,
            room_id: "grp-1".into(),
            sender_type: SenderType::Bot,
            sender_id: "coder-omp".into(),
            sender_name: "Coder (OMP)".into(),
            content: "在，有任务直接说。".into(),
            mentions: vec![],
            meta: json!({}),
            created_at: String::new(),
        });

        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render_tui(f, &app)).unwrap();
        let screen = buffer_to_string(&terminal);
        let compact: String = screen.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(screen.contains("Herder Bot"));
        assert!(screen.contains("herdr-team"));
        assert!(compact.contains("在，有任务直接说。"), "actual screen:\n{}", screen);

        // 切换到阻塞审批弹窗渲染
        app.approvals.push(ApprovalRecord {
            id: "apr-1".into(),
            bot_id: "rev-claude".into(),
            bot_display_name: "Reviewer (Claude)".into(),
            room_id: Some("dm-rev-claude".into()),
            pane_id: Some("w1:p1".into()),
            terminal_snapshot: "Trust this folder? [y/N]".into(),
            status: ApprovalStatus::Pending,
            resolution: None,
            created_at: String::new(),
            resolved_at: None,
        });
        app.focus = TuiFocus::Approval;
        terminal.draw(|f| render_tui(f, &app)).unwrap();
        let popup_screen = buffer_to_string(&terminal);
        assert!(popup_screen.contains("Trust this folder?"));
        assert!(popup_screen.contains("w1:p1"));
    }
}
