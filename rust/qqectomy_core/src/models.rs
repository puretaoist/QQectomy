use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// 传输通道类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportKind {
    P2p,
    Nostr,
    Email,
}

/// 待发送内容的体积分类（决定降级策略）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentKind {
    /// 纯文本 / 控制消息：有现成 P2P 直连走 P2P，否则直接走 Nostr，绝不等待打洞超时。
    Text,
    /// 小附件可经 Nostr 内嵌或分片，大小上限见 SMALL_MEDIA_NOSTR_LIMIT_BYTES。
    SmallMedia,
    /// 超出小媒体上限的附件走 P2P 或邮箱，Nostr 只传加密清单。
    LargeFile,
}

/// 单条消息的通道上限，优先于会话偏好，重试不可放宽。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DeliveryPolicy {
    #[default]
    Standard,
    NoEmail,
}

impl DeliveryPolicy {
    pub(crate) fn allows_email(self) -> bool {
        self == Self::Standard
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct DeliveryOptions {
    pub policy: DeliveryPolicy,
    pub unique_reply_to: Option<String>,
}

/// 会话发送路由偏好。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoutePreference {
    /// 默认：Nostr 主力，大附件/全 Relay 离线/纯邮箱联系人自动降级邮箱兜底。
    Auto,
    /// 强制走 Nostr。
    ForceNostr,
    /// 强制走邮箱兜底（如大附件或离线重要通知）。
    ForceEmail,
}

impl Default for RoutePreference {
    fn default() -> Self {
        Self::Auto
    }
}

/// 会话类型：私聊或群聊。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConversationKind {
    Direct,
    Group,
}

/// 本地用户公开身份（`get_identity` 绝不再返回 `nsec` 私钥，私钥仅由显式确认导出接口返回）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Identity {
    pub pubkey_hex: String,
    pub npub: String,
    pub display_name: String,
    #[serde(default)]
    pub local_note: String,
    #[serde(default)]
    pub account_dir: String,
    #[serde(default)]
    pub vault_mode: String,
    #[serde(default)]
    pub vault_notice: String,
    #[serde(default)]
    pub app_lock_enabled: bool,
    #[serde(default)]
    pub avatar_sha256: Option<String>,
    #[serde(default)]
    pub avatar_path: Option<String>,
}

/// 本地多账号列表条目。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountSummary {
    pub pubkey_hex: String,
    pub npub: String,
    pub display_name: String,
    #[serde(default)]
    pub local_note: String,
    pub created_at: i64,
    pub last_used_at: i64,
}

/// `.qqebackup` 加密备份导入前预览信息。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupPreview {
    pub version: u32,
    pub created_at: i64,
    pub pubkey_hex: String,
    pub npub: String,
    pub display_name: String,
    pub message_count: i64,
    pub conversation_count: i64,
    pub media_bytes: u64,
    pub includes_media: bool,
    pub conflict_exists: bool,
    pub file_path: String,
}

/// 去中心化加密小群人数硬上限（含群主本人，对齐 NIP-17 未引入 MLS 前的建议规模）。
pub const GROUP_MAX_MEMBERS: usize = 10;

/// 联系人：分离本地备注与对方公开昵称，明确信任与邮箱验证状态。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Contact {
    pub id: String,
    /// 最终展示名（优先 `local_alias`，其次 `public_name`，再回退邮箱/npub 短写）。
    pub name: String,
    #[serde(default)]
    pub local_alias: String,
    #[serde(default)]
    pub public_name: String,
    pub pubkey_hex: Option<String>,
    pub npub: Option<String>,
    pub email: Option<String>,
    #[serde(default)]
    pub email_verified: bool,
    /// `"local"` | `"invited"` | `"mutual"` | `"request"` | `"blocked"`
    #[serde(default = "default_trust_local")]
    pub trust_state: String,
    #[serde(default)]
    pub favorite: bool,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub profile_version: i64,
    #[serde(default)]
    pub avatar_sha256: Option<String>,
    #[serde(default)]
    pub avatar_path: Option<String>,
    #[serde(default)]
    pub is_bot: bool,
    pub updated_at: i64,
}

fn default_trust_local() -> String {
    "local".to_string()
}

fn default_request_accepted() -> String {
    "accepted".to_string()
}

fn default_group_version() -> i64 {
    1
}

