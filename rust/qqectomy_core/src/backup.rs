//! 加密完整账号备份与恢复（`.qqebackup`）：
//! - 使用用户口令经 PBKDF2-HMAC-SHA256（120,000 轮）派生 256 位密钥 + `XChaCha20-Poly1305` 认证加密；
//! - 文件头仅存预览元数据（版本、创建时间、`npub`、昵称、消息数、媒体占用）并作为 AEAD AAD 参与完整性校验；
//! - 文件内绝不含任何明文 `nsec`、`secret_hex`、邮箱授权码或未加密媒体；
//! - 恢复采用“先内存中全量解密验签 → 临时目录构建 → 冲突检查 → 原子切换”，错误口令或损坏文件零半写入状态。

use crate::accounts::{account_dir, save_registry, AccountsRegistry};
use crate::crypto::{sha256_hex, EchoKeyPair};
use crate::models::{
    AccountSummary, BackupPreview, Contact, Conversation, DeliveryOptions, DeliveryPolicy,
    EmailConfig, Message, RelayStatus,
};
use crate::nostr::now_unix_secs;
use crate::storage::Storage;
use crate::vault::{pbkdf2_hmac_sha256, AccountSecrets, SecretVault};
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
use thiserror::Error;

const BACKUP_MAGIC: [u8; 8] = *b"QQEBAK01";
const BACKUP_VERSION: u32 = 1;
const BACKUP_KDF_ITERS: u32 = 120_000;

