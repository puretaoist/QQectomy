use super::{EchoEngine, EngineLock};
use crate::accounts::{account_dir, save_registry};
use crate::backup::{export_account_backup, import_account_backup, preview_account_backup};
use crate::crypto::EchoKeyPair;
use crate::models::AccountSummary;
use crate::nostr::now_unix_secs;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

impl EchoEngine {
    pub(super) fn cmd_get_identity(&self) -> Result<Value, String> {
        let mut value = serde_json::to_value(self.current_public_identity()).unwrap();
        value["native_profile_sync"] = json!(true);
        Ok(value)
    }

    pub(super) fn cmd_export_nsec(
        &self,
        confirm: bool,
        pin: Option<String>,
    ) -> Result<Value, String> {
        if !confirm {
            return Err("导出私钥必须经过用户二次确认".to_string());
        }
        if self.vault.is_app_lock_enabled() {
            let p = pin.as_deref().unwrap_or("");
            if !self
                .vault
                .verify_app_lock_pin(p)
                .map_err(|e| e.to_string())?
            {
                return Err("应用锁 PIN 校验失败，拒绝导出私钥".to_string());
            }
        }
        let kp = self.keys.guard().clone();
        Ok(json!({ "nsec": kp.nsec(), "npub": kp.npub() }))
    }

    pub(super) fn cmd_list_accounts(&self) -> Result<Value, String> {
        let reg = self.registry.guard().clone();
        let prot = self.vault.protection_info();
        Ok(json!({
            "active_pubkey_hex": reg.active_pubkey_hex,
            "accounts": reg.accounts,
            "vault_mode": prot.mode,
            "vault_hardware_backed": prot.hardware_backed,
            "vault_notice": prot.notice,
            "app_lock_enabled": self.vault.is_app_lock_enabled(),
        }))
    }

    pub(super) fn cmd_create_account(
        &self,
        display_name: Option<String>,
        local_note: Option<String>,
    ) -> Result<Value, String> {
        let fresh = EchoKeyPair::generate();
        let pk = fresh.pubkey_hex();
        let dn = display_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("新账号")
            .to_string();
        let note = local_note.unwrap_or_default().trim().to_string();
        let acc_dir = account_dir(&self.root_dir, &pk);
        let _ = Self::open_account_store(&self.vault, &acc_dir, Some(fresh.clone()), &dn)?;
        let now = now_unix_secs();
        {
            let mut reg = self.registry.guard();
            reg.upsert(AccountSummary {
                pubkey_hex: pk.clone(),
                npub: fresh.npub(),
                display_name: dn,
                local_note: note,
                created_at: now,
                last_used_at: now,
            });
            save_registry(&self.root_dir, &reg)?;
        }
        let id = self.switch_active_account(&pk)?;
        Ok(serde_json::to_value(id).unwrap())
    }

    pub(super) fn cmd_import_account(
        &self,
        nsec: String,
        display_name: Option<String>,
        local_note: Option<String>,
        switch_immediately: Option<bool>,
    ) -> Result<Value, String> {
        // 导入已有 nsec 一律写入独立 accounts/<pubkey>/ 命名空间，绝不覆盖当前账号数据库
        let new_kp = EchoKeyPair::from_secret_str(&nsec).map_err(|e| e.to_string())?;
        let pk = new_kp.pubkey_hex();
        let dn = display_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("导入账号")
            .to_string();
        let note = local_note.unwrap_or_default().trim().to_string();
        let acc_dir = account_dir(&self.root_dir, &pk);
        let _ = Self::open_account_store(&self.vault, &acc_dir, Some(new_kp.clone()), &dn)?;
        let now = now_unix_secs();
        {
            let mut reg = self.registry.guard();
            let existing_note = reg.find(&pk).map(|a| a.local_note.clone());
            reg.upsert(AccountSummary {
                pubkey_hex: pk.clone(),
                npub: new_kp.npub(),
                display_name: dn,
                local_note: if note.is_empty() {
                    existing_note.unwrap_or_default()
                } else {
                    note
                },
                created_at: now,
                last_used_at: now,
            });
            save_registry(&self.root_dir, &reg)?;
        }
        if switch_immediately.unwrap_or(true) {
            let id = self.switch_active_account(&pk)?;
            Ok(serde_json::to_value(id).unwrap())
        } else {
            Ok(json!({ "npub": new_kp.npub(), "pubkey_hex": pk }))
        }
    }

