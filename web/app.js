const state = {
  bots: [],
  rooms: [],
  templates: [],
  approvals: [],
  messagesByRoom: new Map(),
  activeRoomId: null,
  terminalBotId: null,
  terminalTimer: null,
  activeApproval: null,
  dispatches: new Map(), // roomId -> Map<botId, { botName, phase, detail }>
  config: null,
  health: null,
  mentionState: { open: false, items: [], selectedIdx: 0, startPos: 0 },
  filterText: "",
};

const COLOR_BY_KIND = {
  agy: "#6366f1",
  opencode: "#10b981",
  omp: "#14b8a6",
  pi: "#0ea5e9",
  codex: "#f59e0b",
  claude: "#ec4899",
};

const $ = (id) => document.getElementById(id);

async function api(path, options = {}) {
  const res = await fetch(path, {
    headers: { "Content-Type": "application/json" },
    ...options,
  });
  const data = await res.json().catch(() => ({}));
  if (!res.ok) {
    throw new Error(data.error || `请求失败 (${res.status})`);
  }
  return data;
}

function showToast(text, isError = false) {
  const el = document.createElement("div");
  el.className = `toast ${isError ? "error" : ""}`;
  el.textContent = text;
  $("toast-container").appendChild(el);
  setTimeout(() => el.remove(), 3400);
}