#[derive(Debug, Error)]
pub enum BackupError {
    #[error("备份口令至少需要 6 位字符")]
    WeakPassphrase,
    #[error("备份文件格式无效或已损坏: {0}")]
    InvalidFormat(String),
    #[error("口令错误或备份文件已被篡改")]
    DecryptFailed,
    #[error("本地已存在该账号（{0}），如需覆盖请在预览确认后勾选允许覆盖")]
    AccountConflict(String),
    #[error("IO 错误: {0}")]
    Io(String),
    #[error("内部错误: {0}")]
    Internal(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BackupHeader {
    version: u32,
    created_at: i64,
    pubkey_hex: String,
    npub: String,
    display_name: String,
    local_note: String,
    message_count: usize,
    conversation_count: usize,
    contact_count: usize,
    media_count: usize,
    media_bytes: u64,
    includes_media: bool,
    salt_hex: String,
    kdf_iters: u32,
    nonce_hex: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BackupMediaEntry {
    file_name: String,
    sha256: String,
    data_b64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BackupPayload {
    secrets: AccountSecrets,
    display_name: String,
    local_note: String,
    contacts: Vec<Contact>,
    conversations: Vec<Conversation>,
    messages: Vec<Message>,
    // 旧客户端可识别的禁止邮件且唯一回复的记录仍用旧格式。
    #[serde(default)]
    bot_sources: std::collections::BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    delivery_options: std::collections::BTreeMap<String, DeliveryOptions>,
    relays: Vec<RelayStatus>,
    email_config: EmailConfig,
    nostr_proxy: String,
    // 仅为兼容旧版备份格式保留；新版本 P2P 始终默认开启
    p2p_enabled: bool,
    #[serde(default)]
    avatar_sha256: Option<String>,
    #[serde(default)]
    avatar_mime: Option<String>,
    #[serde(default)]
    avatar_size: Option<u64>,
    #[serde(default)]
    profile_version: i64,
    #[serde(default)]
    media_quota_bytes: Option<u64>,
    #[serde(default)]
    sticker_items: Vec<crate::models::StickerItem>,
    ui_prefs_json: Option<String>,
    media_files: Vec<BackupMediaEntry>,
}

/// 跨平台提取文件名（兼容 Windows `\` 与 Unix `/` 路径分隔符）。
fn portable_file_name(path: &str) -> Option<&str> {
    path.rsplit(['/', '\\']).find(|seg| !seg.is_empty())
}

fn read_header_and_ciphertext(file_path: &Path) -> Result<(BackupHeader, Vec<u8>, Vec<u8>), BackupError> {
    let raw = fs::read(file_path).map_err(|e| BackupError::Io(e.to_string()))?;
    if raw.len() < 12 + 16 || raw[..8] != BACKUP_MAGIC {
        return Err(BackupError::InvalidFormat("文件魔数不是 QQEBAK01".to_string()));
    }
    let header_len = u32::from_be_bytes([raw[8], raw[9], raw[10], raw[11]]) as usize;
    if header_len == 0 || 12 + header_len + 16 > raw.len() {
        return Err(BackupError::InvalidFormat("文件头长度越界".to_string()));
    }
    let header_bytes = raw[12..12 + header_len].to_vec();
    let header: BackupHeader = serde_json::from_slice(&header_bytes)
        .map_err(|e| BackupError::InvalidFormat(e.to_string()))?;
    if header.version != BACKUP_VERSION {
        return Err(BackupError::InvalidFormat(format!(
            "不支持的备份格式版本: {}",
            header.version
        )));
    }
    let ciphertext = raw[12 + header_len..].to_vec();
    Ok((header, header_bytes, ciphertext))
}

/// 导出加密完整备份 `.qqebackup`。
#[allow(clippy::too_many_arguments)]
pub fn export_account_backup(
    acc_dir: &Path,
    storage: &Storage,
    secrets: &AccountSecrets,
    kp: &EchoKeyPair,
    display_name: &str,
    local_note: &str,
    include_media: bool,
    passphrase: &str,
    out_path: &Path,
) -> Result<BackupPreview, BackupError> {
    if passphrase.trim().len() < 6 {
        return Err(BackupError::WeakPassphrase);
    }

    let contacts = storage
        .list_contacts()
        .map_err(|e| BackupError::Internal(e.to_string()))?;
    let conversations = storage
        .list_conversations()
        .map_err(|e| BackupError::Internal(e.to_string()))?;
    let conv_ids: std::collections::HashSet<&str> =
        conversations.iter().map(|c| c.id.as_str()).collect();
    let messages: Vec<Message> = storage
        .list_all_messages()
        .map_err(|e| BackupError::Internal(e.to_string()))?
        .into_iter()
        .filter(|m| conv_ids.contains(m.conversation_id.as_str()))
        .collect();
    let sticker_items = storage
        .list_stickers(500)
        .map_err(|e| BackupError::Internal(e.to_string()))?;
    let media_quota_bytes = storage.stats().ok().map(|s| s.media_quota_bytes);
    let relays = storage
        .list_relays()
        .map_err(|e| BackupError::Internal(e.to_string()))?;
    let mut email_cfg = storage
        .load_email_config()
        .map_err(|e| BackupError::Internal(e.to_string()))?;
    // 导出包内部加密载荷包含真实授权码，恢复后重新写入保险箱
    email_cfg.auth_code = secrets.email_auth_code.clone();

    let nostr_proxy = storage
        .get_meta("nostr_proxy")
        .ok()
        .flatten()
        .unwrap_or_default();
    let p2p_enabled = true;
    let avatar_sha256 = storage
        .get_meta("avatar_sha256")
        .ok()
        .flatten()
        .filter(|s| crate::social::valid_avatar_sha256(s));
    let avatar_mime = storage.get_meta("avatar_mime").ok().flatten();
    let avatar_size = storage
        .get_meta("avatar_size")
        .ok()
        .flatten()
        .and_then(|v| v.parse::<u64>().ok());
    let profile_version = storage
        .get_meta("profile_version")
        .ok()
        .flatten()
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0);
    let ui_prefs_json = fs::read_to_string(acc_dir.join("ui_prefs.json")).ok();

    let mut media_files = Vec::new();
    let mut media_bytes: u64 = 0;
    if include_media {
        let blobs = storage
            .list_media_blobs()
            .map_err(|e| BackupError::Internal(e.to_string()))?;
        for (sha, fname) in blobs {
            let p = storage.media_dir().join(&fname);
            if let Ok(bytes) = fs::read(&p) {
                media_bytes += bytes.len() as u64;
                media_files.push(BackupMediaEntry {
                    file_name: fname,
                    sha256: sha,
                    data_b64: B64.encode(&bytes),
                });
            }
        }
    }

    let mut salt = [0u8; 32];
    let mut nonce = [0u8; 24];
    OsRng.fill_bytes(&mut salt);
    OsRng.fill_bytes(&mut nonce);

    let now = now_unix_secs();
    let header = BackupHeader {
        version: BACKUP_VERSION,
        created_at: now,
        pubkey_hex: kp.pubkey_hex(),
        npub: kp.npub(),
        display_name: display_name.to_string(),
        local_note: local_note.to_string(),
        message_count: messages.len(),
        conversation_count: conversations.len(),
        contact_count: contacts.len(),
        media_count: media_files.len(),
        media_bytes,
        includes_media: include_media,
        salt_hex: hex::encode(salt),
        kdf_iters: BACKUP_KDF_ITERS,
        nonce_hex: hex::encode(nonce),
    };
    let header_bytes =
        serde_json::to_vec(&header).map_err(|e| BackupError::Internal(e.to_string()))?;

    let mut bot_sources = std::collections::BTreeMap::new();
    let mut delivery_options = std::collections::BTreeMap::new();
    for (id, options) in storage
        .delivery_overrides()
        .map_err(|e| BackupError::Internal(e.to_string()))?
    {
        match (options.policy, &options.unique_reply_to) {
            (DeliveryPolicy::NoEmail, Some(source)) => {
                bot_sources.insert(id, source.clone());
            }
            _ => {
                delivery_options.insert(id, options);
            }
        }
    }
    let payload = BackupPayload {
        secrets: secrets.clone(),
        display_name: display_name.to_string(),
        local_note: local_note.to_string(),
        contacts,
        conversations,
        messages,
        bot_sources,
        delivery_options,
        relays,
        email_config: email_cfg,
        nostr_proxy,
        p2p_enabled,
        avatar_sha256,
        avatar_mime,
        avatar_size,
        profile_version,
        media_quota_bytes,
        sticker_items,
        ui_prefs_json,
        media_files,
    };
    let payload_bytes =
        serde_json::to_vec(&payload).map_err(|e| BackupError::Internal(e.to_string()))?;

    let key = pbkdf2_hmac_sha256(passphrase.as_bytes(), &salt, BACKUP_KDF_ITERS);
    let cipher = XChaCha20Poly1305::new((&key).into());
    let ct = cipher
        .encrypt(
            XNonce::from_slice(&nonce),
            Payload {
                msg: &payload_bytes,
                aad: &header_bytes,
            },
        )
        .map_err(|_| BackupError::Internal("备份加密失败".to_string()))?;

    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent).map_err(|e| BackupError::Io(e.to_string()))?;
    }
    let tmp = out_path.with_extension("qqebackup.tmp");
    let mut out = Vec::with_capacity(12 + header_bytes.len() + ct.len());
    out.extend_from_slice(&BACKUP_MAGIC);
    out.extend_from_slice(&(header_bytes.len() as u32).to_be_bytes());
    out.extend_from_slice(&header_bytes);
    out.extend_from_slice(&ct);
    fs::write(&tmp, &out).map_err(|e| BackupError::Io(e.to_string()))?;
    fs::rename(&tmp, out_path).map_err(|e| BackupError::Io(e.to_string()))?;

    Ok(BackupPreview {
        version: header.version,
        created_at: header.created_at,
        pubkey_hex: header.pubkey_hex,
        npub: header.npub,
        display_name: header.display_name,
        message_count: header.message_count as i64,
        conversation_count: header.conversation_count as i64,
        media_bytes: header.media_bytes,
        includes_media: header.includes_media,
        conflict_exists: false,
        file_path: out_path.to_string_lossy().to_string(),
    })
}

/// 预览 `.qqebackup` 文件信息（不解密私钥、不修改任何本地文件）。
pub fn preview_account_backup(
    file_path: &Path,
    registry: &AccountsRegistry,
) -> Result<BackupPreview, BackupError> {
    let (header, _, _) = read_header_and_ciphertext(file_path)?;
    let conflict_exists = registry.find(&header.pubkey_hex).is_some();
    Ok(BackupPreview {
        version: header.version,
        created_at: header.created_at,
        pubkey_hex: header.pubkey_hex,
        npub: header.npub,
        display_name: header.display_name,
        message_count: header.message_count as i64,
        conversation_count: header.conversation_count as i64,
        media_bytes: header.media_bytes,
        includes_media: header.includes_media,
        conflict_exists,
        file_path: file_path.to_string_lossy().to_string(),
    })
}

/// 原子导入 `.qqebackup` 到独立账号目录（默认禁止覆盖现有账号；错误口令/损坏文件零半写入）。
pub fn import_account_backup(
    root_dir: &Path,
    vault: &SecretVault,
    registry: &mut AccountsRegistry,
    file_path: &Path,
    passphrase: &str,
    overwrite_existing: bool,
) -> Result<AccountSummary, BackupError> {
    let (header, header_bytes, ct) = read_header_and_ciphertext(file_path)?;
    let salt =
        hex::decode(&header.salt_hex).map_err(|e| BackupError::InvalidFormat(e.to_string()))?;
    let nonce =
        hex::decode(&header.nonce_hex).map_err(|e| BackupError::InvalidFormat(e.to_string()))?;
    if nonce.len() != 24 {
        return Err(BackupError::InvalidFormat("nonce 长度无效".to_string()));
    }

    // 1. 先在内存中验签解密，口令错误或文件被篡改直接报错，不碰任何磁盘目录
    let key = pbkdf2_hmac_sha256(passphrase.as_bytes(), &salt, header.kdf_iters);
    let cipher = XChaCha20Poly1305::new((&key).into());
    let plain = cipher
        .decrypt(
            XNonce::from_slice(&nonce),
            Payload {
                msg: &ct,
                aad: &header_bytes,
            },
        )
        .map_err(|_| BackupError::DecryptFailed)?;
    let payload: BackupPayload =
        serde_json::from_slice(&plain).map_err(|e| BackupError::InvalidFormat(e.to_string()))?;

    let kp = EchoKeyPair::from_secret_str(&payload.secrets.secret_hex)
        .map_err(|e| BackupError::InvalidFormat(e.to_string()))?;
    let pubkey_hex = kp.pubkey_hex();
    if pubkey_hex != header.pubkey_hex {
        return Err(BackupError::InvalidFormat(
            "备份头公钥与内部私钥不一致".to_string(),
        ));
    }

    // 2. 冲突检查：禁止静默覆盖现有账号
    let target_dir = account_dir(root_dir, &pubkey_hex);
    if (registry.find(&pubkey_hex).is_some() || target_dir.exists()) && !overwrite_existing {
        return Err(BackupError::AccountConflict(kp.npub()));
    }

    // 3. 在临时隔离目录中完整重建（失败自动清理，不留半写入状态）
    let now = now_unix_secs();
    let staging = root_dir
        .join("accounts")
        .join(format!(".restore_{pubkey_hex}_{now}"));
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging).map_err(|e| BackupError::Io(e.to_string()))?;

