use serde::{Deserialize, Serialize};

/// 传输通道类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportKind {
    Nostr,
    Email,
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

/// 本地用户身份（Nostr 公私钥为根身份）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Identity {
    pub pubkey_hex: String,
    pub npub: String,
    pub nsec: String,
    pub display_name: String,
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

/// 统一消息模型（Nostr 与邮箱消息归一化存储）。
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
}
