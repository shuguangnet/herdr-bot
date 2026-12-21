use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use regex::Regex;

use crate::models::{BotRecord, RoomKind, RoomRecord};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteDecision {
    /// 需要被并行唤醒的目标 Bot ID 列表（已去重、保留提及顺序）
    pub target_bot_ids: Vec<String>,
    /// 原始解析到的所有合法 @token（小写，不含 @）
    pub raw_mentions: Vec<String>,
    /// 群聊中被提及但不在当前群成员中的 @token
    pub unknown_mentions: Vec<String>,
    /// 是否触发了 @all / @everyone
    pub is_broadcast: bool,
}

/// 从消息正文中提取 `@mention` token（忽略围栏代码块、行内代码与邮箱地址）
pub fn extract_mentions(text: &str) -> Vec<String> {
    let stripped = strip_code_segments(text);
    let re = mention_regex();
    let mut seen = HashSet::new();
    let mut tokens = Vec::new();

    for mat in re.find_iter(&stripped) {
        let start = mat.start();
        // 过滤邮箱或标识符中间的 @（例如 foo@bar.com、a_b@c），但允许空白、标点、中文字符紧跟 @
        if start > 0 {
            if let Some(prev) = stripped[..start].chars().next_back() {
                if prev.is_ascii_alphanumeric() || matches!(prev, '_' | '-' | '.' | '+') {
                    continue;
                }
            }
        }
        let token = mat.as_str()[1..].to_ascii_lowercase();
        if seen.insert(token.clone()) {
            tokens.push(token);
        }
    }

    tokens
}

/// 根据会话类型（DM / Group）、群成员与消息内容决定目标 Bot 列表
pub fn route_message(room: &RoomRecord, bots: &[BotRecord], content: &str) -> RouteDecision {
    let raw_mentions = extract_mentions(content);

    // 1v1 单聊直接路由给对应 Bot，无需 @
    if room.kind == RoomKind::Dm {
        let target_bot_ids = room
            .dm_bot_id
            .clone()
            .into_iter()
            .filter(|id| bots.iter().any(|b| &b.id == id))
            .collect();
        return RouteDecision {
            target_bot_ids,
            raw_mentions,
            unknown_mentions: vec![],
            is_broadcast: false,
        };
    }

    // 群聊仅在显式 @mention 时触发，支持单消息并行呼叫多个 Bot 或 @all
    let member_set: HashSet<&str> = room.member_ids.iter().map(String::as_str).collect();
    let mut alias_map: HashMap<String, String> = HashMap::new();
    for bot in bots {
        if member_set.contains(bot.id.as_str()) {
            alias_map.insert(bot.id.to_ascii_lowercase(), bot.id.clone());
            alias_map.insert(bot.agent_name.to_ascii_lowercase(), bot.id.clone());
        }
    }

    let mut target_bot_ids = Vec::new();
    let mut target_seen = HashSet::new();
    let mut unknown_mentions = Vec::new();
    let mut is_broadcast = false;

    for token in &raw_mentions {
        if token == "all" || token == "everyone" {
            is_broadcast = true;
            for member_id in &room.member_ids {
                if target_seen.insert(member_id.clone()) {
                    target_bot_ids.push(member_id.clone());
                }
            }
            continue;
        }

        if let Some(bot_id) = alias_map.get(token) {
            if target_seen.insert(bot_id.clone()) {
                target_bot_ids.push(bot_id.clone());
            }
        } else {
            unknown_mentions.push(token.clone());
        }
    }

    RouteDecision {
        target_bot_ids,
        raw_mentions,
        unknown_mentions,
        is_broadcast,
    }
}

fn mention_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"@[A-Za-z][A-Za-z0-9_-]{0,31}").unwrap())
}

