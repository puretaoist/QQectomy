use super::{EchoEngine, EngineLock};
use crate::models::StorageStats;
use serde_json::{json, Value};

pub(super) fn can_fetch(c: &crate::models::Conversation, account: &str, peer: &str) -> bool {
    c.request_state == "accepted"
        && !c.left_or_removed
        && c.preferred_route != crate::models::RoutePreference::ForceEmail
        && match c.kind {
            crate::models::ConversationKind::Group => {
                c.members.iter().any(|p| p == peer) && c.members.iter().any(|p| p == account)
            }
            crate::models::ConversationKind::Direct => c.peer_pubkey.as_deref() == Some(peer),
        }
}

impl EchoEngine {
    pub(super) fn cmd_fetch_media(
        &self,
        account: String,
        conversation_id: String,
        message_id: String,
    ) -> Result<Value, String> {
        if self.keys.guard().pubkey_hex() != account {
            return Err("账号已切换".into());
        }
        let st = self.storage.guard();
        let msg = st
            .message_by_id(&message_id)
            .map_err(|e| e.to_string())?
            .ok_or("原消息不存在")?;
        let (cid, peer, sha, size) = st
            .attachment_manifest(&message_id)
            .map_err(|e| e.to_string())?
            .ok_or("旧附件缺少下载清单，请对方重发")?;
        let c = st
            .get_conversation(&cid)
            .map_err(|e| e.to_string())?
            .ok_or("会话不存在")?;
        if msg.outgoing
            || msg.recalled
            || msg.sender_id != peer
            || cid != conversation_id
            || msg.conversation_id != cid
            || c.request_state != "accepted"
            || c.left_or_removed
            || st
                .is_blocked_sender(Some(&peer), c.peer_email.as_deref())
                .unwrap_or(true)
            || !crate::social::valid_avatar_sha256(&sha)
            || !crate::social::valid_avatar_sha256(&peer)
            || size == 0
            || size > 256 * 1024 * 1024
        {
            return Err("消息已撤回或无权取回".into());
        }
        if let Some(path) = st.find_media_by_sha256(&sha).map_err(|e| e.to_string())? {
            if std::fs::metadata(&path).map_err(|e| e.to_string())?.len() != size {
                return Err("附件大小不符".into());
            }
            let _ = st
                .complete_message_attachment(
                    &message_id,
                    &cid,
                    &path.to_string_lossy(),
                    size as i64,
                )
                .map_err(|e| e.to_string())?;
            if let Some(message) = st.message_by_id(&message_id).map_err(|e| e.to_string())? {
                EchoEngine::push_event(
                    &self.events,
                    crate::models::CoreEvent::MessageUpdated { message },
                );
            }
            return Ok(json!({"cached":true}));
        }
        if !can_fetch(&c, &account, &peer) {
            return Err("当前会话不允许向原发送者补取".into());
        }
        let now = crate::nostr::now_unix_secs();
        st.schedule_media_ref(&message_id, now)
            .map_err(|e| e.to_string())?;
        Ok(json!({"cached":false}))
    }

    pub(super) fn cmd_get_storage_stats(&self) -> Result<Value, String> {
        let stats: StorageStats = self.storage.guard().stats().map_err(|e| e.to_string())?;
        Ok(serde_json::to_value(stats).unwrap())
    }

    pub(super) fn cmd_set_media_quota_mb(&self, quota_mb: u64) -> Result<Value, String> {
        let bytes = quota_mb.max(16) * 1024 * 1024;
        self.storage
            .guard()
            .set_media_quota_bytes(bytes)
            .map_err(|e| e.to_string())?;
        Ok(json!({ "quota_mb": quota_mb.max(16) }))
    }

    pub(super) fn cmd_clear_media_cache(&self) -> Result<Value, String> {
        self.storage
            .guard()
            .clear_media_cache()
            .map_err(|e| e.to_string())?;
        Ok(json!({ "cleared": true }))
    }
}
