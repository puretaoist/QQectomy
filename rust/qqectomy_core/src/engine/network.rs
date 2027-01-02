use super::{EchoEngine, EngineLock};
use crate::crypto::parse_pubkey;
use crate::email::{
    default_domain_for_host, parse_mailbox, sanitize_auth_code, sanitize_email_address,
};
use crate::models::EmailConfig;
use crate::nostr::{now_unix_secs, DEFAULT_RELAYS};
use serde_json::{json, Value};
use std::time::Duration;

impl EchoEngine {
    pub(super) fn cmd_list_relays(&self) -> Result<Value, String> {
        let list = self
            .nostr_pool
            .guard()
            .as_ref()
            .map(|p| p.statuses())
            .unwrap_or_else(|| self.storage.guard().list_relays().unwrap_or_default());
        Ok(serde_json::to_value(list).unwrap())
    }

    pub(super) fn cmd_add_relay(&self, url: String) -> Result<Value, String> {
        let u = url.trim();
        if !u.starts_with("wss://") && !u.starts_with("ws://") {
            return Err("Relay 地址必须以 wss:// 或 ws:// 开头".to_string());
        }
        self.storage
            .guard()
            .upsert_relay(u, true)
            .map_err(|e| e.to_string())?;
        self.restart_nostr_pool();
        Ok(json!({ "url": u }))
    }

    pub(super) fn cmd_remove_relay(&self, url: String) -> Result<Value, String> {
        self.storage
            .guard()
            .remove_relay(&url)
            .map_err(|e| e.to_string())?;
        self.restart_nostr_pool();
        Ok(json!({ "url": url }))
    }

    pub(super) fn cmd_toggle_relay(&self, url: String, enabled: bool) -> Result<Value, String> {
        self.storage
            .guard()
            .upsert_relay(&url, enabled)
            .map_err(|e| e.to_string())?;
        self.restart_nostr_pool();
        Ok(json!({ "url": url, "enabled": enabled }))
    }

    pub(super) fn cmd_get_nostr_proxy(&self) -> Result<Value, String> {
        let proxy = self
            .storage
            .guard()
            .get_meta("nostr_proxy")
            .ok()
            .flatten()
            .unwrap_or_default();
        Ok(json!({ "proxy": proxy }))
    }

    pub(super) fn cmd_set_nostr_proxy(&self, proxy: String) -> Result<Value, String> {
        let clean = proxy.trim();
        self.storage
            .guard()
            .set_meta("nostr_proxy", clean)
            .map_err(|e| e.to_string())?;
        self.restart_nostr_pool();
        self.restart_p2p_node();
        Ok(json!({ "proxy": clean }))
    }

    /// 读取当前账号的语音 TURN 中继配置（凭据仅存加密保险箱 `AccountSecrets.turn_credential`）。
    pub(super) fn load_voice_turn_config(&self) -> (String, String, String) {
        let (url, username) = {
            let st = self.storage.guard();
            let u = st
                .get_meta("voice_turn_url")
                .ok()
                .flatten()
                .unwrap_or_default();
            let user = st
                .get_meta("voice_turn_username")
                .ok()
                .flatten()
                .unwrap_or_default();
            (u, user)
        };
        let credential = self.secrets.guard().turn_credential.clone();
        (url, username, credential)
    }

    /// 供 `cmd_voice_action` 下发给 WebRTC 的 TURN 配置（未配置时返回 `Value::Null`）。
    pub(super) fn load_voice_turn_config_for_ice(&self) -> Value {
        let (url, username, credential) = self.load_voice_turn_config();
        let lower = url.trim().to_ascii_lowercase();
        if !(lower.starts_with("turn:") || lower.starts_with("turns:")) {
            return Value::Null;
        }
        json!({
            "url": url.trim(),
            "username": username.trim(),
            "credential": credential,
        })
    }

    pub(super) fn cmd_get_voice_turn_config(&self) -> Result<Value, String> {
        let (url, username, credential) = self.load_voice_turn_config();
        Ok(json!({
            "url": url,
            "username": username,
            "credential": credential,
        }))
    }

    pub(super) fn cmd_set_voice_turn_config(
        &self,
        url: String,
        username: String,
        credential: String,
    ) -> Result<Value, String> {
        let clean_url = url.trim().to_string();
        if !clean_url.is_empty() {
            let lower = clean_url.to_ascii_lowercase();
            if !(lower.starts_with("turn:") || lower.starts_with("turns:")) {
                return Err("TURN 地址必须以 turn: 或 turns: 开头".to_string());
            }
        }
        let (clean_user, clean_cred) = if clean_url.is_empty() {
            (String::new(), String::new())
        } else {
            (username.trim().to_string(), credential)
        };
        // 凭据只写入加密保险箱，SQLite 中绝不明文保存 TURN 密码
        {
            let mut sec = self.secrets.guard();
            sec.turn_credential = clean_cred.clone();
            let acc_dir = self.active_account_dir.guard().clone();
            self.vault
                .save_account_secrets(&acc_dir, &sec)
                .map_err(|e| e.to_string())?;
        }
        {
            let st = self.storage.guard();
            st.set_meta("voice_turn_url", &clean_url)
                .map_err(|e| e.to_string())?;
            st.set_meta("voice_turn_username", &clean_user)
                .map_err(|e| e.to_string())?;
        }
        Ok(json!({
            "url": clean_url,
            "username": clean_user,
            "credential": clean_cred,
        }))
    }

