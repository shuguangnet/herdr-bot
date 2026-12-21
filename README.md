# Herder Bot (Phase 1 MVP)

基于 Rust 与 `herdr` 终端多路复用器构建的本地多 Agent 聊天室与编排中心，参考 Orca Bot 与 Hermes Bot 的设计理念，提供类微信 / Slack 的本地 Web 交互界面。

完整架构与配置设计见 [docs/PLAN.md](docs/PLAN.md)。

---

## 核心特性（Phase 1）

- **单二进制内嵌 Web 聊天室**：零外部鉴权、无需 Node/Vite 构建，启动后浏览器打开即用。
- **双 Herdr 会话模式（配置可切换）**：
  - `isolated`（默认）：运行在独立命名 Herdr session（默认 `--session herdr-bot`），与日常终端完全隔离，且自动拉起 headless server。
  - `shared_default`：复用当前默认 Herdr session，在其中新建/复用专用 Workspace 或 Tab（全程 `--no-focus`，不抢焦点）。
- **Bot Profile 管理**：默认预置沿用 `herdr-team` 的角色阵容（`lead(agy)`、`coder-opencode`、`coder-omp`、`rev-codex`、`rev-claude`），支持在 Web 界面一键添加 `agy`、`claude`、`codex`、`opencode`、`pi`、`omp`。
- **单聊与群聊并行路由**：
  - 1v1 单聊直达对应 Bot，无需 `@`。
  - 支持新建群聊、动态增删群成员、`@` 智能补全、`@all` 全员广播。
  - 同一条消息中同时 `@bot1 @bot2` 会真正并行派发给多个 Bot。
- **Herdr 终端深度联动**：
  - 侧边栏与聊天顶栏一键展开右侧「实时终端」抽屉，实时查看 `recent-unwrapped` / `visible` 输出，支持发送快捷按键（`Enter` / `y` / `n` / `Esc` / `Ctrl+C`）或自定义文本。
  - 后台实时监测 `blocked` 状态，在 Web 界面弹出确认框展示真实终端原文，由用户确认后调用 `herdr agent send-keys` 放行。

---

## 前置依赖

1. **Rust 工具链**（`rustc` / `cargo`）
2. **Herdr CLI**（真实模式需要 `herdr` 在 `PATH` 中，以及你希望使用的本地 Coding Agent CLI，如 `agy / opencode / omp / pi / codex / claude`）

---

## 本地启动

### 1. 默认启动（真实 Herdr · 独立 Session `herdr-bot`）

```bash
cargo run --release
```

启动后访问：`http://127.0.0.1:3789`

> 你可以随时在另一个终端执行 `herdr session attach herdr-bot` 围观独立 session 里的真实终端。

### 2. 离线/演示模式启动（内置 Mock 运行时）

如果暂时没有打开真实 Herdr 或希望快速体验多 Bot 并行群聊与 `blocked` 弹窗放行流程：

```bash
cargo run -- --mock
```

在 Mock 模式下，发送包含 `[block]` 或 `需要审批` 的消息，即可触发 Web 界面的 `blocked` 人工审批弹窗演示。

---

## 会话模式切换说明

支持 **3 种方式** 在 `isolated`（独立 session）和 `shared_default`（复用默认 session）之间切换：

### 方式 A：修改 `herder-bot.toml`

- **独立 Session 模式（默认）**：
  ```toml
  [herdr]
  session_mode = "isolated"
  session_name = "herdr-bot"
  auto_start_server = true
  workspace_label = "herdr-bot"
  ```

- **复用默认 Session · 专用 Workspace 模式**：
  ```toml
  [herdr]
  session_mode = "shared_default"
  shared_container = "workspace"
  workspace_label = "herdr-bot"
  ```

- **复用默认 Session · 专用 Tab 模式**：
  ```toml
  [herdr]
  session_mode = "shared_default"
  shared_container = "tab"
  tab_label = "herdr-bot"
  ```

### 方式 B：命令行参数 / 环境变量覆盖

```bash
# 临时切到复用默认 session 的专用 workspace
cargo run -- --session-mode shared_default --shared-container workspace

# 临时切到复用默认 session 的专用 tab
cargo run -- --session-mode shared_default --shared-container tab

# 临时切到自定义名称的独立 session
cargo run -- --session-mode isolated --session-name my-agent-lab --port 3890

# 或使用环境变量
HERDER_BOT_SESSION_MODE=shared_default HERDER_BOT_SHARED_CONTAINER=workspace cargo run
```

### 方式 C：Web UI 运行时一键切换

点击左侧栏顶部会话胶囊（或左下角「会话配置」按钮），选择目标模式与容器类型并点击「应用切换」。勾选「同步写回配置文件」后将同时更新 `herder-bot.toml`。

---

## 运行测试

包含配置解析校验、消息路由（DM / 多 Bot 并行 `@mention` / `@all` / 邮箱与代码块过滤）、增量终端输出清洗、以及并行派发与 `blocked` 审批放行的端到端集成测试：

```bash
cargo test
```