function escapeHtml(raw) {
  return String(raw ?? "")
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

function renderMarkdown(raw) {
  const codeBlocks = [];
  let text = String(raw ?? "").replace(/```([\s\S]*?)```/g, (_, body) => {
    const idx = codeBlocks.length;
    const cleaned = body.replace(/^[a-zA-Z0-9_-]+\n/, "");
    codeBlocks.push(`<pre><code>${escapeHtml(cleaned)}</code></pre>`);
    return `@@CODEBLOCK_${idx}@@`;
  });

  text = escapeHtml(text);
  text = text.replace(/`([^`\n]+)`/g, "<code>$1</code>");
  text = text.replace(/\*\*([^*]+)\*\*/g, "<strong>$1</strong>");
  text = text.replace(
    /(^|[\s\u4e00-\u9fa5，。！？(（])(@[A-Za-z][A-Za-z0-9_-]{0,31})/g,
    '$1<span class="mention-tag">$2</span>'
  );
  text = text.replace(/\n/g, "<br/>");

  codeBlocks.forEach((html, idx) => {
    text = text.replace(`@@CODEBLOCK_${idx}@@`, html);
  });
  return text;
}

function formatTime(iso) {
  if (!iso) return "";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "";
  return d.toLocaleTimeString("zh-CN", { hour: "2-digit", minute: "2-digit", second: "2-digit" });
}

function botById(id) {
  return state.bots.find((b) => b.id === id);
}

function roomById(id) {
  return state.rooms.find((r) => r.id === id);
}

async function bootstrap() {
  bindEvents();
  await Promise.all([loadConfigAndHealth(), loadTemplates(), loadBotsAndRooms(), loadPendingApprovals()]);
  connectWs();

  if (!state.activeRoomId && state.rooms.length > 0) {
    const firstGroup = state.rooms.find((r) => r.kind === "group") || state.rooms[0];
    await selectRoom(firstGroup.id);
  }
}

async function loadConfigAndHealth() {
  const [cfg, health] = await Promise.all([api("/api/config"), api("/api/health")]);
  state.config = cfg;
  state.health = health;
  renderSessionPill();
}

async function loadTemplates() {
  state.templates = await api("/api/templates");
  renderTemplateGrid();
}

async function loadBotsAndRooms() {
  const [botsRes, roomsRes] = await Promise.all([api("/api/bots"), api("/api/rooms")]);
  state.bots = botsRes.bots || [];
  state.rooms = roomsRes.rooms || [];
  renderSidebar();
  if (state.activeRoomId) {
    renderChatHeader();
  }
}

async function loadPendingApprovals() {
  const res = await api("/api/approvals?pending=true");
  state.approvals = res.approvals || [];
  renderApprovalBell();
  if (state.approvals.length > 0 && !state.activeApproval) {
    openApprovalModal(state.approvals[0]);
  }
}

function renderSessionPill() {
  const pill = $("session-pill");
  const text = $("session-pill-text");
  if (!state.health) return;
  pill.classList.toggle("warn", !state.health.ok);
  const rtTag = state.health.runtime === "mock" ? " [MOCK]" : "";
  text.textContent = `${state.health.session_target}${rtTag}`;
}

function renderSidebar() {
  const q = state.filterText.trim().toLowerCase();
  const groups = state.rooms.filter(
    (r) => r.kind === "group" && (!q || r.name.toLowerCase().includes(q))
  );
  const dms = state.rooms.filter((r) => {
    if (r.kind !== "dm") return false;
    const bot = botById(r.dm_bot_id);
    return (
      !q ||
      r.name.toLowerCase().includes(q) ||
      (bot && (bot.id.toLowerCase().includes(q) || bot.kind.toLowerCase().includes(q)))
    );
  });

  $("group-count").textContent = String(groups.length);
  $("bot-count").textContent = String(dms.length);

  const groupList = $("group-list");
  groupList.innerHTML = "";
  groups.forEach((room) => {
    const el = document.createElement("div");
    el.className = `nav-item ${room.id === state.activeRoomId ? "active" : ""}`;
    el.innerHTML = `
      <div class="avatar group">#</div>
      <div class="nav-item-body">
        <div class="nav-item-top">
          <span class="nav-item-name">${escapeHtml(room.name)}</span>
          <span class="nav-item-sub">${room.member_ids.length}人</span>
        </div>
        <div class="nav-item-sub">${escapeHtml(room.last_message_preview || "点击进入群聊")}</div>
      </div>
    `;
    el.addEventListener("click", () => selectRoom(room.id));
    groupList.appendChild(el);
  });

  const dmList = $("dm-list");
  dmList.innerHTML = "";
  dms.forEach((room) => {
    const bot = botById(room.dm_bot_id);
    if (!bot) return;
    const color = COLOR_BY_KIND[bot.kind] || "#6366f1";
    const initials = bot.kind.slice(0, 2).toUpperCase();
    const el = document.createElement("div");
    el.className = `nav-item ${room.id === state.activeRoomId ? "active" : ""}`;
    el.innerHTML = `
      <div class="avatar" style="background:${color}">
        ${escapeHtml(initials)}
        <span class="status-dot ${bot.status}"></span>
      </div>
      <div class="nav-item-body">
        <div class="nav-item-top">
          <span class="nav-item-name">${escapeHtml(bot.display_name)}</span>
          <button class="mini-term-btn" title="查看 ${escapeHtml(bot.display_name)} 实时终端">&gt;_</button>
        </div>
        <div class="nav-item-sub">@${escapeHtml(bot.id)} · ${escapeHtml(bot.status)}</div>
      </div>
    `;
    el.addEventListener("click", () => selectRoom(room.id));
    el.querySelector(".mini-term-btn").addEventListener("click", (e) => {
      e.stopPropagation();
      openTerminalDrawer(bot.id);
    });
    dmList.appendChild(el);
  });
}

async function selectRoom(roomId) {
  state.activeRoomId = roomId;
  renderSidebar();
  renderChatHeader();
  renderDispatchBar();

  const res = await api(`/api/rooms/${encodeURIComponent(roomId)}/messages?limit=150`);
  state.messagesByRoom.set(roomId, res.messages || []);
  renderMessages();

  const room = roomById(roomId);
  if (room && room.kind === "dm" && room.dm_bot_id && !$("terminal-drawer").classList.contains("hidden")) {
    openTerminalDrawer(room.dm_bot_id);
  }
}

function renderChatHeader() {
  const room = roomById(state.activeRoomId);
  if (!room) return;
  $("chat-title").textContent = room.name;
  $("chat-kind-badge").textContent = room.kind === "dm" ? "1v1 单聊" : "群聊";
  $("chat-subtitle").textContent =
    room.kind === "dm"
      ? `直接与 @${room.dm_bot_id} 对话 · 工作目录: ${room.cwd}`
      : `${room.member_ids.length} 位 Bot 成员 · 工作目录: ${room.cwd}`;

  $("btn-manage-members").classList.toggle("hidden", room.kind !== "group");
  $("btn-insert-all").classList.toggle("hidden", room.kind !== "group");
  $("composer-hint").textContent =
    room.kind === "dm"
      ? "1v1 单聊模式：直接发送即路由给该 Bot"
      : "群聊模式：输入 @ 补全成员，支持同一条消息 @多个Bot 并行呼叫";

  const memberBar = $("member-bar");
  if (room.kind === "group") {
    memberBar.classList.remove("hidden");
    memberBar.innerHTML = "";
    room.member_ids.forEach((botId) => {
      const bot = botById(botId);
      if (!bot) return;
      const chip = document.createElement("div");
      chip.className = "member-chip";
      chip.title = `点击插入 @${bot.id}`;
      chip.innerHTML = `
        <span class="status-dot ${bot.status}" style="position:static;border:none;width:8px;height:8px"></span>
        <span>@${escapeHtml(bot.id)}</span>
        <button class="chip-term" title="查看 ${escapeHtml(bot.display_name)} 实时终端">&gt;_</button>
      `;
      chip.addEventListener("click", () => appendMention(bot.id));
      chip.querySelector(".chip-term").addEventListener("click", (e) => {
        e.stopPropagation();
        openTerminalDrawer(bot.id);
      });
      memberBar.appendChild(chip);
    });
  } else {
    memberBar.classList.add("hidden");
  }
}

function renderDispatchBar() {
  const bar = $("dispatch-bar");
  const active = state.dispatches.get(state.activeRoomId);
  if (!active || active.size === 0) {
    bar.classList.add("hidden");
    bar.innerHTML = "";
    return;
  }
  bar.classList.remove("hidden");
  bar.innerHTML = "";
  for (const [botId, info] of active.entries()) {
    const item = document.createElement("span");
    item.className = `dispatch-item ${info.phase}`;
    item.textContent = `● ${info.botName} (${botId}): ${info.detail || info.phase}`;
    bar.appendChild(item);
  }
}

function renderMessages() {
  const list = $("message-list");
  const msgs = state.messagesByRoom.get(state.activeRoomId) || [];
  list.innerHTML = "";

  if (msgs.length === 0) {
    const empty = document.createElement("div");
    empty.className = "msg-row system";
    empty.innerHTML = `<div class="system-pill">暂无消息，开始发送第一条对话吧。</div>`;
    list.appendChild(empty);
    return;
  }

  msgs.forEach((m) => {
    const row = document.createElement("div");
    row.className = `msg-row ${m.sender_type}`;

    if (m.sender_type === "system") {
      row.innerHTML = `<div class="system-pill">${renderMarkdown(m.content)}</div>`;
      list.appendChild(row);
      return;
    }

    const bot = m.sender_type === "bot" ? botById(m.sender_id) : null;
    const bg =
      m.sender_type === "user"
        ? "#334155"
        : COLOR_BY_KIND[bot?.kind || m.meta?.kind] || "#4f46e5";
    const initials =
      m.sender_type === "user"
        ? "我"
        : (bot?.kind || m.meta?.kind || "BT").slice(0, 2).toUpperCase();

    const kindBadge =
      m.sender_type === "bot" && (bot?.kind || m.meta?.kind)
        ? `<span class="kind-badge">${escapeHtml(bot?.kind || m.meta?.kind)}</span>`
        : "";
    const termBtn =
      m.sender_type === "bot"
        ? `<button class="link-btn msg-term-link" data-bot-id="${escapeHtml(m.sender_id)}">看终端</button>`
        : "";

    row.innerHTML = `
      <div class="avatar" style="background:${bg}">${escapeHtml(initials)}</div>
      <div class="msg-content-wrap">
        <div class="msg-meta">
          <span class="msg-sender">${escapeHtml(m.sender_name)}</span>
          ${kindBadge}
          <span>${formatTime(m.created_at)}</span>
          ${termBtn}
        </div>
        <div class="msg-bubble">${renderMarkdown(m.content)}</div>
      </div>
    `;
    const link = row.querySelector(".msg-term-link");
    if (link) {
      link.addEventListener("click", () => openTerminalDrawer(m.sender_id));
    }
    list.appendChild(row);
  });

  list.scrollTop = list.scrollHeight;
}

async function sendMessage() {
  if (!state.activeRoomId) return;
  const input = $("composer-input");
  const content = input.value.trim();
  if (!content) return;

  input.value = "";
  closeMentionPopover();

  try {
    await api(`/api/rooms/${encodeURIComponent(state.activeRoomId)}/messages`, {
      method: "POST",
      body: JSON.stringify({ content }),
    });
  } catch (err) {
    showToast(err.message, true);
    input.value = content;
  }
}

function appendMention(botId) {
  const input = $("composer-input");
  const prefix = input.value && !input.value.endsWith(" ") ? " " : "";
  input.value += `${prefix}@${botId} `;
  input.focus();
}

/* ===== @ 自动补全 ===== */
function handleComposerInput() {
  const room = roomById(state.activeRoomId);
  if (!room || room.kind !== "group") {
    closeMentionPopover();
    return;
  }
  const input = $("composer-input");
  const cursor = input.selectionStart;
  const before = input.value.slice(0, cursor);
  const match = before.match(/(^|[\s\u4e00-\u9fa5，。！？(（])@([A-Za-z0-9_-]*)$/);
  if (!match) {
    closeMentionPopover();
    return;
  }

  const query = match[2].toLowerCase();
  const startPos = cursor - match[2].length - 1;
  const options = [];
  if ("all".startsWith(query)) {
    options.push({ id: "all", label: "@all", desc: "并行呼叫群内全部 Bot" });
  }
  room.member_ids.forEach((id) => {
    const b = botById(id);
    if (!b) return;
    if (!query || b.id.toLowerCase().includes(query) || b.display_name.toLowerCase().includes(query)) {
      options.push({ id: b.id, label: `@${b.id}`, desc: `${b.display_name} (${b.kind})` });
    }
  });

  if (options.length === 0) {
    closeMentionPopover();
    return;
  }

  state.mentionState = { open: true, items: options, selectedIdx: 0, startPos };
  renderMentionPopover();
}

function renderMentionPopover() {
  const pop = $("mention-popover");
  if (!state.mentionState.open) {
    pop.classList.add("hidden");
    return;
  }
  pop.classList.remove("hidden");
  pop.innerHTML = "";
  state.mentionState.items.forEach((item, idx) => {
    const el = document.createElement("div");
    el.className = `mention-option ${idx === state.mentionState.selectedIdx ? "active" : ""}`;
    el.innerHTML = `<strong>${escapeHtml(item.label)}</strong><span class="hint-text">${escapeHtml(item.desc)}</span>`;
    el.addEventListener("mousedown", (e) => {
      e.preventDefault();
      commitMention(item.id);
    });
    pop.appendChild(el);
  });
}

function commitMention(id) {
  const input = $("composer-input");
  const cursor = input.selectionStart;
  const before = input.value.slice(0, state.mentionState.startPos);
  const after = input.value.slice(cursor);
  const inserted = `@${id} `;
  input.value = before + inserted + after;
  const nextPos = before.length + inserted.length;
  input.setSelectionRange(nextPos, nextPos);
  closeMentionPopover();
  input.focus();
}

function closeMentionPopover() {
  state.mentionState.open = false;
  $("mention-popover").classList.add("hidden");
}

/* ===== 实时 Herdr 终端抽屉 ===== */
function openTerminalDrawer(botId) {
  const bot = botById(botId);
  if (!bot) return;
  state.terminalBotId = botId;
  $("terminal-drawer").classList.remove("hidden");
  $("term-bot-name").textContent = `${bot.display_name} (@${bot.id})`;
  refreshTerminal(true);

  if (state.terminalTimer) clearInterval(state.terminalTimer);
  state.terminalTimer = setInterval(() => {
    if (!$("terminal-drawer").classList.contains("hidden") && state.terminalBotId) {
      refreshTerminal(false);
    }
  }, 1500);
}

function closeTerminalDrawer() {
  $("terminal-drawer").classList.add("hidden");
  if (state.terminalTimer) {
    clearInterval(state.terminalTimer);
    state.terminalTimer = null;
  }
}

async function refreshTerminal(forceScroll) {
  if (!state.terminalBotId) return;
  const source = $("term-source").value;
  try {
    const res = await api(
      `/api/bots/${encodeURIComponent(state.terminalBotId)}/terminal?source=${encodeURIComponent(source)}&lines=160`
    );
    const t = res.terminal;
    const badge = $("term-status-badge");
    badge.textContent = t.status;
    badge.className = `status-pill ${t.status}`;
    $("term-meta").textContent =
      `${t.session_target} · agent=${t.agent_name} · pane=${t.pane_id || "未启动"}`;

    const out = $("terminal-output");
    const nearBottom = out.scrollHeight - out.scrollTop - out.clientHeight < 48;
    out.textContent = t.text || "（终端暂无输出）";
    if (forceScroll || nearBottom) {
      out.scrollTop = out.scrollHeight;
    }
  } catch (err) {
    $("terminal-output").textContent = `读取终端失败：${err.message}`;
  }
}

/* ===== Blocked 人工确认弹窗 ===== */
function renderApprovalBell() {
  const pending = state.approvals.filter((a) => a.status === "pending");
  const bell = $("approval-bell");
  bell.classList.toggle("hidden", pending.length === 0);
  $("approval-count").textContent = String(pending.length);
}

function openApprovalModal(approval) {
  state.activeApproval = approval;
  $("apr-subtitle").textContent = `${approval.bot_display_name} (@${approval.bot_id}) 检测到 blocked 审批/提问框`;
  $("apr-bot-badge").textContent = `@${approval.bot_id}`;
  $("apr-pane-badge").textContent = `pane: ${approval.pane_id || "unknown"}`;
  $("apr-terminal-snapshot").textContent = approval.terminal_snapshot || "（无终端快照）";
  $("apr-custom-input").value = "";
  $("modal-approval").classList.remove("hidden");
}

async function submitApproval(action, extra = {}) {
  if (!state.activeApproval) return;
  try {
    await api(`/api/approvals/${encodeURIComponent(state.activeApproval.id)}/resolve`, {
      method: "POST",
      body: JSON.stringify({ action, ...extra }),
    });
    $("modal-approval").classList.add("hidden");
    state.activeApproval = null;
    await loadPendingApprovals();
    showToast("已向 Herdr 终端发送确认操作");
  } catch (err) {
    showToast(err.message, true);
  }
}

/* ===== 添加 Bot / 新建群聊 / 群成员 / 会话配置 ===== */
function renderTemplateGrid() {
  const grid = $("template-grid");
  grid.innerHTML = "";
  state.templates.forEach((tpl) => {
    const card = document.createElement("div");
    card.className = "template-card";
    card.innerHTML = `
      <div class="template-card-top">
        <span class="template-card-title">${escapeHtml(tpl.kind)}</span>
        <span class="kind-badge" style="background:${tpl.accent_color}22;color:${tpl.accent_color}">${escapeHtml(tpl.badge)}</span>
      </div>
      <div class="template-card-desc">${escapeHtml(tpl.description)}</div>
      <button type="button" class="btn btn-small btn-primary quick-add-btn">一键添加</button>
    `;
    card.addEventListener("click", () => {
      document.querySelectorAll(".template-card").forEach((c) => c.classList.remove("selected"));
      card.classList.add("selected");
      $("bot-kind-select").value = tpl.kind;
      $("bot-role-input").value = tpl.default_role;
      $("bot-prompt-input").value = tpl.default_system_prompt;
    });
    card.querySelector(".quick-add-btn").addEventListener("click", async (e) => {
      e.stopPropagation();
      try {
        const res = await api("/api/bots", {
          method: "POST",
          body: JSON.stringify({ kind: tpl.kind }),
        });
        await loadBotsAndRooms();
        $("modal-add-bot").classList.add("hidden");
        showToast(`已一键添加 Bot: ${res.bot.display_name} (@${res.bot.id})`);
        await selectRoom(res.dm_room.id);
      } catch (err) {
        showToast(err.message, true);
      }
    });
    grid.appendChild(card);
  });
}

function openNewGroupModal() {
  const picker = $("group-member-picker");
  picker.innerHTML = "";
  state.bots.forEach((b) => {
    const row = document.createElement("label");
    row.className = "check-item";
    row.innerHTML = `
      <span><input type="checkbox" value="${escapeHtml(b.id)}" checked /> <strong>${escapeHtml(b.display_name)}</strong> (@${escapeHtml(b.id)})</span>
      <span class="kind-badge">${escapeHtml(b.kind)}</span>
    `;
    picker.appendChild(row);
  });
  $("group-name-input").value = "";
  $("group-cwd-input").value = "";
  $("modal-new-group").classList.remove("hidden");
}

function openMembersModal() {
  const room = roomById(state.activeRoomId);
  if (!room || room.kind !== "group") return;
  $("members-modal-sub").textContent = `群聊：${room.name}`;
  const list = $("members-manage-list");
  list.innerHTML = "";
  state.bots.forEach((b) => {
    const inRoom = room.member_ids.includes(b.id);
    const row = document.createElement("div");
    row.className = "manage-item";
    row.innerHTML = `
      <div>
        <strong>${escapeHtml(b.display_name)}</strong>
        <span class="hint-text">@${escapeHtml(b.id)} · ${escapeHtml(b.kind)}</span>
      </div>
      <button class="btn btn-small ${inRoom ? "btn-danger" : "btn-primary"}">
        ${inRoom ? "移出群聊" : "拉入群聊"}
      </button>
    `;
    row.querySelector("button").addEventListener("click", async () => {
      try {
        if (inRoom) {
          await api(`/api/rooms/${encodeURIComponent(room.id)}/members/${encodeURIComponent(b.id)}`, {
            method: "DELETE",
          });
        } else {
          await api(`/api/rooms/${encodeURIComponent(room.id)}/members`, {
            method: "POST",
            body: JSON.stringify({ bot_id: b.id }),
          });
        }
        await loadBotsAndRooms();
        openMembersModal();
      } catch (err) {
        showToast(err.message, true);
      }
    });
    list.appendChild(row);
  });
  $("modal-members").classList.remove("hidden");
}

async function openConfigModal() {
  await loadConfigAndHealth();
  const h = state.config.herdr;
  $("cfg-session-mode").value = h.session_mode;
  $("cfg-session-name").value = h.session_name;
  $("cfg-shared-container").value = h.shared_container;
  syncConfigFormVisibility();

  const box = $("health-box");
  box.className = `health-box ${state.health.ok ? "ok" : "warn"}`;
  box.textContent = `当前运行状态：${state.health.detail}（mode=${state.health.session_mode}, target=${state.health.session_target}, runtime=${state.health.runtime}）`;
  $("modal-config").classList.remove("hidden");
}

function syncConfigFormVisibility() {
  const mode = $("cfg-session-mode").value;
  $("cfg-session-name-row").classList.toggle("hidden", mode !== "isolated");
  $("cfg-shared-container-row").classList.toggle("hidden", mode !== "shared_default");
}

/* ===== WebSocket 实时事件 ===== */
function connectWs() {
  const proto = location.protocol === "https:" ? "wss:" : "ws:";
  const ws = new WebSocket(`${proto}//${location.host}/ws`);
  const statusEl = $("ws-status");

  ws.onopen = () => {
    statusEl.textContent = "● 实时通道已连接";
  };

  ws.onclose = () => {
    statusEl.textContent = "○ 连接断开，重连中...";
    setTimeout(connectWs, 2000);
  };

  ws.onmessage = (evt) => {
    const event = JSON.parse(evt.data);
    handleWsEvent(event);
  };
}

