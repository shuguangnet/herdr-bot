# Herder Bot — Phase 1 MVP 设计与实现方案

## 1. 目标与定位

**Herder Bot** 是一个基于 Rust 构建、以 `herdr`（AI Coding Agent 终端多路复用器）为底座的本地多 Agent 聊天与编排服务。设计融合了：

- **Orca Bot**：自带订阅（BYOS，直接驱动本机已安装的 `agy / claude / codex / opencode / pi / omp`）、角色化 Bot、群聊并行路由与 `Needs You`（`blocked` 状态人工确认放行）机制。
- **Hermes Bot**：Profile 化 Bot 资产配置、1v1 单聊（DM）与群聊（Group Room）双会话模型、上下文增量同步与统一消息流。

### Phase 1 实现范围
- **技术栈**：Rust（`axum` + `tokio` + `rusqlite` + `clap`），Web 界面内嵌于单二进制中，零额外前端构建依赖。
- **交互端**：内置本地 Web 聊天室（参考微信 / Slack，无需外部鉴权），支持侧边栏一键查看真实 Herdr 终端实时输出。
- **Herdr 会话模式**：通过配置自由切换：
  1. `isolated`：独立命名 Herdr session（默认 `--session herdr-bot`），与日常终端完全隔离。
  2. `shared_default`：复用默认 Herdr session，并在其中创建/复用专用 Workspace 或 Tab（所有操作带 `--no-focus`，不抢焦点）。
- **Bot Profile 管理**：预置沿用 `herdr-team` 的默认角色模板（`lead(agy)`、`coder(opencode/omp)`、`reviewer(codex/claude)`），支持在 Web UI / API 一键添加 `agy`、`claude`、`codex`、`opencode`、`pi`、`omp`。
- **聊天与并行路由**：支持 1v1 单聊、新建群聊、动态增删群成员、`@bot` 显式路由、`@all` 广播，以及单条消息中同时 `@bot1 @bot2` **并行呼叫**多个 Bot。
- **Herdr 终端联动**：后台实时监测 `blocked` 状态并在 Web 界面弹出确认框，经用户确认后调用 `herdr agent send-keys` 放行；支持随时展开实时终端抽屉查看 `visible` / `recent-unwrapped` 输出。

> **非本轮范围**：Phase 2（自动 Worktree 隔离、Coordinator 自动多轮接力、SSH `--machine` 远端联邦）与 Phase 3（Telegram/飞书/Discord 外部 IM 网关、长期记忆自动提炼、Cron 定时任务）不在 Phase 1 实现。

---

## 2. 系统分层架构

```text
┌──────────────────────────────────────────────────────────────────────┐
│            Embedded Web UI (Slack / WeChat Style, HTTP + WS)         │
│  [ 单聊 / 群聊列表 ] [ @补全聊天区 ] [ 实时终端抽屉 ] [ Blocked 确认弹窗 ] │
└───────────────────────────────────┬──────────────────────────────────┘
                                    │ REST API + WebSocket (/ws)
┌───────────────────────────────────▼──────────────────────────────────┐
│                     Herder Bot Server (Rust / Axum)                  │
│  ┌──────────────────┐  ┌─────────────────────┐  ┌──────────────────┐ │
│  │  Config & Bot    │  │  Message Router &   │  │  Blocked Watcher │ │
│  │  Profile Store   │  │  Parallel Dispatch  │  │  & Approval Hub  │ │
│  └────────┬─────────┘  └──────────┬──────────┘  └────────▲─────────┘ │
│           └───────────────────────┼──────────────────────┘           │
│                        ┌──────────▼──────────┐                       │
│                        │   SQLite Store      │  bots / rooms /       │
│                        │   (.herder-bot/db)  │  messages / approvals │
│                        └──────────┬──────────┘                       │
│                        ┌──────────▼──────────┐                       │
│                        │   HerdrRuntime      │  CLI Adapter (herdr)  │
│                        │   Trait + Mock      │  & Output Extractor   │
│                        └──────────┬──────────┘                       │
└───────────────────────────────────┼──────────────────────────────────┘
                                    │
          ┌─────────────────────────┴──────────────────────────┐
          ▼                                                    ▼
[ isolated: herdr --session herdr-bot ]   [ shared_default: 默认 session 专用 WS/Tab ]
```

---

## 3. 配置方式（`herder-bot.toml`）

服务启动时按以下优先级加载配置：**CLI 参数 > 环境变量 > `herder-bot.toml` > 内置默认值**。

