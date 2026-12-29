//! 邮箱兜底通道：纯 Rust TLS IMAP4rev1（兼容 QQ 邮箱 `imap.qq.com:993` + 增量 UID + IDLE）
//! + 标准 SMTP（`lettre`，兼容 QQ 邮箱 `smtp.qq.com:465` 16 位授权码与 50MB 附件）
//! + `mail-parser`（自动解码 UTF-8 / GBK / GB18030 / Base64 / 附件）。
//!
//! 互通策略：
//! - 对方未装 EchoIM（无公钥）：发送标准纯文本/MIME 邮件，对方可直接在 QQ 邮箱或微信提醒中阅读回复；
//! - 双方均使用 EchoIM（已有对方公钥）：正文与附件自动使用与 Nostr 同源的 secp256k1 E2EE 加密。

use crate::crypto::{
    armor_email_e2ee, nip44_conversation_key, parse_pubkey, sha256_hex, try_unarmor_email_e2ee,
    xchacha_decrypt, xchacha_encrypt, EchoKeyPair,
};
use crate::models::EmailConfig;
use lettre::message::header::{ContentType, Header, HeaderName, HeaderValue};
use lettre::message::{Attachment, Mailbox, MultiPart, SinglePart};
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::client::{Tls, TlsParameters};
use lettre::{Address, AsyncSmtpTransport, AsyncTransport, Message as LettreMessage, Tokio1Executor};
use mail_parser::{HeaderValue as MpHeaderValue, MessageParser, MimeHeaders};
use rustls::{ClientConfig, RootCertStore};
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;
use tokio_rustls::TlsConnector;

#[derive(Debug, Error)]
pub enum EmailError {
    #[error("邮箱未启用或配置不完整")]
    NotConfigured,
    #[error("网络/TLS 错误: {0}")]
    Net(String),
    #[error("IMAP 协议错误: {0}")]
    Imap(String),
    #[error("SMTP 发送失败: {0}")]
    Smtp(String),
    #[error("加密/解密错误: {0}")]
    Crypto(String),
}

/// 自定义邮箱 Header，用于识别 EchoIM 聊天邮件并透传公钥/群 ID（兼容普通邮箱转发）。
macro_rules! custom_header {
    ($struct_name:ident, $header_name:expr) => {
        #[derive(Clone)]
        struct $struct_name(String);
        impl Header for $struct_name {
            fn name() -> HeaderName {
                HeaderName::new_from_ascii_str($header_name)
            }
            fn parse(s: &str) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
                Ok(Self(s.to_string()))
            }
            fn display(&self) -> HeaderValue {
                HeaderValue::new(Self::name(), self.0.clone())
            }
        }
    };
}

custom_header!(XEchoChat, "X-Echo-Chat");
custom_header!(XEchoPubkey, "X-Echo-Pubkey");
custom_header!(XEchoGroupId, "X-Echo-Group-Id");
custom_header!(XEchoGroupTitle, "X-Echo-Group-Title");
custom_header!(XEchoAttachmentEnc, "X-Echo-Attachment-Enc");
custom_header!(XEchoMsgId, "X-Echo-Msg-Id");

/// 待发送的邮件请求。
pub struct OutgoingEmail {
    pub recipients: Vec<String>,
    pub subject: String,
    pub body: String,
    /// 单聊且已知对方 Nostr 公钥时启用 E2EE；群聊或对方无公钥则发标准兼容邮件。
    pub recipient_pubkey_hex: Option<String>,
    pub group_id: Option<String>,
    pub group_title: Option<String>,
    pub attachment: Option<(String, Vec<u8>)>,
    /// 跨通道统一消息 ID（用于 P2P / Nostr / Email 降级去重）。
    pub echo_msg_id: Option<String>,
}

/// 从 IMAP 解析出的入站消息。
#[derive(Debug, Clone)]
pub struct IncomingEmail {
    pub uid: u32,
    pub message_id: String,
    pub echo_msg_id: Option<String>,
    pub from_email: String,
    pub from_name: String,
    pub to_emails: Vec<String>,
    pub sender_pubkey_hex: Option<String>,
    pub is_echo_chat: bool,
    pub group_id: Option<String>,
    pub group_title: Option<String>,
    pub body: String,
    pub encrypted: bool,
    pub timestamp: i64,
    pub attachment: Option<(String, Vec<u8>)>,
    /// In-Reply-To + References 中的 Message-ID（已归一化），用于把普通邮箱回信归位到原会话。
    pub reply_refs: Vec<String>,
    pub subject: String,
}

