const state = {
  bots: [],
  rooms: [],
  templates: [],
  approvals: [],
  messagesByRoom: new Map(),
  activeNav: "chats", // "chats" | "contacts"
  activeRoomId: null,
  activeContactKey: null, // "bot:<id>" | "group:<id>"
  infoRemoveMode: false,
  pickerMode: "create", // "create" | "add_members"
  terminalBotId: null,
  terminalTimer: null,
  activeApproval: null,
  dispatches: new Map(),
  config: null,
  health: null,
  wsConnectedOnce: false,
  syncTimer: null,
  mentionState: { open: false, items: [], selectedIdx: 0, startPos: 0 },
  filterText: "",
  pickerFilter: "",
};

const COLOR_BY_KIND = {
  agy: "#576b95",
  opencode: "#07c160",
  omp: "#10aeff",
  pi: "#2b90d9",
  codex: "#fa9d3b",
  claude: "#d97757",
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
  setTimeout(() => el.remove(), 3200);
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

function formatShortTime(iso) {
  if (!iso) return "";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "";
  return d.toLocaleTimeString("zh-CN", { hour: "2-digit", minute: "2-digit", hour12: false });
}

function botById(id) {
  return state.bots.find((b) => b.id === id);
}

function roomById(id) {
  return state.rooms.find((r) => r.id === id);
}

function botColor(botOrKind) {
  const kind = typeof botOrKind === "string" ? botOrKind : botOrKind?.kind;
  return COLOR_BY_KIND[kind] || "#576b95";
}

function botInitials(botOrKind) {
  const kind = typeof botOrKind === "string" ? botOrKind : botOrKind?.kind;
  return String(kind || "BT").slice(0, 2).toUpperCase();
}

function renderGroupGridAvatarHtml(memberIds, large = false) {
  const members = (memberIds || []).map(botById).filter(Boolean).slice(0, 9);
  const gridClass = members.length <= 4 ? "grid-4" : "grid-9";
  const cells =
    members.length > 0
      ? members
          .map(
            (b) =>
              `<div class="wx-mini-cell" style="background:${botColor(b)}">${escapeHtml(
                botInitials(b)
              )}</div>`
          )
          .join("")
      : `<div class="wx-mini-cell" style="background:#07c160">群</div>`;
  return `<div class="wx-group-grid-avatar ${gridClass} ${large ? "large" : ""}">${cells}</div>`;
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
  if (!$("modal-settings").classList.contains("hidden")) {
    renderSettingsModalData();
  }
}

async function loadTemplates() {
  state.templates = await api("/api/templates");
  renderTemplateGrid();
}

async function loadBotsAndRooms() {
  const [botsRes, roomsRes] = await Promise.all([api("/api/bots"), api("/api/rooms")]);
  state.bots = botsRes.bots || [];
  state.rooms = roomsRes.rooms || [];
  renderSessionList();
  renderContactsList();
  if (state.activeRoomId) {
    renderChatHeader();
    if (!$("info-drawer").classList.contains("hidden")) {
      renderInfoDrawer();
    }
  }
  if (!$("modal-settings").classList.contains("hidden")) {
    renderSettingsBotList();
  }
}

async function loadPendingApprovals() {
  const res = await api("/api/approvals?pending=true");
  state.approvals = res.approvals || [];
  renderApprovalIndicators();
  if (state.approvals.length > 0 && !state.activeApproval) {
    openApprovalModal(state.approvals[0]);
  }
}

function renderSessionPill() {
  if (!state.health) return;
  const dot = $("session-pill-dot");
  dot.className = `status-dot ${state.health.ok ? "idle" : "blocked"}`;
  const rtTag = state.health.runtime === "mock" ? " [MOCK]" : "";
  $("session-pill-text").textContent = `${state.health.session_target}${rtTag}`;
}

/* ===== 左侧主导航切换（聊天 / 通讯录） ===== */
function switchMainNav(nav) {
  state.activeNav = nav;
  $("nav-chats").classList.toggle("active", nav === "chats");
  $("nav-contacts").classList.toggle("active", nav === "contacts");
  $("chat-list-panel").classList.toggle("hidden", nav !== "chats");
  $("contact-list-panel").classList.toggle("hidden", nav !== "contacts");
  $("chat-panel").classList.toggle("hidden", nav !== "chats");
  $("contact-detail-panel").classList.toggle("hidden", nav !== "contacts");
  if (nav === "contacts") {
    closeInfoDrawer();
    renderContactsList();
    renderContactDetail();
  }
}

/* ===== 微信 PC 统一会话列表（群聊 + 私聊） ===== */
function renderSessionList() {
  const q = state.filterText.trim().toLowerCase();
  const list = $("session-list");
  list.innerHTML = "";

  const filtered = state.rooms.filter((r) => {
    if (!q) return true;
    if (r.name.toLowerCase().includes(q)) return true;
    if (r.kind === "dm") {
      const b = botById(r.dm_bot_id);
      return b && (b.id.toLowerCase().includes(q) || b.kind.toLowerCase().includes(q));
    }
    return false;
  });

  filtered.forEach((room) => {
    const isDm = room.kind === "dm";
    const bot = isDm ? botById(room.dm_bot_id) : null;
    if (isDm && !bot) return;

    const item = document.createElement("div");
    item.className = `wx-session-item ${room.id === state.activeRoomId ? "active" : ""}`;
    item.dataset.roomId = room.id;

    const avatarHtml = isDm
      ? `<div class="wx-avatar" style="background:${botColor(bot)}">
           ${escapeHtml(botInitials(bot))}
           <span class="status-dot ${bot.status}"></span>
         </div>`
      : renderGroupGridAvatarHtml(room.member_ids, false);

    const preview =
      room.last_message_preview ||
      (isDm ? `@${bot.id} · ${bot.kind}` : `${room.member_ids.length} 位 Bot 成员`);
    const timeStr = formatShortTime(room.last_message_at || room.updated_at);
    const termBtn = isDm
      ? `<button class="mini-term-btn" title="查看 ${escapeHtml(bot.display_name)} 实时终端">&gt;_</button>`
      : "";

    item.innerHTML = `
      ${avatarHtml}
      <div class="wx-session-body">
        <div class="wx-session-top">
          <span class="wx-session-name">${escapeHtml(room.name)}</span>
          <span class="wx-session-time">${escapeHtml(timeStr)}</span>
        </div>
        <div class="wx-session-bottom">
          <span class="wx-session-preview">${escapeHtml(preview)}</span>
          ${termBtn}
        </div>
      </div>
    `;

    item.addEventListener("click", () => {
      if (state.activeNav !== "chats") switchMainNav("chats");
      selectRoom(room.id);
    });
    const tb = item.querySelector(".mini-term-btn");
    if (tb) {
      tb.addEventListener("click", (e) => {
        e.stopPropagation();
        openTerminalDrawer(bot.id);
      });
    }
    list.appendChild(item);
  });
}

/* ===== 微信 PC 通讯录视图 ===== */
function renderContactsList() {
  const q = state.filterText.trim().toLowerCase();
  const groups = state.rooms.filter(
    (r) => r.kind === "group" && (!q || r.name.toLowerCase().includes(q))
  );
  const bots = state.bots.filter(
    (b) =>
      !q ||
      b.display_name.toLowerCase().includes(q) ||
      b.id.toLowerCase().includes(q) ||
      b.kind.toLowerCase().includes(q)
  );

  $("contact-group-count").textContent = String(groups.length);
  $("contact-bot-count").textContent = String(bots.length);

  const gList = $("contact-group-list");
  gList.innerHTML = "";
  groups.forEach((g) => {
    const key = `group:${g.id}`;
    const row = document.createElement("div");
    row.className = `wx-contact-row ${state.activeContactKey === key ? "active" : ""}`;
    row.innerHTML = `
      ${renderGroupGridAvatarHtml(g.member_ids, false)}
      <div class="wx-contact-name">${escapeHtml(g.name)} (${g.member_ids.length})</div>
    `;
    row.addEventListener("click", () => {
      state.activeContactKey = key;
      renderContactsList();
      renderContactDetail();
    });
    gList.appendChild(row);
  });

  const bList = $("contact-bot-list");
  bList.innerHTML = "";
  bots.forEach((b) => {
    const key = `bot:${b.id}`;
    const row = document.createElement("div");
    row.className = `wx-contact-row ${state.activeContactKey === key ? "active" : ""}`;
    row.innerHTML = `
      <div class="wx-avatar small" style="background:${botColor(b)}">
        ${escapeHtml(botInitials(b))}
        <span class="status-dot ${b.status}"></span>
      </div>
      <div class="wx-contact-name">${escapeHtml(b.display_name)}</div>
    `;
    row.addEventListener("click", () => {
      state.activeContactKey = key;
      renderContactsList();
      renderContactDetail();
    });
    bList.appendChild(row);
  });
}

function renderContactDetail() {
  const empty = $("contact-card-empty");
  const box = $("contact-card-box");
  if (!state.activeContactKey) {
    empty.classList.remove("hidden");
    box.classList.add("hidden");
    return;
  }

  empty.classList.add("hidden");
  box.classList.remove("hidden");

  if (state.activeContactKey.startsWith("bot:")) {
    const bot = botById(state.activeContactKey.slice(4));
    if (!bot) {
      state.activeContactKey = null;
      return renderContactDetail();
    }
    box.innerHTML = `
      <div class="wx-card-head">
        <div class="wx-avatar large" style="background:${botColor(bot)}">${escapeHtml(botInitials(bot))}</div>
        <div>
          <div class="wx-card-title">${escapeHtml(bot.display_name)}</div>
          <div class="wx-card-sub">微信号/ID：@${escapeHtml(bot.id)} · ${escapeHtml(bot.status)}</div>
        </div>
      </div>
      <div class="wx-card-rows">
        <div class="wx-card-row"><span>工具类型</span><span>${escapeHtml(bot.kind)}</span></div>
        <div class="wx-card-row"><span>角色定位</span><span>${escapeHtml(bot.role)} · ${escapeHtml(bot.description || "—")}</span></div>
        <div class="wx-card-row"><span>工作目录</span><span>${escapeHtml(bot.cwd)}</span></div>
        <div class="wx-card-row"><span>Herdr 代理</span><span>${escapeHtml(bot.agent_name)} ${bot.pane_id ? `(${escapeHtml(bot.pane_id)})` : "(未启动)"}</span></div>
      </div>
      <div class="wx-card-actions">
        <button id="card-btn-chat" class="btn btn-wx-primary">发消息</button>
        <button id="card-btn-term" class="btn btn-wx-default">实时终端</button>
        <button id="card-btn-start" class="btn btn-wx-default">启动</button>
        <button id="card-btn-del" class="btn btn-danger">删除</button>
      </div>
    `;
    box.querySelector("#card-btn-chat").addEventListener("click", async () => {
      switchMainNav("chats");
      await selectRoom(`dm-${bot.id}`);
    });
    box.querySelector("#card-btn-term").addEventListener("click", () => openTerminalDrawer(bot.id));
    box.querySelector("#card-btn-start").addEventListener("click", async () => {
      try {
        showToast(`正在启动 @${bot.id}...`);
        await api(`/api/bots/${encodeURIComponent(bot.id)}/start`, { method: "POST" });
        await loadBotsAndRooms();
        renderContactDetail();
        showToast(`@${bot.id} 已就绪`);
      } catch (err) {
        showToast(err.message, true);
      }
    });
    box.querySelector("#card-btn-del").addEventListener("click", async () => {
      if (!confirm(`确定删除 Bot "${bot.display_name}" (@${bot.id})？`)) return;
      try {
        await api(`/api/bots/${encodeURIComponent(bot.id)}`, { method: "DELETE" });
        state.activeContactKey = null;
        if (state.activeRoomId === `dm-${bot.id}`) state.activeRoomId = null;
        await loadBotsAndRooms();
        renderContactDetail();
        showToast(`已删除 @${bot.id}`);
      } catch (err) {
        showToast(err.message, true);
      }
    });
    return;
  }

  const group = roomById(state.activeContactKey.slice(6));
  if (!group) {
    state.activeContactKey = null;
    return renderContactDetail();
  }
  box.innerHTML = `
    <div class="wx-card-head">
      ${renderGroupGridAvatarHtml(group.member_ids, true)}
      <div>
        <div class="wx-card-title">${escapeHtml(group.name)}</div>
        <div class="wx-card-sub">群聊 · ${group.member_ids.length} 位 Bot 成员</div>
      </div>
    </div>
    <div class="wx-card-rows">
      <div class="wx-card-row"><span>群成员</span><span>${escapeHtml(group.member_ids.map((id) => `@${id}`).join("、") || "暂无")}</span></div>
      <div class="wx-card-row"><span>工作目录</span><span>${escapeHtml(group.cwd)}</span></div>
    </div>
    <div class="wx-card-actions">
      <button id="card-btn-enter-group" class="btn btn-wx-primary">发消息</button>
    </div>
  `;
  box.querySelector("#card-btn-enter-group").addEventListener("click", async () => {
    switchMainNav("chats");
    await selectRoom(group.id);
  });
}

/* ===== 选择聊天会话 ===== */
async function selectRoom(roomId) {
  state.activeRoomId = roomId;
  state.infoRemoveMode = false;
  renderSessionList();
  renderChatHeader();
  renderDispatchBar();
  // 立即渲染当前房间缓存（或清空旧房间 DOM），避免切房间瞬间残留上一个聊天的气泡
  renderMessages();
  if (!$("info-drawer").classList.contains("hidden")) {
    renderInfoDrawer();
  }

  await refreshRoomMessages(roomId, false);

  const room = roomById(roomId);
  if (room && room.kind === "dm" && room.dm_bot_id && !$("terminal-drawer").classList.contains("hidden")) {
    openTerminalDrawer(room.dm_bot_id);
  }
}

function renderChatHeader() {
  const room = roomById(state.activeRoomId);
  if (!room) return;
  const isGroup = room.kind === "group";

  // 微信 PC 招牌风格：群聊标题带括号人数，私聊仅显示名称
  $("chat-title").textContent = isGroup ? `${room.name} (${room.member_ids.length})` : room.name;

  const subtag = $("chat-status-tag");
  if (!isGroup) {
    const bot = botById(room.dm_bot_id);
    subtag.textContent = bot ? `@${bot.id} · ${bot.kind} · ${bot.status}` : "";
    subtag.classList.toggle("hidden", !bot);
  } else {
    subtag.classList.add("hidden");
  }

  $("btn-insert-mention").classList.toggle("hidden", !isGroup);
  $("btn-insert-all").classList.toggle("hidden", !isGroup);
  $("btn-composer-members").classList.toggle("hidden", !isGroup);
  $("composer-hint").textContent = isGroup
    ? "输入 @ 提及成员，支持同时 @多个Bot 并行呼叫"
    : "Enter 发送 · Shift+Enter 换行";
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
    item.textContent = `● ${info.botName} (${botId})：${info.detail || info.phase}`;
    bar.appendChild(item);
  }
}

