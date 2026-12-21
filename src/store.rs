use std::path::Path;
use std::sync::Mutex;

use anyhow::{bail, Context, Result};
use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;
use uuid::Uuid;

use crate::config::BotProfileConfig;
use crate::models::{
    derive_agent_name, is_valid_bot_id, ApprovalRecord, ApprovalStatus, BotKind, BotRecord,
    BotStatus, MessageRecord, RoomKind, RoomRecord, SenderType,
};

pub struct Store {
    conn: Mutex<Connection>,
}

impl Store {
    pub fn open(db_path: &Path) -> Result<Self> {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("创建数据库目录失败: {}", parent.display()))?;
        }
        let conn = Connection::open(db_path)
            .with_context(|| format!("打开 SQLite 数据库失败: {}", db_path.display()))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;

        let store = Self {
            conn: Mutex::new(conn),
        };
        store.init_schema()?;
        Ok(store)
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        let store = Self {
            conn: Mutex::new(conn),
        };
        store.init_schema()?;
        Ok(store)
    }

    fn init_schema(&self) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS bots (
                id TEXT PRIMARY KEY,
                display_name TEXT NOT NULL,
                role TEXT NOT NULL,
                kind TEXT NOT NULL,
                description TEXT NOT NULL DEFAULT '',
                system_prompt TEXT NOT NULL DEFAULT '',
                extra_args_json TEXT NOT NULL DEFAULT '[]',
                cwd TEXT NOT NULL,
                agent_name TEXT NOT NULL UNIQUE,
                pane_id TEXT,
                workspace_id TEXT,
                tab_id TEXT,
                status TEXT NOT NULL DEFAULT 'offline',
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS rooms (
                id TEXT PRIMARY KEY,
                kind TEXT NOT NULL,
                name TEXT NOT NULL,
                cwd TEXT NOT NULL,
                dm_bot_id TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS room_members (
                room_id TEXT NOT NULL,
                bot_id TEXT NOT NULL,
                last_seen_message_id INTEGER NOT NULL DEFAULT 0,
                joined_at TEXT NOT NULL,
                PRIMARY KEY (room_id, bot_id),
                FOREIGN KEY (room_id) REFERENCES rooms(id) ON DELETE CASCADE,
                FOREIGN KEY (bot_id) REFERENCES bots(id) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS messages (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                room_id TEXT NOT NULL,
                sender_type TEXT NOT NULL,
                sender_id TEXT NOT NULL,
                sender_name TEXT NOT NULL,
                content TEXT NOT NULL,
                mentions_json TEXT NOT NULL DEFAULT '[]',
                meta_json TEXT NOT NULL DEFAULT '{}',
                created_at TEXT NOT NULL,
                FOREIGN KEY (room_id) REFERENCES rooms(id) ON DELETE CASCADE
            );

            CREATE INDEX IF NOT EXISTS idx_messages_room_id ON messages(room_id, id);

            CREATE TABLE IF NOT EXISTS approvals (
                id TEXT PRIMARY KEY,
                bot_id TEXT NOT NULL,
                room_id TEXT,
                pane_id TEXT,
                terminal_snapshot TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'pending',
                resolution TEXT,
                created_at TEXT NOT NULL,
                resolved_at TEXT,
                FOREIGN KEY (bot_id) REFERENCES bots(id) ON DELETE CASCADE
            );

            CREATE INDEX IF NOT EXISTS idx_approvals_status ON approvals(status, created_at);
            "#,
        )?;
        Ok(())
    }

    /// 按配置初始化默认 Bots、每个 Bot 的 1v1 DM，以及默认研发群聊（若尚无群聊）
    pub fn seed_defaults(&self, profiles: &[BotProfileConfig], default_cwd: &str) -> Result<()> {
        let mut created_ids = Vec::new();
        for profile in profiles {
            if self.get_bot(&profile.id)?.is_none() {
                let cwd = profile
                    .cwd
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(default_cwd);
                let bot = self.create_bot(
                    &profile.id,
                    &profile.display_name,
                    &profile.role,
                    profile.kind,
                    &profile.description,
                    &profile.system_prompt,
                    &profile.extra_args,
                    cwd,
                )?;
                created_ids.push(bot.id);
            } else {
                self.ensure_dm_room_for_bot(&profile.id)?;
            }
        }

        // 如果系统里没有任何群聊，创建一个默认研发协作群，方便开箱即用
        let rooms = self.list_rooms()?;
        let has_group = rooms.iter().any(|r| r.kind == RoomKind::Group);
        if !has_group {
            let member_ids: Vec<String> = self
                .list_bots()?
                .into_iter()
                .map(|b| b.id)
                .collect();
            if !member_ids.is_empty() {
                let room = self.create_group_room(
                    "herdr-team 协作群",
                    default_cwd,
                    &member_ids,
                )?;
                let member_hints = member_ids
                    .iter()
                    .map(|id| format!("@{}", id))
                    .collect::<Vec<_>>()
                    .join(" ");
                self.insert_message(
                    &room.id,
                    SenderType::System,
                    "system",
                    "系统",
                    &format!(
                        "欢迎来到默认协作群！你可以使用 {} 精准呼叫单个或多个 Bot 并行协作，或使用 @all 广播给全员。",
                        member_hints
                    ),
                    &[],
                    serde_json::json!({"kind": "welcome"}),
                )?;
            }
        }

        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_bot(
        &self,
        id: &str,
        display_name: &str,
        role: &str,
        kind: BotKind,
        description: &str,
        system_prompt: &str,
        extra_args: &[String],
        cwd: &str,
    ) -> Result<BotRecord> {
        if !is_valid_bot_id(id) {
            bail!(
                "无效的 Bot ID '{}'：必须以小写字母开头，仅含小写字母/数字/下划线/短横线，且长度 <= 32",
                id
            );
        }
        let now = Utc::now().to_rfc3339();
        let agent_name = derive_agent_name(id);
        let extra_args_json = serde_json::to_string(extra_args)?;

        {
            let conn = self.conn.lock().unwrap();
            let exists: Option<String> = conn
                .query_row("SELECT id FROM bots WHERE id = ?1", params![id], |r| r.get(0))
                .optional()?;
            if exists.is_some() {
                bail!("Bot ID '{}' 已存在", id);
            }

            conn.execute(
                r#"
                INSERT INTO bots (
                    id, display_name, role, kind, description, system_prompt,
                    extra_args_json, cwd, agent_name, status, created_at, updated_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'offline', ?10, ?10)
                "#,
                params![
                    id,
                    display_name.trim(),
                    role.trim(),
                    kind.as_str(),
                    description.trim(),
                    system_prompt.trim(),
                    extra_args_json,
                    cwd,
                    agent_name,
                    now
                ],
            )?;
        }

        self.ensure_dm_room_for_bot(id)?;
        self.get_bot(id)?
            .ok_or_else(|| anyhow::anyhow!("创建 Bot 后读取失败"))
    }

    pub fn ensure_dm_room_for_bot(&self, bot_id: &str) -> Result<RoomRecord> {
        let bot = self
            .get_bot(bot_id)?
            .ok_or_else(|| anyhow::anyhow!("Bot '{}' 不存在", bot_id))?;

        let existing_id: Option<String> = {
            let conn = self.conn.lock().unwrap();
            conn.query_row(
                "SELECT id FROM rooms WHERE kind = 'dm' AND dm_bot_id = ?1",
                params![bot_id],
                |r| r.get(0),
            )
            .optional()?
        };

        if let Some(room_id) = existing_id {
            return self
                .get_room(&room_id)?
                .ok_or_else(|| anyhow::anyhow!("DM 会话读取失败"));
        }

        let room_id = format!("dm-{}", bot_id);
        let now = Utc::now().to_rfc3339();
        {
            let conn = self.conn.lock().unwrap();
            conn.execute(
                r#"
                INSERT INTO rooms (id, kind, name, cwd, dm_bot_id, created_at, updated_at)
                VALUES (?1, 'dm', ?2, ?3, ?4, ?5, ?5)
                "#,
                params![room_id, bot.display_name, bot.cwd, bot.id, now],
            )?;
            conn.execute(
                r#"
                INSERT OR IGNORE INTO room_members (room_id, bot_id, last_seen_message_id, joined_at)
                VALUES (?1, ?2, 0, ?3)
                "#,
                params![room_id, bot.id, now],
            )?;
        }

        self.get_room(&room_id)?
            .ok_or_else(|| anyhow::anyhow!("创建 DM 后读取失败"))
    }

    pub fn delete_bot(&self, bot_id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        // 同时删除其专属 DM 房间
        conn.execute(
            "DELETE FROM rooms WHERE kind = 'dm' AND dm_bot_id = ?1",
            params![bot_id],
        )?;
        let affected = conn.execute("DELETE FROM bots WHERE id = ?1", params![bot_id])?;
        if affected == 0 {
            bail!("Bot '{}' 不存在", bot_id);
        }
        Ok(())
    }

    pub fn list_bots(&self) -> Result<Vec<BotRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            r#"
            SELECT id, display_name, role, kind, description, system_prompt,
                   extra_args_json, cwd, agent_name, pane_id, workspace_id, tab_id,
                   status, created_at, updated_at
            FROM bots
            ORDER BY created_at ASC, id ASC
            "#,
        )?;
        let rows = stmt.query_map([], map_bot_row)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn get_bot(&self, bot_id: &str) -> Result<Option<BotRecord>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            r#"
            SELECT id, display_name, role, kind, description, system_prompt,
                   extra_args_json, cwd, agent_name, pane_id, workspace_id, tab_id,
                   status, created_at, updated_at
            FROM bots
            WHERE id = ?1
            "#,
            params![bot_id],
            map_bot_row,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn update_bot_binding(
        &self,
        bot_id: &str,
        pane_id: Option<&str>,
        workspace_id: Option<&str>,
        tab_id: Option<&str>,
        status: BotStatus,
    ) -> Result<BotRecord> {
        let now = Utc::now().to_rfc3339();
        {
            let conn = self.conn.lock().unwrap();
            conn.execute(
                r#"
                UPDATE bots
                SET pane_id = ?2, workspace_id = ?3, tab_id = ?4, status = ?5, updated_at = ?6
                WHERE id = ?1
                "#,
                params![bot_id, pane_id, workspace_id, tab_id, status.as_str(), now],
            )?;
        }
        self.get_bot(bot_id)?
            .ok_or_else(|| anyhow::anyhow!("Bot '{}' 不存在", bot_id))
    }

    pub fn update_bot_status(&self, bot_id: &str, status: BotStatus) -> Result<BotRecord> {
        let now = Utc::now().to_rfc3339();
        {
            let conn = self.conn.lock().unwrap();
            conn.execute(
                "UPDATE bots SET status = ?2, updated_at = ?3 WHERE id = ?1",
                params![bot_id, status.as_str(), now],
            )?;
        }
        self.get_bot(bot_id)?
            .ok_or_else(|| anyhow::anyhow!("Bot '{}' 不存在", bot_id))
    }

    pub fn reset_all_bot_bindings(&self) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE bots SET pane_id = NULL, workspace_id = NULL, tab_id = NULL, status = 'offline', updated_at = ?1",
            params![now],
        )?;
        Ok(())
    }

    pub fn create_group_room(
        &self,
        name: &str,
        cwd: &str,
        member_ids: &[String],
    ) -> Result<RoomRecord> {
        if name.trim().is_empty() {
            bail!("群聊名称不能为空");
        }
        let room_id = format!("grp-{}", &Uuid::new_v4().to_string()[..8]);
        let now = Utc::now().to_rfc3339();

        {
            let conn = self.conn.lock().unwrap();
            conn.execute(
                r#"
                INSERT INTO rooms (id, kind, name, cwd, dm_bot_id, created_at, updated_at)
                VALUES (?1, 'group', ?2, ?3, NULL, ?4, ?4)
                "#,
                params![room_id, name.trim(), cwd, now],
            )?;

            for bot_id in member_ids {
                let exists: Option<String> = conn
                    .query_row("SELECT id FROM bots WHERE id = ?1", params![bot_id], |r| {
                        r.get(0)
                    })
                    .optional()?;
                if exists.is_none() {
                    bail!("无法添加不存在的 Bot '{}' 到群聊", bot_id);
                }
                conn.execute(
                    r#"
                    INSERT OR IGNORE INTO room_members (room_id, bot_id, last_seen_message_id, joined_at)
                    VALUES (?1, ?2, 0, ?3)
                    "#,
                    params![room_id, bot_id, now],
                )?;
            }
        }

        self.get_room(&room_id)?
            .ok_or_else(|| anyhow::anyhow!("创建群聊后读取失败"))
    }

    pub fn add_room_member(&self, room_id: &str, bot_id: &str) -> Result<RoomRecord> {
        let room = self
            .get_room(room_id)?
            .ok_or_else(|| anyhow::anyhow!("群聊 '{}' 不存在", room_id))?;
        if room.kind != RoomKind::Group {
            bail!("私聊不允许添加新成员");
        }
        if self.get_bot(bot_id)?.is_none() {
            bail!("Bot '{}' 不存在", bot_id);
        }

        let now = Utc::now().to_rfc3339();
        {
            let conn = self.conn.lock().unwrap();
            let latest_msg_id: i64 = conn
                .query_row(
                    "SELECT COALESCE(MAX(id), 0) FROM messages WHERE room_id = ?1",
                    params![room_id],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            conn.execute(
                r#"
                INSERT OR IGNORE INTO room_members (room_id, bot_id, last_seen_message_id, joined_at)
                VALUES (?1, ?2, ?3, ?4)
                "#,
                params![room_id, bot_id, latest_msg_id, now],
            )?;
            conn.execute(
                "UPDATE rooms SET updated_at = ?2 WHERE id = ?1",
                params![room_id, now],
            )?;
        }

        self.get_room(room_id)?
            .ok_or_else(|| anyhow::anyhow!("群聊读取失败"))
    }

    pub fn remove_room_member(&self, room_id: &str, bot_id: &str) -> Result<RoomRecord> {
        let room = self
            .get_room(room_id)?
            .ok_or_else(|| anyhow::anyhow!("群聊 '{}' 不存在", room_id))?;
        if room.kind != RoomKind::Group {
            bail!("私聊不允许移除成员");
        }

        let now = Utc::now().to_rfc3339();
        {
            let conn = self.conn.lock().unwrap();
            conn.execute(
                "DELETE FROM room_members WHERE room_id = ?1 AND bot_id = ?2",
                params![room_id, bot_id],
            )?;
            conn.execute(
                "UPDATE rooms SET updated_at = ?2 WHERE id = ?1",
                params![room_id, now],
            )?;
        }

        self.get_room(room_id)?
            .ok_or_else(|| anyhow::anyhow!("群聊读取失败"))
    }

    pub fn list_rooms(&self) -> Result<Vec<RoomRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            r#"
            SELECT id, kind, name, cwd, dm_bot_id, created_at, updated_at
            FROM rooms
            ORDER BY CASE WHEN kind = 'group' THEN 0 ELSE 1 END, updated_at DESC, name ASC
            "#,
        )?;
        let basic_rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let mut rooms = Vec::with_capacity(basic_rows.len());
        for (id, kind, name, cwd, dm_bot_id, created_at, updated_at) in basic_rows {
            let member_ids = fetch_member_ids(&conn, &id)?;
            let (last_message_preview, last_message_at) = fetch_last_message_preview(&conn, &id)?;
            rooms.push(RoomRecord {
                id,
                kind: RoomKind::parse(&kind),
                name,
                cwd,
                dm_bot_id,
                member_ids,
                last_message_preview,
                last_message_at,
                created_at,
                updated_at,
            });
        }
        Ok(rooms)
    }

    pub fn get_room(&self, room_id: &str) -> Result<Option<RoomRecord>> {
        let conn = self.conn.lock().unwrap();
        let row = conn
            .query_row(
                "SELECT id, kind, name, cwd, dm_bot_id, created_at, updated_at FROM rooms WHERE id = ?1",
                params![room_id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, String>(6)?,
                    ))
                },
            )
            .optional()?;

        match row {
            None => Ok(None),
            Some((id, kind, name, cwd, dm_bot_id, created_at, updated_at)) => {
                let member_ids = fetch_member_ids(&conn, &id)?;
                let (last_message_preview, last_message_at) =
                    fetch_last_message_preview(&conn, &id)?;
                Ok(Some(RoomRecord {
                    id,
                    kind: RoomKind::parse(&kind),
                    name,
                    cwd,
                    dm_bot_id,
                    member_ids,
                    last_message_preview,
                    last_message_at,
                    created_at,
                    updated_at,
                }))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn insert_message(
        &self,
        room_id: &str,
        sender_type: SenderType,
        sender_id: &str,
        sender_name: &str,
        content: &str,
        mentions: &[String],
        meta: Value,
    ) -> Result<MessageRecord> {
        let now = Utc::now().to_rfc3339();
        let mentions_json = serde_json::to_string(mentions)?;
        let meta_json = serde_json::to_string(&meta)?;

        let id = {
            let conn = self.conn.lock().unwrap();
            conn.execute(
                r#"
                INSERT INTO messages (
                    room_id, sender_type, sender_id, sender_name, content,
                    mentions_json, meta_json, created_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                "#,
                params![
                    room_id,
                    sender_type.as_str(),
                    sender_id,
                    sender_name,
                    content,
                    mentions_json,
                    meta_json,
                    now
                ],
            )?;
            let id = conn.last_insert_rowid();
            conn.execute(
                "UPDATE rooms SET updated_at = ?2 WHERE id = ?1",
                params![room_id, now],
            )?;
            id
        };

        Ok(MessageRecord {
            id,
            room_id: room_id.to_string(),
            sender_type,
            sender_id: sender_id.to_string(),
            sender_name: sender_name.to_string(),
            content: content.to_string(),
            mentions: mentions.to_vec(),
            meta,
            created_at: now,
        })
    }

    pub fn list_messages(&self, room_id: &str, limit: usize) -> Result<Vec<MessageRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            r#"
            SELECT id, room_id, sender_type, sender_id, sender_name, content,
                   mentions_json, meta_json, created_at
            FROM (
                SELECT * FROM messages WHERE room_id = ?1 ORDER BY id DESC LIMIT ?2
            )
            ORDER BY id ASC
            "#,
        )?;
        let rows = stmt.query_map(params![room_id, limit as i64], map_message_row)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// 获取某 Bot 在指定群里自上次已读之后的增量消息（最多返回最近 limit 条）
    pub fn list_delta_messages_for_bot(
        &self,
        room_id: &str,
        bot_id: &str,
        up_to_message_id: i64,
        limit: usize,
    ) -> Result<Vec<MessageRecord>> {
        let conn = self.conn.lock().unwrap();
        let last_seen: i64 = conn
            .query_row(
                "SELECT last_seen_message_id FROM room_members WHERE room_id = ?1 AND bot_id = ?2",
                params![room_id, bot_id],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(0);

        let mut stmt = conn.prepare(
            r#"
            SELECT id, room_id, sender_type, sender_id, sender_name, content,
                   mentions_json, meta_json, created_at
            FROM (
                SELECT * FROM messages
                WHERE room_id = ?1 AND id > ?2 AND id <= ?3
                ORDER BY id DESC
                LIMIT ?4
            )
            ORDER BY id ASC
            "#,
        )?;
        let rows = stmt.query_map(
            params![room_id, last_seen, up_to_message_id, limit as i64],
            map_message_row,
        )?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn mark_bot_seen(&self, room_id: &str, bot_id: &str, message_id: i64) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            r#"
            UPDATE room_members
            SET last_seen_message_id = MAX(last_seen_message_id, ?3)
            WHERE room_id = ?1 AND bot_id = ?2
            "#,
            params![room_id, bot_id, message_id],
        )?;
        Ok(())
    }

    /// 创建或更新一个 pending 审批单（同一 Bot 只保持一条未决审批，避免刷屏弹窗）
    pub fn upsert_pending_approval(
        &self,
        bot_id: &str,
        room_id: Option<&str>,
        pane_id: Option<&str>,
        terminal_snapshot: &str,
    ) -> Result<(ApprovalRecord, bool)> {
        let now = Utc::now().to_rfc3339();
        let existing_id: Option<String> = {
            let conn = self.conn.lock().unwrap();
            conn.query_row(
                "SELECT id FROM approvals WHERE bot_id = ?1 AND status = 'pending' ORDER BY created_at DESC LIMIT 1",
                params![bot_id],
                |r| r.get(0),
            )
            .optional()?
        };

        if let Some(id) = existing_id {
            {
                let conn = self.conn.lock().unwrap();
                conn.execute(
                    "UPDATE approvals SET terminal_snapshot = ?2, pane_id = COALESCE(?3, pane_id), room_id = COALESCE(?4, room_id) WHERE id = ?1",
                    params![id, terminal_snapshot, pane_id, room_id],
                )?;
            }
            let record = self
                .get_approval(&id)?
                .ok_or_else(|| anyhow::anyhow!("读取审批单失败"))?;
            return Ok((record, false));
        }

        let id = format!("apr-{}", &Uuid::new_v4().to_string()[..8]);
        {
            let conn = self.conn.lock().unwrap();
            conn.execute(
                r#"
                INSERT INTO approvals (
                    id, bot_id, room_id, pane_id, terminal_snapshot, status, created_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, 'pending', ?6)
                "#,
                params![id, bot_id, room_id, pane_id, terminal_snapshot, now],
            )?;
        }
        let record = self
            .get_approval(&id)?
            .ok_or_else(|| anyhow::anyhow!("创建审批单后读取失败"))?;
        Ok((record, true))
    }

    pub fn resolve_approval(
        &self,
        approval_id: &str,
        status: ApprovalStatus,
        resolution: &str,
    ) -> Result<ApprovalRecord> {
        let now = Utc::now().to_rfc3339();
        {
            let conn = self.conn.lock().unwrap();
            let updated = conn.execute(
                "UPDATE approvals SET status = ?2, resolution = ?3, resolved_at = ?4 WHERE id = ?1",
                params![approval_id, status.as_str(), resolution, now],
            )?;
            if updated == 0 {
                bail!("审批单 '{}' 不存在", approval_id);
            }
        }
        self.get_approval(approval_id)?
            .ok_or_else(|| anyhow::anyhow!("审批单读取失败"))
    }

    pub fn auto_resolve_pending_for_bot(&self, bot_id: &str, reason: &str) -> Result<Vec<ApprovalRecord>> {
        let pending_ids: Vec<String> = {
            let conn = self.conn.lock().unwrap();
            let mut stmt = conn.prepare(
                "SELECT id FROM approvals WHERE bot_id = ?1 AND status = 'pending'",
            )?;
            let rows = stmt.query_map(params![bot_id], |r| r.get::<_, String>(0))?;
            rows.collect::<std::result::Result<Vec<_>, _>>()?
        };

        let mut resolved = Vec::new();
        for id in pending_ids {
            resolved.push(self.resolve_approval(&id, ApprovalStatus::Resolved, reason)?);
        }
        Ok(resolved)
    }

    pub fn get_approval(&self, approval_id: &str) -> Result<Option<ApprovalRecord>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            r#"
            SELECT a.id, a.bot_id, COALESCE(b.display_name, a.bot_id), a.room_id, a.pane_id,
                   a.terminal_snapshot, a.status, a.resolution, a.created_at, a.resolved_at
            FROM approvals a
            LEFT JOIN bots b ON b.id = a.bot_id
            WHERE a.id = ?1
            "#,
            params![approval_id],
            map_approval_row,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn list_approvals(&self, only_pending: bool) -> Result<Vec<ApprovalRecord>> {
        let conn = self.conn.lock().unwrap();
        let sql = if only_pending {
            r#"
            SELECT a.id, a.bot_id, COALESCE(b.display_name, a.bot_id), a.room_id, a.pane_id,
                   a.terminal_snapshot, a.status, a.resolution, a.created_at, a.resolved_at
            FROM approvals a
            LEFT JOIN bots b ON b.id = a.bot_id
            WHERE a.status = 'pending'
            ORDER BY a.created_at DESC
            "#
        } else {
            r#"
            SELECT a.id, a.bot_id, COALESCE(b.display_name, a.bot_id), a.room_id, a.pane_id,
                   a.terminal_snapshot, a.status, a.resolution, a.created_at, a.resolved_at
            FROM approvals a
            LEFT JOIN bots b ON b.id = a.bot_id
            ORDER BY a.created_at DESC
            LIMIT 50
            "#
        };
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map([], map_approval_row)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }
}

fn fetch_member_ids(conn: &Connection, room_id: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT bot_id FROM room_members WHERE room_id = ?1 ORDER BY joined_at ASC, bot_id ASC",
    )?;
    let rows = stmt.query_map(params![room_id], |r| r.get::<_, String>(0))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

fn fetch_last_message_preview(
    conn: &Connection,
    room_id: &str,
) -> Result<(Option<String>, Option<String>)> {
    let row = conn
        .query_row(
            "SELECT sender_name, content, created_at FROM messages WHERE room_id = ?1 ORDER BY id DESC LIMIT 1",
            params![room_id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)),
        )
        .optional()?;
    Ok(match row {
        None => (None, None),
        Some((sender, content, created_at)) => {
            let one_line = content.replace('\n', " ");
            let trimmed: String = one_line.chars().take(64).collect();
            (Some(format!("{}: {}", sender, trimmed)), Some(created_at))
        }
    })
}