/// Message-ID 归一化：去掉尖括号与空白并转小写，保证收发两端可比对。
pub fn normalize_message_id(raw: &str) -> String {
    raw.trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .trim()
        .to_lowercase()
}

/// 去掉普通邮箱回信里引用的原文（QQ 邮箱「原始邮件」、Outlook「Original Message」、
/// Gmail「On ... wrote:」、「在 ... 写道：」、`>` 引用行及被引用的 E2EE 密文块），只留对方新写的内容。
pub fn strip_quoted_reply(body: &str) -> String {
    let mut kept: Vec<&str> = Vec::new();
    for line in body.lines() {
        let norm = line.replace('\u{a0}', " ");
        let t = norm.trim();
        let is_separator = (t.starts_with("---") || t.starts_with("___"))
            && (t.contains("原始邮件") || t.contains("Original") || t.contains("回复的原邮件"));
        let is_wrote = (t.starts_with("On ") && t.ends_with("wrote:"))
            || (t.starts_with('在') && (t.ends_with("写道：") || t.ends_with("写道:")));
        if is_separator || is_wrote || t.starts_with("-----BEGIN QQECTOMY-E2EE-----") {
            break;
        }
        if t.starts_with('>') {
            continue;
        }
        kept.push(line);
    }
    kept.join("\n").trim().to_string()
}

fn collect_message_ids(v: &MpHeaderValue<'_>, out: &mut Vec<String>) {
    match v {
        MpHeaderValue::Text(t) => {
            for part in t.split_whitespace() {
                let n = normalize_message_id(part);
                if !n.is_empty() {
                    out.push(n);
                }
            }
        }
        MpHeaderValue::TextList(list) => {
            for t in list {
                let n = normalize_message_id(t);
                if !n.is_empty() {
                    out.push(n);
                }
            }
        }
        _ => {}
    }
}

/// 根据 SMTP/IMAP 主机推断常见邮箱默认域名（目前针对 QQ 邮箱纯数字账号自动补全）。
pub fn default_domain_for_host(host: &str) -> Option<&'static str> {
    let h = host.trim().to_ascii_lowercase();
    if h == "qq.com" || h.ends_with(".qq.com") {
        Some("qq.com")
    } else {
        None
    }
}

/// 清洗用户输入的邮箱地址：去除零宽字符/全角符号/首尾与内部空白、`mailto:` 或 `姓名 <addr>` 包装；
/// 若是 QQ 邮箱主机且只填了纯数字 QQ 号，自动补全 `@qq.com`。
pub fn sanitize_email_address(raw: &str, default_domain: Option<&str>) -> String {
    let s: String = raw
        .chars()
        .filter(|c| !matches!(c, '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{FEFF}' | '\u{00A0}'))
        .map(|c| match c {
            '＠' => '@',
            '。' | '．' => '.',
            '＜' => '<',
            '＞' => '>',
            _ => c,
        })
        .collect();
    let trimmed = s.trim();
    // 若包含尖括号包装（如 "张三 <123@qq.com>"），提取尖括号内的真实地址
    let inner = match (trimmed.find('<'), trimmed.rfind('>')) {
        (Some(l), Some(r)) if l < r => trimmed[l + 1..r].trim(),
        _ => trimmed,
    };
    let without_scheme = inner
        .strip_prefix("mailto:")
        .or_else(|| inner.strip_prefix("MAILTO:"))
        .unwrap_or(inner);
    let mut cleaned: String = without_scheme
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    if !cleaned.contains('@')
        && !cleaned.is_empty()
        && cleaned.chars().all(|c| c.is_ascii_digit())
    {
        if let Some(domain) = default_domain {
            cleaned.push('@');
            cleaned.push_str(domain);
        }
    }
    cleaned
}

/// 清洗授权码（QQ 邮箱网页端常以 4 位一组带空格展示，复制粘贴后需去除所有空白与零宽字符）。
pub fn sanitize_auth_code(raw: &str) -> String {
    raw.chars()
        .filter(|c| {
            !c.is_whitespace()
                && !matches!(c, '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{FEFF}' | '\u{00A0}')
        })
        .collect()
}