/// 会话概要（用于首页列表，内存占用极小）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Conversation {
    pub id: String,
    pub kind: ConversationKind,
    pub title: String,
    pub peer_pubkey: Option<String>,
    pub peer_email: Option<String>,
    /// 群成员列表（统一包含群主/自己；发送时自动过滤本端公钥）。
    pub members: Vec<String>,
    pub last_message: String,
    pub last_time: i64,
    pub unread_count: i64,
    pub preferred_route: RoutePreference,
    /// `"accepted"` | `"pending_in"`（陌生人消息请求/群邀请）| `"pending_out"` | `"rejected"`
    #[serde(default = "default_request_accepted")]
    pub request_state: String,
    #[serde(default)]
    pub group_owner: Option<String>,
    #[serde(default = "default_group_version")]
    pub group_version: i64,
    #[serde(default)]
    pub left_or_removed: bool,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub avatar_sha256: Option<String>,
    #[serde(default)]
    pub avatar_path: Option<String>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub unread_mentions: i64,
}

impl Conversation {
    /// 仅用于新会话。请求状态由调用方根据来源和身份明确指定。
    pub(crate) fn empty(
        id: String,
        kind: ConversationKind,
        title: String,
        request_state: String,
    ) -> Self {
        Self {
            id,
            kind,
            title,
            request_state,
            peer_pubkey: None,
            peer_email: None,
            members: Vec::new(),
            last_message: String::new(),
            last_time: 0,
            unread_count: 0,
            preferred_route: RoutePreference::Auto,
            group_owner: None,
            group_version: default_group_version(),
            left_or_removed: false,
            muted: false,
            avatar_sha256: None,
            avatar_path: None,
            pinned: false,
            archived: false,
            unread_mentions: 0,
        }
    }
}

/// 消息发送状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageStatus {
    Sending,
    RelayAccepted,
    Delivered,
    Read,
    Unconfirmed,
    Sent,
    Failed,
}

/// 统一消息模型（P2P、Nostr 与邮箱消息归一化存储）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub id: String,
    pub conversation_id: String,
    pub sender_id: String,
    pub sender_name: String,
    pub body: String,
    pub transport: TransportKind,
    pub encrypted: bool,
    pub outgoing: bool,
    pub status: MessageStatus,
    pub created_at: i64,
    pub attachment_name: Option<String>,
    pub attachment_path: Option<String>,
    pub attachment_size: i64,
    pub error: Option<String>,
    #[serde(default)]
    pub fallback_reason: Option<String>,
    #[serde(default)]
    pub reply_to_id: Option<String>,
    #[serde(default)]
    pub reply_to_sender: Option<String>,
    #[serde(default)]
    pub reply_to_snippet: Option<String>,
    #[serde(default)]
    pub edited_at: Option<i64>,
    #[serde(default)]
    pub recalled: bool,
    #[serde(default)]
    pub reactions: BTreeMap<String, Vec<String>>,
}

impl Default for Message {
    fn default() -> Self {
        Self {
            id: String::new(),
            conversation_id: String::new(),
            sender_id: String::new(),
            sender_name: String::new(),
            body: String::new(),
            transport: TransportKind::Nostr,
            encrypted: true,
            outgoing: false,
            status: MessageStatus::Sent,
            created_at: 0,
            attachment_name: None,
            attachment_path: None,
            attachment_size: 0,
            error: None,
            fallback_reason: None,
            reply_to_id: None,
            reply_to_sender: None,
            reply_to_snippet: None,
            edited_at: None,
            recalled: false,
            reactions: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StickerItem {
    pub sha256: String,
    pub mime: String,
    pub path: Option<String>,
    pub uses: i64,
    pub last_used: i64,
}

pub fn is_sticker_attachment_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("sticker_") else {
        return false;
    };
    let Some((sha, ext)) = rest.split_once('.') else {
        return false;
    };
    sha.len() == 64
        && sha
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        && matches!(ext, "png" | "jpg" | "jpeg" | "webp" | "gif" | "tgs")
}

pub fn sticker_ext_for_mime(mime: &str) -> &'static str {
    match mime.to_ascii_lowercase().as_str() {
        "image/jpeg" | "image/jpg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "application/x-tgsticker" => "tgs",
        _ => "png",
    }
}

/// 文件内容描述元数据（通过 E2EE 通道交换）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentDescriptor {
    pub sha256: String,
    pub mime: String,
    pub size: u64,
    pub file_name: String,
}

/// P2P 直连配置（默认开启；仅开启代理严格隐私模式时在代理环境下禁用 UDP P2P）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct P2pConfig {
    pub enabled: bool,
    pub stun_servers: Vec<String>,
    /// 单次直连打洞超时（默认 8000ms）。
    pub timeout_ms: u64,
}

impl Default for P2pConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            stun_servers: vec![
                "stun.chat.bilibili.com:3478".to_string(),
                "stun.hitv.com:3478".to_string(),
                "stun.douyucdn.cn:18000".to_string(),
                "stun.miwifi.com:3478".to_string(),
                "fwa.lifesizecloud.com:3478".to_string(),
                "stun.hot-chilli.net:3478".to_string(),
                "stun.cloudflare.com:3478".to_string(),
            ],
            timeout_ms: 8000,
        }
    }
}

