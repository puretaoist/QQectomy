//! 群提醒与 Bot 点名共用词边界，避免把邮箱、相似昵称当成提及。
use crate::models::Conversation;

// 提及实体放入已签名的正文，跨传输、转存、编辑不依赖另一条消息的到达顺序。
#[derive(Debug)]
pub(super) struct Entity<'a> {
    pub key: &'a str,
    pub label: &'a str,
    pub tail: &'a str,
    offset: usize,
}

pub(super) fn entities(body: &str) -> Result<Vec<Entity<'_>>, String> {
    let mut result = Vec::new();
    for (offset, _) in body.match_indices("@{") {
        let Some((raw, tail)) = body[offset + 2..].split_once('}') else {
            return Err("提及格式不完整".into());
        };
        let Some((key, label)) = raw.split_once('|') else {
            return Err("提及缺少公钥".into());
        };
        if result.len() >= 16
            || label.trim().is_empty()
            || label.chars().count() > 64
            || label.chars().any(|c| c.is_control() || "@{}|".contains(c))
            || (key == "all" && label != "所有人")
            || (key != "all"
                && (key.len() != 64
                    || !key
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())))
        {
            return Err("提及格式无效或过多".into());
        }
        result.push(Entity {
            key,
            label,
            tail,
            offset,
        });
    }
    Ok(result)
}

pub(super) fn validate(
    body: &str,
    sender: &str,
    members: &[String],
    owner: Option<&str>,
) -> Result<(), String> {
    validate_with_permissions(body, sender, members, owner == Some(sender))
}

pub(super) fn validate_with_permissions(
    body: &str,
    sender: &str,
    members: &[String],
    can_mention_all: bool,
) -> Result<(), String> {
    let mentions = entities(body)?;
    if mentions.is_empty() {
        return Ok(());
    }
    if !members.iter().any(|pk| pk == sender)
        || mentions.iter().any(|m| {
            if m.key == "all" {
                !can_mention_all
            } else {
                !members.iter().any(|pk| pk == m.key)
            }
        })
    {
        return Err("提及对象不在群内，或无权提醒所有人".into());
    }
    Ok(())
}

pub(super) fn addressed(body: &str, sender: &str, me: &str, group: Option<&Conversation>) -> bool {
    let Some(c) = group else { return false };
    validate_with_permissions(body, sender, &c.members, c.can_mention_all(sender)).is_ok()
        && entities(body).is_ok_and(|items| items.iter().any(|m| m.key == me || m.key == "all"))
}

pub(crate) fn plain(body: &str) -> String {
    let Ok(items) = entities(body) else {
        return body.to_owned();
    };
    let mut out = String::new();
    let mut start = 0;
    for m in items {
        out.push_str(&body[start..m.offset]);
        out.push('@');
        out.push_str(m.label);
        start = body.len() - m.tail.len();
    }
    out.push_str(&body[start..]);
    out
}

fn after_mention<'a>(body: &'a str, name: &str, inline: bool) -> Option<&'a str> {
    if name.is_empty() || body.starts_with('\x1e') {
        return None;
    }
    body.match_indices('@').find_map(|(index, _)| {
        let before = &body[..index];
        if !before.is_empty()
            && !before.eq_ignore_ascii_case("/ask")
            && (!inline
                || before.ends_with(|c: char| c.is_ascii_alphanumeric() || "._%+-/@".contains(c)))
        {
            return None;
        }
        let rest = strip_prefix_case_insensitive(&body[index + 1..], name)?;
        (rest.is_empty()
            || rest.starts_with(|c: char| {
                c.is_whitespace() || ",，:：、。！？!?；;)]）】".contains(c)
            }))
        .then_some(rest)
    })
}

#[cfg(test)]
pub(super) fn mentions_user(body: &str, display_name: &str, pubkey: &str) -> bool {
    let name = display_name.trim();
    [
        "所有人",
        "all",
        pubkey,
        if name == "我" { "" } else { name },
    ]
    .iter()
    .any(|target| after_mention(body, target, true).is_some())
}

/// 按 Telegram Privacy Mode 提取用户给 Bot 的提示词：
/// - 私聊：任意非空纯文本均可触发（自动剥离可选前缀 `@BotName` 或 `/ask`）；
/// - 群聊：只取明确点名之后的正文。
pub(super) fn extract_bot_prompt(body: &str, bot_name: &str, is_group: bool) -> Option<String> {
    let trimmed = body.trim();
    if trimmed.is_empty() || trimmed.starts_with('\x1e') {
        return None;
    }
    if let Some(after) = after_mention(trimmed, bot_name, is_group) {
        let prompt = after.trim_start_matches(|c: char| {
            c.is_whitespace() || ",，:：、。！？!?；;)]）】".contains(c)
        });
        return (!prompt.is_empty()).then(|| prompt.to_owned());
    }
    if is_group {
        return None;
    }
    if let Some(rest) = strip_prefix_case_insensitive(trimmed, "/ask") {
        if rest.starts_with(char::is_whitespace) {
            let prompt = rest.trim();
            return (!prompt.is_empty()).then(|| prompt.to_owned());
        }
    }
    Some(trimmed.to_owned())
}

fn strip_prefix_case_insensitive<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let mut s_chars = s.char_indices();
    let mut p_chars = prefix.chars();
    let mut byte_end = 0usize;
    loop {
        match (p_chars.next(), s_chars.next()) {
            (None, _) => return Some(&s[byte_end..]),
            (Some(_), None) => return None,
            (Some(pc), Some((idx, sc))) => {
                if !pc.eq_ignore_ascii_case(&sc) {
                    return None;
                }
                byte_end = idx + sc.len_utf8();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn structured_targets_are_bound_to_members_and_owner() {
        let a = "ab".repeat(32);
        let b = "cd".repeat(32);
        let members = vec![a.clone(), b.clone()];
        let body = format!("@{{{b}|原昵称}} 你好");
        let mut group = Conversation::empty(
            "grp:test".into(),
            crate::models::ConversationKind::Group,
            "test".into(),
            "accepted".into(),
        );
        group.members = members.clone();
        group.group_owner = Some(a.clone());
        assert!(addressed(&body, &a, &b, Some(&group)));
        assert!(!addressed("@原昵称 你好", &a, &b, Some(&group)));
        assert!(!addressed("@{all|所有人}", &b, &a, Some(&group)));
        assert!(validate(&body, &a, &members, Some(&a)).is_ok());
        assert_eq!(entities(&body).unwrap()[0].key, b.as_str());
        assert_eq!(plain(&body), "@原昵称 你好");
        assert!(validate(&body, &a, &members[..1], Some(&a)).is_err());
        assert!(validate("@{all|所有人}", &b, &members, Some(&a)).is_err());
        assert!(validate("@{all|所有人}", &a, &members, Some(&a)).is_ok());
        assert!(entities("@{bad|无效}").is_err());
    }

    #[test]
    fn mention_boundaries_and_suffix() {
        assert!(mentions_user("请@助手，看看", "助手", ""));
        assert!(mentions_user("@abcdef 你好", "我", "abcdef"));
        assert!(!mentions_user("abc@Alice @Alice2 @allison", "Alice", ""));
        assert_eq!(
            extract_bot_prompt("前文 @Helper，你好", "helper", true).as_deref(),
            Some("你好")
        );
        assert_eq!(
            extract_bot_prompt("请@助手：查一下", "助手", true).as_deref(),
            Some("查一下")
        );
        assert_eq!(extract_bot_prompt("@Bot2 hi", "Bot", true), None);
        assert_eq!(extract_bot_prompt("@Bot，", "Bot", true), None);
    }
}