```toml
[server]
host = "127.0.0.1"
port = 3789
data_dir = ".herder-bot"

[herdr]
binary = "herdr"
# 可选值："isolated" | "shared_default"
session_mode = "isolated"
# 仅在 isolated 模式下生效，对应 `herdr --session <session_name>`
session_name = "herdr-bot"
# isolated 模式下若目标 session 尚未运行，是否自动拉起 headless server
auto_start_server = true

# 仅在 shared_default 模式下生效，可选值："workspace" | "tab"
shared_container = "workspace"
# 专用 Workspace / Tab 的标签名，复用已有标签，不干扰用户其他工作区
workspace_label = "herdr-bot"
tab_label = "herdr-bot"

# Bot 默认启动目录（支持相对路径，启动时自动解析为绝对路径）
default_cwd = "."
# 启动 Agent 等待就绪超时（毫秒）
start_timeout_ms = 45000
# 单次 Prompt 等待收敛超时（毫秒）
prompt_timeout_ms = 300000
# 后台状态巡检间隔（毫秒）
poll_interval_ms = 1200

# 预置角色模板（沿用 herdr-team）
[[bots]]
id = "lead"
display_name = "Lead (AGY)"
role = "lead"
kind = "agy"
description = "主控决策：需求澄清、架构拆解与契约设计"
system_prompt = "你是团队主控（Lead）。负责需求澄清、架构拆解、契约设计与结果汇总。"
extra_args = []

[[bots]]
id = "coder-opencode"
display_name = "Coder (OpenCode)"
role = "coder"
kind = "opencode"
description = "编码实现：按契约落地改动并执行验证"
system_prompt = "你是编码工程师（Coder/OpenCode）。按契约做最小改动、补充并执行验证，输出清晰摘要。"
extra_args = []

[[bots]]
id = "coder-omp"
display_name = "Coder (OMP)"
role = "coder"
kind = "omp"
description = "并行编码实现或备选编码方案"
system_prompt = "你是编码工程师（Coder/OMP）。专注代码质量与验证结果，简洁汇报改动。"
extra_args = []

[[bots]]
id = "rev-codex"
display_name = "Reviewer (Codex)"
role = "reviewer"
kind = "codex"
description = "独立代码审查：逻辑边界、并发状态机与测试覆盖"
system_prompt = "你是独立审查员（Reviewer/Codex）。只读审查代码与 diff，区分阻断项与优化建议。"
extra_args = []

[[bots]]
id = "rev-claude"
display_name = "Reviewer (Claude)"
role = "reviewer"
kind = "claude"
description = "独立代码审查：架构契约、安全边界与可维护性"
system_prompt = "你是独立审查员（Reviewer/Claude）。只读审查架构一致性、契约匹配与隐性副作用。"
extra_args = []
```

### 环境变量覆盖清单
- `HERDER_BOT_CONFIG`：配置文件路径（默认 `herder-bot.toml`）
- `HERDER_BOT_HOST` / `HERDER_BOT_PORT`：监听地址与端口
- `HERDER_BOT_DATA_DIR`：SQLite 与回执文件目录
- `HERDER_BOT_SESSION_MODE`：`isolated` 或 `shared_default`
- `HERDER_BOT_SESSION_NAME`：独立 session 名称
- `HERDER_BOT_SHARED_CONTAINER`：`workspace` 或 `tab`
- `HERDER_BOT_RUNTIME`：`herdr`（默认，真实 Herdr CLI）或 `mock`（本地演示/无真实终端调试模式）

---

## 4. 会话模式与 Herdr 终端管理策略

| 模式 | 命令前缀 | 布局策略 | 适用场景 |
|---|---|---|---|
| `isolated` | `herdr --session <session_name>` | 后台自动确保独立 headless server 运行；创建/复用 `workspace_label` 工作区，每个 Bot 独占一个独立 Tab（`--no-focus`） | 强烈推荐日常使用，与主终端完全隔离，随时可 `herdr session attach herdr-bot` 围观 |
| `shared_default` (`workspace`) | 无 `--session` | 在默认 Herdr session 中查找或创建 `label == workspace_label` 的专用 Workspace（`--no-focus`），每个 Bot 在其下独占一个 Tab | 希望在当前 Herdr 侧边栏直接点开专用工作区查看 Bot |
| `shared_default` (`tab`) | 无 `--session` | 查找或创建 `label == tab_label` 的专用 Tab（`--no-focus`），在其中按方向拆分 Pane | 希望所有 Bot 集中展示在同一 Tab 的多个分屏中 |

### 安全约束
1. 所有 `workspace create` / `tab create` / `pane split` 均显式传递 `--no-focus`，绝不抢夺用户当前焦点。
2. 所有 Bot Agent 名称遵循 Herdr 命名规范 `^[a-z][a-z0-9_-]{0,31}$`（统一加前缀或校验合法性，避免冲突）。
3. 严禁自动帮用户确认 `blocked` 审批框：检测到 `blocked` 后暂停等待，推送终端画面给 Web UI，由人类显式点击或发送按键放行。

---

## 5. 消息路由与并行派发规则

1. **1v1 单聊（DM）**：
   - 每个 Bot 对应一个唯一 DM 会话（`room.kind = "dm"`）。
   - 用户在单聊中发送的每条消息直接路由给该 Bot，无需 `@`。