fn map_bot_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<BotRecord> {
    let kind_str: String = r.get(3)?;
    let extra_args_json: String = r.get(6)?;
    let status_str: String = r.get(12)?;
    Ok(BotRecord {
        id: r.get(0)?,
        display_name: r.get(1)?,
        role: r.get(2)?,
        kind: BotKind::parse(&kind_str).unwrap_or(BotKind::Opencode),
        description: r.get(4)?,
        system_prompt: r.get(5)?,
        extra_args: serde_json::from_str(&extra_args_json).unwrap_or_default(),
        cwd: r.get(7)?,
        agent_name: r.get(8)?,
        pane_id: r.get(9)?,
        workspace_id: r.get(10)?,
        tab_id: r.get(11)?,
        status: BotStatus::parse(&status_str),
        created_at: r.get(13)?,
        updated_at: r.get(14)?,
    })
}

fn map_message_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<MessageRecord> {
    let sender_type: String = r.get(2)?;
    let mentions_json: String = r.get(6)?;
    let meta_json: String = r.get(7)?;
    Ok(MessageRecord {
        id: r.get(0)?,
        room_id: r.get(1)?,
        sender_type: SenderType::parse(&sender_type),
        sender_id: r.get(3)?,
        sender_name: r.get(4)?,
        content: r.get(5)?,
        mentions: serde_json::from_str(&mentions_json).unwrap_or_default(),
        meta: serde_json::from_str(&meta_json).unwrap_or_else(|_| serde_json::json!({})),
        created_at: r.get(8)?,
    })
}

fn map_approval_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ApprovalRecord> {
    let status_str: String = r.get(6)?;
    Ok(ApprovalRecord {
        id: r.get(0)?,
        bot_id: r.get(1)?,
        bot_display_name: r.get(2)?,
        room_id: r.get(3)?,
        pane_id: r.get(4)?,
        terminal_snapshot: r.get(5)?,
        status: ApprovalStatus::parse(&status_str),
        resolution: r.get(7)?,
        created_at: r.get(8)?,
        resolved_at: r.get(9)?,
    })
}