    pub(super) fn cmd_switch_account(&self, pubkey_hex: String) -> Result<Value, String> {
        let id = self.switch_active_account(pubkey_hex.trim())?;
        Ok(serde_json::to_value(id).unwrap())
    }

    pub(super) fn cmd_update_account_note(
        &self,
        pubkey_hex: String,
        local_note: String,
    ) -> Result<Value, String> {
        let mut reg = self.registry.guard();
        let acc = reg
            .accounts
            .iter_mut()
            .find(|a| a.pubkey_hex == pubkey_hex.trim())
            .ok_or_else(|| "目标账号不存在".to_string())?;
        acc.local_note = local_note.trim().to_string();
        let updated = acc.clone();
        save_registry(&self.root_dir, &reg)?;
        Ok(serde_json::to_value(updated).unwrap())
    }

    pub(super) fn cmd_delete_account(
        &self,
        pubkey_hex: String,
        confirm_npub_prefix: String,
    ) -> Result<Value, String> {
        let pk = pubkey_hex.trim().to_string();
        let target = {
            let reg = self.registry.guard();
            reg.find(&pk)
                .cloned()
                .ok_or_else(|| "目标账号不存在".to_string())?
        };
        let confirm = confirm_npub_prefix.trim();
        let required_prefix: String = target.npub.chars().take(12).collect();
        if confirm.len() < 12 || !target.npub.starts_with(confirm) {
            return Err(format!(
                "确认标识不匹配：请输入该账号 npub 前缀（至少 12 位，如 {required_prefix}）"
            ));
        }

        let deleting_active = {
            let reg = self.registry.guard();
            reg.active_pubkey_hex == pk
        };

        // 若删除当前活跃账号，先切换到其余账号或新建一个空白账号，释放 SQLite 文件句柄后再删目录
        if deleting_active {
            let next_pk = {
                let reg = self.registry.guard();
                reg.accounts
                    .iter()
                    .find(|a| a.pubkey_hex != pk)
                    .map(|a| a.pubkey_hex.clone())
            };
            if let Some(other) = next_pk {
                self.switch_active_account(&other)?;
            } else {
                let fresh = EchoKeyPair::generate();
                let fpk = fresh.pubkey_hex();
                let fdir = account_dir(&self.root_dir, &fpk);
                let _ = Self::open_account_store(&self.vault, &fdir, Some(fresh.clone()), "我")?;
                let now = now_unix_secs();
                {
                    let mut reg = self.registry.guard();
                    reg.upsert(AccountSummary {
                        pubkey_hex: fpk.clone(),
                        npub: fresh.npub(),
                        display_name: "我".to_string(),
                        local_note: String::new(),
                        created_at: now,
                        last_used_at: now,
                    });
                    save_registry(&self.root_dir, &reg)?;
                }
                self.switch_active_account(&fpk)?;
            }
        }

        {
            let mut reg = self.registry.guard();
            reg.remove(&pk);
            save_registry(&self.root_dir, &reg)?;
        }
        let del_dir = account_dir(&self.root_dir, &pk);
        let _ = fs::remove_dir_all(&del_dir);
        Ok(json!({ "deleted": pk, "active_identity": self.current_public_identity() }))
    }

    pub(super) fn cmd_set_app_lock_pin(&self, pin: String) -> Result<Value, String> {
        self.vault
            .set_app_lock_pin(&pin)
            .map_err(|e| e.to_string())?;
        Ok(json!({ "app_lock_enabled": true }))
    }