function renderMessages() {
  const list = $("message-list");
  const room = roomById(state.activeRoomId);
  const isGroup = room?.kind === "group";
  const msgs = state.messagesByRoom.get(state.activeRoomId) || [];
  list.innerHTML = "";

  if (msgs.length === 0) {
    const empty = document.createElement("div");
    empty.className = "wx-time-divider";
    empty.textContent = isGroup ? "可在下方输入 @ 呼叫群内 Bot 开始协作" : "发送消息开始对话";
    list.appendChild(empty);
    return;
  }

  let lastTs = 0;
  msgs.forEach((m) => {
    const curTs = new Date(m.created_at).getTime() || 0;
    if (curTs - lastTs > 5 * 60 * 1000) {
      const divider = document.createElement("div");
      divider.className = "wx-time-divider";
      divider.textContent = formatShortTime(m.created_at);
      list.appendChild(divider);
      lastTs = curTs;
    }

    const row = document.createElement("div");
    row.className = `msg-row ${m.sender_type}`;

    if (m.sender_type === "system") {
      row.innerHTML = `<div class="system-pill">${renderMarkdown(m.content)}</div>`;
      list.appendChild(row);
      return;
    }

    const isUser = m.sender_type === "user";
    const bot = !isUser ? botById(m.sender_id) : null;
    const bg = isUser
      ? "linear-gradient(135deg, #07c160, #10aeff)"
      : botColor(bot || m.meta?.kind);
    const initials = isUser ? "我" : botInitials(bot || m.meta?.kind);

    // 微信 PC 1:1 规则：群聊中他人气泡上方显示昵称，私聊中隐藏昵称
    const senderLine =
      !isUser && isGroup
        ? `<div class="msg-sender-line"><span>${escapeHtml(m.sender_name)}</span></div>`
        : "";

    const termLink = !isUser
      ? `<button class="msg-term-link" data-bot-id="${escapeHtml(m.sender_id)}">终端</button>`
      : "";

    row.innerHTML = `
      <div class="wx-avatar msg-size" style="background:${bg}" title="${
        !isUser && isGroup ? `点击 @${escapeHtml(m.sender_id)}` : escapeHtml(m.sender_name)
      }">${escapeHtml(initials)}</div>
      <div class="msg-content-wrap">
        ${senderLine}
        <div class="msg-bubble-wrap">
          <div class="msg-bubble">${renderMarkdown(m.content)}</div>
          ${termLink}
        </div>
      </div>
    `;

    if (!isUser) {
      const avatarEl = row.querySelector(".wx-avatar");
      avatarEl.addEventListener("click", () => {
        if (isGroup) appendMention(m.sender_id);
        else openTerminalDrawer(m.sender_id);
      });
      const link = row.querySelector(".msg-term-link");
      if (link) {
        link.addEventListener("click", () => openTerminalDrawer(m.sender_id));
      }
    }

    list.appendChild(row);
  });

  list.scrollTop = list.scrollHeight;
}