/// 单个活跃 P2P 对端会话状态。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct P2pPeerStatus {
    pub peer_pubkey: String,
    pub session_id: String,
    pub remote_addr: String,
    pub connected: bool,
    pub last_seen_at: i64,
    #[serde(default)]
    pub path_kind: String,
    #[serde(default)]
    pub rtt_ms: Option<u32>,
    #[serde(default)]
    pub loss_rate_pct: Option<u8>,
}

/// P2P 全局状态摘要。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct P2pStatus {
    pub enabled: bool,
    pub blocked_by_proxy: bool,
    pub block_reason: Option<String>,
    pub local_candidates: Vec<String>,
    pub public_candidate: Option<String>,
    #[serde(default)]
    pub ipv6_candidates: Vec<String>,
    #[serde(default)]
    pub nat_type: String,
    #[serde(default)]
    pub strict_proxy_privacy: bool,
    pub active_peers: Vec<P2pPeerStatus>,
}

/// P2P 文件传输实时进度事件载荷。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct P2pTransferProgress {
    pub transfer_id: String,
    pub conversation_id: String,
    pub sha256: String,
    pub file_name: String,
    pub total_bytes: u64,
    pub transferred_bytes: u64,
    pub outgoing: bool,
    /// `"in_progress"` | `"completed"` | `"failed"` | `"cancelled"`
    pub status: String,
    pub error: Option<String>,
}

/// 邮箱兜底配置（内置 QQ 邮箱预设，亦兼容 163/Gmail/Outlook 等标准 IMAP/SMTP）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmailConfig {
    pub enabled: bool,
    pub email: String,
    /// QQ 邮箱为 16 位授权码，不存 QQ 登录密码。
    pub auth_code: String,
    pub imap_host: String,
    pub imap_port: u16,
    pub smtp_host: String,
    pub smtp_port: u16,
    /// 聊天专用 IMAP 文件夹名（避免污染正常收件箱）。
    pub chat_folder: String,
    /// 上一次同步到的最大 IMAP UID（增量拉取，不重拉历史）。
    pub last_uid: u32,
}

impl EmailConfig {
    pub fn qq_mail_preset(email: String, auth_code: String) -> Self {
        Self {
            enabled: true,
            email,
            auth_code,
            imap_host: "imap.qq.com".to_string(),
            imap_port: 993,
            smtp_host: "smtp.qq.com".to_string(),
            smtp_port: 465,
            chat_folder: "QQectomy".to_string(),
            last_uid: 0,
        }
    }
}

impl Default for EmailConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            email: String::new(),
            auth_code: String::new(),
            imap_host: "imap.qq.com".to_string(),
            imap_port: 993,
            smtp_host: "smtp.qq.com".to_string(),
            smtp_port: 465,
            chat_folder: "QQectomy".to_string(),
            last_uid: 0,
        }
    }
}

/// Relay 状态。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelayStatus {
    pub url: String,
    pub enabled: bool,
    pub connected: bool,
    pub last_error: Option<String>,
    #[serde(default)]
    pub rtt_ms: Option<u64>,
}

/// 本地存储配额与占用统计。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StorageStats {
    pub db_bytes: u64,
    pub media_bytes: u64,
    pub media_quota_bytes: u64,
    pub message_count: i64,
    pub conversation_count: i64,
}

/// Rust 内核向 Flutter 推送的异步事件。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CoreEvent {
    VoiceSignal {
        account: String,
        peer: String,
        conversation_id: String,
        packet: crate::social::VoicePacket,
    },
    NewMessage {
        message: Message,
    },
    MessageUpdated {
        message: Message,
    },
    ConversationUpdated {
        conversation: Conversation,
    },
    ContactUpdated {
        contact: Contact,
    },
    RelayStatusChanged {
        relays: Vec<RelayStatus>,
    },
    EmailStatusChanged {
        connected: bool,
        note: String,
    },
    P2pStatusChanged {
        status: P2pStatus,
    },
    P2pTransferProgress {
        progress: P2pTransferProgress,
    },
    AccountSwitched {
        pubkey_hex: String,
        account_dir: String,
    },
    PeerTyping {
        conversation_id: String,
        peer_pubkey: String,
        ts: i64,
    },
    MessagesDeleted {
        conversation_id: String,
        message_ids: Vec<String>,
    },
    BotRequest {
        bot_pubkey: String,
        conversation_id: String,
        group_id: Option<String>,
        group_title: Option<String>,
        sender_pubkey: String,
        sender_name: String,
        message_id: String,
        prompt: String,
        recipients: Vec<String>,
        created_at: i64,
    },
    BotReplyResult {
        account: String,
        bot_pubkey: String,
        request_id: String,
        error: Option<String>,
    },
    QueueOverflow,
}