    pub(super) fn cmd_clear_app_lock_pin(&self, current_pin: String) -> Result<Value, String> {
        self.vault
            .clear_app_lock_pin(&current_pin)
            .map_err(|e| e.to_string())?;
        Ok(json!({ "app_lock_enabled": false }))
    }

    pub(super) fn cmd_verify_app_lock_pin(&self, pin: String) -> Result<Value, String> {
        let ok = self
            .vault
            .verify_app_lock_pin(&pin)
            .map_err(|e| e.to_string())?;
        Ok(json!({ "verified": ok }))
    }

    pub(super) fn cmd_export_account_backup(
        &self,
        passphrase: String,
        include_media: Option<bool>,
        out_path: Option<String>,
    ) -> Result<Value, String> {
        let kp = self.keys.guard().clone();
        let sec = self.secrets.guard().clone();
        let acc_dir = self.active_account_dir.guard().clone();
        let id = self.current_public_identity();
        let target_path = match out_path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(p) => PathBuf::from(p),
            None => {
                let short: String = id.npub.chars().take(12).collect();
                self.root_dir
                    .join("backups")
                    .join(format!("qqectomy_{short}_{}.qqebackup", now_unix_secs()))
            }
        };
        let st = self.storage.guard();
        let preview = export_account_backup(
            &acc_dir,
            &st,
            &sec,
            &kp,
            &id.display_name,
            &id.local_note,
            include_media.unwrap_or(true),
            &passphrase,
            &target_path,
        )
        .map_err(|e| e.to_string())?;
        Ok(serde_json::to_value(preview).unwrap())
    }

    pub(super) fn cmd_preview_account_backup(&self, file_path: String) -> Result<Value, String> {
        let reg = self.registry.guard();
        let preview =
            preview_account_backup(Path::new(file_path.trim()), &reg).map_err(|e| e.to_string())?;
        Ok(serde_json::to_value(preview).unwrap())
    }

    pub(super) fn cmd_import_account_backup(
        &self,
        file_path: String,
        passphrase: String,
        overwrite_existing: Option<bool>,
        switch_immediately: Option<bool>,
    ) -> Result<Value, String> {
        let overwrite = overwrite_existing.unwrap_or(false);
        let path = Path::new(file_path.trim());
        let active_pk = self.registry.guard().active_pubkey_hex.clone();
        let overwriting_active = if overwrite {
            let reg = self.registry.guard();
            preview_account_backup(path, &reg)
                .map(|p| p.pubkey_hex == active_pk)
                .unwrap_or(false)
        } else {
            false
        };

        // 覆盖当前活跃账号前，先停网并释放其 SQLite 文件句柄（否则 Windows 下 rename 必报文件占用）
        if overwriting_active {
            if let Some(old_p2p) = self.p2p_node.guard().take() {
                old_p2p.shutdown();
            }
            if let Some(old_pool) = self.nostr_pool.guard().take() {
                old_pool.shutdown();
            }
            if let Ok(mem_st) = crate::storage::Storage::open_in_memory() {
                *self.storage.guard() = mem_st;
            }
        }

        let import_res = {
            let mut reg = self.registry.guard();
            import_account_backup(
                &self.root_dir,
                &self.vault,
                &mut reg,
                path,
                &passphrase,
                overwrite,
            )
            .map_err(|e| e.to_string())
        };

        let summary = match import_res {
            Ok(s) => s,
            Err(e) => {
                if overwriting_active {
                    let _ = self.switch_active_account(&active_pk);
                }
                return Err(e);
            }
        };

        if overwriting_active || switch_immediately.unwrap_or(true) {
            let id = self.switch_active_account(&summary.pubkey_hex)?;
            Ok(serde_json::to_value(id).unwrap())
        } else {
            Ok(serde_json::to_value(summary).unwrap())
        }
    }

    pub(super) fn cmd_import_nsec(&self, nsec: String) -> Result<Value, String> {
        self.cmd_import_account(nsec, None, None, Some(true))
    }
}