/// 解析并校验邮箱地址，返回标准化邮箱字符串与 `lettre::message::Mailbox`。
pub fn parse_mailbox(
    raw: &str,
    default_domain: Option<&str>,
    role_label: &str,
) -> Result<(String, Mailbox), EmailError> {
    let cleaned = sanitize_email_address(raw, default_domain);
    if cleaned.is_empty() {
        return Err(EmailError::Smtp(format!(
            "{role_label}为空，请填写完整邮箱地址（如 123456@qq.com）"
        )));
    }
    let mut parts = cleaned.split('@');
    let user = parts.next().unwrap_or("");
    let domain = parts.next().unwrap_or("");
    let extra = parts.next();
    if extra.is_some() || user.is_empty() || domain.is_empty() || !domain.contains('.') {
        return Err(EmailError::Smtp(format!(
            "{role_label}格式错误（当前值: \"{cleaned}\"，请填写完整邮箱如 123456@qq.com）"
        )));
    }
    let addr = Address::new(user, domain).map_err(|e| {
        EmailError::Smtp(format!(
            "{role_label}格式错误（当前值: \"{cleaned}\"，请检查是否含非法字符）: {e}"
        ))
    })?;
    Ok((cleaned, Mailbox::new(None, addr)))
}

/// 通过标准 TLS SMTP 发送邮件（适配 QQ 邮箱 `smtp.qq.com:465` 及通用 `587` STARTTLS）。
pub async fn send_email(
    cfg: &EmailConfig,
    my_keys: &EchoKeyPair,
    req: OutgoingEmail,
) -> Result<String, EmailError> {
    let smtp_host = cfg.smtp_host.trim();
    let auth_code = sanitize_auth_code(&cfg.auth_code);
    if !cfg.enabled || cfg.email.trim().is_empty() || auth_code.is_empty() {
        return Err(EmailError::NotConfigured);
    }
    if req.recipients.is_empty() {
        return Err(EmailError::Smtp("缺少收件人邮箱".to_string()));
    }

    let mut encrypted = false;
    let mut att_encrypted = false;
    let body_text = if req.recipients.len() == 1 {
        if let Some(ref peer_hex) = req.recipient_pubkey_hex {
            let peer_pk = parse_pubkey(peer_hex).map_err(|e| EmailError::Crypto(e.to_string()))?;
            encrypted = true;
            armor_email_e2ee(&my_keys.secret_bytes(), &peer_pk, &req.body)
                .map_err(|e| EmailError::Crypto(e.to_string()))?
        } else {
            req.body.clone()
        }
    } else {
        req.body.clone()
    };

    let default_dom = default_domain_for_host(smtp_host);
    let (from_addr, from_mb) = parse_mailbox(&cfg.email, default_dom, "发件人邮箱")?;
    // 显式生成 Message-ID，便于对方用普通邮箱回信时靠 In-Reply-To/References 归位到原会话
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let mid_domain = from_addr.rsplit('@').next().unwrap_or("qqectomy.local");
    let mid_seed = format!(
        "{nanos}:{}:{}:{}",
        my_keys.pubkey_hex(),
        req.recipients.join(","),
        req.body.len()
    );
    let raw_message_id = format!(
        "<qqectomy.{}@{mid_domain}>",
        &sha256_hex(mid_seed.as_bytes())[..32]
    );
    let mut builder = LettreMessage::builder()
        .message_id(Some(raw_message_id.clone()))
        .from(from_mb)
        .subject(req.subject)
        .header(XEchoChat("1".to_string()))
        .header(XEchoPubkey(my_keys.pubkey_hex()));

    for rcpt in &req.recipients {
        let (_, mb) = parse_mailbox(rcpt, None, &format!("收件人 {rcpt}"))?;
        builder = builder.to(mb);
    }
    if let Some(gid) = req.group_id {
        builder = builder.header(XEchoGroupId(gid));
    }
    if let Some(gt) = req.group_title {
        builder = builder.header(XEchoGroupTitle(gt));
    }
    if let Some(mid) = req.echo_msg_id {
        builder = builder.header(XEchoMsgId(mid));
    }

    let message = if let Some((att_name, mut att_bytes)) = req.attachment {
        let mut final_name = att_name.clone();
        if encrypted {
            if let Some(ref peer_hex) = req.recipient_pubkey_hex {
                let peer_pk =
                    parse_pubkey(peer_hex).map_err(|e| EmailError::Crypto(e.to_string()))?;
                let conv_key = nip44_conversation_key(&my_keys.secret_bytes(), &peer_pk)
                    .map_err(|e| EmailError::Crypto(e.to_string()))?;
                att_bytes = xchacha_encrypt(&conv_key, &att_bytes)
                    .map_err(|e| EmailError::Crypto(e.to_string()))?;
                final_name = format!("{att_name}.echoenc");
                att_encrypted = true;
            }
        }
        if att_encrypted {
            builder = builder.header(XEchoAttachmentEnc("1".to_string()));
        }
        let att_part = Attachment::new(final_name).body(
            att_bytes,
            ContentType::parse("application/octet-stream").unwrap(),
        );
        builder
            .multipart(
                MultiPart::mixed()
                    .singlepart(SinglePart::plain(body_text))
                    .singlepart(att_part),
            )
            .map_err(|e| EmailError::Smtp(e.to_string()))?
    } else {
        builder
            .body(body_text)
            .map_err(|e| EmailError::Smtp(e.to_string()))?
    };

    let msg_id = normalize_message_id(&raw_message_id);

    let tls_params = TlsParameters::new(smtp_host.to_string())
        .map_err(|e| EmailError::Net(e.to_string()))?;
    let tls = if cfg.smtp_port == 465 {
        Tls::Wrapper(tls_params)
    } else {
        Tls::Required(tls_params)
    };
    let creds = Credentials::new(from_addr, auth_code);
    let mailer: AsyncSmtpTransport<Tokio1Executor> =
        AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(smtp_host)
            .port(cfg.smtp_port)
            .tls(tls)
            .credentials(creds)
            .timeout(Some(Duration::from_secs(25)))
            .build();

    mailer
        .send(message)
        .await
        .map_err(|e| EmailError::Smtp(e.to_string()))?;

    Ok(msg_id)
}