/// 剥离 Markdown 围栏代码块与行内代码，避免把代码片段里的装饰器/示例 @ 误判为呼叫 Bot
fn strip_code_segments(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;

    while !rest.is_empty() {
        if rest.starts_with("```") {
            let after_open = &rest[3..];
            if let Some(end_idx) = after_open.find("```") {
                out.push(' ');
                rest = &after_open[end_idx + 3..];
                continue;
            } else {
                // 未闭合的代码块直接跳过剩余部分
                break;
            }
        }

        if rest.starts_with('`') {
            let after_open = &rest[1..];
            if let Some(end_idx) = after_open.find('`') {
                out.push(' ');
                rest = &after_open[end_idx + 1..];
                continue;
            }
        }

        if let Some(ch) = rest.chars().next() {
            out.push(ch);
            rest = &rest[ch.len_utf8()..];
        } else {
            break;
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{derive_agent_name, BotKind, BotStatus};

    fn sample_bot(id: &str, kind: BotKind) -> BotRecord {
        BotRecord {
            id: id.into(),
            display_name: id.into(),
            role: "coder".into(),
            kind,
            description: String::new(),
            system_prompt: String::new(),
            extra_args: vec![],
            cwd: "/tmp".into(),
            agent_name: derive_agent_name(id),
            pane_id: None,
            workspace_id: None,
            tab_id: None,
            status: BotStatus::Idle,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    fn group_room(members: &[&str]) -> RoomRecord {
        RoomRecord {
            id: "grp-1".into(),
            kind: RoomKind::Group,
            name: "研发群".into(),
            cwd: "/tmp".into(),
            dm_bot_id: None,
            member_ids: members.iter().map(|s| s.to_string()).collect(),
            last_message_preview: None,
            last_message_at: None,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    #[test]
    fn dm_routes_directly_without_mention() {
        let bots = vec![sample_bot("lead", BotKind::Agy)];
        let dm = RoomRecord {
            id: "dm-lead".into(),
            kind: RoomKind::Dm,
            name: "Lead".into(),
            cwd: "/tmp".into(),
            dm_bot_id: Some("lead".into()),
            member_ids: vec!["lead".into()],
            last_message_preview: None,
            last_message_at: None,
            created_at: String::new(),
            updated_at: String::new(),
        };
        let decision = route_message(&dm, &bots, "帮我拆解一下需求");
        assert_eq!(decision.target_bot_ids, vec!["lead"]);
        assert!(decision.unknown_mentions.is_empty());
    }

    #[test]
    fn group_routes_parallel_mentions_deduped_and_ordered() {
        let bots = vec![
            sample_bot("lead", BotKind::Agy),
            sample_bot("coder-opencode", BotKind::Opencode),
            sample_bot("rev-codex", BotKind::Codex),
            sample_bot("rev-claude", BotKind::Claude),
        ];
        let room = group_room(&["lead", "coder-opencode", "rev-codex", "rev-claude"]);

        let decision = route_message(
            &room,
            &bots,
            "请@rev-codex 和 @REV-CLAUDE 并行审查，最后再抄送 @rev-codex",
        );
        assert_eq!(decision.target_bot_ids, vec!["rev-codex", "rev-claude"]);
        assert!(decision.unknown_mentions.is_empty());
        assert!(!decision.is_broadcast);
    }

    #[test]
    fn group_supports_at_all_broadcast() {
        let bots = vec![
            sample_bot("lead", BotKind::Agy),
            sample_bot("coder-opencode", BotKind::Opencode),
        ];
        let room = group_room(&["lead", "coder-opencode"]);
        let decision = route_message(&room, &bots, "@all 同步一下当前进度");
        assert_eq!(decision.target_bot_ids, vec!["lead", "coder-opencode"]);
        assert!(decision.is_broadcast);
    }

    #[test]
    fn ignore_emails_and_code_blocks() {
        let bots = vec![
            sample_bot("coder-opencode", BotKind::Opencode),
            sample_bot("rev-codex", BotKind::Codex),
        ];
        let room = group_room(&["coder-opencode", "rev-codex"]);
        let text = "联系 alice@rev-codex.dev，或者看 `@rev-codex`：\n```python\n@rev-codex\ndef f(): pass\n```\n真正呼叫 @coder-opencode";
        let decision = route_message(&room, &bots, text);
        assert_eq!(decision.target_bot_ids, vec!["coder-opencode"]);
        assert!(decision.unknown_mentions.is_empty());
    }

    #[test]
    fn group_reports_unknown_and_non_member_mentions() {
        let bots = vec![
            sample_bot("lead", BotKind::Agy),
            sample_bot("rev-claude", BotKind::Claude),
        ];
        let room = group_room(&["lead"]);
        let decision = route_message(&room, &bots, "@rev-claude @ghost 看一下");
        assert!(decision.target_bot_ids.is_empty());
        assert_eq!(decision.unknown_mentions, vec!["rev-claude", "ghost"]);
    }

    #[test]
    fn group_without_mentions_triggers_nobody() {
        let bots = vec![sample_bot("lead", BotKind::Agy)];
        let room = group_room(&["lead"]);
        let decision = route_message(&room, &bots, "大家随便聊聊，不要唤醒机器人");
        assert!(decision.target_bot_ids.is_empty());
        assert!(decision.raw_mentions.is_empty());
    }
}
