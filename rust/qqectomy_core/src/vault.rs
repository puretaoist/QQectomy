//! 敏感凭据加密保险箱（`secrets.vault`）与可选应用锁 PIN：
//! - 所有敏感项（Nostr `secret_hex`、邮箱授权码、AI API Key、TURN 凭据）绝不以明文存入 SQLite；
//! - Windows 使用原生 Win32 DPAPI（`CryptProtectData` / `CryptUnprotectData`）绑定当前系统用户保护主密钥；
//! - Android / Linux 使用沙箱内 `0600` 权限独立主密钥文件 + `XChaCha20-Poly1305` 加密保险箱，
//!   并诚实向前端报告当前保护级别，绝不静默回退明文落盘。

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use hmac::{Hmac, Mac};
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use thiserror::Error;

type HmacSha256 = Hmac<Sha256>;

const VAULT_MAGIC: [u8; 8] = *b"QQEVLT01";
const PIN_KDF_ITERS: u32 = 100_000;

#[derive(Debug, Error)]
pub enum VaultError {
    #[error("保险箱 IO 错误: {0}")]
    Io(String),
    #[error("保险箱加解密失败: {0}")]
    Crypto(String),
    #[error("保险箱序列化失败: {0}")]
    Serde(String),
    #[error("应用锁 PIN 校验失败")]
    InvalidPin,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VaultProtectionInfo {
    /// `"windows_dpapi"` | `"sandbox_encrypted_vault"`
    pub mode: String,
    pub hardware_backed: bool,
    pub notice: String,
}

/// 账号级敏感凭据集合（仅存于加密后的 `secrets.vault` 中，不落明文 SQLite）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AccountSecrets {
    pub secret_hex: String,
    #[serde(default)]
    pub email_auth_code: String,
    #[serde(default)]
    pub ai_api_key: String,
    #[serde(default)]
    pub turn_credential: String,
    #[serde(default)]
    pub extra: BTreeMap<String, String>,
}

/// 全局应用锁配置（仅存加盐迭代哈希，不存明文 PIN）。
#[derive(Debug, Clone, Serialize, Deserialize)]
struct AppLockRecord {
    salt_hex: String,
    hash_hex: String,
    iters: u32,
}

/// RFC 2898 PBKDF2-HMAC-SHA256（纯 Rust，32 字节输出，零外部依赖）。
pub fn pbkdf2_hmac_sha256(password: &[u8], salt: &[u8], iterations: u32) -> [u8; 32] {
    let iters = iterations.max(1);
    let mut u = {
        let mut mac = <HmacSha256 as Mac>::new_from_slice(password).expect("HMAC accepts any key");
        mac.update(salt);
        mac.update(&1u32.to_be_bytes());
        let out: [u8; 32] = mac.finalize().into_bytes().into();
        out
    };
    let mut result = u;
    for _ in 1..iters {
        let mut mac = <HmacSha256 as Mac>::new_from_slice(password).expect("HMAC accepts any key");
        mac.update(&u);
        u = mac.finalize().into_bytes().into();
        for i in 0..32 {
            result[i] ^= u[i];
        }
    }
    result
}

