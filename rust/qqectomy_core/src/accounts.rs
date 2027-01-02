//! 多账号隔离目录管理（`accounts/<pubkey_hex>/`）与老单账号数据安全迁移/回滚。

use crate::crypto::EchoKeyPair;
use crate::models::{AccountSummary, EmailConfig};
use crate::nostr::now_unix_secs;
use crate::storage::Storage;
use crate::vault::{AccountSecrets, SecretVault};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

const REGISTRY_FILE: &str = "accounts_registry.json";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AccountsRegistry {
    pub active_pubkey_hex: String,
    pub accounts: Vec<AccountSummary>,
}

impl AccountsRegistry {
    pub fn find(&self, pubkey_hex: &str) -> Option<&AccountSummary> {
        self.accounts.iter().find(|a| a.pubkey_hex == pubkey_hex)
    }

    pub fn upsert(&mut self, summary: AccountSummary) {
        if let Some(ex) = self
            .accounts
            .iter_mut()
            .find(|a| a.pubkey_hex == summary.pubkey_hex)
        {
            ex.display_name = summary.display_name;
            ex.local_note = summary.local_note;
            ex.last_used_at = summary.last_used_at;
        } else {
            self.accounts.push(summary);
        }
    }

    pub fn remove(&mut self, pubkey_hex: &str) {
        self.accounts.retain(|a| a.pubkey_hex != pubkey_hex);
    }
}

pub fn account_dir(root_dir: &Path, pubkey_hex: &str) -> PathBuf {
    root_dir.join("accounts").join(pubkey_hex)
}

pub fn registry_path(root_dir: &Path) -> PathBuf {
    root_dir.join(REGISTRY_FILE)
}

pub fn load_registry(root_dir: &Path) -> Result<Option<AccountsRegistry>, String> {
    let p = registry_path(root_dir);
    if !p.exists() {
        return Ok(None);
    }
    let raw = fs::read_to_string(&p).map_err(|e| format!("读取账号注册表失败: {e}"))?;
    let reg: AccountsRegistry =
        serde_json::from_str(&raw).map_err(|e| format!("解析账号注册表失败: {e}"))?;
    Ok(Some(reg))
}