/// 从标准 TLS IMAP 增量拉取新邮件（首次仅拉取最近 25 封，避免历史邮箱撑爆本地存储）。
pub async fn fetch_new_emails(
    cfg: &EmailConfig,
    my_keys: &EchoKeyPair,
) -> Result<(u32, Vec<IncomingEmail>), EmailError> {
    let imap_host = cfg.imap_host.trim();
    let auth_code = sanitize_auth_code(&cfg.auth_code);
    if !cfg.enabled || cfg.email.trim().is_empty() || auth_code.is_empty() {
        return Err(EmailError::NotConfigured);
    }
    let (login_email, _) =
        parse_mailbox(&cfg.email, default_domain_for_host(imap_host), "邮箱账号")?;

    let mut imap = ImapConn::connect(imap_host, cfg.imap_port).await?;
    imap.login(&login_email, &auth_code).await?;
    // 尝试创建专属文件夹（若已存在服务端返回 NO，安全忽略）
    if !cfg.chat_folder.trim().is_empty() {
        let _ = imap.create_folder(&cfg.chat_folder).await;
    }
    imap.select("INBOX").await?;

    let mut uids = imap.uid_search_after(cfg.last_uid).await?;
    // 首次同步只看最近 25 封，保护存储和流量
    if cfg.last_uid == 0 && uids.len() > 25 {
        uids = uids[uids.len() - 25..].to_vec();
    }

    let mut max_uid = cfg.last_uid;
    let mut parsed_list = Vec::new();
    for uid in uids {
        if uid <= cfg.last_uid {
            continue;
        }
        // 拉取失败时立刻中止循环，绝不把 max_uid 推进到失败邮件之后（防止永久漏信）
        let raw = match imap.uid_fetch_rfc822(uid).await {
            Ok(raw) => raw,
            Err(_) => break,
        };
        if let Some(parsed) = parse_incoming_mime(uid, &raw, my_keys) {
            parsed_list.push(parsed);
        }
        if uid > max_uid {
            max_uid = uid;
        }
    }

    let _ = imap.logout().await;
    Ok((max_uid, parsed_list))
}

