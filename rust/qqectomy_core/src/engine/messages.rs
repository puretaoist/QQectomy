use super::{EchoEngine, EngineLock};
use crate::models::RoutePreference;
use serde_json::{json, Value};

impl EchoEngine {
    pub(super) fn cmd_list_conversations(&self) -> Result<Value, String> {
        let list = self
            .storage
            .guard()
            .list_conversations()
            .map_err(|e| e.to_string())?;
        Ok(serde_json::to_value(list).unwrap())
    }

    pub(super) fn cmd_set_route_preference(
        &self,
        conversation_id: String,
        route: RoutePreference,
    ) -> Result<Value, String> {
        self.storage
            .guard()
            .set_conversation_route(&conversation_id, route)
            .map_err(|e| e.to_string())?;
        Ok(json!({ "conversation_id": conversation_id, "route": route }))
    }

    pub(super) fn cmd_list_messages(
        &self,
        conversation_id: String,
        before_ts: Option<i64>,
        before_id: Option<String>,
        limit: Option<usize>,
        around_id: Option<String>,
    ) -> Result<Value, String> {
        let around = around_id.as_deref().filter(|s| !s.trim().is_empty());
        let (list, prewarm_peer) = {
            let st = self.storage.guard();
            let list = if let Some(target_id) = around {
                let half = (limit.unwrap_or(60) / 2).max(15);
                st.list_messages_around(&conversation_id, target_id, half)
                    .map_err(|e| e.to_string())?
            } else {
                st.list_messages_page(
                    &conversation_id,
                    before_ts,
                    before_id.as_deref(),
                    limit.unwrap_or(50),
                )
                .map_err(|e| e.to_string())?
            };
            // 打开私聊窗口最新一页时，若为已接受好友会话则静默预热 P2P（有 60s 冷却）
            let prewarm_peer = if before_ts.is_none() && around.is_none() {
                conversation_id
                    .strip_prefix("dm:")
                    .and_then(|pk| {
                        st.get_conversation(&conversation_id)
                            .ok()
                            .flatten()
                            .filter(|c| c.request_state == "accepted")
                            .map(|_| pk.to_string())
                    })
            } else {
                None
            };
            (list, prewarm_peer)
        };
        if let Some(peer_pk) = prewarm_peer {
            self.try_prewarm_p2p(&peer_pk);
        }
        Ok(serde_json::to_value(list).unwrap())
    }

    pub(super) fn cmd_search_messages(
        &self,
        query: String,
        limit: Option<usize>,
        conversation_id: Option<String>,
    ) -> Result<Value, String> {
        let list = self
            .storage
            .guard()
            .search_messages(&query, conversation_id.as_deref(), limit.unwrap_or(60))
            .map_err(|e| e.to_string())?;
        Ok(serde_json::to_value(list).unwrap())
    }

    pub(super) fn cmd_mark_read(
        &self,
        conversation_id: String,
        up_to_ts: Option<i64>,
        up_to_id: Option<String>,
        rendered_ids: Option<Vec<String>>,
    ) -> Result<Value, String> {
        let (updated, receipt_target) = {
            let store = self.storage.guard();
            let before_unread = store
                .get_conversation(&conversation_id)
                .ok()
                .flatten()
                .map(|c| c.unread_count)
                .unwrap_or(0);
            let updated = match rendered_ids {
                Some(ids) if ids.len() > 200 => return Err("已读窗口过大".to_owned()),
                Some(ids) => store.mark_rendered_messages_read(&conversation_id, &ids),
                None => store.mark_conversation_read_through(
                    &conversation_id,
                    up_to_ts,
                    up_to_id.as_deref(),
                ),
            }
            .map_err(|e| e.to_string())?;
            let receipt_target = if before_unread > 0
                && updated
                    .as_ref()
                    .is_some_and(|c| c.unread_count < before_unread)
                && super::interactions::read_receipts_enabled(&store)
            {
                updated.as_ref().and_then(|conv| {
                    let peer_pk = conv.id.strip_prefix("dm:")?;
                    if conv.request_state != "accepted"
                        || !store.has_mutual_chat(peer_pk).unwrap_or(false)
                    {
                        return None;
                    }
                    let anchor_msg = up_to_id
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .and_then(|mid| store.message_by_id(mid).ok().flatten())
                        .filter(|m| m.conversation_id == conversation_id)
                        .or_else(|| {
                            if conv.unread_count == 0 {
                                store
                                    .list_messages(&conversation_id, None, 1)
                                    .ok()?
                                    .into_iter()
                                    .last()
                            } else {
                                None
                            }
                        });
                    match anchor_msg {
                        Some(msg) => Some((peer_pk.to_string(), msg.created_at, msg.id)),
                        None => up_to_ts.map(|ts| {
                            (
                                peer_pk.to_string(),
                                ts,
                                up_to_id.clone().unwrap_or_default(),
                            )
                        }),
                    }
                })
            } else {
                None
            };
            (updated, receipt_target)
        };
        if let Some((peer_pk, ts, mid)) = receipt_target {
            let ctrl = crate::social::SocialControl::ReadReceipt {
                conversation_id: conversation_id.clone(),
                up_to_ts: ts,
                up_to_id: mid,
            };
            self.send_social_control(&[peer_pk], &ctrl);
        }
        Ok(serde_json::to_value(updated).unwrap())
    }

    fn check_draft_account(
        store: &crate::storage::Storage,
        expected: Option<&str>,
    ) -> Result<(), String> {
        if let Some(expected) = expected {
            let current = store
                .media_dir()
                .parent()
                .and_then(|dir| dir.file_name())
                .and_then(|s| s.to_str());
            if current != Some(expected) {
                return Err("账号已切换，忽略过期草稿操作".to_string());
            }
        }
        Ok(())
    }

    pub(super) fn cmd_get_draft(
        &self,
        conversation_id: String,
        expected_account: Option<String>,
    ) -> Result<Value, String> {
        let store = self.storage.guard();
        Self::check_draft_account(&store, expected_account.as_deref())?;
        let key = format!("draft:{}", conversation_id.trim());
        let text = store
            .get_meta(&key)
            .map_err(|e| e.to_string())?
            .unwrap_or_default();
        Ok(json!({ "text": text }))
    }

    pub(super) fn cmd_set_draft(
        &self,
        conversation_id: String,
        text: String,
        expected_account: Option<String>,
    ) -> Result<Value, String> {
        let key = format!("draft:{}", conversation_id.trim());
        if text.chars().count() > 16_000 {
            return Err("草稿过长".to_string());
        }
        let st = self.storage.guard();
        Self::check_draft_account(&st, expected_account.as_deref())?;
        if text.is_empty() {
            st.delete_meta(&key).map_err(|e| e.to_string())?;
        } else {
            st.set_meta(&key, &text).map_err(|e| e.to_string())?;
        }
        Ok(json!({ "ok": true }))
    }
}