pub fn save_registry(root_dir: &Path, reg: &AccountsRegistry) -> Result<(), String> {
    fs::create_dir_all(root_dir).map_err(|e| e.to_string())?;
    let js = serde_json::to_string_pretty(reg).map_err(|e| e.to_string())?;
    let tmp = root_dir.join(format!("{REGISTRY_FILE}.tmp"));
    fs::write(&tmp, js).map_err(|e| format!("写入账号注册表失败: {e}"))?;
    fs::rename(&tmp, registry_path(root_dir)).map_err(|e| format!("替换账号注册表失败: {e}"))?;
    Ok(())
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    if !src.exists() {
        return Ok(());
    }
    fs::create_dir_all(dst).map_err(|e| e.to_string())?;
    for entry in fs::read_dir(src).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let sp = entry.path();
        let dp = dst.join(entry.file_name());
        if sp.is_dir() {
            copy_dir_recursive(&sp, &dp)?;
        } else {
            fs::copy(&sp, &dp).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// 将旧版根目录下单账号数据（`echo.db` / `media/` / `ui_prefs.json`）安全迁移到 `accounts/<pubkey>/`：
/// 1. 迁移前先完整备份到 `migration_backup_<ts>/`；
/// 2. 迁移后将 `secret_hex` 与 `email_auth_code` 移入加密 `secrets.vault`，并清理 SQLite 中的明文敏感字段；
/// 3. 任一步骤失败立即回滚（删除未完成的目标账号目录，保留旧文件与备份完好）。
pub fn migrate_legacy_if_needed(
    root_dir: &Path,
    vault: &SecretVault,
) -> Result<Option<AccountsRegistry>, String> {
    if registry_path(root_dir).exists() {
        return load_registry(root_dir);
    }
    let legacy_db = root_dir.join("echo.db");
    if !legacy_db.exists() {
        return Ok(None);
    }

    let now = now_unix_secs();
    let backup_dir = root_dir.join(format!("migration_backup_{now}"));
    fs::create_dir_all(&backup_dir).map_err(|e| format!("创建迁移备份目录失败: {e}"))?;

    // 1. 先做全量迁移前备份（不改动原始旧文件）
    for fname in ["echo.db", "echo.db-wal", "echo.db-shm", "ui_prefs.json"] {
        let src = root_dir.join(fname);
        if src.exists() {
            fs::copy(&src, backup_dir.join(fname))
                .map_err(|e| format!("备份旧文件 {fname} 失败: {e}"))?;
        }
    }
    copy_dir_recursive(&root_dir.join("media"), &backup_dir.join("media"))
        .map_err(|e| format!("备份旧媒体目录失败: {e}"))?;

    // 2. 读取旧库中的密钥与昵称以确定目标账号命名空间
    let (kp, display_name, legacy_email) = {
        let old_st = Storage::open(root_dir).map_err(|e| format!("打开旧数据库失败: {e}"))?;
        let sk_hex = old_st
            .get_meta("secret_hex")
            .map_err(|e| format!("读取旧私钥失败: {e}"))?
            .ok_or_else(|| "旧数据库缺少 secret_hex，无法自动迁移（原文件已保留在备份目录）".to_string())?;
        let kp = EchoKeyPair::from_secret_str(&sk_hex)
            .map_err(|e| format!("旧私钥损坏无法迁移（已保留原文件与备份）: {e}"))?;
        let dn = old_st
            .get_meta("display_name")
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "我".to_string());
        let email_cfg = old_st.load_email_config().unwrap_or_default();
        (kp, dn, email_cfg)
    };

    let pubkey_hex = kp.pubkey_hex();
    let target_dir = account_dir(root_dir, &pubkey_hex);

    // 3. 执行复制到隔离目录 + 写入加密保险箱 + 清理 SQLite 明文；失败即回滚 target_dir
    let migrate_res: Result<AccountsRegistry, String> = (|| {
        fs::create_dir_all(&target_dir).map_err(|e| e.to_string())?;
        for fname in ["echo.db", "echo.db-wal", "echo.db-shm", "ui_prefs.json"] {
            let src = root_dir.join(fname);
            if src.exists() {
                fs::copy(&src, target_dir.join(fname)).map_err(|e| e.to_string())?;
            }
        }
        copy_dir_recursive(&root_dir.join("media"), &target_dir.join("media"))?;

        // 将敏感凭据迁入加密保险箱
        let secrets = AccountSecrets {
            secret_hex: kp.secret_hex(),
            email_auth_code: legacy_email.auth_code.clone(),
            ..AccountSecrets::default()
        };
        vault
            .save_account_secrets(&target_dir, &secrets)
            .map_err(|e| e.to_string())?;

        // 清理隔离库 SQLite 中的明文 secret_hex 与明文邮箱授权码，并重写旧媒体绝对路径到隔离目录
        let migrated_st = Storage::open(&target_dir).map_err(|e| e.to_string())?;
        migrated_st
            .rewrite_attachment_paths_to_media_dir()
            .map_err(|e| e.to_string())?;
        migrated_st
            .delete_meta("secret_hex")
            .map_err(|e| e.to_string())?;
        let scrubbed_email = EmailConfig {
            auth_code: String::new(),
            ..legacy_email
        };
        migrated_st
            .save_email_config(&scrubbed_email)
            .map_err(|e| e.to_string())?;
        drop(migrated_st);

        let reg = AccountsRegistry {
            active_pubkey_hex: pubkey_hex.clone(),
            accounts: vec![AccountSummary {
                pubkey_hex: pubkey_hex.clone(),
                npub: kp.npub(),
                display_name,
                local_note: "默认迁移账号".to_string(),
                created_at: now,
                last_used_at: now,
            }],
        };
        save_registry(root_dir, &reg)?;
        Ok(reg)
    })();

    match migrate_res {
        Ok(reg) => Ok(Some(reg)),
        Err(e) => {
            // 迁移失败回滚：清理半成品目标目录，保留根目录旧数据与备份
            let _ = fs::remove_dir_all(&target_dir);
            Err(format!("单账号数据迁移失败并已安全回滚: {e}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{Conversation, ConversationKind, Message, MessageStatus, RoutePreference, TransportKind};

    fn tmp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let p = std::env::temp_dir().join(format!("qqectomy_acc_{tag}_{nanos}"));
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn legacy_single_account_migrates_with_backup_and_scrubs_plaintext_secrets() {
        let root = tmp_dir("migrate");
        let kp = EchoKeyPair::generate();
        {
            let st = Storage::open(&root).unwrap();
            st.set_meta("secret_hex", &kp.secret_hex()).unwrap();
            st.set_meta("display_name", "老账号").unwrap();
            st.save_email_config(&EmailConfig::qq_mail_preset(
                "123456@qq.com".to_string(),
                "legacy_auth_16xx".to_string(),
            ))
            .unwrap();
            st.upsert_conversation(&Conversation {
                id: "dm:bob".to_string(),
                kind: ConversationKind::Direct,
                title: "Bob".to_string(),
                peer_pubkey: Some("bb".repeat(32)),
                peer_email: None,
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
            st.insert_message(&Message {
                id: "m_old".to_string(),
                conversation_id: "dm:bob".to_string(),
                sender_id: "bob".to_string(),
                sender_name: "Bob".to_string(),
                body: "迁移前历史消息".to_string(),
                transport: TransportKind::Nostr,
                encrypted: true,
                outgoing: false,
                status: MessageStatus::Sent,
                created_at: 1700000001,
                attachment_name: None,
                attachment_path: None,
                attachment_size: 0,
                error: None,
                fallback_reason: None,
                ..Message::default()
            })
            .unwrap();
        }
        fs::write(root.join("ui_prefs.json"), r#"{"dark":false}"#).unwrap();

        let vault = SecretVault::open(&root).unwrap();
        let reg = migrate_legacy_if_needed(&root, &vault).unwrap().unwrap();
        assert_eq!(reg.active_pubkey_hex, kp.pubkey_hex());
        assert_eq!(reg.accounts.len(), 1);

        let acc_dir = account_dir(&root, &kp.pubkey_hex());
        // 1. 私钥与授权码已迁入加密保险箱
        let sec = vault.load_account_secrets(&acc_dir).unwrap().unwrap();
        assert_eq!(sec.secret_hex, kp.secret_hex());
        assert_eq!(sec.email_auth_code, "legacy_auth_16xx");

        // 2. 迁移后的 SQLite 不再存明文 secret_hex 与授权码，但历史消息和 ui_prefs 完好保留
        let new_st = Storage::open(&acc_dir).unwrap();
        assert!(new_st.get_meta("secret_hex").unwrap().is_none());
        assert!(new_st.load_email_config().unwrap().auth_code.is_empty());
        let msgs = new_st.list_messages("dm:bob", None, 10).unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].body, "迁移前历史消息");
        assert!(acc_dir.join("ui_prefs.json").exists());

        // 3. 迁移前备份目录存在
        let has_backup = fs::read_dir(&root)
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with("migration_backup_"));
        assert!(has_backup);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn corrupt_legacy_secret_rolls_back_cleanly() {
        let root = tmp_dir("rollback");
        {
            let st = Storage::open(&root).unwrap();
            st.set_meta("secret_hex", "not_valid_hex_key").unwrap();
        }
        let vault = SecretVault::open(&root).unwrap();
        let err = migrate_legacy_if_needed(&root, &vault).unwrap_err();
        assert!(err.contains("旧私钥损坏"));
        assert!(!registry_path(&root).exists());
        assert!(!root.join("accounts").exists());

        let _ = fs::remove_dir_all(&root);
    }
}