/// 纯 Rust MIME 解析（支持 UTF-8 / GBK / GB18030 / 附件 / EchoIM E2EE 自动解密）。
pub fn parse_incoming_mime(
    uid: u32,
    raw: &[u8],
    my_keys: &EchoKeyPair,
) -> Option<IncomingEmail> {
    let msg = MessageParser::default().parse(raw)?;
    let from = msg.from()?.first()?;
    let from_email = from.address()?.to_lowercase();
    let from_name = from
        .name()
        .map(|s| s.to_string())
        .unwrap_or_else(|| from_email.clone());

    let mut to_emails = Vec::new();
    if let Some(to_list) = msg.to() {
        for addr in to_list.iter() {
            if let Some(a) = addr.address() {
                to_emails.push(a.to_lowercase());
            }
        }
    }

    let message_id = msg
        .message_id()
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("imap-uid-{uid}"));

    let is_echo_chat = header_str(&msg, "X-Echo-Chat").is_some()
        || header_str(&msg, "Chat-Version").is_some();
    let echo_msg_id = header_str(&msg, "X-Echo-Msg-Id").filter(|s| !s.is_empty());
    let sender_pubkey_hex = header_str(&msg, "X-Echo-Pubkey");
    let group_id = header_str(&msg, "X-Echo-Group-Id")
        .or_else(|| header_str(&msg, "Chat-Group-ID"));
    let group_title = header_str(&msg, "X-Echo-Group-Title")
        .or_else(|| msg.subject().map(|s| s.to_string()));
    let att_is_enc = header_str(&msg, "X-Echo-Attachment-Enc").as_deref() == Some("1");

    let raw_body = msg
        .body_text(0)
        .map(|c| c.into_owned())
        .unwrap_or_default();

    let mut encrypted = false;
    let mut final_body = raw_body.trim().to_string();
    if let Some(ref pk_hex) = sender_pubkey_hex {
        if let Ok(peer_pk) = parse_pubkey(pk_hex) {
            if let Ok(Some(plain)) =
                try_unarmor_email_e2ee(&my_keys.secret_bytes(), &peer_pk, &raw_body)
            {
                final_body = plain;
                encrypted = true;
            }
        }
    }
    // 普通邮箱客户端的回信：去掉引用原文，只保留对方新写的内容
    if !encrypted {
        let stripped = strip_quoted_reply(&final_body);
        if !stripped.is_empty() {
            final_body = stripped;
        }
    }

    let mut reply_refs = Vec::new();
    if let Some(v) = msg.header("In-Reply-To") {
        collect_message_ids(v, &mut reply_refs);
    }
    if let Some(v) = msg.header("References") {
        collect_message_ids(v, &mut reply_refs);
    }
    let subject = msg.subject().map(|s| s.to_string()).unwrap_or_default();

    let mut attachment: Option<(String, Vec<u8>)> = None;
    if let Some(att) = msg.attachments().next() {
        let mut fname = att
            .attachment_name()
            .unwrap_or("attachment.bin")
            .to_string();
        let mut bytes = att.contents().to_vec();
        if att_is_enc {
            let mut decrypted_ok = false;
            if let Some(ref pk_hex) = sender_pubkey_hex {
                if let Ok(peer_pk) = parse_pubkey(pk_hex) {
                    if let Ok(conv_key) =
                        nip44_conversation_key(&my_keys.secret_bytes(), &peer_pk)
                    {
                        if let Ok(dec) = xchacha_decrypt(&conv_key, &bytes) {
                            bytes = dec;
                            fname = fname.strip_suffix(".echoenc").unwrap_or(&fname).to_string();
                            decrypted_ok = true;
                        }
                    }
                }
            }
            // 加密附件解密失败时绝不把原始 `.echoenc` 密文当作普通附件交付
            if decrypted_ok {
                attachment = Some((fname, bytes));
            }
        } else {
            attachment = Some((fname, bytes));
        }
    }

    let timestamp = msg
        .date()
        .map(|d| d.to_timestamp())
        .unwrap_or_else(crate::nostr::now_unix_secs);

    Some(IncomingEmail {
        uid,
        message_id,
        echo_msg_id,
        from_email,
        from_name,
        to_emails,
        sender_pubkey_hex,
        is_echo_chat,
        group_id,
        group_title,
        body: final_body,
        encrypted,
        timestamp,
        attachment,
        reply_refs,
        subject,
    })
}