async function refreshRoomMessages(roomId, silent = false) {
  if (!roomId) return;
  try {
    const res = await api(`/api/rooms/${encodeURIComponent(roomId)}/messages?limit=150`);
    const fresh = res.messages || [];
    const prev = state.messagesByRoom.get(roomId) || [];
    const changed =
      fresh.length !== prev.length ||
      (fresh.length > 0 && prev.length > 0 && fresh[fresh.length - 1].id !== prev[prev.length - 1].id);
    state.messagesByRoom.set(roomId, fresh);
    if (roomId === state.activeRoomId && (changed || !silent)) {
      renderMessages();
    }
  } catch (err) {
    if (!silent) showToast(err.message, true);
  }
}

function ensureDispatchSyncTimer() {
  if (state.syncTimer) return;
  state.syncTimer = setInterval(async () => {
    const active = state.dispatches.get(state.activeRoomId);
    if (!active || active.size === 0) {
      clearInterval(state.syncTimer);
      state.syncTimer = null;
      return;
    }
    await refreshRoomMessages(state.activeRoomId, true);
  }, 1500);
}

function updateSendButtonState() {
  const hasText = $("composer-input").value.trim().length > 0;
  $("btn-send").classList.toggle("ready", hasText);
}

async function sendMessage() {
  if (!state.activeRoomId) return;
  const roomId = state.activeRoomId;
  const input = $("composer-input");
  const content = input.value.trim();
  if (!content) return;

  input.value = "";
  updateSendButtonState();
  closeMentionPopover();

  try {
    const res = await api(`/api/rooms/${encodeURIComponent(roomId)}/messages`, {
      method: "POST",
      body: JSON.stringify({ content }),
    });
    if (res.message) {
      const list = state.messagesByRoom.get(roomId) || [];
      if (!list.some((x) => x.id === res.message.id)) {
        list.push(res.message);
        state.messagesByRoom.set(roomId, list);
      }
      if (roomId === state.activeRoomId) {
        renderMessages();
      }
    }
    if (Array.isArray(res.dispatched_bot_ids) && res.dispatched_bot_ids.length > 0) {
      let roomMap = state.dispatches.get(roomId);
      if (!roomMap) {
        roomMap = new Map();
        state.dispatches.set(roomId, roomMap);
      }
      res.dispatched_bot_ids.forEach((botId) => {
        const b = botById(botId);
        if (!roomMap.has(botId)) {
          roomMap.set(botId, {
            botName: b ? b.display_name : botId,
            phase: "queued",
            detail: "正在输入...",
          });
        }
      });
      if (roomId === state.activeRoomId) renderDispatchBar();
      ensureDispatchSyncTimer();
    } else {
      await refreshRoomMessages(roomId, true);
    }
  } catch (err) {
    showToast(err.message, true);
    input.value = content;
    updateSendButtonState();
  }
}

