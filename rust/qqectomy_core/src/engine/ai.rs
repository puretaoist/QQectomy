//! Telegram 式独立 Bot 账号引擎：
//! - 每个 Bot 拥有独立的 Nostr `npub/nsec` 密钥对，私钥由创建者设备加密保险箱（`bots.vault`）隔离保管；
//! - 复用现有 `NostrPool`（`echo_bots` 订阅 + `kind: 10050` 收件箱宣告）与 NIP-17 加密投递，零额外连接池；
//! - 支持 Bot 独立接受好友邀请、加入加密小群（计入 10 人群上限）、群聊 Privacy Mode 点名响应；
//! - 4 层硬防环：NIP-17 `["echo-bot", "1"]` 标签 + 自发屏蔽 + 本机托管 Bot 互拒 + 远端已知 `is_bot` 联系人屏蔽；
//! - 创建者本地直通回环：与自己的 Bot 私聊/同群零延迟离线可用，绝不走 SMTP/邮箱通道。

use super::{delivery, EchoEngine, EngineLock};
use crate::crypto::{sha256_hex, EchoKeyPair};
use crate::models::{
    Contact, Conversation, ConversationKind, CoreEvent, Message, MessageStatus, TransportKind,
    GROUP_MAX_MEMBERS,
};
use crate::nostr::{
    build_nip17_gift_wraps_with_bot_tag, now_unix_secs, unwrap_nip17_gift_wrap, NostrEvent,
    NostrPool,
};
use crate::social::{
    sign_bot_profile_update_with_avatar, valid_avatar_sha256, valid_group_state_members,
    validate_avatar_png, verify_group_state_sig_with_avatar, AvatarMeta, SocialControl,
    AVATAR_MAX_BYTES, AVATAR_MIME_PNG, SOCIAL_CTRL_PREFIX,
};
use crate::storage::Storage;
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const BOTS_VAULT_FILE: &str = "bots.vault";
const MAX_HOSTED_BOTS: usize = 8;
const MAX_BOT_NAME_CHARS: usize = 32;
const MAX_BOT_BIO_CHARS: usize = 160;
const MAX_BOT_ROLE_CHARS: usize = 2000;
const MAX_BOT_REPLY_BYTES: usize = 8192;
const MAX_BOT_VAULT_BYTES: usize = 256 * 1024;
const BOT_DEDUP_CAP: usize = 1024;
const BOT_GROUPS_CAP: usize = 256;
const BOT_RATE_KEYS_CAP: usize = 512;
const BOT_SOCIAL_COOLDOWN_SECS: i64 = 30;
const DEFAULT_DAILY_LIMIT: u32 = 200;
const DEFAULT_PER_MINUTE_LIMIT: u32 = 12;
const MAX_DAILY_LIMIT: u32 = 5000;
const MAX_PER_MINUTE_LIMIT: u32 = 60;

fn default_access_mode() -> String {
    "owner_only".to_owned()
}

fn default_daily_limit() -> u32 {
    DEFAULT_DAILY_LIMIT
}

fn default_per_minute_limit() -> u32 {
    DEFAULT_PER_MINUTE_LIMIT
}

fn utc_day(unix_secs: i64) -> i64 {
    unix_secs.div_euclid(86_400)
}

fn fresh_trigger(created: i64, now: i64) -> bool {
    (now.saturating_sub(120)..=now.saturating_add(30)).contains(&created)
}

fn valid_access_mode(mode: &str) -> bool {
    matches!(mode, "owner_only" | "allowlist" | "contacts" | "public")
}

fn normalize_bot_name(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    if name.is_empty() {
        return Err("Bot 名称不能为空".into());
    }
    if name.chars().count() > MAX_BOT_NAME_CHARS {
        return Err(format!("Bot 名称不能超过 {MAX_BOT_NAME_CHARS} 个字符"));
    }
    if name
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == '@')
    {
        return Err("Bot 名称不能包含空格、@ 或控制字符".into());
    }
    Ok(name.to_owned())
}

fn valid_bot_reply(body: &str) -> bool {
    let trimmed = body.trim();
    !trimmed.is_empty()
        && body.len() <= MAX_BOT_REPLY_BYTES
        && !body.contains('\x1e')
}

/// 按 Telegram Privacy Mode 提取用户给 Bot 的提示词：
/// - 私聊：任意非空纯文本均可触发（自动剥离可选前缀 `@BotName` 或 `/ask`）；
/// - 群聊：仅 `@BotName <问题>` 或 `/ask@BotName <问题>` 触发，避免多个 Bot 在群里互相打断。
fn extract_bot_prompt(body: &str, bot_name: &str, is_group: bool) -> Option<String> {
    let trimmed = body.trim();
    if trimmed.is_empty() || trimmed.starts_with('\x1e') {
        return None;
    }
    let strip_name_prefix = |rest: &str| -> Option<String> {
        let after = strip_prefix_case_insensitive(rest, bot_name)?;
        if after.starts_with(char::is_whitespace) {
            let prompt = after.trim();
            (!prompt.is_empty()).then(|| prompt.to_owned())
        } else {
            None
        }
    };
    if let Some(rest) = trimmed.strip_prefix('@') {
        if let Some(prompt) = strip_name_prefix(rest) {
            return Some(prompt);
        }
    }
    if let Some(rest) = strip_prefix_case_insensitive(trimmed, "/ask@") {
        if let Some(prompt) = strip_name_prefix(rest) {
            return Some(prompt);
        }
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

fn first_p_tag(ev: &NostrEvent) -> Option<&str> {
    ev.tags.iter().find_map(|tag| {
        if tag.first().map(String::as_str) == Some("p") {
            tag.get(1).map(String::as_str)
        } else {
            None
        }
    })
}

fn insert_bounded(set: &mut HashSet<(String, String)>, order: &mut VecDeque<(String, String)>, key: (String, String)) -> bool {
    if !set.insert(key.clone()) {
        return false;
    }
    order.push_back(key);
    if order.len() > BOT_DEDUP_CAP {
        if let Some(old) = order.pop_front() {
            set.remove(&old);
        }
    }
    true
}

/// 持久化在创建者加密保险箱（`bots.vault`）中的独立 Bot 完整记录（含私钥）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct HostedBotRecord {
    pub pubkey_hex: String,
    pub secret_hex: String,
    pub name: String,
    #[serde(default)]
    pub bio: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_access_mode")]
    pub access_mode: String,
    #[serde(default)]
    pub allowed_chats: Vec<String>,
    #[serde(default = "default_daily_limit")]
    pub daily_limit: u32,
    #[serde(default = "default_per_minute_limit")]
    pub per_minute_limit: u32,
    #[serde(default)]
    pub profile_version: i64,
    #[serde(default)]
    pub avatar_sha256: Option<String>,
    #[serde(default)]
    pub avatar_size: Option<u64>,
    #[serde(default)]
    pub model_config: Value,
    #[serde(default)]
    pub created_at: i64,
}

impl HostedBotRecord {
    fn keypair(&self) -> Result<EchoKeyPair, String> {
        EchoKeyPair::from_secret_str(&self.secret_hex).map_err(|e| format!("Bot 私钥无效: {e}"))
    }

    fn avatar_meta(&self) -> AvatarMeta {
        match self
            .avatar_sha256
            .as_deref()
            .filter(|sha| valid_avatar_sha256(sha))
        {
            Some(sha) => AvatarMeta {
                sha256: Some(sha.to_owned()),
                mime: Some(AVATAR_MIME_PNG.to_owned()),
                size: self.avatar_size,
            },
            None => AvatarMeta::default(),
        }
    }

    fn to_public_info(&self, used_today: u32, storage: &Storage) -> HostedBotInfo {
        let npub = self
            .keypair()
            .map(|kp| kp.npub())
            .unwrap_or_else(|_| self.pubkey_hex.clone());
        let sha = self
            .avatar_sha256
            .clone()
            .filter(|s| valid_avatar_sha256(s));
        let avatar_path = storage.avatar_path(sha.as_deref());
        HostedBotInfo {
            pubkey_hex: self.pubkey_hex.clone(),
            npub,
            name: self.name.clone(),
            bio: self.bio.clone(),
            role: self.role.clone(),
            enabled: self.enabled,
            access_mode: self.access_mode.clone(),
            allowed_chats: self.allowed_chats.clone(),
            daily_limit: self.daily_limit,
            per_minute_limit: self.per_minute_limit,
            used_today,
            avatar_sha256: sha,
            avatar_path,
            model_config: self.model_config.clone(),
            created_at: self.created_at,
        }
    }
}

/// 返回给 Flutter 的公开 Bot 视图（严禁包含 `secret_hex` / `nsec`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct HostedBotInfo {
    pub pubkey_hex: String,
    pub npub: String,
    pub name: String,
    pub bio: String,
    pub role: String,
    pub enabled: bool,
    pub access_mode: String,
    pub allowed_chats: Vec<String>,
    pub daily_limit: u32,
    pub per_minute_limit: u32,
    pub used_today: u32,
    #[serde(default)]
    pub avatar_sha256: Option<String>,
    #[serde(default)]
    pub avatar_path: Option<String>,
    pub model_config: Value,
    pub created_at: i64,
}