fn header_str(msg: &mail_parser::Message<'_>, name: &str) -> Option<String> {
    match msg.header(name)? {
        MpHeaderValue::Text(t) => Some(t.trim().to_string()),
        MpHeaderValue::TextList(l) => l.first().map(|s| s.trim().to_string()),
        _ => None,
    }
}

/// 极简纯 Rust TLS IMAP4rev1 客户端（零第三方 IMAP 依赖，专治 QQ 邮箱长连接/UID 增量）。
struct ImapConn {
    reader: BufReader<TlsStream<TcpStream>>,
    tag_seq: u32,
}

impl ImapConn {
    async fn connect(host: &str, port: u16) -> Result<Self, EmailError> {
        let mut roots = RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let tls_cfg = ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let connector = TlsConnector::from(Arc::new(tls_cfg));

        let tcp = tokio::time::timeout(
            Duration::from_secs(15),
            TcpStream::connect((host, port)),
        )
        .await
        .map_err(|_| EmailError::Net("IMAP 连接超时".to_string()))?
        .map_err(|e| EmailError::Net(e.to_string()))?;

        let server_name = rustls::pki_types::ServerName::try_from(host.to_string())
            .map_err(|e| EmailError::Net(e.to_string()))?;
        let tls = tokio::time::timeout(
            Duration::from_secs(15),
            connector.connect(server_name, tcp),
        )
        .await
        .map_err(|_| EmailError::Net("IMAP TLS 握手超时".to_string()))?
        .map_err(|e| EmailError::Net(e.to_string()))?;

        let mut conn = Self {
            reader: BufReader::new(tls),
            tag_seq: 0,
        };
        // 读取服务端欢迎横幅 (* OK ...)
        let mut banner = String::new();
        conn.reader
            .read_line(&mut banner)
            .await
            .map_err(|e| EmailError::Imap(e.to_string()))?;
        if !banner.contains("OK") {
            return Err(EmailError::Imap(format!("异常欢迎语: {}", banner.trim())));
        }
        Ok(conn)
    }

    fn next_tag(&mut self) -> String {
        self.tag_seq += 1;
        format!("A{:04}", self.tag_seq)
    }

    async fn read_imap_line_lossy(&mut self, timeout_secs: u64) -> Result<Option<String>, EmailError> {
        let mut raw = Vec::new();
        let n = tokio::time::timeout(
            Duration::from_secs(timeout_secs),
            self.reader.read_until(b'\n', &mut raw),
        )
        .await
        .map_err(|_| EmailError::Net("IMAP 读取超时".to_string()))?
        .map_err(|e| EmailError::Net(e.to_string()))?;
        if n == 0 {
            return Ok(None);
        }
        Ok(Some(String::from_utf8_lossy(&raw).into_owned()))
    }

    async fn send_cmd(&mut self, cmd: &str) -> Result<Vec<String>, EmailError> {
        let tag = self.next_tag();
        let line = format!("{tag} {cmd}\r\n");
        self.reader
            .get_mut()
            .write_all(line.as_bytes())
            .await
            .map_err(|e| EmailError::Net(e.to_string()))?;
        self.reader
            .get_mut()
            .flush()
            .await
            .map_err(|e| EmailError::Net(e.to_string()))?;

        let mut lines = Vec::new();
        loop {
            let Some(buf) = self.read_imap_line_lossy(20).await? else {
                return Err(EmailError::Net("IMAP 对端关闭连接".to_string()));
            };
            if buf.starts_with(&format!("{tag} ")) {
                if buf.contains(" OK") {
                    return Ok(lines);
                }
                return Err(EmailError::Imap(buf.trim().to_string()));
            }
            lines.push(buf);
        }
    }

    async fn login(&mut self, user: &str, pass: &str) -> Result<(), EmailError> {
        let cmd = format!("LOGIN \"{}\" \"{}\"", escape_imap(user), escape_imap(pass));
        self.send_cmd(&cmd).await?;
        Ok(())
    }