    let stage_res: Result<(), BackupError> = (|| {
        vault
            .save_account_secrets(&staging, &payload.secrets)
            .map_err(|e| BackupError::Internal(e.to_string()))?;

        let mut st = Storage::open(&staging).map_err(|e| BackupError::Internal(e.to_string()))?;
        // 恢复阶段先临时放宽配额，防止尚未写入头像/贴纸/消息引用前触发中途 LRU 误删
        let _ = st.set_media_quota_bytes(1024 * 1024 * 1024 * 1024);
        st.set_meta("display_name", &payload.display_name)
            .map_err(|e| BackupError::Internal(e.to_string()))?;
        st.set_meta("nostr_proxy", &payload.nostr_proxy)
            .map_err(|e| BackupError::Internal(e.to_string()))?;

        // 邮箱配置入库前清除明文 auth_code（已由 secrets.vault 保护）
        let scrubbed_email = EmailConfig {
            auth_code: String::new(),
            ..payload.email_config.clone()
        };
        st.save_email_config(&scrubbed_email)
            .map_err(|e| BackupError::Internal(e.to_string()))?;

        for r in &payload.relays {
            let _ = st.upsert_relay(&r.url, r.enabled);
        }
        for c in &payload.contacts {
            let _ = st.upsert_contact(c);
        }
        for conv in &payload.conversations {
            let _ = st.upsert_conversation(conv);
        }
        // 恢复媒体文件，并提前映射为最终目标目录 `target_dir/media/<file>`，避免写入 `.restore_*` 临时路径
        let final_media_dir = target_dir.join("media");
        let mut restored_media_map = std::collections::HashMap::<String, String>::new();
        for mf in &payload.media_files {
            if let Ok(bytes) = B64.decode(&mf.data_b64) {
                if let Ok(p) = st.store_media_blob(&mf.file_name, &bytes, now) {
                    if let Some(stored_fname) = p.file_name().and_then(|s| s.to_str()) {
                        let final_path = final_media_dir.join(stored_fname);
                        restored_media_map.insert(
                            mf.file_name.clone(),
                            final_path.to_string_lossy().to_string(),
                        );
                    }
                }
            }
        }
        for item in &payload.sticker_items {
            let _ = st.restore_sticker_item(item, now);
        }
        for conv in &payload.conversations {
            let Some(sha) = conv.avatar_sha256.as_deref() else {
                continue;
            };
            if conv.request_state != "accepted" || conv.left_or_removed {
                continue;
            }
            let Some(path) = st.find_media_by_sha256(sha).ok().flatten() else {
                continue;
            };
            let Ok(bytes) = fs::read(&path) else {
                continue;
            };
            if sha256_hex(&bytes).as_str() == sha
                && crate::social::validate_avatar_png(&bytes).is_ok()
            {
                let _ = st.set_media_pinned(sha, true, now);
            }
        }
        let mut delivery_options = payload.delivery_options;
        for (id, source) in payload.bot_sources {
            delivery_options.insert(
                id,
                DeliveryOptions {
                    policy: DeliveryPolicy::NoEmail,
                    unique_reply_to: Some(source),
                },
            );
        }
        for mut m in payload.messages {
            // 将旧路径重定向到最终目标目录（跨平台/换机导入依然可打开本地媒体）
            if let Some(ref old_p) = m.attachment_path {
                if let Some(fname) = portable_file_name(old_p) {
                    if let Some(new_p) = restored_media_map.get(fname) {
                        m.attachment_path = Some(new_p.clone());
                    }
                }
            }
            if let Some(options) = delivery_options.get(&m.id) {
                st.insert_with_recipients(&m, &[], &[], options)
                    .map_err(|e| BackupError::Internal(e.to_string()))?;
            } else {
                let _ = st.insert_message(&m);
            }
        }
        // 还原各会话原始未读数与已读水位（避免历史入站消息重新插入导致未读数虚增）
        for conv in &payload.conversations {
            let _ = st.restore_conversation_read_state(&conv.id, conv.unread_count);
        }
        let _ = st.set_meta("profile_version", &payload.profile_version.to_string());
        if let Some(ref sha) = payload.avatar_sha256 {
            if crate::social::valid_avatar_sha256(sha) {
                if let Ok(Some(path)) = st.find_media_by_sha256(sha) {
                    if let Ok(bytes) = fs::read(&path) {
                        let metadata_ok = payload
                            .avatar_mime
                            .as_deref()
                            .is_none_or(|mime| mime == crate::social::AVATAR_MIME_PNG)
                            && payload
                                .avatar_size
                                .is_none_or(|size| size == bytes.len() as u64);
                        if metadata_ok
                            && sha256_hex(&bytes).as_str() == sha.as_str()
                            && crate::social::validate_avatar_png(&bytes).is_ok()
                        {
                            let _ = st.set_meta("avatar_sha256", sha);
                            let _ = st.set_meta("avatar_mime", crate::social::AVATAR_MIME_PNG);
                            let _ = st.set_meta("avatar_size", &bytes.len().to_string());
                            let _ = st.set_media_pinned(sha, true, now);
                        }
                    }
                }
            }
        }
        let _ = st.set_media_quota_bytes(
            payload
                .media_quota_bytes
                .unwrap_or(crate::storage::DEFAULT_MEDIA_QUOTA_BYTES),
        );
        drop(st);

        if let Some(ref ui_js) = payload.ui_prefs_json {
            let _ = fs::write(staging.join("ui_prefs.json"), ui_js);
        }
        Ok(())
    })();