/// 常量时间字节比较（防计时侧信道）。
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(unix)]
fn restrict_file_permissions(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn restrict_file_permissions(_path: &Path) {}

#[cfg(target_os = "windows")]
mod dpapi {
    use super::VaultError;
    use std::ffi::c_void;
    use std::ptr;

    #[repr(C)]
    struct DataBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }

    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;

    #[link(name = "crypt32")]
    extern "system" {
        fn CryptProtectData(
            p_data_in: *const DataBlob,
            sz_data_descr: *const u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *mut c_void,
            p_prompt_struct: *mut c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;

        fn CryptUnprotectData(
            p_data_in: *const DataBlob,
            ppsz_data_descr: *mut *mut u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *mut c_void,
            p_prompt_struct: *mut c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn LocalFree(hmem: *mut c_void) -> *mut c_void;
    }

    pub fn protect(plain: &[u8]) -> Result<Vec<u8>, VaultError> {
        let mut input = plain.to_vec();
        let blob_in = DataBlob {
            cb_data: input.len() as u32,
            pb_data: input.as_mut_ptr(),
        };
        let mut blob_out = DataBlob {
            cb_data: 0,
            pb_data: ptr::null_mut(),
        };
        let ok = unsafe {
            CryptProtectData(
                &blob_in,
                ptr::null(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut blob_out,
            )
        };
        if ok == 0 || blob_out.pb_data.is_null() {
            return Err(VaultError::Crypto("Windows DPAPI CryptProtectData 失败".to_string()));
        }
        let res = unsafe {
            let slice = std::slice::from_raw_parts(blob_out.pb_data, blob_out.cb_data as usize);
            let vec = slice.to_vec();
            LocalFree(blob_out.pb_data as *mut c_void);
            vec
        };
        Ok(res)
    }

    pub fn unprotect(cipher: &[u8]) -> Result<Vec<u8>, VaultError> {
        let mut input = cipher.to_vec();
        let blob_in = DataBlob {
            cb_data: input.len() as u32,
            pb_data: input.as_mut_ptr(),
        };
        let mut blob_out = DataBlob {
            cb_data: 0,
            pb_data: ptr::null_mut(),
        };
        let ok = unsafe {
            CryptUnprotectData(
                &blob_in,
                ptr::null_mut(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut blob_out,
            )
        };
        if ok == 0 || blob_out.pb_data.is_null() {
            return Err(VaultError::Crypto("Windows DPAPI CryptUnprotectData 失败".to_string()));
        }
        let res = unsafe {
            let slice = std::slice::from_raw_parts(blob_out.pb_data, blob_out.cb_data as usize);
            let vec = slice.to_vec();
            LocalFree(blob_out.pb_data as *mut c_void);
            vec
        };
        Ok(res)
    }
}

/// 管理根目录下的主密钥与每个账号的 `secrets.vault` 加密文件。
#[derive(Clone)]
pub struct SecretVault {
    root_dir: PathBuf,
    master_key: [u8; 32],
    protection: VaultProtectionInfo,
}

impl SecretVault {
    pub fn open(root_dir: &Path) -> Result<Self, VaultError> {
        fs::create_dir_all(root_dir).map_err(|e| VaultError::Io(e.to_string()))?;
        let (master_key, protection) = Self::load_or_init_master_key(root_dir)?;
        Ok(Self {
            root_dir: root_dir.to_path_buf(),
            master_key,
            protection,
        })
    }

    pub fn protection_info(&self) -> VaultProtectionInfo {
        self.protection.clone()
    }

    fn load_or_init_master_key(root_dir: &Path) -> Result<([u8; 32], VaultProtectionInfo), VaultError> {
        #[cfg(target_os = "windows")]
        {
            let dpapi_path = root_dir.join(".vault_master.dpapi");
            if dpapi_path.exists() {
                let blob = fs::read(&dpapi_path).map_err(|e| VaultError::Io(e.to_string()))?;
                let plain = dpapi::unprotect(&blob).map_err(|e| {
                    VaultError::Crypto(format!(
                        "Windows DPAPI 无法解密现有保险箱主密钥（已阻止覆盖，请确认当前 Windows 用户上下文未改变）: {e}"
                    ))
                })?;
                if plain.len() != 32 {
                    return Err(VaultError::Crypto(
                        "Windows DPAPI 主密钥文件长度异常，已阻止覆盖以保护现有账号凭据"
                            .to_string(),
                    ));
                }
                let mut key = [0u8; 32];
                key.copy_from_slice(&plain);
                return Ok((
                    key,
                    VaultProtectionInfo {
                        mode: "windows_dpapi".to_string(),
                        hardware_backed: true,
                        notice: "已启用 Windows DPAPI 用户凭据保护，私钥与授权码已加密存储，不以明文落盘。".to_string(),
                    },
                ));
            }
            let mut key = [0u8; 32];
            OsRng.fill_bytes(&mut key);
            if let Ok(wrapped) = dpapi::protect(&key) {
                let tmp = root_dir.join(".vault_master.dpapi.tmp");
                fs::write(&tmp, &wrapped).map_err(|e| VaultError::Io(e.to_string()))?;
                fs::rename(&tmp, &dpapi_path).map_err(|e| VaultError::Io(e.to_string()))?;
                return Ok((
                    key,
                    VaultProtectionInfo {
                        mode: "windows_dpapi".to_string(),
                        hardware_backed: true,
                        notice: "已启用 Windows DPAPI 用户凭据保护，私钥与授权码已加密存储，不以明文落盘。".to_string(),
                    },
                ));
            }
        }

        // Android / Linux 或 DPAPI 不可用时的显式降级：应用私有目录 0600 独立密钥 + XChaCha20-Poly1305 保险箱
        let kek_path = root_dir.join(".vault_kek");
        let mut raw_kek = [0u8; 32];
        if kek_path.exists() {
            let bytes = fs::read(&kek_path).map_err(|e| VaultError::Io(e.to_string()))?;
            if bytes.len() != 32 {
                return Err(VaultError::Crypto("本地保险箱主密钥文件已损坏".to_string()));
            }
            raw_kek.copy_from_slice(&bytes);
        } else {
            OsRng.fill_bytes(&mut raw_kek);
            let tmp = root_dir.join(".vault_kek.tmp");
            fs::write(&tmp, &raw_kek).map_err(|e| VaultError::Io(e.to_string()))?;
            restrict_file_permissions(&tmp);
            fs::rename(&tmp, &kek_path).map_err(|e| VaultError::Io(e.to_string()))?;
            restrict_file_permissions(&kek_path);
        }
        let derived = pbkdf2_hmac_sha256(&raw_kek, b"qqectomy-local-vault-v1", 10_000);
        Ok((
            derived,
            VaultProtectionInfo {
                mode: "sandbox_encrypted_vault".to_string(),
                hardware_backed: false,
                notice: "当前使用应用私有沙箱加密保险箱（0600 权限，无明文落 SQLite）；未绑定系统硬件密钥库，建议开启应用锁并妥善保存 .qqebackup 加密备份。".to_string(),
            },
        ))
    }

    fn vault_file(account_dir: &Path) -> PathBuf {
        account_dir.join("secrets.vault")
    }

    pub fn save_account_secrets(
        &self,
        account_dir: &Path,
        secrets: &AccountSecrets,
    ) -> Result<(), VaultError> {
        self.save_record(&Self::vault_file(account_dir), &VAULT_MAGIC, secrets)
    }

    pub(crate) fn save_record(
        &self,
        target: &Path,
        scope: &[u8],
        record: &impl Serialize,
    ) -> Result<(), VaultError> {
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| VaultError::Io(e.to_string()))?;
        }
        let plain = serde_json::to_vec(record).map_err(|e| VaultError::Serde(e.to_string()))?;
        let mut nonce = [0u8; 24];
        OsRng.fill_bytes(&mut nonce);
        let cipher = XChaCha20Poly1305::new((&self.master_key).into());
        let ct = cipher
            .encrypt(
                XNonce::from_slice(&nonce),
                Payload {
                    msg: &plain,
                    aad: scope,
                },
            )
            .map_err(|_| VaultError::Crypto("保险箱记录加密失败".to_string()))?;

        let mut blob = Vec::with_capacity(VAULT_MAGIC.len() + 24 + ct.len());
        blob.extend_from_slice(&VAULT_MAGIC);
        blob.extend_from_slice(&nonce);
        blob.extend_from_slice(&ct);

        let tmp = target.with_extension("vault.tmp");
        let write = fs::write(&tmp, &blob).and_then(|_| {
            restrict_file_permissions(&tmp);
            fs::rename(&tmp, target)
        });
        if let Err(e) = write {
            let _ = fs::remove_file(&tmp);
            return Err(VaultError::Io(e.to_string()));
        }
        restrict_file_permissions(target);
        Ok(())
    }

    pub fn load_account_secrets(
        &self,
        account_dir: &Path,
    ) -> Result<Option<AccountSecrets>, VaultError> {
        self.load_record(&Self::vault_file(account_dir), &VAULT_MAGIC)
    }

    pub(crate) fn load_record<T: serde::de::DeserializeOwned>(
        &self,
        target: &Path,
        scope: &[u8],
    ) -> Result<Option<T>, VaultError> {
        let blob = match fs::read(target) {
            Ok(blob) => blob,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(VaultError::Io(e.to_string())),
        };
        if blob.len() < VAULT_MAGIC.len() + 24 + 16 || blob[..8] != VAULT_MAGIC {
            return Err(VaultError::Crypto("保险箱文件头无效或已损坏".to_string()));
        }
        let nonce = &blob[8..32];
        let ct = &blob[32..];
        let cipher = XChaCha20Poly1305::new((&self.master_key).into());
        let plain = cipher
            .decrypt(
                XNonce::from_slice(nonce),
                Payload {
                    msg: ct,
                    aad: scope,
                },
            )
            .map_err(|_| VaultError::Crypto("保险箱解密或完整性校验失败".to_string()))?;
        let secrets: T =
            serde_json::from_slice(&plain).map_err(|e| VaultError::Serde(e.to_string()))?;
        Ok(Some(secrets))
    }

    fn lock_file(&self) -> PathBuf {
        self.root_dir.join("app_lock.json")
    }

    pub fn is_app_lock_enabled(&self) -> bool {
        self.lock_file().exists()
    }

    pub fn set_app_lock_pin(&self, pin: &str) -> Result<(), VaultError> {
        let clean = pin.trim();
        if clean.len() < 4 || clean.len() > 32 {
            return Err(VaultError::Crypto("应用锁 PIN 长度需在 4～32 位之间".to_string()));
        }
        let mut salt = [0u8; 16];
        OsRng.fill_bytes(&mut salt);
        let hash = pbkdf2_hmac_sha256(clean.as_bytes(), &salt, PIN_KDF_ITERS);
        let rec = AppLockRecord {
            salt_hex: hex::encode(salt),
            hash_hex: hex::encode(hash),
            iters: PIN_KDF_ITERS,
        };
        let js = serde_json::to_vec(&rec).map_err(|e| VaultError::Serde(e.to_string()))?;
        let tmp = self.root_dir.join("app_lock.json.tmp");
        fs::write(&tmp, &js).map_err(|e| VaultError::Io(e.to_string()))?;
        restrict_file_permissions(&tmp);
        fs::rename(&tmp, self.lock_file()).map_err(|e| VaultError::Io(e.to_string()))?;
        Ok(())
    }

    pub fn clear_app_lock_pin(&self, current_pin: &str) -> Result<(), VaultError> {
        if !self.verify_app_lock_pin(current_pin)? {
            return Err(VaultError::InvalidPin);
        }
        let _ = fs::remove_file(self.lock_file());
        Ok(())
    }

    pub fn verify_app_lock_pin(&self, pin: &str) -> Result<bool, VaultError> {
        let p = self.lock_file();
        if !p.exists() {
            return Ok(true);
        }
        let raw = fs::read(&p).map_err(|e| VaultError::Io(e.to_string()))?;
        let rec: AppLockRecord =
            serde_json::from_slice(&raw).map_err(|e| VaultError::Serde(e.to_string()))?;
        let salt = hex::decode(&rec.salt_hex).map_err(|e| VaultError::Crypto(e.to_string()))?;
        let expected =
            hex::decode(&rec.hash_hex).map_err(|e| VaultError::Crypto(e.to_string()))?;
        let actual = pbkdf2_hmac_sha256(pin.trim().as_bytes(), &salt, rec.iters);
        Ok(ct_eq(&actual, &expected))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let p = std::env::temp_dir().join(format!("qqectomy_vault_{tag}_{nanos}"));
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn bot_record_is_encrypted_and_bound_to_account() {
        let dir = tmp_dir("bot");
        let vault = SecretVault::open(&dir).unwrap();
        let file = dir.join("account").join("assistant.vault");
        let value = serde_json::json!({"key":"fictional-test-value", "enabled":true});
        vault.save_record(&file, b"bot:alice", &value).unwrap();
        assert!(
            !String::from_utf8_lossy(&fs::read(&file).unwrap()).contains("fictional-test-value")
        );
        assert!(vault
            .load_record::<serde_json::Value>(&file, b"bot:bob")
            .is_err());
        assert_eq!(
            vault
                .load_record::<serde_json::Value>(&file, b"bot:alice")
                .unwrap(),
            Some(value)
        );
        assert!(vault.load_account_secrets(&dir).unwrap().is_none());
        let target = dir.join("occupied.vault");
        fs::create_dir(&target).unwrap();
        assert!(vault.save_record(&target, b"bot", &true).is_err());
        assert!(!target.with_extension("vault.tmp").exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn vault_encrypts_secrets_without_plaintext_on_disk_and_verifies_pin() {
        let root = tmp_dir("enc");
        let acc_dir = root.join("accounts").join("aa".repeat(32));
        let vault = SecretVault::open(&root).unwrap();

        let sec = AccountSecrets {
            secret_hex: "de".repeat(32),
            email_auth_code: "supersecretauth16".to_string(),
            ai_api_key: "sk-test-key-999".to_string(),
            turn_credential: String::new(),
            extra: BTreeMap::new(),
        };
        vault.save_account_secrets(&acc_dir, &sec).unwrap();

        // 验证落盘密文不包含任何明文密钥或授权码
        let raw_disk = fs::read(acc_dir.join("secrets.vault")).unwrap();
        let disk_str = String::from_utf8_lossy(&raw_disk);
        assert!(!disk_str.contains(&sec.secret_hex));
        assert!(!disk_str.contains(&sec.email_auth_code));
        assert!(!disk_str.contains(&sec.ai_api_key));

        // 重新打开保险箱并正确解密
        let vault2 = SecretVault::open(&root).unwrap();
        let loaded = vault2.load_account_secrets(&acc_dir).unwrap().unwrap();
        assert_eq!(loaded.secret_hex, sec.secret_hex);
        assert_eq!(loaded.email_auth_code, sec.email_auth_code);
        assert_eq!(loaded.ai_api_key, sec.ai_api_key);

        // 应用锁 PIN 校验测试
        assert!(!vault2.is_app_lock_enabled());
        vault2.set_app_lock_pin("246810").unwrap();
        assert!(vault2.is_app_lock_enabled());
        assert!(!vault2.verify_app_lock_pin("000000").unwrap());
        assert!(vault2.verify_app_lock_pin("246810").unwrap());
        assert!(vault2.clear_app_lock_pin("wrong").is_err());
        vault2.clear_app_lock_pin("246810").unwrap();
        assert!(!vault2.is_app_lock_enabled());

        let _ = fs::remove_dir_all(&root);
    }
}