    async fn create_folder(&mut self, folder: &str) -> Result<(), EmailError> {
        let cmd = format!("CREATE \"{}\"", escape_imap(folder));
        self.send_cmd(&cmd).await?;
        Ok(())
    }

    async fn select(&mut self, mailbox: &str) -> Result<(), EmailError> {
        let cmd = format!("SELECT \"{}\"", escape_imap(mailbox));
        self.send_cmd(&cmd).await?;
        Ok(())
    }

    async fn uid_search_after(&mut self, last_uid: u32) -> Result<Vec<u32>, EmailError> {
        let range = if last_uid == 0 {
            "ALL".to_string()
        } else {
            format!("UID {}:*", last_uid + 1)
        };
        let lines = self.send_cmd(&format!("UID SEARCH {range}")).await?;
        let mut uids = Vec::new();
        for l in lines {
            if let Some(rest) = l.strip_prefix("* SEARCH") {
                for tok in rest.split_whitespace() {
                    if let Ok(u) = tok.parse::<u32>() {
                        uids.push(u);
                    }
                }
            }
        }
        uids.sort_unstable();
        Ok(uids)
    }

    async fn uid_fetch_rfc822(&mut self, uid: u32) -> Result<Vec<u8>, EmailError> {
        let tag = self.next_tag();
        let line = format!("{tag} UID FETCH {uid} (BODY.PEEK[])\r\n");
        self.reader
            .get_mut()
            .write_all(line.as_bytes())
            .await
            .map_err(|e| EmailError::Net(e.to_string()))?;
        self.reader
            .get_mut()
            .flush()
            .await
            .map_err(|e| EmailError::Net(e.to_string()))?;

        let mut payload = Vec::new();
        loop {
            let Some(header_line) = self.read_imap_line_lossy(25).await? else {
                return Err(EmailError::Net("IMAP FETCH 连接断开".to_string()));
            };
            if header_line.starts_with(&format!("{tag} ")) {
                if header_line.contains(" OK") {
                    return Ok(payload);
                }
                return Err(EmailError::Imap(header_line.trim().to_string()));
            }
            // 解析 IMAP literal `{size}\r\n`（上限 64MB 并带超时保护，防 OOM 与永久阻塞）
            if let Some(size) = parse_imap_literal_size(&header_line) {
                const MAX_IMAP_LITERAL_BYTES: usize = 64 * 1024 * 1024;
                if size > MAX_IMAP_LITERAL_BYTES {
                    return Err(EmailError::Imap(format!("邮件体积超出上限 ({size}B)")));
                }
                let mut body = vec![0u8; size];
                tokio::time::timeout(Duration::from_secs(60), self.reader.read_exact(&mut body))
                    .await
                    .map_err(|_| EmailError::Net("IMAP FETCH 正文读取超时".to_string()))?
                    .map_err(|e| EmailError::Net(e.to_string()))?;
                if payload.is_empty() {
                    payload = body;
                }
            }
        }
    }

    async fn logout(&mut self) -> Result<(), EmailError> {
        let _ = self.send_cmd("LOGOUT").await;
        Ok(())
    }
}

fn escape_imap(s: &str) -> String {
    s.replace(['\r', '\n'], "")
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
}