    if let Err(e) = stage_res {
        let _ = fs::remove_dir_all(&staging);
        return Err(e);
    }

    // 4. 原子切换目录（覆盖时先挪开旧目录，成功后再删旧目录，防止中途丢数据）
    let old_backup = if target_dir.exists() {
        let bak = root_dir
            .join("accounts")
            .join(format!(".replaced_{pubkey_hex}_{now}"));
        fs::rename(&target_dir, &bak).map_err(|e| BackupError::Io(e.to_string()))?;
        Some(bak)
    } else {
        None
    };

    if let Err(e) = fs::rename(&staging, &target_dir) {
        if let Some(bak) = old_backup {
            let _ = fs::rename(&bak, &target_dir);
        }
        let _ = fs::remove_dir_all(&staging);
        return Err(BackupError::Io(e.to_string()));
    }
    if let Some(bak) = old_backup {
        let _ = fs::remove_dir_all(&bak);
    }

    let summary = AccountSummary {
        pubkey_hex: pubkey_hex.clone(),
        npub: kp.npub(),
        display_name: payload.display_name,
        local_note: payload.local_note,
        created_at: header.created_at,
        last_used_at: now,
    };
    registry.upsert(summary.clone());
    save_registry(root_dir, registry).map_err(BackupError::Internal)?;
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{ConversationKind, MessageStatus, RoutePreference, TransportKind};
    use std::path::PathBuf;

