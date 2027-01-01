//! 群提醒与 Bot 点名共用词边界，避免把邮箱、相似昵称当成提及。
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