#[derive(Debug, Clone)]
pub(super) struct BotGroupState {
    pub title: String,
    pub members: Vec<String>,
    pub version: i64,
    pub disbanded: bool,
}

#[derive(Debug, Default)]
pub(super) struct HostedBotsState {
    pub owner_pk: String,
    pub bots: Vec<HostedBotRecord>,
    /// `(bot_pubkey, group_id) -> BotGroupState`
    pub groups: HashMap<(String, String), BotGroupState>,
    /// 已派发到前端的触发请求去重 `(bot_pubkey, message_id)`
    pub triggered_ids: HashSet<(String, String)>,
    pub triggered_order: VecDeque<(String, String)>,
    /// 已实际发出的回复去重 `(bot_pubkey, message_id)`
    pub replied_ids: HashSet<(String, String)>,
    pub replied_order: VecDeque<(String, String)>,
    /// 每日额度计数 `(bot_pubkey, utc_day) -> count`
    pub daily_counts: HashMap<(String, i64), u32>,
    /// 每分钟频率计数 `(bot_pubkey, sender_pubkey) -> timestamps`（在触发派发阶段记账，防止并发突刺绕过限流）
    pub minute_hits: HashMap<(String, String), Vec<i64>>,
    /// 社交控制响应冷却 `(bot_pubkey, sender_pubkey) -> last_reply_ts`（防重连回放风暴与放大攻击）
    pub social_reply_cooldown: HashMap<(String, String), i64>,
}

impl HostedBotsState {
    fn reset_for_account(&mut self, owner_pk: String, bots: Vec<HostedBotRecord>) {
        self.owner_pk = owner_pk;
        self.bots = bots;
        self.groups.clear();
        self.triggered_ids.clear();
        self.triggered_order.clear();
        self.replied_ids.clear();
        self.replied_order.clear();
        self.daily_counts.clear();
        self.minute_hits.clear();
        self.social_reply_cooldown.clear();
    }

    fn find_bot(&self, bot_pubkey: &str) -> Option<&HostedBotRecord> {
        self.bots.iter().find(|b| b.pubkey_hex == bot_pubkey)
    }

    fn is_hosted_bot(&self, pubkey: &str) -> bool {
        self.bots.iter().any(|b| b.pubkey_hex == pubkey)
    }

    fn used_today(&self, bot_pubkey: &str, now: i64) -> u32 {
        self.daily_counts
            .get(&(bot_pubkey.to_owned(), utc_day(now)))
            .copied()
            .unwrap_or(0)
    }

    fn check_quota(&self, bot: &HostedBotRecord, sender_pk: &str, now: i64) -> Result<(), String> {
        if bot.daily_limit > 0 && self.used_today(&bot.pubkey_hex, now) >= bot.daily_limit {
            return Err("该 Bot 今日回复额度已用完".into());
        }
        if bot.per_minute_limit > 0 {
            let cutoff = now.saturating_sub(60);
            let recent = self
                .minute_hits
                .get(&(bot.pubkey_hex.clone(), sender_pk.to_owned()))
                .map(|hits| hits.iter().filter(|&&ts| ts >= cutoff).count())
                .unwrap_or(0);
            if recent >= bot.per_minute_limit as usize {
                return Err("触发过于频繁，请稍后再试".into());
            }
        }
        Ok(())
    }

    fn record_minute_hit(&mut self, bot_pubkey: &str, sender_pk: &str, now: i64) {
        let cutoff = now.saturating_sub(60);
        if self.minute_hits.len() >= BOT_RATE_KEYS_CAP {
            self.minute_hits.retain(|_, hits| {
                hits.retain(|&ts| ts >= cutoff);
                !hits.is_empty()
            });
            if self.minute_hits.len() >= BOT_RATE_KEYS_CAP {
                self.minute_hits.clear();
            }
        }
        let hits = self
            .minute_hits
            .entry((bot_pubkey.to_owned(), sender_pk.to_owned()))
            .or_default();
        hits.retain(|&ts| ts >= cutoff);
        hits.push(now);
    }

    fn record_daily_usage(&mut self, bot_pubkey: &str, now: i64) {
        let day = utc_day(now);
        self.daily_counts.retain(|(_, d), _| *d == day);
        *self
            .daily_counts
            .entry((bot_pubkey.to_owned(), day))
            .or_insert(0) += 1;
    }

    fn mark_triggered(&mut self, key: (String, String)) -> bool {
        insert_bounded(&mut self.triggered_ids, &mut self.triggered_order, key)
    }

    fn mark_replied(&mut self, key: (String, String)) -> bool {
        insert_bounded(&mut self.replied_ids, &mut self.replied_order, key)
    }