fn parse_imap_literal_size(line: &str) -> Option<usize> {
    let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
    if !trimmed.ends_with('}') {
        return None;
    }
    let open = trimmed.rfind('{')?;
    trimmed[open + 1..trimmed.len() - 1].parse::<usize>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mime_parse_plain_and_e2ee() {
        let alice = EchoKeyPair::generate();
        let bob = EchoKeyPair::generate();

        // 1. 普通 QQ 邮箱用户回信（无 E2EE，无 EchoIM 客户端）
        let plain_raw = b"From: Friend <friend@qq.com>\r\n\
To: me@qq.com\r\n\
Subject: Re: Hi\r\n\
Message-ID: <plain-001@qq.com>\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
\r\n\
Hello from QQ Mail web!\r\n";
        let inc1 = parse_incoming_mime(10, plain_raw, &bob).unwrap();
        assert_eq!(inc1.from_email, "friend@qq.com");
        assert!(!inc1.encrypted);
        assert_eq!(inc1.body, "Hello from QQ Mail web!");

        // 2. 双方都用 EchoIM 的加密邮箱兜底消息
        let armored = armor_email_e2ee(&alice.secret_bytes(), &bob.pubkey_bytes(), "端到端加密邮件兜底").unwrap();
        let enc_raw = format!(
            "From: Alice <alice@qq.com>\r\n\
To: bob@qq.com\r\n\
Subject: [EchoIM]\r\n\
Message-ID: <enc-002@qq.com>\r\n\
X-Echo-Chat: 1\r\n\
X-Echo-Pubkey: {}\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
\r\n\
{}",
            alice.pubkey_hex(),
            armored
        );
        let inc2 = parse_incoming_mime(11, enc_raw.as_bytes(), &bob).unwrap();
        assert!(inc2.is_echo_chat);
        assert!(inc2.encrypted);
        assert_eq!(inc2.body, "端到端加密邮件兜底");
    }

    #[test]
    fn imap_literal_size_parser() {
        assert_eq!(
            parse_imap_literal_size("* 1 FETCH (UID 42 BODY[] {1234}\r\n"),
            Some(1234)
        );
        assert_eq!(parse_imap_literal_size("A0001 OK FETCH completed\r\n"), None);
    }

    #[test]
    fn mailbox_sanitizer_handles_qq_and_dirty_inputs() {
        let (addr1, _) = parse_mailbox("123456789", Some("qq.com"), "发件人").unwrap();
        assert_eq!(addr1, "123456789@qq.com");

        let (addr2, _) =
            parse_mailbox(" 123456 ＠qq。com\u{200B} ", Some("qq.com"), "发件人").unwrap();
        assert_eq!(addr2, "123456@qq.com");

        let (addr3, _) = parse_mailbox("张三 <alice@qq.com>", None, "发件人").unwrap();
        assert_eq!(addr3, "alice@qq.com");

        let (addr4, _) = parse_mailbox("mailto:bob@163.com", None, "收件人").unwrap();
        assert_eq!(addr4, "bob@163.com");

        assert_eq!(sanitize_auth_code("abcd efgh\tijkl\nmnop"), "abcdefghijklmnop");

        let err = parse_mailbox("not-an-email", None, "发件人").unwrap_err();
        assert!(err.to_string().contains("not-an-email"));
    }

    #[test]
    fn plain_mail_client_reply_is_threaded_and_unquoted() {
        let me = EchoKeyPair::generate();
        // 模拟 QQ 邮箱网页端普通回信：无 X-Echo-* 头、发件地址为 foxmail 别名、带引用原文
        let raw = "From: =?UTF-8?B?5bCP546L?= <xiaowang@foxmail.com>\r\n\
To: me@qq.com\r\n\
Subject: Re: [QQectomy] 小王\r\n\
Message-ID: <reply-001@foxmail.com>\r\n\
In-Reply-To: <qqectomy.abc123@qq.com>\r\n\
References: <qqectomy.first@qq.com> <qqectomy.abc123@qq.com>\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
\r\n\
收到啦，晚上见\r\n\
\r\n\
------------------\u{a0}原始邮件\u{a0}------------------\r\n\
发件人: me@qq.com\r\n\
你好\r\n";
        let inc = parse_incoming_mime(20, raw.as_bytes(), &me).unwrap();
        assert!(!inc.is_echo_chat);
        assert_eq!(inc.from_email, "xiaowang@foxmail.com");
        assert_eq!(inc.body, "收到啦，晚上见");
        assert!(inc.reply_refs.contains(&"qqectomy.abc123@qq.com".to_string()));
        assert!(inc.reply_refs.contains(&"qqectomy.first@qq.com".to_string()));
        assert!(inc.subject.contains("[QQectomy]"));
    }

    #[test]
    fn quote_stripper_handles_common_clients() {
        assert_eq!(
            strip_quoted_reply("好的\n\n在 2026年12月27日 16:00，me@qq.com 写道：\n> 你好"),
            "好的"
        );
        assert_eq!(
            strip_quoted_reply("OK\nOn Sat, Dec 27, 2026 at 4 PM <me@qq.com> wrote:\n> hi"),
            "OK"
        );
        assert_eq!(
            strip_quoted_reply("收到\n-----BEGIN QQECTOMY-E2EE-----\nxxx"),
            "收到"
        );
    }
}