function handleWsEvent(event) {
  switch (event.type) {
    case "message_created": {
      const m = event.message;
      const list = state.messagesByRoom.get(m.room_id) || [];
      if (!list.some((x) => x.id === m.id)) {
        list.push(m);
        state.messagesByRoom.set(m.room_id, list);
      }
      if (m.room_id === state.activeRoomId) {
        renderMessages();
      }
      break;
    }
    case "bot_status": {
      const idx = state.bots.findIndex((b) => b.id === event.bot.id);
      if (idx >= 0) state.bots[idx] = event.bot;
      else state.bots.push(event.bot);
      renderSidebar();
      renderChatHeader();
      if (state.terminalBotId === event.bot.id && !$("terminal-drawer").classList.contains("hidden")) {
        refreshTerminal(false);
      }
      break;
    }
    case "dispatch_update": {
      let roomMap = state.dispatches.get(event.room_id);
      if (!roomMap) {
        roomMap = new Map();
        state.dispatches.set(event.room_id, roomMap);
      }
      if (event.phase === "done" || event.phase === "error") {
        roomMap.delete(event.bot_id);
      } else {
        roomMap.set(event.bot_id, {
          botName: event.bot_name,
          phase: event.phase,
          detail: event.detail,
        });
      }
      if (event.room_id === state.activeRoomId) {
        renderDispatchBar();
      }
      break;
    }
    case "approval_required": {
      const idx = state.approvals.findIndex((a) => a.id === event.approval.id);
      if (idx >= 0) state.approvals[idx] = event.approval;
      else state.approvals.unshift(event.approval);
      renderApprovalBell();
      openApprovalModal(event.approval);
      break;
    }
    case "approval_resolved": {
      state.approvals = state.approvals.filter((a) => a.id !== event.approval.id);
      renderApprovalBell();
      if (state.activeApproval && state.activeApproval.id === event.approval.id) {
        $("modal-approval").classList.add("hidden");
        state.activeApproval = null;
      }
      break;
    }
    case "room_updated": {
      const idx = state.rooms.findIndex((r) => r.id === event.room.id);
      if (idx >= 0) state.rooms[idx] = event.room;
      else state.rooms.unshift(event.room);
      renderSidebar();
      if (event.room.id === state.activeRoomId) {
        renderChatHeader();
      }
      break;
    }
    case "config_updated": {
      loadConfigAndHealth();
      break;
    }
  }
}