    fn allow_social_reply(&mut self, bot_pubkey: &str, sender_pk: &str, now: i64) -> bool {
        let cutoff = now.saturating_sub(BOT_SOCIAL_COOLDOWN_SECS);
        if self.social_reply_cooldown.len() >= BOT_RATE_KEYS_CAP {
            self.social_reply_cooldown.retain(|_, &mut ts| ts > cutoff);
            if self.social_reply_cooldown.len() >= BOT_RATE_KEYS_CAP {
                self.social_reply_cooldown.clear();
            }
        }
        let key = (bot_pubkey.to_owned(), sender_pk.to_owned());
        if self
            .social_reply_cooldown
            .get(&key)
            .is_some_and(|&ts| ts > cutoff)
        {
            return false;
        }
        self.social_reply_cooldown.insert(key, now);
        true
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct BotsVaultFile {
    version: u32,
    bots: Vec<HostedBotRecord>,
}

fn bot_allowed_for_sender(
    bot: &HostedBotRecord,
    owner_pk: &str,
    sender_pk: &str,
    conversation_id: &str,
    storage: &Storage,
    group_members: Option<&[String]>,
) -> bool {
    if sender_pk == owner_pk {
        return true;
    }
    if storage
        .is_blocked_sender(Some(sender_pk), None)
        .unwrap_or(true)
    {
        return false;
    }
    match bot.access_mode.as_str() {
        "owner_only" => false,
        "allowlist" => bot
            .allowed_chats
            .iter()
            .any(|id| id == conversation_id || id == sender_pk),
        "contacts" => {
            if let Some(members) = group_members {
                members.iter().any(|m| m == sender_pk)
                    && (members.iter().any(|m| m == owner_pk)
                        || bot.allowed_chats.iter().any(|id| id == conversation_id))
            } else {
                storage
                    .find_contact_by_pubkey(sender_pk)
                    .ok()
                    .flatten()
                    .is_some_and(|c| c.trust_state == "mutual")
            }
        }
        "public" => true,
        _ => false,
    }
}

fn resolve_group_state(
    state: &HostedBotsState,
    storage: &Storage,
    bot_pk: &str,
    group_id: &str,
) -> Option<BotGroupState> {
    if let Some(g) = state.groups.get(&(bot_pk.to_owned(), group_id.to_owned())) {
        return (!g.disbanded && g.members.iter().any(|m| m == bot_pk)).then(|| g.clone());
    }
    // 兜底：若创建者本地 SQLite 中已有该群且包含本 Bot，重启后无需重新收 GroupInvite 即可恢复群成员列表
    let cid = format!("grp:{group_id}");
    let conv = storage.get_conversation(&cid).ok().flatten()?;
    if conv.kind == ConversationKind::Group
        && conv.request_state == "accepted"
        && !conv.left_or_removed
        && conv.members.iter().any(|m| m == bot_pk)
    {
        Some(BotGroupState {
            title: conv.title,
            members: conv.members,
            version: conv.group_version,
            disbanded: false,
        })
    } else {
        None
    }
}

/// 消费指向本机托管独立 Bot 的 NIP-17 Gift Wrap：
/// - 若 `wrap` 的外层 `p` 标签不是本机托管的 Bot，立即返回 `false` 交给宿主账号正常处理；
/// - 若命中本机托管 Bot，返回 `true` 并独立完成解包、4 层防环、好友/群控自动响应与 `CoreEvent::BotRequest` 派发。
#[allow(clippy::too_many_arguments)]
pub(super) fn try_handle_bot_wrap(
    hosted_bots: &Arc<Mutex<HostedBotsState>>,
    storage: &Arc<Mutex<Storage>>,
    expected_media: &Path,
    events: &Arc<Mutex<VecDeque<CoreEvent>>>,
    pool: &Arc<Mutex<Option<NostrPool>>>,
    owner_pk: &str,
    wrap: &NostrEvent,
    is_live: bool,
) -> bool {
    let Some(target_pk) = first_p_tag(wrap) else {
        return false;
    };
    let (bot_record, bot_kp) = {
        let state = hosted_bots.guard();
        if state.owner_pk != owner_pk {
            return false;
        }
        let Some(bot) = state.find_bot(target_pk) else {
            return false;
        };
        if !bot.enabled {
            return true;
        }
        let Ok(kp) = bot.keypair() else {
            return true;
        };
        (bot.clone(), kp)
    };

    let Ok(dec) = unwrap_nip17_gift_wrap(&bot_kp, wrap) else {
        return true;
    };
    let now = now_unix_secs();

    // 4 层硬防环：
    // 1. 任何携带 ["echo-bot", "1"] 标签的消息一律拒收
    // 2. Bot 绝不响应自己发出的消息
    // 3. 本机托管的其他 Bot 绝不互相触发
    // 4. 通讯录中已知标记为 is_bot 的远端 Bot 绝不触发
    if dec.is_bot || dec.sender_pubkey == bot_record.pubkey_hex {
        return true;
    }
    if hosted_bots.guard().is_hosted_bot(&dec.sender_pubkey) {
        return true;
    }
    {
        let st = storage.guard();
        if st.media_dir() != expected_media {
            return true;
        }
        if st
            .find_contact_by_pubkey(&dec.sender_pubkey)
            .ok()
            .flatten()
            .is_some_and(|c| c.is_bot)
        {
            return true;
        }
    }

    // 1. 处理发给 Bot 的无服务器社交控制消息（自动接受好友、宣告 Bot 身份、同步加密群成员状态）
    if let Some(raw_ctrl) = dec.content.strip_prefix(SOCIAL_CTRL_PREFIX) {
        let Ok(ctrl) = serde_json::from_str::<SocialControl>(raw_ctrl) else {
            return true;
        };
        handle_bot_social_control(
            hosted_bots,
            storage,
            expected_media,
            pool,
            &bot_record,
            &bot_kp,
            owner_pk,
            &dec.sender_pubkey,
            ctrl,
            is_live,
            now,
        );
        return true;
    }

    // 2. 忽略历史回放与过期消息，防止重启连上中继后把 48h 内的旧消息重放给 LLM
    if !is_live || !fresh_trigger(dec.created_at, now) {
        return true;
    }

    let is_group = dec.group_id.is_some();
    let Some(prompt) = extract_bot_prompt(&dec.content, &bot_record.name, is_group) else {
        return true;
    };

    let (conversation_id, group_id, group_title, recipients) = if let Some(gid) = dec.group_id {
        let group_state = {
            let state = hosted_bots.guard();
            let st = storage.guard();
            if st.media_dir() != expected_media {
                return true;
            }
            resolve_group_state(&state, &st, &bot_record.pubkey_hex, &gid)
        };
        let Some(gs) = group_state else {
            return true;
        };
        if !gs.members.iter().any(|m| m == &dec.sender_pubkey) {
            return true;
        }
        let nostr_members: Vec<String> = gs
            .members
            .iter()
            .filter(|m| valid_avatar_sha256(m) && *m != &bot_record.pubkey_hex)
            .cloned()
            .collect();
        if nostr_members.is_empty() {
            return true;
        }
        (
            format!("grp:{gid}"),
            Some(gid),
            Some(dec.group_title.unwrap_or(gs.title)),
            nostr_members,
        )
    } else {
        (
            format!("dm:{}", dec.sender_pubkey),
            None,
            None,
            vec![dec.sender_pubkey.clone()],
        )
    };

    let (allowed, sender_name) = {
        let st = storage.guard();
        if st.media_dir() != expected_media {
            return true;
        }
        let group_slice = if is_group {
            Some(recipients.as_slice())
        } else {
            None
        };
        let ok = bot_allowed_for_sender(
            &bot_record,
            owner_pk,
            &dec.sender_pubkey,
            &conversation_id,
            &st,
            group_slice,
        );
        let name = if dec.sender_pubkey == owner_pk {
            st.get_meta("display_name")
                .ok()
                .flatten()
                .unwrap_or_else(|| "我".to_owned())
        } else {
            st.find_contact_by_pubkey(&dec.sender_pubkey)
                .ok()
                .flatten()
                .map(|c| c.name)
                .unwrap_or_else(|| {
                    format!(
                        "{}…",
                        &dec.sender_pubkey[..8.min(dec.sender_pubkey.len())]
                    )
                })
        };
        (ok, name)
    };
    if !allowed {
        return true;
    }

    let message_id = dec.message_id.unwrap_or(dec.rumor_id);
    {
        let mut state = hosted_bots.guard();
        if state.owner_pk != owner_pk {
            return true;
        }
        let Some(latest_bot) = state.find_bot(&bot_record.pubkey_hex).cloned() else {
            return true;
        };
        if !latest_bot.enabled
            || state
                .check_quota(&latest_bot, &dec.sender_pubkey, now)
                .is_err()
        {
            return true;
        }
        let key = (bot_record.pubkey_hex.clone(), message_id.clone());
        if state.replied_ids.contains(&key) || !state.mark_triggered(key) {
            return true;
        }
        state.record_minute_hit(&bot_record.pubkey_hex, &dec.sender_pubkey, now);
    }

    EchoEngine::push_event(
        events,
        CoreEvent::BotRequest {
            bot_pubkey: bot_record.pubkey_hex,
            conversation_id,
            group_id,
            group_title,
            sender_pubkey: dec.sender_pubkey,
            sender_name,
            message_id,
            prompt,
            recipients,
            created_at: dec.created_at,
        },
    );
    true
}

#[allow(clippy::too_many_arguments)]
fn handle_bot_social_control(
    hosted_bots: &Arc<Mutex<HostedBotsState>>,
    storage: &Arc<Mutex<Storage>>,
    expected_media: &Path,
    pool: &Arc<Mutex<Option<NostrPool>>>,
    bot: &HostedBotRecord,
    bot_kp: &EchoKeyPair,
    owner_pk: &str,
    sender_pk: &str,
    ctrl: SocialControl,
    is_live: bool,
    now: i64,
) {
    let blocked = {
        let st = storage.guard();
        st.media_dir() != expected_media
            || st.is_blocked_sender(Some(sender_pk), None).unwrap_or(true)
    };
    if blocked {
        return;
    }

    match ctrl {
        SocialControl::FriendInvite { .. } => {
            // 仅在实时消息且未命中冷却时回发 FriendAccept + ProfileUpdate（含 Bot 头像元数据），防止重连回放风暴与放大攻击
            if !is_live
                || !hosted_bots
                    .guard()
                    .allow_social_reply(&bot.pubkey_hex, sender_pk, now)
            {
                return;
            }
            let avatar_meta = bot.avatar_meta();
            let accept = SocialControl::FriendAccept {
                display_name: bot.name.clone(),
                email_claim: None,
                avatar: avatar_meta.clone(),
                avatar_data_b64: None,
                ts: now,
            };
            if let Ok(js) = serde_json::to_string(&accept) {
                let content = format!("{SOCIAL_CTRL_PREFIX}{js}");
                let _ = delivery::publish_control(pool, bot_kp, &[sender_pk.to_owned()], &content);
            }
            if let Ok(profile) = sign_bot_profile_update_with_avatar(
                bot_kp,
                bot.profile_version.max(1),
                bot.name.clone(),
                avatar_meta,
                None,
                now,
            ) {
                if let Ok(js) = serde_json::to_string(&profile) {
                    let content = format!("{SOCIAL_CTRL_PREFIX}{js}");
                    let _ =
                        delivery::publish_control(pool, bot_kp, &[sender_pk.to_owned()], &content);
                }
            }
        }
        SocialControl::ProfileRequest { .. } => {
            if !is_live
                || !hosted_bots
                    .guard()
                    .allow_social_reply(&bot.pubkey_hex, sender_pk, now)
            {
                return;
            }
            if let Ok(profile) = sign_bot_profile_update_with_avatar(
                bot_kp,
                bot.profile_version.max(1),
                bot.name.clone(),
                bot.avatar_meta(),
                None,
                now,
            ) {
                if let Ok(js) = serde_json::to_string(&profile) {
                    let content = format!("{SOCIAL_CTRL_PREFIX}{js}");
                    let _ =
                        delivery::publish_control(pool, bot_kp, &[sender_pk.to_owned()], &content);
                }
            }
        }
        SocialControl::AvatarRequest {
            sha256,
            group_id: None,
            ts,
        } => {
            if !is_live
                || (bot.access_mode == "owner_only" && sender_pk != owner_pk)
                || !valid_avatar_sha256(&sha256)
                || !(now.saturating_sub(86_400)..=now.saturating_add(300)).contains(&ts)
                || !hosted_bots
                    .guard()
                    .allow_social_reply(&bot.pubkey_hex, sender_pk, now)
            {
                return;
            }
            if bot.avatar_sha256.as_deref() != Some(sha256.as_str()) {
                // 对端持有旧头像哈希：回发最新签名 Bot 资料供其校准；若头像已清空，必须发送 Some("") 通知对端清除
                let meta = if bot.avatar_sha256.is_none() {
                    AvatarMeta {
                        sha256: Some(String::new()),
                        ..AvatarMeta::default()
                    }
                } else {
                    bot.avatar_meta()
                };
                if let Ok(profile) = sign_bot_profile_update_with_avatar(
                    bot_kp,
                    bot.profile_version.max(1),
                    bot.name.clone(),
                    meta,
                    None,
                    now,
                ) {
                    if let Ok(js) = serde_json::to_string(&profile) {
                        let content = format!("{SOCIAL_CTRL_PREFIX}{js}");
                        let _ = delivery::publish_control(
                            pool,
                            bot_kp,
                            &[sender_pk.to_owned()],
                            &content,
                        );
                    }
                }
                return;
            }
            let avatar_path = {
                let st = storage.guard();
                if st.media_dir() != expected_media {
                    return;
                }
                st.find_media_by_sha256(&sha256).ok().flatten()
            };
            let Some(path) = avatar_path else {
                return;
            };
            let Ok(meta) = std::fs::metadata(&path) else {
                return;
            };
            if meta.len() > AVATAR_MAX_BYTES as u64 {
                return;
            }
            let Ok(bytes) = std::fs::read(&path) else {
                return;
            };
            if validate_avatar_png(&bytes).is_err() || sha256_hex(&bytes) != sha256 {
                return;
            }
            // 按 3072B 分片回传 Bot 头像，复用对端现有 avatar::Inbox 重组与验签链路
            for (index, part) in bytes.chunks(3072).enumerate() {
                let chunk = SocialControl::AvatarChunk {
                    sha256: sha256.clone(),
                    group_id: None,
                    size: bytes.len(),
                    index,
                    data: B64.encode(part),
                };
                if let Ok(js) = serde_json::to_string(&chunk) {
                    let content = format!("{SOCIAL_CTRL_PREFIX}{js}");
                    let _ =
                        delivery::publish_control(pool, bot_kp, &[sender_pk.to_owned()], &content);
                }
            }
        }
        SocialControl::GroupInvite {
            group_id,
            title,
            owner_pubkey,
            members,
            version,
            avatar,
            ts,
            sig_hex,
            ..
        } => {
            if bot.access_mode == "owner_only" && sender_pk != owner_pk {
                return;
            }
            if !verify_group_state_sig_with_avatar(
                sender_pk,
                &group_id,
                &title,
                &owner_pubkey,
                &members,
                version,
                false,
                avatar.sha256.as_deref(),
                ts,
                &sig_hex,
            ) || !valid_group_state_members(&owner_pubkey, &members, false)
                || !members.iter().any(|m| m == &bot.pubkey_hex)
            {
                return;
            }
            let can_reply_profile = {
                let mut state = hosted_bots.guard();
                if state.owner_pk != owner_pk {
                    return;
                }
                let key = (bot.pubkey_hex.clone(), group_id);
                let should_update = state
                    .groups
                    .get(&key)
                    .is_none_or(|old| version >= old.version);
                if should_update
                    && (state.groups.contains_key(&key) || state.groups.len() < BOT_GROUPS_CAP)
                {
                    state.groups.insert(
                        key,
                        BotGroupState {
                            title,
                            members,
                            version,
                            disbanded: false,
                        },
                    );
                }
                is_live && state.allow_social_reply(&bot.pubkey_hex, sender_pk, now)
            };
            if can_reply_profile {
                if let Ok(profile) = sign_bot_profile_update_with_avatar(
                    bot_kp,
                    bot.profile_version.max(1),
                    bot.name.clone(),
                    bot.avatar_meta(),
                    None,
                    now,
                ) {
                    if let Ok(js) = serde_json::to_string(&profile) {
                        let content = format!("{SOCIAL_CTRL_PREFIX}{js}");
                        let _ = delivery::publish_control(
                            pool,
                            bot_kp,
                            &[sender_pk.to_owned()],
                            &content,
                        );
                    }
                }
            }
        }
        SocialControl::GroupUpdate {
            group_id,
            title,
            owner_pubkey,
            members,
            version,
            disbanded,
            avatar,
            ts,
            sig_hex,
            ..
        } => {
            if bot.access_mode == "owner_only" && sender_pk != owner_pk {
                return;
            }
            if !verify_group_state_sig_with_avatar(
                sender_pk,
                &group_id,
                &title,
                &owner_pubkey,
                &members,
                version,
                disbanded,
                avatar.sha256.as_deref(),
                ts,
                &sig_hex,
            ) || !valid_group_state_members(&owner_pubkey, &members, disbanded)
            {
                return;
            }
            let mut state = hosted_bots.guard();
            if state.owner_pk != owner_pk {
                return;
            }
            let key = (bot.pubkey_hex.clone(), group_id);
            let should_update = state
                .groups
                .get(&key)
                .is_none_or(|old| version >= old.version);
            if should_update {
                if disbanded || !members.iter().any(|m| m == &bot.pubkey_hex) {
                    state.groups.remove(&key);
                } else if state.groups.contains_key(&key) || state.groups.len() < BOT_GROUPS_CAP {
                    state.groups.insert(
                        key,
                        BotGroupState {
                            title,
                            members,
                            version,
                            disbanded: false,
                        },
                    );
                }
            }
        }
        SocialControl::GroupLeave {
            group_id,
            member_pubkey,
            ..
        } => {
            if member_pubkey != sender_pk {
                return;
            }
            let mut state = hosted_bots.guard();
            if state.owner_pk != owner_pk {
                return;
            }
            if let Some(group) = state.groups.get_mut(&(bot.pubkey_hex.clone(), group_id)) {
                group.members.retain(|m| m != &member_pubkey);
            }
        }
        _ => {}
    }
}

impl EchoEngine {
    fn bots_vault_record(&self, account: &str) -> Result<(PathBuf, String), String> {
        if self.keys.guard().pubkey_hex() != account {
            return Err("账号已切换".into());
        }
        Ok((
            self.active_account_dir.guard().join(BOTS_VAULT_FILE),
            format!("qqectomy:bots:v1:{account}"),
        ))
    }

    fn load_bots_from_vault(&self, account: &str) -> Result<Vec<HostedBotRecord>, String> {
        let (file, scope) = self.bots_vault_record(account)?;
        let raw = self
            .vault
            .load_record(&file, scope.as_bytes())
            .map_err(|_| "无法读取独立 Bot 加密保险箱".to_owned())?;
        let Some(val) = raw else {
            return Ok(Vec::new());
        };
        let parsed: BotsVaultFile =
            serde_json::from_value(val).map_err(|_| "独立 Bot 加密保险箱格式损坏".to_owned())?;
        Ok(parsed.bots)
    }

    fn save_bots_to_vault(
        &self,
        account: &str,
        bots: &[HostedBotRecord],
    ) -> Result<(), String> {
        let (file, scope) = self.bots_vault_record(account)?;
        if bots.is_empty() {
            match std::fs::remove_file(&file) {
                Ok(()) => return Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(_) => return Err("无法清理独立 Bot 加密保险箱".into()),
            }
        }
        let payload = serde_json::to_value(BotsVaultFile {
            version: 1,
            bots: bots.to_vec(),
        })
        .map_err(|e| format!("序列化 Bot 数据失败: {e}"))?;
        if payload.to_string().len() > MAX_BOT_VAULT_BYTES {
            return Err("Bot 配置数据超出安全上限".into());
        }
        self.vault
            .save_record(&file, scope.as_bytes(), &payload)
            .map_err(|_| "无法保存独立 Bot 加密保险箱".to_owned())
    }

    /// 在引擎打开或切换账号时加载当前账号的独立 Bot 集合。
    pub(super) fn reload_hosted_bots(&self) {
        let owner_pk = self.keys.guard().pubkey_hex();
        let bots = self.load_bots_from_vault(&owner_pk).unwrap_or_default();
        self.hosted_bots.guard().reset_for_account(owner_pk, bots);
    }

    pub(super) fn enabled_bot_keypairs(&self) -> Vec<EchoKeyPair> {
        self.hosted_bots
            .guard()
            .bots
            .iter()
            .filter(|b| b.enabled)
            .filter_map(|b| b.keypair().ok())
            .collect()
    }

    pub(super) fn sync_bot_subscriptions(&self) {
        let bot_keys = self.enabled_bot_keypairs();
        if let Some(pool) = self.nostr_pool.guard().as_ref() {
            pool.set_bot_keys(&bot_keys);
        }
    }

    fn upsert_local_bot_contact_and_dm(&self, bot: &HostedBotRecord) -> Result<(), String> {
        let kp = bot.keypair()?;
        let now = now_unix_secs();
        let dm_id = format!("dm:{}", bot.pubkey_hex);
        let (contact, conv) = {
            let st = self.storage.guard();
            let existing = st
                .find_contact_by_pubkey(&bot.pubkey_hex)
                .map_err(|e| e.to_string())?;
            let avatar_sha256 = bot
                .avatar_sha256
                .clone()
                .filter(|sha| valid_avatar_sha256(sha));
            let avatar_path = st.avatar_path(avatar_sha256.as_deref());
            let contact = Contact {
                id: existing
                    .as_ref()
                    .map(|c| c.id.clone())
                    .unwrap_or_else(|| dm_id.clone()),
                name: bot.name.clone(),
                local_alias: existing
                    .as_ref()
                    .map(|c| c.local_alias.clone())
                    .unwrap_or_default(),
                public_name: bot.name.clone(),
                pubkey_hex: Some(bot.pubkey_hex.clone()),
                npub: Some(kp.npub()),
                email: None,
                email_verified: false,
                trust_state: "mutual".to_owned(),
                favorite: existing.as_ref().is_some_and(|c| c.favorite),
                muted: existing.as_ref().is_some_and(|c| c.muted),
                profile_version: bot.profile_version,
                avatar_sha256: avatar_sha256.clone(),
                avatar_path: avatar_path.clone(),
                is_bot: true,
                updated_at: now,
            };
            st.upsert_contact(&contact).map_err(|e| e.to_string())?;

            let mut conv = st
                .get_conversation(&dm_id)
                .map_err(|e| e.to_string())?
                .unwrap_or_else(|| Conversation {
                    peer_pubkey: Some(bot.pubkey_hex.clone()),
                    members: vec![self.keys.guard().pubkey_hex(), bot.pubkey_hex.clone()],
                    ..Conversation::empty(
                        dm_id.clone(),
                        ConversationKind::Direct,
                        bot.name.clone(),
                        "accepted".to_owned(),
                    )
                });
            conv.title = if contact.local_alias.trim().is_empty() {
                bot.name.clone()
            } else {
                contact.local_alias.clone()
            };
            conv.avatar_sha256 = avatar_sha256;
            conv.avatar_path = avatar_path;
            conv.request_state = "accepted".to_owned();
            st.upsert_conversation(&conv).map_err(|e| e.to_string())?;
            (contact, conv)
        };
        Self::push_event(&self.events, CoreEvent::ContactUpdated { contact });
        Self::push_event(&self.events, CoreEvent::ConversationUpdated { conversation: conv });
        Ok(())
    }

    fn broadcast_bot_profile_update(&self, bot: &HostedBotRecord, avatar_meta: AvatarMeta, now: i64) {
        if !bot.enabled || bot.access_mode == "owner_only" {
            return;
        }
        let Ok(bot_kp) = bot.keypair() else {
            return;
        };
        let Ok(profile) = sign_bot_profile_update_with_avatar(
            &bot_kp,
            bot.profile_version.max(1),
            bot.name.clone(),
            avatar_meta,
            None,
            now,
        ) else {
            return;
        };
        let Ok(js) = serde_json::to_string(&profile) else {
            return;
        };
        let content = format!("{SOCIAL_CTRL_PREFIX}{js}");
        let peers: Vec<String> = self
            .storage
            .guard()
            .list_contacts()
            .unwrap_or_default()
            .into_iter()
            .filter(|c| !c.is_bot && c.trust_state != "blocked")
            .filter_map(|c| c.pubkey_hex)
            .filter(|pk| pk != &bot.pubkey_hex)
            .take(32)
            .collect();
        if !peers.is_empty() {
            let _ = delivery::publish_control(&self.nostr_pool, &bot_kp, &peers, &content);
        }
    }

    pub(super) fn cmd_list_bots(&self, account: String) -> Result<Value, String> {
        let bots = self.load_bots_from_vault(&account)?;
        let now = now_unix_secs();
        let mut state = self.hosted_bots.guard();
        if state.owner_pk != account {
            state.reset_for_account(account, bots.clone());
        } else {
            state.bots = bots.clone();
        }
        let st = self.storage.guard();
        let infos: Vec<HostedBotInfo> = bots
            .iter()
            .map(|b| b.to_public_info(state.used_today(&b.pubkey_hex, now), &st))
            .collect();
        Ok(serde_json::to_value(infos).unwrap())
    }

    pub(super) fn cmd_create_bot(
        &self,
        account: String,
        name: String,
        bio: Option<String>,
        role: Option<String>,
        model_config: Option<Value>,
    ) -> Result<Value, String> {
        let clean_name = normalize_bot_name(&name)?;
        let clean_bio = bio.unwrap_or_default().trim().to_owned();
        if clean_bio.chars().count() > MAX_BOT_BIO_CHARS {
            return Err(format!("Bot 简介不能超过 {MAX_BOT_BIO_CHARS} 个字符"));
        }
        let clean_role = role.unwrap_or_default().trim().to_owned();
        if clean_role.chars().count() > MAX_BOT_ROLE_CHARS {
            return Err(format!("系统提示词不能超过 {MAX_BOT_ROLE_CHARS} 个字符"));
        }
        let model_cfg = model_config.unwrap_or_else(|| json!({}));
        if !model_cfg.is_object() {
            return Err("模型配置必须为 JSON 对象".into());
        }

        let mut bots = self.load_bots_from_vault(&account)?;
        if bots.len() >= MAX_HOSTED_BOTS {
            return Err(format!("单个账号最多托管 {MAX_HOSTED_BOTS} 个独立 Bot"));
        }

        let kp = EchoKeyPair::generate();
        let now = now_unix_secs();
        let record = HostedBotRecord {
            pubkey_hex: kp.pubkey_hex(),
            secret_hex: kp.secret_hex(),
            name: clean_name,
            bio: clean_bio,
            role: clean_role,
            enabled: false,
            access_mode: default_access_mode(),
            allowed_chats: Vec::new(),
            daily_limit: DEFAULT_DAILY_LIMIT,
            per_minute_limit: DEFAULT_PER_MINUTE_LIMIT,
            profile_version: 1,
            avatar_sha256: None,
            avatar_size: None,
            model_config: model_cfg,
            created_at: now,
        };
        bots.push(record.clone());
        self.save_bots_to_vault(&account, &bots)?;
        {
            let mut state = self.hosted_bots.guard();
            if state.owner_pk != account {
                state.reset_for_account(account, bots);
            } else {
                state.bots = bots;
            }
        }
        self.upsert_local_bot_contact_and_dm(&record)?;
        self.sync_bot_subscriptions();
        let info = {
            let st = self.storage.guard();
            record.to_public_info(0, &st)
        };
        Ok(serde_json::to_value(info).unwrap())
    }

    pub(super) fn cmd_save_bot(
        &self,
        account: String,
        bot_pubkey: String,
        config: Value,
    ) -> Result<Value, String> {
        let obj = config
            .as_object()
            .ok_or_else(|| "Bot 配置必须为 JSON 对象".to_owned())?;
        let mut bots = self.load_bots_from_vault(&account)?;
        let Some(idx) = bots.iter().position(|b| b.pubkey_hex == bot_pubkey) else {
            return Err("目标 Bot 不存在".into());
        };
        let mut updated = bots[idx].clone();
        let old_name = updated.name.clone();

        if let Some(name_val) = obj.get("name").and_then(Value::as_str) {
            updated.name = normalize_bot_name(name_val)?;
        }
        if let Some(bio_val) = obj.get("bio").and_then(Value::as_str) {
            let trimmed = bio_val.trim();
            if trimmed.chars().count() > MAX_BOT_BIO_CHARS {
                return Err(format!("Bot 简介不能超过 {MAX_BOT_BIO_CHARS} 个字符"));
            }
            updated.bio = trimmed.to_owned();
        }
        if let Some(role_val) = obj.get("role").and_then(Value::as_str) {
            let trimmed = role_val.trim();
            if trimmed.chars().count() > MAX_BOT_ROLE_CHARS {
                return Err(format!("系统提示词不能超过 {MAX_BOT_ROLE_CHARS} 个字符"));
            }
            updated.role = trimmed.to_owned();
        }
        if let Some(enabled) = obj.get("enabled").and_then(Value::as_bool) {
            updated.enabled = enabled;
        }
        if let Some(mode) = obj.get("access_mode").and_then(Value::as_str) {
            if !valid_access_mode(mode) {
                return Err("Bot 访问权限模式无效".into());
            }
            updated.access_mode = mode.to_owned();
        }
        if let Some(list) = obj.get("allowed_chats").and_then(Value::as_array) {
            let mut clean = Vec::with_capacity(list.len().min(64));
            for item in list.iter().take(64) {
                if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    if !clean.iter().any(|x| x == s) {
                        clean.push(s.to_owned());
                    }
                }
            }
            updated.allowed_chats = clean;
        }
        if let Some(limit) = obj.get("daily_limit").and_then(Value::as_u64) {
            updated.daily_limit = limit.min(u64::from(MAX_DAILY_LIMIT)) as u32;
        }
        if let Some(limit) = obj.get("per_minute_limit").and_then(Value::as_u64) {
            updated.per_minute_limit = limit.min(u64::from(MAX_PER_MINUTE_LIMIT)) as u32;
        }
        if let Some(model_cfg) = obj.get("model_config") {
            if !model_cfg.is_object() {
                return Err("模型配置必须为 JSON 对象".into());
            }
            updated.model_config = model_cfg.clone();
        }
        if updated.name != old_name {
            updated.profile_version = updated.profile_version.saturating_add(1).max(1);
        }

        bots[idx] = updated.clone();
        self.save_bots_to_vault(&account, &bots)?;
        let now = now_unix_secs();
        let used_today = {
            let mut state = self.hosted_bots.guard();
            if state.owner_pk != account {
                state.reset_for_account(account, bots);
            } else {
                state.bots = bots;
            }
            state.used_today(&updated.pubkey_hex, now)
        };
        self.upsert_local_bot_contact_and_dm(&updated)?;
        self.sync_bot_subscriptions();

        // 若改名，向已知联系人广播一次 Bot 签名资料更新，让远端好友同步新昵称、头像元数据与 BOT 标识
        if updated.name != old_name {
            self.broadcast_bot_profile_update(&updated, updated.avatar_meta(), now);
        }

        let info = {
            let st = self.storage.guard();
            updated.to_public_info(used_today, &st)
        };
        Ok(serde_json::to_value(info).unwrap())
    }

    pub(super) fn cmd_set_bot_avatar(
        &self,
        account: String,
        bot_pubkey: String,
        data_b64: String,
    ) -> Result<Value, String> {
        let bytes = B64
            .decode(data_b64.trim())
            .map_err(|_| "Bot 头像数据不是有效 Base64".to_owned())?;
        let _ = validate_avatar_png(&bytes)?;
        let sha = sha256_hex(&bytes);
        let mut bots = self.load_bots_from_vault(&account)?;
        let Some(idx) = bots.iter().position(|b| b.pubkey_hex == bot_pubkey) else {
            return Err("目标 Bot 不存在".into());
        };
        let now = now_unix_secs();
        let old_sha = bots[idx].avatar_sha256.clone();
        {
            let st = self.storage.guard();
            st.store_media_blob("avatar.png", &bytes, now)
                .map_err(|e| e.to_string())?;
            st.set_media_pinned(&sha, true, now)
                .map_err(|e| e.to_string())?;
            let _ = st.prune_media_to_quota();
        }
        let mut updated = bots[idx].clone();
        updated.avatar_sha256 = Some(sha.clone());
        updated.avatar_size = Some(bytes.len() as u64);
        updated.profile_version = updated.profile_version.saturating_add(1).max(1);
        bots[idx] = updated.clone();
        self.save_bots_to_vault(&account, &bots)?;
        let used_today = {
            let mut state = self.hosted_bots.guard();
            if state.owner_pk != account {
                state.reset_for_account(account, bots);
            } else {
                state.bots = bots;
            }
            state.used_today(&updated.pubkey_hex, now)
        };
        self.upsert_local_bot_contact_and_dm(&updated)?;
        if let Some(old) = old_sha.as_deref().filter(|o| *o != sha) {
            let st = self.storage.guard();
            Self::release_avatar_pin_if_unused(&st, Some(old), None, now);
        }
        self.broadcast_bot_profile_update(&updated, updated.avatar_meta(), now);
        let info = {
            let st = self.storage.guard();
            updated.to_public_info(used_today, &st)
        };
        Ok(serde_json::to_value(info).unwrap())
    }

    pub(super) fn cmd_clear_bot_avatar(
        &self,
        account: String,
        bot_pubkey: String,
    ) -> Result<Value, String> {
        let mut bots = self.load_bots_from_vault(&account)?;
        let Some(idx) = bots.iter().position(|b| b.pubkey_hex == bot_pubkey) else {
            return Err("目标 Bot 不存在".into());
        };
        let now = now_unix_secs();
        let old_sha = bots[idx].avatar_sha256.clone();
        let mut updated = bots[idx].clone();
        updated.avatar_sha256 = None;
        updated.avatar_size = None;
        updated.profile_version = updated.profile_version.saturating_add(1).max(1);
        bots[idx] = updated.clone();
        self.save_bots_to_vault(&account, &bots)?;
        let used_today = {
            let mut state = self.hosted_bots.guard();
            if state.owner_pk != account {
                state.reset_for_account(account, bots);
            } else {
                state.bots = bots;
            }
            state.used_today(&updated.pubkey_hex, now)
        };
        self.upsert_local_bot_contact_and_dm(&updated)?;
        if let Some(old) = old_sha.as_deref() {
            let st = self.storage.guard();
            Self::release_avatar_pin_if_unused(&st, Some(old), None, now);
        }
        self.broadcast_bot_profile_update(
            &updated,
            AvatarMeta {
                sha256: Some(String::new()),
                ..AvatarMeta::default()
            },
            now,
        );
        let info = {
            let st = self.storage.guard();
            updated.to_public_info(used_today, &st)
        };
        Ok(serde_json::to_value(info).unwrap())
    }

    pub(super) fn cmd_delete_bot(
        &self,
        account: String,
        bot_pubkey: String,
    ) -> Result<Value, String> {
        let mut bots = self.load_bots_from_vault(&account)?;
        let old_sha = bots
            .iter()
            .find(|b| b.pubkey_hex == bot_pubkey)
            .and_then(|b| b.avatar_sha256.clone());
        let before = bots.len();
        bots.retain(|b| b.pubkey_hex != bot_pubkey);
        if bots.len() == before {
            return Err("目标 Bot 不存在".into());
        }
        self.save_bots_to_vault(&account, &bots)?;
        {
            let mut state = self.hosted_bots.guard();
            state.bots = bots;
            state.groups.retain(|(bpk, _), _| bpk != &bot_pubkey);
        }
        if let Some(old) = old_sha.as_deref() {
            let st = self.storage.guard();
            Self::release_avatar_pin_if_unused(&st, Some(old), None, now_unix_secs());
        }
        self.sync_bot_subscriptions();
        Ok(Value::Null)
    }

    pub(super) fn cmd_export_bot_nsec(
        &self,
        account: String,
        bot_pubkey: String,
        confirm: bool,
        pin: Option<String>,
    ) -> Result<Value, String> {
        if !confirm {
            return Err("导出 Bot 私钥必须经过用户二次确认".into());
        }
        if self.vault.is_app_lock_enabled() {
            let p = pin.as_deref().unwrap_or("");
            if !self
                .vault
                .verify_app_lock_pin(p)
                .map_err(|e| e.to_string())?
            {
                return Err("应用锁 PIN 校验失败，拒绝导出 Bot 私钥".into());
            }
        }
        let bots = self.load_bots_from_vault(&account)?;
        let bot = bots
            .into_iter()
            .find(|b| b.pubkey_hex == bot_pubkey)
            .ok_or_else(|| "目标 Bot 不存在".to_owned())?;
        let kp = bot.keypair()?;
        Ok(json!({
            "pubkey_hex": kp.pubkey_hex(),
            "npub": kp.npub(),
            "nsec": kp.nsec(),
        }))
    }

    pub(super) fn cmd_reset_bots(&self, account: String) -> Result<Value, String> {
        let (file, _) = self.bots_vault_record(&account)?;
        match std::fs::remove_file(&file) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err("无法重置独立 Bot 保险箱".into()),
        }
        self.hosted_bots
            .guard()
            .reset_for_account(account, Vec::new());
        self.sync_bot_subscriptions();
        Ok(Value::Null)
    }