    fn tmp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let p = std::env::temp_dir().join(format!("qqectomy_bak_{tag}_{nanos}"));
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn encrypted_backup_has_no_plaintext_secrets_rejects_wrong_pass_and_restores_cleanly() {
        let src_root = tmp_dir("src");
        let dst_root = tmp_dir("dst");
        let kp = EchoKeyPair::generate();
        let acc_dir = account_dir(&src_root, &kp.pubkey_hex());
        fs::create_dir_all(&acc_dir).unwrap();

        let secrets = AccountSecrets {
            secret_hex: kp.secret_hex(),
            email_auth_code: "my_secret_qq_auth_16".to_string(),
            ai_api_key: "sk-hidden-key-12345".to_string(),
            ..AccountSecrets::default()
        };
        let st = Storage::open(&acc_dir).unwrap();
        st.upsert_conversation(&Conversation {
            id: "dm:alice".to_string(),
            kind: ConversationKind::Direct,
            title: "Alice".to_string(),
            peer_pubkey: Some("aa".repeat(32)),
            peer_email: Some("alice@qq.com".to_string()),
            members: vec![],
            last_message: String::new(),
            last_time: 0,
            unread_count: 0,
            preferred_route: RoutePreference::Auto,
            request_state: "accepted".to_string(),
            group_owner: None,
            group_version: 1,
            left_or_removed: false,
            muted: false,
            avatar_sha256: None,
            avatar_path: None,
            pinned: false,
            archived: false,
            unread_mentions: 0,
            group_permissions: crate::models::GroupPermissions::default(),
        })
        .unwrap();
        let media_path = st.store_media_blob("photo.jpg", b"jpeg-sample-bytes", 1700000000).unwrap();
        let avatar_png = crate::social::test_avatar_png(64, 64);
        let avatar_sha = sha256_hex(&avatar_png);
        st.store_media_blob("avatar.png", &avatar_png, 1700000006).unwrap();
        st.set_media_pinned(&avatar_sha, true, 1700000006).unwrap();
        st.set_meta("avatar_sha256", &avatar_sha).unwrap();
        st.set_meta("avatar_mime", crate::social::AVATAR_MIME_PNG).unwrap();
        st.set_meta("avatar_size", &avatar_png.len().to_string()).unwrap();
        st.set_meta("profile_version", "3").unwrap();
        st.insert_message(&Message {
            id: "msg:bak-1".to_string(),
            conversation_id: "dm:alice".to_string(),
            sender_id: "alice".to_string(),
            sender_name: "Alice".to_string(),
            body: "备份恢复验证消息".to_string(),
            transport: TransportKind::P2p,
            encrypted: true,
            outgoing: false,
            status: MessageStatus::Sent,
            created_at: 1700000005,
            attachment_name: Some("photo.jpg".to_string()),
            attachment_path: Some(media_path.to_string_lossy().to_string()),
            attachment_size: 17,
            error: None,
            fallback_reason: None,
            ..Message::default()
        })
        .unwrap();
        fs::write(acc_dir.join("ui_prefs.json"), r#"{"dark":true,"accentId":"violet"}"#).unwrap();

        let reply = Message {
            id: "msg:bot-reply".into(),
            sender_id: kp.pubkey_hex(),
            sender_name: "bot".into(),
            body: "【AI 生成 · @helper · local · test】\nhello".into(),
            outgoing: true,
            status: MessageStatus::Unconfirmed,
            created_at: 1700000007,
            attachment_name: None,
            attachment_path: None,
            attachment_size: 0,
            ..st.message_by_id("msg:bak-1").unwrap().unwrap()
        };
        let reply_options = DeliveryOptions {
            policy: DeliveryPolicy::NoEmail,
            unique_reply_to: Some("msg:bak-1".into()),
        };
        st.insert_with_recipients(&reply, &[], &[], &reply_options)
            .unwrap();
        let restricted = Message {
            id: "msg:restricted".into(),
            body: "普通受限消息".into(),
            ..reply.clone()
        };
        let restricted_options = DeliveryOptions {
            policy: DeliveryPolicy::NoEmail,
            unique_reply_to: None,
        };
        st.insert_with_recipients(&restricted, &[], &[], &restricted_options)
            .unwrap();
        let bak_file = src_root.join("my_account.qqebackup");
        let prev = export_account_backup(
            &acc_dir,
            &st,
            &secrets,
            &kp,
            "测试账号",
            "工作号",
            true,
            "StrongPass#2026",
            &bak_file,
        )
        .unwrap();
        assert_eq!(prev.message_count, 3);
        assert!(prev.includes_media);

        // 1. 备份文件原始内容不得包含任何明文 nsec / secret_hex / auth_code / ai_api_key
        let raw_bytes = fs::read(&bak_file).unwrap();
        let raw_lossy = String::from_utf8_lossy(&raw_bytes);
        assert!(!raw_lossy.contains(&kp.nsec()));
        assert!(!raw_lossy.contains(&kp.secret_hex()));
        assert!(!raw_lossy.contains("my_secret_qq_auth_16"));
        assert!(!raw_lossy.contains("sk-hidden-key-12345"));
        assert!(!raw_lossy.contains("备份恢复验证消息"));

        // 2. 错误口令被拒且不产生半写入目录
        let dst_vault = SecretVault::open(&dst_root).unwrap();
        let mut dst_reg = AccountsRegistry::default();
        let err = import_account_backup(
            &dst_root,
            &dst_vault,
            &mut dst_reg,
            &bak_file,
            "WrongPass!",
            false,
        )
        .unwrap_err();
        assert!(matches!(err, BackupError::DecryptFailed));
        assert!(!account_dir(&dst_root, &kp.pubkey_hex()).exists());

        // 3. 篡改密文字节被 AEAD 拒绝
        let tampered = src_root.join("tampered.qqebackup");
        let mut bad_bytes = raw_bytes.clone();
        let last = bad_bytes.len() - 1;
        bad_bytes[last] ^= 0xFF;
        fs::write(&tampered, &bad_bytes).unwrap();
        let err2 = import_account_backup(
            &dst_root,
            &dst_vault,
            &mut dst_reg,
            &tampered,
            "StrongPass#2026",
            false,
        )
        .unwrap_err();
        assert!(matches!(err2, BackupError::DecryptFailed));

        // 4. 正确口令恢复到全新设备目录并验证数据与保险箱完整
        let preview_dst = preview_account_backup(&bak_file, &dst_reg).unwrap();
        assert!(!preview_dst.conflict_exists);
        let summary = import_account_backup(
            &dst_root,
            &dst_vault,
            &mut dst_reg,
            &bak_file,
            "StrongPass#2026",
            false,
        )
        .unwrap();
        assert_eq!(summary.pubkey_hex, kp.pubkey_hex());
        assert_eq!(summary.display_name, "测试账号");

        let restored_dir = account_dir(&dst_root, &kp.pubkey_hex());
        let restored_sec = dst_vault.load_account_secrets(&restored_dir).unwrap().unwrap();
        assert_eq!(restored_sec.email_auth_code, "my_secret_qq_auth_16");
        let restored_st = Storage::open(&restored_dir).unwrap();
        let restored_msgs = restored_st.list_messages("dm:alice", None, 10).unwrap();
        assert_eq!(restored_msgs.len(), 3);
        assert_eq!(
            restored_st.delivery_options(&reply.id).unwrap(),
            reply_options
        );
        assert!(restored_st.has_unique_reply("msg:bak-1").unwrap());
        assert_eq!(
            restored_st.delivery_options(&restricted.id).unwrap(),
            restricted_options
        );
        assert_eq!(
            restored_st.delivery_options("msg:bak-1").unwrap(),
            DeliveryOptions::default()
        );
        assert_eq!(restored_msgs[0].body, "备份恢复验证消息");
        assert_eq!(
            restored_st.get_meta("avatar_sha256").unwrap().as_deref(),
            Some(avatar_sha.as_str())
        );
        assert_eq!(restored_st.get_meta("profile_version").unwrap().as_deref(), Some("3"));
        let restored_avatar = restored_st
            .find_media_by_sha256(&avatar_sha)
            .unwrap()
            .expect("restored avatar");
        restored_st.clear_media_cache().unwrap();
        assert!(restored_avatar.exists());

        // 5. 重复导入未允许覆盖时返回冲突错误，禁止静默覆盖
        let conflict = import_account_backup(
            &dst_root,
            &dst_vault,
            &mut dst_reg,
            &bak_file,
            "StrongPass#2026",
            false,
        )
        .unwrap_err();
        assert!(matches!(conflict, BackupError::AccountConflict(_)));

        let _ = fs::remove_dir_all(&src_root);
        let _ = fs::remove_dir_all(&dst_root);
    }
}