/* ===== 事件绑定 ===== */
function bindEvents() {
  $("sidebar-filter").addEventListener("input", (e) => {
    state.filterText = e.target.value;
    renderSidebar();
  });

  $("btn-send").addEventListener("click", sendMessage);
  $("btn-insert-all").addEventListener("click", () => appendMention("all"));

  const input = $("composer-input");
  input.addEventListener("input", handleComposerInput);
  input.addEventListener("keydown", (e) => {
    if (state.mentionState.open) {
      if (e.key === "ArrowDown") {
        e.preventDefault();
        state.mentionState.selectedIdx =
          (state.mentionState.selectedIdx + 1) % state.mentionState.items.length;
        renderMentionPopover();
        return;
      }
      if (e.key === "ArrowUp") {
        e.preventDefault();
        state.mentionState.selectedIdx =
          (state.mentionState.selectedIdx - 1 + state.mentionState.items.length) %
          state.mentionState.items.length;
        renderMentionPopover();
        return;
      }
      if (e.key === "Enter" || e.key === "Tab") {
        e.preventDefault();
        const chosen = state.mentionState.items[state.mentionState.selectedIdx];
        if (chosen) commitMention(chosen.id);
        return;
      }
      if (e.key === "Escape") {
        closeMentionPopover();
        return;
      }
    }

    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      sendMessage();
    }
  });

  $("btn-toggle-terminal").addEventListener("click", () => {
    const drawer = $("terminal-drawer");
    if (!drawer.classList.contains("hidden")) {
      closeTerminalDrawer();
      return;
    }
    const room = roomById(state.activeRoomId);
    const targetBotId =
      (room && room.kind === "dm" && room.dm_bot_id) ||
      (room && room.member_ids[0]) ||
      (state.bots[0] && state.bots[0].id);
    if (targetBotId) openTerminalDrawer(targetBotId);
    else showToast("暂无可查看的 Bot", true);
  });

  $("btn-close-terminal").addEventListener("click", closeTerminalDrawer);
  $("term-source").addEventListener("change", () => refreshTerminal(true));
  $("btn-term-refresh").addEventListener("click", () => refreshTerminal(true));
  $("btn-term-start").addEventListener("click", async () => {
    if (!state.terminalBotId) return;
    try {
      showToast(`正在启动 @${state.terminalBotId} ...`);
      await api(`/api/bots/${encodeURIComponent(state.terminalBotId)}/start`, { method: "POST" });
      await refreshTerminal(true);
      showToast(`@${state.terminalBotId} 已就绪`);
    } catch (err) {
      showToast(err.message, true);
    }
  });
  $("btn-term-stop").addEventListener("click", async () => {
    if (!state.terminalBotId) return;
    try {
      await api(`/api/bots/${encodeURIComponent(state.terminalBotId)}/stop`, { method: "POST" });
      await refreshTerminal(true);
      showToast("已发送 Ctrl+C");
    } catch (err) {
      showToast(err.message, true);
    }
  });

  document.querySelectorAll(".key-btn").forEach((btn) => {
    btn.addEventListener("click", async () => {
      if (!state.terminalBotId) return;
      const keys = btn.dataset.keys.split(",");
      try {
        await api(`/api/bots/${encodeURIComponent(state.terminalBotId)}/keys`, {
          method: "POST",
          body: JSON.stringify({ keys }),
        });
        setTimeout(() => refreshTerminal(true), 250);
      } catch (err) {
        showToast(err.message, true);
      }
    });
  });

  $("btn-term-send-text").addEventListener("click", async () => {
    if (!state.terminalBotId) return;
    const inp = $("term-text-input");
    const text = inp.value;
    if (!text) return;
    try {
      await api(`/api/bots/${encodeURIComponent(state.terminalBotId)}/keys`, {
        method: "POST",
        body: JSON.stringify({ text, press_enter: true }),
      });
      inp.value = "";
      setTimeout(() => refreshTerminal(true), 250);
    } catch (err) {
      showToast(err.message, true);
    }
  });

  // 弹窗触发按钮
  $("btn-add-bot").addEventListener("click", () => $("modal-add-bot").classList.remove("hidden"));
  $("btn-new-group").addEventListener("click", openNewGroupModal);
  $("btn-manage-members").addEventListener("click", openMembersModal);
  $("session-pill").addEventListener("click", openConfigModal);
  $("btn-open-config").addEventListener("click", openConfigModal);
  $("approval-bell").addEventListener("click", () => {
    const first = state.approvals.find((a) => a.status === "pending");
    if (first) openApprovalModal(first);
  });

  document.querySelectorAll("[data-close-modal]").forEach((btn) => {
    btn.addEventListener("click", () => $(btn.dataset.closeModal).classList.add("hidden"));
  });

  // 审批弹窗动作
  $("btn-apr-enter").addEventListener("click", () => submitApproval("approve"));
  $("btn-apr-y").addEventListener("click", () => submitApproval("approve_y"));
  $("btn-apr-esc").addEventListener("click", () => submitApproval("reject"));
  $("btn-apr-n").addEventListener("click", () => submitApproval("reject_n"));
  $("btn-apr-custom-send").addEventListener("click", () => {
    const text = $("apr-custom-input").value;
    if (!text) return;
    submitApproval("custom_text", { text });
  });
  $("btn-apr-view-term").addEventListener("click", () => {
    if (state.activeApproval) {
      openTerminalDrawer(state.activeApproval.bot_id);
    }
  });

  // 添加 Bot 表单
  $("form-add-bot").addEventListener("submit", async (e) => {
    e.preventDefault();
    const extraRaw = $("bot-args-input").value.trim();
    const extra_args = extraRaw ? extraRaw.split(/\s+/) : [];
    try {
      const res = await api("/api/bots", {
        method: "POST",
        body: JSON.stringify({
          kind: $("bot-kind-select").value,
          id: $("bot-id-input").value.trim() || null,
          display_name: $("bot-name-input").value.trim() || null,
          role: $("bot-role-input").value.trim() || null,
          cwd: $("bot-cwd-input").value.trim() || null,
          system_prompt: $("bot-prompt-input").value.trim() || null,
          extra_args,
        }),
      });
      await loadBotsAndRooms();
      $("modal-add-bot").classList.add("hidden");
      $("form-add-bot").reset();
      showToast(`已创建 Bot: ${res.bot.display_name} (@${res.bot.id})`);
      await selectRoom(res.dm_room.id);
    } catch (err) {
      showToast(err.message, true);
    }
  });

  // 新建群聊表单
  $("form-new-group").addEventListener("submit", async (e) => {
    e.preventDefault();
    const member_ids = Array.from(
      $("group-member-picker").querySelectorAll("input[type='checkbox']:checked")
    ).map((el) => el.value);
    try {
      const res = await api("/api/rooms", {
        method: "POST",
        body: JSON.stringify({
          name: $("group-name-input").value.trim(),
          cwd: $("group-cwd-input").value.trim() || null,
          member_ids,
        }),
      });
      await loadBotsAndRooms();
      $("modal-new-group").classList.add("hidden");
      showToast(`已创建群聊：${res.room.name}`);
      await selectRoom(res.room.id);
    } catch (err) {
      showToast(err.message, true);
    }
  });

  // 会话配置表单
  $("cfg-session-mode").addEventListener("change", syncConfigFormVisibility);
  $("form-session-config").addEventListener("submit", async (e) => {
    e.preventDefault();
    try {
      const res = await api("/api/config/session-mode", {
        method: "POST",
        body: JSON.stringify({
          session_mode: $("cfg-session-mode").value,
          session_name: $("cfg-session-name").value.trim() || null,
          shared_container: $("cfg-shared-container").value,
          persist: $("cfg-persist").checked,
        }),
      });
      state.health = res.health;
      await loadConfigAndHealth();
      await loadBotsAndRooms();
      $("modal-config").classList.add("hidden");
      showToast(`已切换到 ${res.herdr.session_mode} 模式`);
    } catch (err) {
      showToast(err.message, true);
    }
  });
}

bootstrap().catch((err) => {
  console.error(err);
  showToast(`初始化失败: ${err.message}`, true);
});