function appendMention(botId) {
  const input = $("composer-input");
  const prefix = input.value && !input.value.endsWith(" ") ? " " : "";
  input.value += `${prefix}@${botId} `;
  updateSendButtonState();
  input.focus();
}

/* ===== 微信 PC 风格 ··· 右侧聊天信息 / 群成员抽屉 ===== */
function toggleInfoDrawer() {
  const drawer = $("info-drawer");
  if (!drawer.classList.contains("hidden")) {
    closeInfoDrawer();
    return;
  }
  closeTerminalDrawer();
  drawer.classList.remove("hidden");
  $("btn-toggle-info").classList.add("active");
  renderInfoDrawer();
}

function closeInfoDrawer() {
  $("info-drawer").classList.add("hidden");
  $("btn-toggle-info").classList.remove("active");
  state.infoRemoveMode = false;
}

function renderInfoDrawer() {
  const room = roomById(state.activeRoomId);
  const body = $("info-drawer-body");
  if (!room) {
    body.innerHTML = `<div class="wx-muted-text">未选择会话</div>`;
    return;
  }

  if (room.kind === "group") {
    $("info-drawer-title").textContent = "群聊信息";
    const gridHtml = room.member_ids
      .map((id) => {
        const b = botById(id);
        if (!b) return "";
        const removeBtn = state.infoRemoveMode
          ? `<button class="wx-member-remove-badge" data-remove-member="${escapeHtml(b.id)}" title="移出群聊">×</button>`
          : "";
        return `
          <div class="wx-member-cell" data-member-id="${escapeHtml(b.id)}" title="点击插入 @${escapeHtml(b.id)}">
            <div class="wx-avatar" style="background:${botColor(b)}">
              ${escapeHtml(botInitials(b))}
              <span class="status-dot ${b.status}"></span>
            </div>
            ${removeBtn}
            <div class="wx-member-label">${escapeHtml(b.id)}</div>
          </div>
        `;
      })
      .join("");

    body.innerHTML = `
      <div class="wx-member-grid">
        ${gridHtml}
        <div class="wx-member-cell" id="info-btn-add-member" title="添加群成员">
          <div class="wx-member-action-box">+</div>
          <div class="wx-member-label">添加</div>
        </div>
        <div class="wx-member-cell" id="info-btn-toggle-remove" title="移出群成员">
          <div class="wx-member-action-box ${state.infoRemoveMode ? "active" : ""}">−</div>
          <div class="wx-member-label">${state.infoRemoveMode ? "完成" : "移出"}</div>
        </div>
      </div>
      <div class="wx-info-divider"></div>
      <div class="wx-info-field">
        <label>群聊名称</label>
        <div class="val">${escapeHtml(room.name)}</div>
      </div>
      <div class="wx-info-field">
        <label>工作目录</label>
        <div class="val">${escapeHtml(room.cwd)}</div>
      </div>
      <div class="wx-info-divider"></div>
      <div class="wx-info-btns">
        <button id="info-btn-at-all" class="btn btn-wx-default">插入 @all 全员并行呼叫</button>
        <button id="info-btn-open-term" class="btn btn-wx-default">查看群成员实时终端</button>
      </div>
    `;

    body.querySelectorAll("[data-member-id]").forEach((el) => {
      el.addEventListener("click", () => {
        if (state.infoRemoveMode) return;
        appendMention(el.dataset.memberId);
      });
    });
    body.querySelectorAll("[data-remove-member]").forEach((btn) => {
      btn.addEventListener("click", async (e) => {
        e.stopPropagation();
        try {
          await api(
            `/api/rooms/${encodeURIComponent(room.id)}/members/${encodeURIComponent(btn.dataset.removeMember)}`,
            { method: "DELETE" }
          );
          await loadBotsAndRooms();
          renderInfoDrawer();
        } catch (err) {
          showToast(err.message, true);
        }
      });
    });
    body.querySelector("#info-btn-add-member").addEventListener("click", () => openMemberPicker("add_members"));
    body.querySelector("#info-btn-toggle-remove").addEventListener("click", () => {
      state.infoRemoveMode = !state.infoRemoveMode;
      renderInfoDrawer();
    });
    body.querySelector("#info-btn-at-all").addEventListener("click", () => appendMention("all"));
    body.querySelector("#info-btn-open-term").addEventListener("click", () => {
      const first = room.member_ids[0];
      if (first) openTerminalDrawer(first);
      else showToast("群内暂无成员", true);
    });
    return;
  }

  // 私聊信息抽屉
  $("info-drawer-title").textContent = "聊天信息";
  const bot = botById(room.dm_bot_id);
  if (!bot) return;
  body.innerHTML = `
    <div class="wx-member-grid">
      <div class="wx-member-cell" id="info-dm-avatar">
        <div class="wx-avatar" style="background:${botColor(bot)}">
          ${escapeHtml(botInitials(bot))}
          <span class="status-dot ${bot.status}"></span>
        </div>
        <div class="wx-member-label">${escapeHtml(bot.id)}</div>
      </div>
      <div class="wx-member-cell" id="info-dm-create-group" title="基于该 Bot 发起群聊">
        <div class="wx-member-action-box">+</div>
        <div class="wx-member-label">建群</div>
      </div>
    </div>
    <div class="wx-info-divider"></div>
    <div class="wx-info-field"><label>Bot 名称</label><div class="val">${escapeHtml(bot.display_name)}</div></div>
    <div class="wx-info-field"><label>工具类型 / 角色</label><div class="val">${escapeHtml(bot.kind)} · ${escapeHtml(bot.role)}</div></div>
    <div class="wx-info-field"><label>运行状态</label><div class="val">${escapeHtml(bot.status)} ${bot.pane_id ? `(${escapeHtml(bot.pane_id)})` : ""}</div></div>
    <div class="wx-info-field"><label>工作目录</label><div class="val">${escapeHtml(bot.cwd)}</div></div>
    <div class="wx-info-divider"></div>
    <div class="wx-info-btns">
      <button id="info-dm-term" class="btn btn-wx-primary">查看实时 Herdr 终端</button>
      <button id="info-dm-start" class="btn btn-wx-default">启动 Bot</button>
      <button id="info-dm-stop" class="btn btn-danger">发送 Ctrl+C 中断</button>
    </div>
  `;
  body.querySelector("#info-dm-create-group").addEventListener("click", () => openMemberPicker("create", [bot.id]));
  body.querySelector("#info-dm-term").addEventListener("click", () => openTerminalDrawer(bot.id));
  body.querySelector("#info-dm-start").addEventListener("click", async () => {
    try {
      showToast(`正在启动 @${bot.id}...`);
      await api(`/api/bots/${encodeURIComponent(bot.id)}/start`, { method: "POST" });
      await loadBotsAndRooms();
      renderInfoDrawer();
      showToast(`@${bot.id} 已就绪`);
    } catch (err) {
      showToast(err.message, true);
    }
  });
  body.querySelector("#info-dm-stop").addEventListener("click", async () => {
    try {
      await api(`/api/bots/${encodeURIComponent(bot.id)}/stop`, { method: "POST" });
      showToast("已发送 Ctrl+C");
    } catch (err) {
      showToast(err.message, true);
    }
  });
}