    /// 创建者在本机发送私聊给自己托管的 Bot 时，直接本地落盘并派发 `CoreEvent::BotRequest`（离线 0ms 可用）。
    pub(super) fn try_send_local_bot_dm(
        &self,
        conversation_id: &str,
        body: &str,
        reply_to_id: Option<&str>,
    ) -> Option<Result<Value, String>> {
        let bot_pk = conversation_id.strip_prefix("dm:")?;
        let owner_pk = self.keys.guard().pubkey_hex();
        let bot = {
            let state = self.hosted_bots.guard();
            if state.owner_pk != owner_pk {
                return None;
            }
            state.find_bot(bot_pk)?.clone()
        };
        let trimmed = body.trim().to_owned();
        if trimmed.is_empty() {
            return Some(Err("消息内容与附件不能同时为空".into()));
        }
        let now = now_unix_secs();
        let msg_id = delivery::next_message_id(now);
        let (display_name, conv_after) = {
            let st = self.storage.guard();
            let conv = match st.get_conversation(conversation_id) {
                Ok(Some(c)) => c,
                Ok(None) => return Some(Err("会话不存在".into())),
                Err(e) => return Some(Err(e.to_string())),
            };
            if conv.request_state != "accepted" {
                return Some(Err("请先接受该会话".into()));
            }
            let dn = st
                .get_meta("display_name")
                .ok()
                .flatten()
                .unwrap_or_else(|| "我".to_owned());
            let (r_id, r_sender, r_snippet) = reply_to_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .and_then(|rid| st.message_by_id(rid).ok().flatten())
                .filter(|target| target.conversation_id == conversation_id && !target.recalled)
                .map(|target| {
                    let snippet = if !target.body.trim().is_empty() {
                        target.body.trim().chars().take(100).collect::<String>()
                    } else if let Some(ref att) = target.attachment_name {
                        format!("[附件] {att}")
                    } else {
                        String::new()
                    };
                    (
                        Some(target.id),
                        Some(target.sender_name.chars().take(64).collect()),
                        Some(snippet),
                    )
                })
                .unwrap_or((None, None, None));
            let msg = Message {
                id: msg_id.clone(),
                conversation_id: conversation_id.to_owned(),
                sender_id: owner_pk.clone(),
                sender_name: dn.clone(),
                body: trimmed.clone(),
                transport: TransportKind::Nostr,
                encrypted: true,
                outgoing: true,
                status: MessageStatus::Delivered,
                created_at: now,
                attachment_name: None,
                attachment_path: None,
                attachment_size: 0,
                error: None,
                fallback_reason: Some(if bot.enabled {
                    "本机托管 Bot 直连".to_owned()
                } else {
                    "Bot 当前已暂停".to_owned()
                }),
                reply_to_id: r_id,
                reply_to_sender: r_sender,
                reply_to_snippet: r_snippet,
                ..Message::default()
            };
            if let Err(e) = st.insert_message(&msg) {
                return Some(Err(e.to_string()));
            }
            let updated_conv = st.get_conversation(conversation_id).ok().flatten();
            (dn, (msg, updated_conv))
        };
        let (msg, updated_conv) = conv_after;
        if let Some(conversation) = updated_conv {
            Self::push_event(&self.events, CoreEvent::ConversationUpdated { conversation });
        }

        if bot.enabled {
            if let Some(prompt) = extract_bot_prompt(&trimmed, &bot.name, false) {
                let should_emit = {
                    let mut state = self.hosted_bots.guard();
                    let quota_ok = state.check_quota(&bot, &owner_pk, now).is_ok();
                    let accepted = quota_ok
                        && state.mark_triggered((bot.pubkey_hex.clone(), msg_id.clone()));
                    if accepted {
                        state.record_minute_hit(&bot.pubkey_hex, &owner_pk, now);
                    }
                    accepted
                };
                if should_emit {
                    Self::push_event(
                        &self.events,
                        CoreEvent::BotRequest {
                            bot_pubkey: bot.pubkey_hex,
                            conversation_id: conversation_id.to_owned(),
                            group_id: None,
                            group_title: None,
                            sender_pubkey: owner_pk.clone(),
                            sender_name: display_name,
                            message_id: msg_id,
                            prompt,
                            recipients: vec![owner_pk],
                            created_at: now,
                        },
                    );
                }
            }
        }

        Some(Ok(serde_json::to_value(msg).unwrap()))
    }

