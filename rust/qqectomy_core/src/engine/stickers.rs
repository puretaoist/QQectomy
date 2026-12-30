use super::{EchoEngine, EngineLock};
use crate::crypto::sha256_hex;
use crate::models::StickerItem;
use crate::nostr::now_unix_secs;
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use serde_json::{json, Value};

pub(super) fn sticker_sha_from_name(name: &str) -> Option<&str> {
    if crate::models::is_sticker_attachment_name(name) {
        name.get(8..72)
    } else {
        None
    }
}

pub(super) fn auto_save_from_message(st: &crate::storage::Storage, msg: &crate::models::Message) {
    if msg.outgoing || msg.attachment_path.is_none() {
        return;
    }
    // 仅自动收藏已接受且未退出的正常会话贴纸，防止陌生人消息请求绕过磁盘配额
    let accepted = st
        .get_conversation(&msg.conversation_id)
        .ok()
        .flatten()
        .is_some_and(|c| c.request_state == "accepted" && !c.left_or_removed);
    if !accepted {
        return;
    }
    let Some(name) = msg.attachment_name.as_deref() else {
        return;
    };
    let Some(expected_sha) = sticker_sha_from_name(name) else {
        return;
    };
    let Some(path) = msg.attachment_path.as_deref() else {
        return;
    };
    let Ok(meta) = std::fs::metadata(path) else {
        return;
    };
    if meta.len() == 0 || meta.len() > 512 * 1024 {
        return;
    }
    let Ok(bytes) = std::fs::read(path) else {
        return;
    };
    if sha256_hex(&bytes) != expected_sha {
        return;
    }
    st.auto_save_received_sticker(&bytes, now_unix_secs());
}

impl EchoEngine {
    pub(super) fn cmd_list_stickers(&self, limit: Option<usize>) -> Result<Value, String> {
        let list = self
            .storage
            .guard()
            .list_stickers(limit.unwrap_or(200))
            .map_err(|e| e.to_string())?;
        Ok(serde_json::to_value(list).unwrap())
    }

    pub(super) fn cmd_save_sticker(
        &self,
        data_b64: String,
        file_path: Option<String>,
    ) -> Result<Value, String> {
        let raw_bytes = if let Some(path) = file_path.filter(|p| !p.trim().is_empty()) {
            std::fs::read(path.trim()).map_err(|e| format!("读取贴纸源图失败: {e}"))?
        } else {
            B64.decode(data_b64.as_bytes())
                .map_err(|_| "贴纸数据编码无效".to_string())?
        };
        let prepared = crate::media_codec::prepare_sticker_media(&raw_bytes)?;
        let sha = sha256_hex(&prepared.bytes);
        let item: StickerItem = self
            .storage
            .guard()
            .save_sticker_blob(&sha, prepared.mime, &prepared.bytes, now_unix_secs())
            .map_err(|e| e.to_string())?;
        Ok(serde_json::to_value(item).unwrap())
    }

    pub(super) fn cmd_delete_sticker(&self, sha256: String) -> Result<Value, String> {
        let sha = sha256.trim().to_ascii_lowercase();
        if !crate::social::valid_avatar_sha256(&sha) {
            return Err("贴纸哈希无效".into());
        }
        self.storage
            .guard()
            .delete_sticker(&sha, now_unix_secs())
            .map_err(|e| e.to_string())?;
        Ok(json!({ "deleted": true }))
    }

}