/* ===== @ 自动补全 ===== */
function handleComposerInput() {
  updateSendButtonState();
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
    options.push({ id: "all", label: "所有人", sub: "@all", color: "#07c160", initials: "全" });
  }
  room.member_ids.forEach((id) => {
    const b = botById(id);
    if (!b) return;
    if (!query || b.id.toLowerCase().includes(query) || b.display_name.toLowerCase().includes(query)) {
      options.push({
        id: b.id,
        label: b.display_name,
        sub: `@${b.id}`,
        color: botColor(b),
        initials: botInitials(b),
      });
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
    el.innerHTML = `
      <div class="wx-avatar" style="background:${item.color}">${escapeHtml(item.initials)}</div>
      <span>${escapeHtml(item.label)}</span>
      <span class="mention-option-sub">${escapeHtml(item.sub)}</span>
    `;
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
  updateSendButtonState();
  closeMentionPopover();
  input.focus();
}

function closeMentionPopover() {
  state.mentionState.open = false;
  $("mention-popover").classList.add("hidden");
}

/* ===== 右侧实时 Herdr 终端抽屉 ===== */
function openTerminalDrawer(botId) {
  const bot = botById(botId);
  if (!bot) return;
  closeInfoDrawer();
  state.terminalBotId = botId;
  $("terminal-drawer").classList.remove("hidden");
  $("btn-toggle-terminal").classList.add("active");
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
  $("btn-toggle-terminal").classList.remove("active");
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
    $("term-meta").textContent = `${t.session_target} · agent=${t.agent_name} · pane=${t.pane_id || "未启动"}`;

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

/* ===== Blocked 人工审批确认弹窗 ===== */
function renderApprovalIndicators() {
  const pending = state.approvals.filter((a) => a.status === "pending");
  const count = pending.length;
  $("approval-bell").classList.toggle("hidden", count === 0);
  $("approval-count").textContent = String(count);
  $("rail-approval-dot").classList.toggle("hidden", count === 0);
  $("rail-approval-dot").textContent = String(count);
}

function openApprovalModal(approval) {
  state.activeApproval = approval;
  $("apr-subtitle").textContent = `${approval.bot_display_name} 等待确认放行`;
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

/* ===== 微信 PC 风格独立「设置」窗口 ===== */
async function openSettingsModal(defaultTab = "session") {
  $("modal-settings").classList.remove("hidden");
  switchSettingsTab(defaultTab);
  // 先用已加载配置即时渲染，消除打开瞬间空白，再后台刷新最新健康状态
  renderSettingsModalData();
  await loadConfigAndHealth();
  renderSettingsModalData();
}

function switchSettingsTab(tab) {
  document.querySelectorAll(".wx-settings-tab").forEach((el) => {
    el.classList.toggle("active", el.dataset.settingsTab === tab);
  });
  ["session", "bots", "general"].forEach((name) => {
    $(`settings-pane-${name}`).classList.toggle("hidden", name !== tab);
  });
  if (tab === "bots") renderSettingsBotList();
}

function renderSettingsModalData() {
  if (!state.config || !state.health) return;
  const h = state.config.herdr;
  const s = state.config.server;

  const box = $("health-box");
  box.className = `wx-health-card ${state.health.ok ? "ok" : "warn"}`;
  box.textContent = `${state.health.detail}（当前目标：${state.health.session_target}，运行时：${state.health.runtime}）`;

  document.querySelectorAll('input[name="cfg-runtime"]').forEach((r) => {
    r.checked = r.value === (h.runtime === "hc" ? "hc" : "herdr");
  });
  document.querySelectorAll('input[name="cfg-session-mode"]').forEach((r) => {
    r.checked = r.value === h.session_mode;
  });
  $("cfg-session-name").value = h.session_name;
  $("cfg-shared-container").value = h.shared_container;
  syncSettingsModeRows();

  $("general-info-box").innerHTML = `
    <div class="wx-kv-row"><span>服务地址</span><code>http://${escapeHtml(s.host)}:${escapeHtml(s.port)}</code></div>
    <div class="wx-kv-row"><span>配置文件</span><code>${escapeHtml(state.config.config_path || "内置默认配置")}</code></div>
    <div class="wx-kv-row"><span>数据目录</span><code>${escapeHtml(s.data_dir)}</code></div>
    <div class="wx-kv-row"><span>默认工作目录</span><code>${escapeHtml(h.default_cwd)}</code></div>
    <div class="wx-kv-row"><span>Herdr 二进制</span><code>${escapeHtml(h.binary)}</code></div>
  `;

  renderSettingsBotList();
}

function syncSettingsModeRows() {
  const checkedRt = document.querySelector('input[name="cfg-runtime"]:checked');
  const isHc = checkedRt && checkedRt.value === "hc";
  const checked = document.querySelector('input[name="cfg-session-mode"]:checked');
  const mode = checked ? checked.value : "isolated";
  $("cfg-session-mode-block").classList.toggle("hidden", isHc);
  $("cfg-session-name-row").classList.toggle("hidden", isHc || mode !== "isolated");
  $("cfg-shared-container-row").classList.toggle("hidden", isHc || mode !== "shared_default");
}

function renderSettingsBotList() {
  const container = $("settings-bot-list");
  if (!container) return;
  container.innerHTML = "";
  state.bots.forEach((b) => {
    const row = document.createElement("div");
    row.className = "wx-settings-bot-item";
    row.innerHTML = `
      <div class="wx-settings-bot-left">
        <div class="wx-avatar small" style="background:${botColor(b)}">${escapeHtml(botInitials(b))}</div>
        <div>
          <div style="font-weight:600;font-size:13px">${escapeHtml(b.display_name)} <span class="wx-tag">${escapeHtml(b.kind)}</span></div>
          <div class="wx-muted-text">@${escapeHtml(b.id)} · ${escapeHtml(b.role)} · ${escapeHtml(b.status)}</div>
        </div>
      </div>
      <div class="wx-settings-bot-actions">
        <button class="btn btn-wx-default btn-small act-chat">发消息</button>
        <button class="btn btn-wx-default btn-small act-term">终端</button>
        <button class="btn btn-danger btn-small act-del">删除</button>
      </div>
    `;
    row.querySelector(".act-chat").addEventListener("click", async () => {
      $("modal-settings").classList.add("hidden");
      switchMainNav("chats");
      await selectRoom(`dm-${b.id}`);
    });
    row.querySelector(".act-term").addEventListener("click", () => {
      $("modal-settings").classList.add("hidden");
      openTerminalDrawer(b.id);
    });
    row.querySelector(".act-del").addEventListener("click", async () => {
      if (!confirm(`确定删除 Bot "${b.display_name}" (@${b.id})？`)) return;
      try {
        await api(`/api/bots/${encodeURIComponent(b.id)}`, { method: "DELETE" });
        await loadBotsAndRooms();
        renderSettingsBotList();
        showToast(`已删除 @${b.id}`);
      } catch (err) {
        showToast(err.message, true);
      }
    });
    container.appendChild(row);
  });
}

/* ===== 添加 Bot / 微信双栏发起群聊 ===== */
function renderTemplateGrid() {
  const grid = $("template-grid");
  grid.innerHTML = "";
  state.templates.forEach((tpl) => {
    const card = document.createElement("div");
    card.className = "template-card";
    card.innerHTML = `
      <div class="template-card-top">
        <span class="template-card-title">${escapeHtml(tpl.kind)}</span>
        <span class="wx-tag">${escapeHtml(tpl.badge)}</span>
      </div>
      <div class="template-card-desc">${escapeHtml(tpl.description)}</div>
      <button type="button" class="btn btn-small btn-wx-primary quick-add-btn">一键添加</button>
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
        switchMainNav("chats");
        await selectRoom(res.dm_room.id);
      } catch (err) {
        showToast(err.message, true);
      }
    });
    grid.appendChild(card);
  });
}

let pickerSelectedSet = new Set();

function openMemberPicker(mode = "create", preselected = null) {
  state.pickerMode = mode;
  state.pickerFilter = "";
  $("picker-filter").value = "";

  const room = roomById(state.activeRoomId);
  if (mode === "add_members" && room) {
    $("picker-modal-title").textContent = `添加群成员 · ${room.name}`;
    $("picker-group-fields").classList.add("hidden");
    $("btn-picker-confirm").textContent = "确定添加";
    pickerSelectedSet = new Set();
  } else {
    $("picker-modal-title").textContent = "发起群聊";
    $("picker-group-fields").classList.remove("hidden");
    $("btn-picker-confirm").textContent = "发起群聊";
    $("group-name-input").value = "";
    $("group-cwd-input").value = "";
    pickerSelectedSet = new Set(preselected || state.bots.map((b) => b.id));
  }

  renderMemberPicker();
  $("modal-new-group").classList.remove("hidden");
}

function renderMemberPicker() {
  const q = state.pickerFilter.trim().toLowerCase();
  const room = roomById(state.activeRoomId);
  const existing = state.pickerMode === "add_members" && room ? new Set(room.member_ids) : new Set();

  const list = $("group-member-picker");
  list.innerHTML = "";
  state.bots
    .filter((b) => {
      if (existing.has(b.id)) return false;
      return !q || b.display_name.toLowerCase().includes(q) || b.id.toLowerCase().includes(q);
    })
    .forEach((b) => {
      const row = document.createElement("label");
      row.className = "wx-picker-row";
      row.innerHTML = `
        <input type="checkbox" ${pickerSelectedSet.has(b.id) ? "checked" : ""} />
        <div class="wx-avatar small" style="background:${botColor(b)}">${escapeHtml(botInitials(b))}</div>
        <div style="min-width:0">
          <div style="font-size:13px;font-weight:500">${escapeHtml(b.display_name)}</div>
          <div class="wx-muted-text">@${escapeHtml(b.id)} · ${escapeHtml(b.kind)}</div>
        </div>
      `;
      row.querySelector("input").addEventListener("change", (e) => {
        if (e.target.checked) pickerSelectedSet.add(b.id);
        else pickerSelectedSet.delete(b.id);
        renderPickerSelectedPreview();
      });
      list.appendChild(row);
    });

  if (list.children.length === 0) {
    list.innerHTML = `<div class="wx-muted-text" style="padding:16px;text-align:center">暂无可添加的 Bot</div>`;
  }
  renderPickerSelectedPreview();
}

function renderPickerSelectedPreview() {
  const ids = Array.from(pickerSelectedSet);
  $("picker-selected-count").textContent = String(ids.length);
  const preview = $("picker-selected-preview");
  preview.innerHTML = "";
  ids.forEach((id) => {
    const b = botById(id);
    if (!b) return;
    const chip = document.createElement("div");
    chip.className = "wx-selected-chip";
    chip.innerHTML = `<span>${escapeHtml(b.display_name)}</span>`;
    preview.appendChild(chip);
  });
}

/* ===== WebSocket 实时事件 ===== */
function connectWs() {
  const proto = location.protocol === "https:" ? "wss:" : "ws:";
  const ws = new WebSocket(`${proto}//${location.host}/ws`);
  const dot = $("rail-ws-dot");

  ws.onopen = async () => {
    dot.className = "ws-dot";
    dot.title = "实时通道已连接";
    if (state.wsConnectedOnce) {
      await Promise.all([loadConfigAndHealth(), loadBotsAndRooms(), loadPendingApprovals()]);
      if (state.activeRoomId && roomById(state.activeRoomId)) {
        await refreshRoomMessages(state.activeRoomId, false);
      } else if (state.rooms.length > 0) {
        await selectRoom(state.rooms[0].id);
      }
    }
    state.wsConnectedOnce = true;
  };

  ws.onclose = () => {
    dot.className = "ws-dot offline";
    dot.title = "连接断开，重连中...";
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
      renderSessionList();
      renderChatHeader();
      if (!$("info-drawer").classList.contains("hidden")) renderInfoDrawer();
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
        if (event.room_id === state.activeRoomId) {
          refreshRoomMessages(event.room_id, true);
        }
      } else {
        roomMap.set(event.bot_id, {
          botName: event.bot_name,
          phase: event.phase,
          detail: event.detail,
        });
        ensureDispatchSyncTimer();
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
      renderApprovalIndicators();
      openApprovalModal(event.approval);
      break;
    }
    case "approval_resolved": {
      state.approvals = state.approvals.filter((a) => a.id !== event.approval.id);
      renderApprovalIndicators();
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
      renderSessionList();
      renderContactsList();
      if (event.room.id === state.activeRoomId) {
        renderChatHeader();
        if (!$("info-drawer").classList.contains("hidden")) renderInfoDrawer();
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
  $("nav-chats").addEventListener("click", () => switchMainNav("chats"));
  $("nav-contacts").addEventListener("click", () => switchMainNav("contacts"));
  $("btn-open-settings").addEventListener("click", () => openSettingsModal("session"));
  $("session-pill").addEventListener("click", () => openSettingsModal("session"));

  // 左栏 + 快捷菜单
  $("btn-plus-menu").addEventListener("click", (e) => {
    e.stopPropagation();
    $("plus-dropdown").classList.toggle("hidden");
  });
  document.addEventListener("click", () => $("plus-dropdown").classList.add("hidden"));
  $("menu-new-group").addEventListener("click", () => openMemberPicker("create"));
  $("menu-add-bot").addEventListener("click", () => $("modal-add-bot").classList.remove("hidden"));
  $("contact-quick-add-bot").addEventListener("click", () => $("modal-add-bot").classList.remove("hidden"));
  $("contact-quick-new-group").addEventListener("click", () => openMemberPicker("create"));

  $("sidebar-filter").addEventListener("input", (e) => {
    state.filterText = e.target.value;
    renderSessionList();
    renderContactsList();
  });

  // 聊天区与工具栏
  $("btn-send").addEventListener("click", sendMessage);
  $("btn-insert-all").addEventListener("click", () => appendMention("all"));
  $("btn-insert-mention").addEventListener("click", () => {
    const input = $("composer-input");
    const pos = input.selectionStart || input.value.length;
    input.value = input.value.slice(0, pos) + "@" + input.value.slice(pos);
    input.setSelectionRange(pos + 1, pos + 1);
    input.focus();
    handleComposerInput();
  });
  $("btn-composer-members").addEventListener("click", toggleInfoDrawer);
  $("btn-toggle-info").addEventListener("click", toggleInfoDrawer);
  $("btn-close-info").addEventListener("click", closeInfoDrawer);

  const openCurrentTerminal = () => {
    if (!$("terminal-drawer").classList.contains("hidden")) {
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
  };
  $("btn-toggle-terminal").addEventListener("click", openCurrentTerminal);
  $("btn-composer-terminal").addEventListener("click", openCurrentTerminal);
  $("rail-terminal-btn").addEventListener("click", openCurrentTerminal);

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

  // 实时终端抽屉按钮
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

  // 审批提醒
  $("approval-bell").addEventListener("click", () => {
    const first = state.approvals.find((a) => a.status === "pending");
    if (first) openApprovalModal(first);
  });

  document.querySelectorAll("[data-close-modal]").forEach((btn) => {
    btn.addEventListener("click", () => $(btn.dataset.closeModal).classList.add("hidden"));
  });

  $("btn-apr-enter").addEventListener("click", () => submitApproval("approve"));
  $("btn-apr-down-enter").addEventListener("click", () =>
    submitApproval("custom_keys", { keys: ["down", "enter"] })
  );
  $("btn-apr-y").addEventListener("click", () => submitApproval("approve_y"));
  $("btn-apr-esc").addEventListener("click", () => submitApproval("reject"));
  $("btn-apr-n").addEventListener("click", () => submitApproval("reject_n"));
  $("btn-apr-custom-send").addEventListener("click", () => {
    const text = $("apr-custom-input").value;
    if (!text) return;
    submitApproval("custom_text", { text });
  });
  $("btn-apr-view-term").addEventListener("click", () => {
    if (state.activeApproval) openTerminalDrawer(state.activeApproval.bot_id);
  });

  // 设置窗口交互
  document.querySelectorAll(".wx-settings-tab").forEach((btn) => {
    btn.addEventListener("click", () => switchSettingsTab(btn.dataset.settingsTab));
  });
  $("btn-recheck-health").addEventListener("click", async () => {
    await loadConfigAndHealth();
    showToast("已刷新连接状态");
  });
  $("btn-settings-add-bot").addEventListener("click", () => {
    $("modal-add-bot").classList.remove("hidden");
  });
  document.querySelectorAll('input[name="cfg-runtime"]').forEach((r) => {
    r.addEventListener("change", syncSettingsModeRows);
  });
  document.querySelectorAll('input[name="cfg-session-mode"]').forEach((r) => {
    r.addEventListener("change", syncSettingsModeRows);
  });
  $("form-session-config").addEventListener("submit", async (e) => {
    e.preventDefault();
    const checkedRt = document.querySelector('input[name="cfg-runtime"]:checked');
    const runtime = checkedRt ? checkedRt.value : "herdr";
    const checked = document.querySelector('input[name="cfg-session-mode"]:checked');
    const mode = checked ? checked.value : "isolated";
    try {
      const res = await api("/api/config/session-mode", {
        method: "POST",
        body: JSON.stringify({
          runtime,
          session_mode: mode,
          session_name: $("cfg-session-name").value.trim() || null,
          shared_container: $("cfg-shared-container").value,
          persist: $("cfg-persist").checked,
        }),
      });
      state.health = res.health;
      await loadConfigAndHealth();
      await loadBotsAndRooms();
      showToast(`已切换为 ${res.herdr.runtime} (${res.herdr.session_mode})`);
    } catch (err) {
      showToast(err.message, true);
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
      switchMainNav("chats");
      await selectRoom(res.dm_room.id);
    } catch (err) {
      showToast(err.message, true);
    }
  });

  // 发起群聊 / 添加群成员表单
  $("picker-filter").addEventListener("input", (e) => {
    state.pickerFilter = e.target.value;
    renderMemberPicker();
  });

  $("form-new-group").addEventListener("submit", async (e) => {
    e.preventDefault();
    const ids = Array.from(pickerSelectedSet);
    if (state.pickerMode === "add_members") {
      if (ids.length === 0) {
        showToast("请至少选择一位 Bot", true);
        return;
      }
      try {
        for (const botId of ids) {
          await api(`/api/rooms/${encodeURIComponent(state.activeRoomId)}/members`, {
            method: "POST",
            body: JSON.stringify({ bot_id: botId }),
          });
        }
        await loadBotsAndRooms();
        $("modal-new-group").classList.add("hidden");
        renderInfoDrawer();
        showToast(`已添加 ${ids.length} 位群成员`);
      } catch (err) {
        showToast(err.message, true);
      }
      return;
    }

    const name = $("group-name-input").value.trim();
    if (!name) {
      showToast("请输入群聊名称", true);
      return;
    }
    try {
      const res = await api("/api/rooms", {
        method: "POST",
        body: JSON.stringify({
          name,
          cwd: $("group-cwd-input").value.trim() || null,
          member_ids: ids,
        }),
      });
      await loadBotsAndRooms();
      $("modal-new-group").classList.add("hidden");
      showToast(`已创建群聊：${res.room.name}`);
      switchMainNav("chats");
      await selectRoom(res.room.id);
    } catch (err) {
      showToast(err.message, true);
    }
  });
}

bootstrap().catch((err) => {
  console.error(err);
  showToast(`初始化失败: ${err.message}`, true);
});