    /// 创建者在群聊发消息后，若群内包含本机托管的已启用 Bot 且命中 `@BotName`，立即本地触发（离线/低延迟，并与中继回环去重）。
    pub(super) fn maybe_dispatch_local_group_bot_triggers(
        &self,
        conversation_id: &str,
        sent_msg: &Value,
    ) {
        let Some(gid) = conversation_id.strip_prefix("grp:") else {
            return;
        };
        let Some(msg_id) = sent_msg.get("id").and_then(Value::as_str) else {
            return;
        };
        let Some(body) = sent_msg.get("body").and_then(Value::as_str) else {
            return;
        };
        let created_at = sent_msg
            .get("created_at")
            .and_then(Value::as_i64)
            .unwrap_or_else(now_unix_secs);
        let sender_name = sent_msg
            .get("sender_name")
            .and_then(Value::as_str)
            .unwrap_or("我")
            .to_owned();
        let owner_pk = self.keys.guard().pubkey_hex();
        let conv = {
            let st = self.storage.guard();
            st.get_conversation(conversation_id).ok().flatten()
        };
        let Some(conv) = conv else {
            return;
        };
        if conv.kind != ConversationKind::Group || conv.left_or_removed {
            return;
        }
        let now = now_unix_secs();
        let candidates: Vec<(HostedBotRecord, String)> = {
            let state = self.hosted_bots.guard();
            if state.owner_pk != owner_pk {
                return;
            }
            state
                .bots
                .iter()
                .filter(|b| b.enabled && conv.members.iter().any(|m| m == &b.pubkey_hex))
                .filter_map(|b| {
                    extract_bot_prompt(body, &b.name, true).map(|p| (b.clone(), p))
                })
                .collect()
        };

        for (bot, prompt) in candidates {
            let recipients: Vec<String> = conv
                .members
                .iter()
                .filter(|m| valid_avatar_sha256(m) && *m != &bot.pubkey_hex)
                .cloned()
                .collect();
            if recipients.is_empty() {
                continue;
            }
            let should_emit = {
                let mut state = self.hosted_bots.guard();
                let accepted = state.check_quota(&bot, &owner_pk, now).is_ok()
                    && state.mark_triggered((bot.pubkey_hex.clone(), msg_id.to_owned()));
                if accepted {
                    state.record_minute_hit(&bot.pubkey_hex, &owner_pk, now);
                }
                accepted
            };
            if should_emit {
                Self::push_event(
                    &self.events,
                    CoreEvent::BotRequest {
                        bot_pubkey: bot.pubkey_hex,
                        conversation_id: conversation_id.to_owned(),
                        group_id: Some(gid.to_owned()),
                        group_title: Some(conv.title.clone()),
                        sender_pubkey: owner_pk.clone(),
                        sender_name: sender_name.clone(),
                        message_id: msg_id.to_owned(),
                        prompt,
                        recipients,
                        created_at,
                    },
                );
            }
        }
    }