    pub(super) fn cmd_get_p2p_status(&self) -> Result<Value, String> {
        let status = self.p2p_status();
        Ok(serde_json::to_value(status).unwrap())
    }

    pub(super) fn cmd_set_p2p_strict_privacy(&self, enabled: bool) -> Result<Value, String> {
        self.storage
            .guard()
            .set_meta("p2p_strict_proxy_privacy", if enabled { "1" } else { "0" })
            .map_err(|e| e.to_string())?;
        self.restart_p2p_node();
        Ok(serde_json::to_value(self.p2p_status()).unwrap())
    }

    pub(super) fn cmd_connect_p2p_peer(&self, pubkey_hex: String) -> Result<Value, String> {
        let pk = hex::encode(parse_pubkey(&pubkey_hex).map_err(|e| e.to_string())?);
        super::connections::clear_p2p_failure(&self.p2p_fail_cooldown, &pk);
        let node = self
            .p2p_node_handle()
            .ok_or_else(|| "P2P 模块未初始化".to_string())?;
        let st = node.status();
        if !st.enabled {
            return Err("当前 P2P 直连不可用".to_string());
        }
        if st.blocked_by_proxy {
            return Err(st
                .block_reason
                .unwrap_or_else(|| "已开启代理严格隐私模式，已禁止 P2P 直连".to_string()));
        }
        self.rt.spawn(async move {
            let _ = node.connect_peer(pk, Duration::from_secs(10)).await;
        });
        Ok(json!({ "started": true }))
    }

    pub(super) fn cmd_cancel_p2p_transfer(&self, transfer_id: String) -> Result<Value, String> {
        if let Some(node) = self.p2p_node_handle() {
            node.cancel_transfer(transfer_id);
        }
        Ok(json!({ "ok": true }))
    }

    /// 前台唤醒或网络切换时的轻量快恢：不拆健康 Nostr 中继，立刻清 P2P 冷却、重探 STUN + 活跃 P2P 保活并唤醒待发队列。
    pub(super) fn cmd_kick_network(&self) -> Result<Value, String> {
        super::connections::clear_all_p2p_failures(&self.p2p_fail_cooldown);
        if let Some(node) = self.p2p_node_handle() {
            node.kick_network();
        }
        let _ = self.storage.guard().expedite_outbox(now_unix_secs());
        self.outbox_wakeup.notify_one();
        Ok(json!({ "kicked": true }))
    }

    pub(super) fn cmd_reconnect_relays(&self) -> Result<Value, String> {
        super::connections::clear_all_p2p_failures(&self.p2p_fail_cooldown);
        self.restart_nostr_pool();
        if let Some(node) = self.p2p_node_handle() {
            node.kick_network();
        }
        let _ = self.storage.guard().expedite_outbox(now_unix_secs());
        self.outbox_wakeup.notify_one();
        Ok(json!({ "restarted": true }))
    }

    pub(super) fn cmd_reset_default_relays(&self) -> Result<Value, String> {
        {
            let st = self.storage.guard();
            let existing = st.list_relays().map_err(|e| e.to_string())?;
            for r in existing {
                let _ = st.remove_relay(&r.url);
            }
            for r in DEFAULT_RELAYS {
                st.upsert_relay(r, true).map_err(|e| e.to_string())?;
            }
        }
        self.restart_nostr_pool();
        Ok(json!({ "relays": DEFAULT_RELAYS }))
    }

    pub(super) fn cmd_get_email_config(&self) -> Result<Value, String> {
        let cfg = self.load_hydrated_email_config()?;
        Ok(serde_json::to_value(cfg).unwrap())
    }

    pub(super) fn cmd_save_email_config(&self, mut config: EmailConfig) -> Result<Value, String> {
        config.imap_host = config.imap_host.trim().to_string();
        config.smtp_host = config.smtp_host.trim().to_string();
        config.chat_folder = config.chat_folder.trim().to_string();
        config.auth_code = sanitize_auth_code(&config.auth_code);
        let dom = default_domain_for_host(&config.smtp_host)
            .or_else(|| default_domain_for_host(&config.imap_host));
        config.email = sanitize_email_address(&config.email, dom);
        if config.enabled {
            parse_mailbox(&config.email, dom, "发件人邮箱").map_err(|e| e.to_string())?;
        }
        // 授权码只写入加密保险箱，SQLite 中存空字符串防止明文落盘
        {
            let mut sec = self.secrets.guard();
            sec.email_auth_code = config.auth_code.clone();
            let acc_dir = self.active_account_dir.guard().clone();
            self.vault
                .save_account_secrets(&acc_dir, &sec)
                .map_err(|e| e.to_string())?;
        }
        let scrubbed = EmailConfig {
            auth_code: String::new(),
            ..config.clone()
        };
        self.storage
            .guard()
            .save_email_config(&scrubbed)
            .map_err(|e| e.to_string())?;
        Ok(serde_json::to_value(config).unwrap())
    }

    pub(super) fn cmd_sync_email_now(&self) -> Result<Value, String> {
        let cfg = self.load_hydrated_email_config()?;
        if !cfg.enabled {
            return Err("邮箱兜底通道尚未启用".to_string());
        }
        let kp = self.keys.guard().clone();
        let st = self.storage.clone();
        let evs = self.events.clone();
        let sync_lock = self.email_sync_lock.clone();
        self.rt.spawn(async move {
            Self::run_email_sync_once(&st, &evs, &cfg, &kp, &sync_lock).await;
        });
        Ok(json!({ "started": true }))
    }
}