2. **群聊（Group Room）**：
   - 仅当消息中显式包含 `@<bot_id>`（或 `@all` / `@everyone`）时触发路由。
   - `@mention` 解析器会忽略代码块（```` ```...``` ```` / `` `...` ``）及邮箱地址（如 `dev@example.com`）中的 `@`。
   - **并行呼叫**：同一条消息中出现多个有效提及（如 `@coder-opencode @rev-codex 分别看下这个问题`）时，去重并按出现顺序为每个 Bot 分别 `tokio::spawn` 并发执行；同一 Bot 内部通过按 Bot 维度的异步锁串行排队，不同 Bot 完全并行。
   - 若群消息未命中任何群内成员，系统插入一条提示消息（列出当前群成员 `@id`），避免误唤醒全部 Bot。
3. **上下文增量同步与双通道回执**：
   - 唤醒某个 Bot 时，按 `(room_id, bot_id)` 取出自上次参与以来的增量群消息（Delta Digest），拼装结构化 Prompt。
   - Prompt 中附带临时回执文件路径（`.herder-bot/receipts/<run_id>.md`）：若 Agent 写入了非空回执文件，直接读取作为干净 Markdown 回复；否则回退到投递前后 `herdr agent read --source recent-unwrapped` 的增量文本提取与 ANSI 清洗。

---

## 6. Blocked 检测与人工审批流

1. 后台 Watcher 按 `poll_interval_ms` 轮询活跃 Bot 的 Herdr 状态，同时 Prompt 异步等待循环也会在返回 `blocked` 或 `agent_blocked` 错误时立即触发检查。
2. 一旦发现 Bot 进入 `blocked` 状态：
   - 立即读取 `herdr agent read <name> --source visible --lines 80` 获取当前审批/提问屏幕文本。
   - 写入 `approvals` 表（`status = 'pending'`），并通过 WebSocket 推送 `approval_required` 事件。
3. Web UI 自动弹出确认窗口，展示终端原文并提供操作按钮：
   - **确认放行**（发送 `enter` 或 `y enter`）
   - **拒绝 / 取消**（发送 `n enter` 或 `esc`）
   - **自定义按键 / 文本**（发送指定逻辑键序列或输入文本后回车）
4. 用户提交后，服务端调用 `herdr agent send-keys`（或 `pane send-text` + `enter`），将审批标记为 `resolved`，并在聊天流记录一条操作回执。

---

## 7. 数据模型（SQLite）

- `bots`：`id`, `display_name`, `role`, `kind`, `description`, `system_prompt`, `extra_args_json`, `cwd`, `agent_name`, `pane_id`, `workspace_id`, `tab_id`, `status`, `created_at`, `updated_at`
- `rooms`：`id`, `kind` (`dm` | `group`), `name`, `cwd`, `dm_bot_id`, `created_at`, `updated_at`
- `room_members`：`room_id`, `bot_id`, `last_seen_message_id`, `joined_at`
- `messages`：`id`, `room_id`, `sender_type` (`user` | `bot` | `system`), `sender_id`, `sender_name`, `content`, `mentions_json`, `meta_json`, `created_at`
- `approvals`：`id`, `bot_id`, `room_id`, `pane_id`, `terminal_snapshot`, `status` (`pending` | `resolved` | `dismissed`), `resolution`, `created_at`, `resolved_at`

---

## 8. HTTP & WebSocket API 概览

- `GET /api/health` — 服务与当前 Herdr 会话模式健康检查
- `GET /api/config` / `POST /api/config/session-mode` — 查看或运行时切换 `isolated` / `shared_default` 会话模式
- `GET /api/templates` — 获取 6 种受支持工具（`agy / claude / codex / opencode / pi / omp`）的一键添加预设
- `GET /api/bots` / `POST /api/bots` / `DELETE /api/bots/:id` — Bot Profile 列表、一键创建与删除
- `POST /api/bots/:id/start` / `POST /api/bots/:id/stop` — 手动启动 / 中断 Bot 对应的 Herdr Agent
- `GET /api/bots/:id/terminal` / `POST /api/bots/:id/keys` — 读取实时终端输出、发送按键或文本
- `GET /api/rooms` / `POST /api/rooms` — 获取全部单聊与群聊、新建群聊
- `POST /api/rooms/:id/members` / `DELETE /api/rooms/:id/members/:bot_id` — 群成员管理
- `GET /api/rooms/:id/messages` / `POST /api/rooms/:id/messages` — 获取历史消息、发送消息并触发单聊或群聊并行路由
- `GET /api/approvals` / `POST /api/approvals/:id/resolve` — 待确认 `blocked` 列表与用户放行接口
- `GET /ws` — 实时事件推送（`message_created`、`bot_status`、`dispatch_update`、`approval_required`、`approval_resolved`、`room_updated`、`config_updated`）
