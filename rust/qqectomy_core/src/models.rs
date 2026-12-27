use serde::{Deserialize, Serialize};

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
    /// 小头像 / 缩略图 / 小附件（<= 28KB）：P2P -> Nostr 加密内嵌 -> Email。
    SmallMedia,
    /// 大图片 / 视频 / 普通文件（> 28KB）：P2P -> Email（Nostr 只传加密 manifest，不传文件本体）。
    LargeFile,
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

/// 联系人：可同时绑定 Nostr 公钥与邮箱，支持双通道无缝切换。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Contact {
    pub id: String,
    pub name: String,
    pub pubkey_hex: Option<String>,
    pub npub: Option<String>,
    pub email: Option<String>,
    pub updated_at: i64,
}

/// 会话概要（用于首页列表，内存占用极小）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Conversation {
    pub id: String,
    pub kind: ConversationKind,
    pub title: String,
    pub peer_pubkey: Option<String>,
    pub peer_email: Option<String>,
    /// 群成员列表（pubkey_hex 或 email 字符串列表）。
    pub members: Vec<String>,
    pub last_message: String,
    pub last_time: i64,
    pub unread_count: i64,
    pub preferred_route: RoutePreference,
}

/// 消息发送状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageStatus {
    Sending,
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
}

/// 文件内容描述元数据（通过 E2EE 通道交换）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentDescriptor {
    pub sha256: String,
    pub mime: String,
    pub size: u64,
    pub file_name: String,
}

/// P2P 直连配置（默认关闭，需用户确认 IP 暴露提示；代理不支持 UDP 时自动禁止直连）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct P2pConfig {
    pub enabled: bool,
    pub stun_servers: Vec<String>,
    /// 单次直连打洞超时（3000～5000ms）。
    pub timeout_ms: u64,
}

impl Default for P2pConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            stun_servers: vec![
                "stun.miwifi.com:3478".to_string(),
                "stun.qq.com:3478".to_string(),
                "stun.cloudflare.com:3478".to_string(),
                "stun.l.google.com:19302".to_string(),
            ],
            timeout_ms: 4000,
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
}

/// P2P 全局状态摘要。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct P2pStatus {
    pub enabled: bool,
    pub blocked_by_proxy: bool,
    pub block_reason: Option<String>,
    pub local_candidates: Vec<String>,
    pub public_candidate: Option<String>,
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
    NewMessage { message: Message },
    MessageUpdated { message: Message },
    ConversationUpdated { conversation: Conversation },
    RelayStatusChanged { relays: Vec<RelayStatus> },
    EmailStatusChanged { connected: bool, note: String },
    P2pStatusChanged { status: P2pStatus },
    P2pTransferProgress { progress: P2pTransferProgress },
    AccountSwitched { pubkey_hex: String, account_dir: String },
}