    /// 以独立 Bot 账号密钥对签署并发送 AI 回复（始终带 `["echo-bot", "1"]` 标记、严禁 SMTP/邮箱、原子防重放）。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn cmd_bot_reply(
        &self,
        account: String,
        bot_pubkey: String,
        conversation_id: String,
        group_id: Option<String>,
        group_title: Option<String>,
        message_id: String,
        recipients: Vec<String>,
        reply: String,
    ) -> Result<Value, String> {
        if self.keys.guard().pubkey_hex() != account {
            return Err("账号已切换".into());
        }
        if !valid_bot_reply(&reply) {
            return Err("Bot 回复内容为空、过长或包含非法控制字符".into());
        }
        let mut clean_recipients = Vec::with_capacity(recipients.len().min(GROUP_MAX_MEMBERS));
        for pk in recipients {
            let trimmed = pk.trim();
            if !valid_avatar_sha256(trimmed) || trimmed == bot_pubkey {
                continue;
            }
            if !clean_recipients.iter().any(|x| x == trimmed) {
                clean_recipients.push(trimmed.to_owned());
            }
        }
        if clean_recipients.is_empty() || clean_recipients.len() > GROUP_MAX_MEMBERS {
            return Err("Bot 回复缺少有效的公钥接收方".into());
        }

        let now = now_unix_secs();
        let (bot, bot_kp) = {
            let state = self.hosted_bots.guard();
            if state.owner_pk != account {
                return Err("账号已切换".into());
            }
            let bot = state
                .find_bot(&bot_pubkey)
                .cloned()
                .ok_or_else(|| "目标 Bot 不存在".to_owned())?;
            if !bot.enabled {
                return Err("该 Bot 已停用".into());
            }
            let dedup_key = (bot_pubkey.clone(), message_id.clone());
            if state.replied_ids.contains(&dedup_key) {
                return Err("该触发消息已回复，禁止重复发送".into());
            }
            if bot.daily_limit > 0 && state.used_today(&bot_pubkey, now) >= bot.daily_limit {
                return Err("该 Bot 今日回复额度已用完".into());
            }
            let kp = bot.keypair()?;
            (bot, kp)
        };

        let includes_owner = clean_recipients.iter().any(|pk| pk == &account);
        let remote_recipients: Vec<String> = clean_recipients
            .iter()
            .filter(|pk| *pk != &account)
            .cloned()
            .collect();

        // 若包含远端接收方，先确认 Nostr 中继已连通再构造并发布（严禁自动降级邮箱）
        let reply_msg_id = delivery::next_message_id(now);

        if !remote_recipients.is_empty() {
            let (_, wraps) = build_nip17_gift_wraps_with_bot_tag(
                &bot_kp,
                &remote_recipients,
                reply.trim(),
                group_id.as_deref(),
                group_title.as_deref(),
                Some(&reply_msg_id),
                false,
                now,
                true,
            )
            .map_err(|e| format!("封装 Bot 加密消息失败: {e}"))?;
            self.nostr_pool
                .guard()
                .as_ref()
                .ok_or_else(|| "Nostr 中继未就绪，无法发送 Bot 回复".to_owned())?
                .publish_events(&wraps)
                .map_err(|e| format!("发送 Bot 回复失败: {e}"))?;
        }

        // 原子记录去重与每日额度消耗（在远端发送校验之后、本地落盘前）
        {
            let mut state = self.hosted_bots.guard();
            let dedup_key = (bot_pubkey.clone(), message_id.clone());
            if !state.mark_replied(dedup_key) {
                return Err("该触发消息已回复，禁止重复发送".into());
            }
            state.record_daily_usage(&bot_pubkey, now);
        }

        // 若接收方包含创建者本人，直接写入创建者本地 SQLite，实现离线/零延迟渲染
        let local_msg = if includes_owner {
            let local_cid = if let Some(ref gid) = group_id {
                format!("grp:{gid}")
            } else {
                format!("dm:{bot_pubkey}")
            };
            let msg = Message {
                id: reply_msg_id.clone(),
                conversation_id: local_cid.clone(),
                sender_id: bot_pubkey.clone(),
                sender_name: bot.name.clone(),
                body: reply.trim().to_owned(),
                transport: TransportKind::Nostr,
                encrypted: true,
                outgoing: false,
                status: MessageStatus::Sent,
                created_at: now,
                attachment_name: None,
                attachment_path: None,
                attachment_size: 0,
                error: None,
                fallback_reason: None,
                ..Message::default()
            };
            let conv_after = {
                let st = self.storage.guard();
                if st.get_conversation(&local_cid).ok().flatten().is_none()
                    && group_id.is_none()
                {
                    let _ = st.upsert_conversation(&Conversation {
                        peer_pubkey: Some(bot_pubkey.clone()),
                        members: vec![account.clone(), bot_pubkey.clone()],
                        ..Conversation::empty(
                            local_cid.clone(),
                            ConversationKind::Direct,
                            bot.name.clone(),
                            "accepted".to_owned(),
                        )
                    });
                }
                let _ = st.insert_message(&msg);
                st.get_conversation(&local_cid).ok().flatten()
            };
            Self::push_event(&self.events, CoreEvent::NewMessage { message: msg.clone() });
            if let Some(conversation) = conv_after {
                Self::push_event(&self.events, CoreEvent::ConversationUpdated { conversation });
            }
            Some(msg)
        } else {
            None
        };

        Ok(json!({
            "message_id": reply_msg_id,
            "conversation_id": conversation_id,
            "bot_pubkey": bot_pubkey,
            "transport": "nostr",
            "local_message": local_msg,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_extraction_enforces_group_privacy_mode_and_dm_flexibility() {
        assert_eq!(
            extract_bot_prompt("你好世界", "helper", false).as_deref(),
            Some("你好世界")
        );
        assert_eq!(
            extract_bot_prompt("@helper 解释一下 NIP-17", "helper", false).as_deref(),
            Some("解释一下 NIP-17")
        );
        assert_eq!(
            extract_bot_prompt("/ask 解释一下 NIP-17", "helper", false).as_deref(),
            Some("解释一下 NIP-17")
        );
        // 群聊必须显式 @BotName 或 /ask@BotName
        assert_eq!(extract_bot_prompt("普通群聊消息", "helper", true), None);
        assert_eq!(extract_bot_prompt("/ask 没有指定机器人", "helper", true), None);
        assert_eq!(
            extract_bot_prompt("@Helper 总结一下", "helper", true).as_deref(),
            Some("总结一下")
        );
        assert_eq!(
            extract_bot_prompt("/ask@helper 总结一下", "helper", true).as_deref(),
            Some("总结一下")
        );
        assert_eq!(extract_bot_prompt("\x1eCONTROL", "helper", false), None);
    }

    #[test]
    fn bot_lifecycle_encryption_isolation_and_local_loopback() {
        let dir = std::env::temp_dir().join(format!("qqectomy_indep_bot_{}", rand::random::<u64>()));
        let engine = EchoEngine::open(&dir).unwrap();
        engine.shutdown();
        let owner = engine.keys.guard().pubkey_hex();

        let created = engine
            .cmd_create_bot(
                owner.clone(),
                "helper".into(),
                Some("测试机器人".into()),
                Some("简洁回答".into()),
                Some(json!({"base": "http://127.0.0.1:11434/v1", "model": "qwen2.5"})),
            )
            .unwrap();
        let bot_pk = created["pubkey_hex"].as_str().unwrap().to_owned();
        assert_ne!(bot_pk, owner);
        assert!(created.get("secret_hex").is_none());
        assert!(created.get("nsec").is_none());
        assert_eq!(created["enabled"], false);

        // 创建 Bot 后应自动在本地联系人与私聊中建立带 is_bot=true 且 id == dm:<pubkey> 的独立条目
        let contact = engine
            .storage
            .guard()
            .find_contact_by_pubkey(&bot_pk)
            .unwrap()
            .unwrap();
        assert_eq!(contact.id, format!("dm:{bot_pk}"));
        assert!(contact.is_bot);
        assert_eq!(contact.trust_state, "mutual");

        // 设置与清除独立 Bot 头像，同步更新联系人与私聊头像并校验 PNG 合法性
        assert!(engine
            .cmd_set_bot_avatar(owner.clone(), bot_pk.clone(), B64.encode(b"not-a-png"))
            .is_err());
        let valid_png = crate::social::test_avatar_png(64, 64);
        let with_avatar = engine
            .cmd_set_bot_avatar(owner.clone(), bot_pk.clone(), B64.encode(&valid_png))
            .unwrap();
        let expected_sha = sha256_hex(&valid_png);
        assert_eq!(with_avatar["avatar_sha256"].as_str(), Some(expected_sha.as_str()));
        assert!(with_avatar["avatar_path"].as_str().is_some());
        let c_after = engine
            .storage
            .guard()
            .find_contact_by_pubkey(&bot_pk)
            .unwrap()
            .unwrap();
        assert_eq!(c_after.avatar_sha256.as_deref(), Some(expected_sha.as_str()));
        let cleared = engine
            .cmd_clear_bot_avatar(owner.clone(), bot_pk.clone())
            .unwrap();
        assert!(cleared["avatar_sha256"].is_null());
        assert!(cleared["avatar_path"].is_null());

        // 启用 Bot（顺带验证 1<<32 不会截断回绕为 0 绕过额度）并验证导出 nsec 需要二次确认
        let clamped = engine
            .cmd_save_bot(
                owner.clone(),
                bot_pk.clone(),
                json!({"enabled": true, "daily_limit": 4_294_967_296u64}),
            )
            .unwrap();
        assert_eq!(clamped["daily_limit"], MAX_DAILY_LIMIT);
        engine
            .cmd_save_bot(
                owner.clone(),
                bot_pk.clone(),
                json!({"enabled": true, "daily_limit": 2}),
            )
            .unwrap();
        assert!(engine
            .cmd_export_bot_nsec(owner.clone(), bot_pk.clone(), false, None)
            .is_err());
        let exported = engine
            .cmd_export_bot_nsec(owner.clone(), bot_pk.clone(), true, None)
            .unwrap();
        assert!(exported["nsec"].as_str().unwrap().starts_with("nsec1"));

        // 清空历史事件，测试创建者离线私聊直通触发 BotRequest
        let _ = engine.poll_events();
        let dm_cid = format!("dm:{bot_pk}");
        let sent = engine
            .send_message(dm_cid.clone(), "帮我写首诗".into(), None, None, None, false, None)
            .unwrap();
        let trigger_mid = sent["id"].as_str().unwrap().to_owned();
        let evs = engine.poll_events();
        let bot_req = evs.iter().find_map(|e| match e {
            CoreEvent::BotRequest {
                bot_pubkey,
                message_id,
                prompt,
                ..
            } => Some((bot_pubkey.clone(), message_id.clone(), prompt.clone())),
            _ => None,
        });
        assert_eq!(bot_req, Some((bot_pk.clone(), trigger_mid.clone(), "帮我写首诗".into())));

        // 本地回复落盘成功，且重复回复同一触发消息被原子拒绝
        let replied = engine
            .cmd_bot_reply(
                owner.clone(),
                bot_pk.clone(),
                dm_cid.clone(),
                None,
                None,
                trigger_mid.clone(),
                vec![owner.clone()],
                "春眠不觉晓".into(),
            )
            .unwrap();
        assert_eq!(replied["transport"], "nostr");
        assert!(engine
            .cmd_bot_reply(
                owner.clone(),
                bot_pk.clone(),
                dm_cid,
                None,
                None,
                trigger_mid,
                vec![owner.clone()],
                "重复回复".into(),
            )
            .is_err());

        // 保险箱损坏可检测且 ResetBots 可安全清理恢复
        let vault_path = engine.bots_vault_record(&owner).unwrap().0;
        std::fs::write(&vault_path, b"corrupted").unwrap();
        assert!(engine.cmd_list_bots(owner.clone()).is_err());
        engine.cmd_reset_bots(owner.clone()).unwrap();
        assert_eq!(engine.cmd_list_bots(owner).unwrap(), json!([]));

        drop(engine);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn anti_loop_blocks_echo_bot_tag_and_peer_bots() {
        let dir = std::env::temp_dir().join(format!("qqectomy_bot_loop_{}", rand::random::<u64>()));
        let engine = EchoEngine::open(&dir).unwrap();
        engine.shutdown();
        let owner = engine.keys.guard().pubkey_hex();

        let bot_a = engine
            .cmd_create_bot(owner.clone(), "botA".into(), None, None, None)
            .unwrap();
        let bot_a_pk = bot_a["pubkey_hex"].as_str().unwrap().to_owned();
        engine
            .cmd_save_bot(
                owner.clone(),
                bot_a_pk.clone(),
                json!({"enabled": true, "access_mode": "public"}),
            )
            .unwrap();
        let _ = engine.poll_events();

        let remote_bot = EchoKeyPair::generate();
        let now = now_unix_secs();
        let (_, bot_wraps) = build_nip17_gift_wraps_with_bot_tag(
            &remote_bot,
            std::slice::from_ref(&bot_a_pk),
            "hello from another bot",
            None,
            None,
            Some("msg:from-bot"),
            false,
            now,
            true,
        )
        .unwrap();
        let media_dir = engine.storage.guard().media_dir().to_path_buf();
        let handled = try_handle_bot_wrap(
            &engine.hosted_bots,
            &engine.storage,
            &media_dir,
            &engine.events,
            &engine.nostr_pool,
            &owner,
            &bot_wraps[0],
            true,
        );
        assert!(handled);
        assert!(engine
            .poll_events()
            .iter()
            .all(|e| !matches!(e, CoreEvent::BotRequest { .. })));

        // 普通真人（未带 echo-bot 标签）在 public 模式下应正常触发
        let human = EchoKeyPair::generate();
        let (_, human_wraps) = build_nip17_gift_wraps_with_bot_tag(
            &human,
            std::slice::from_ref(&bot_a_pk),
            "hello from human",
            None,
            None,
            Some("msg:from-human"),
            false,
            now,
            false,
        )
        .unwrap();
        let handled_human = try_handle_bot_wrap(
            &engine.hosted_bots,
            &engine.storage,
            &media_dir,
            &engine.events,
            &engine.nostr_pool,
            &owner,
            &human_wraps[0],
            true,
        );
        assert!(handled_human);
        assert!(engine
            .poll_events()
            .iter()
            .any(|e| matches!(e, CoreEvent::BotRequest { prompt, .. } if prompt == "hello from human")));

        drop(engine);
        let _ = std::fs::remove_dir_all(dir);
    }
}
