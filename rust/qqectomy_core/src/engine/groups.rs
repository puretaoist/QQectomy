use super::{EchoEngine, EngineLock};
use crate::models::{Conversation, ConversationKind, CoreEvent, RoutePreference};
use crate::nostr::now_unix_secs;
use crate::social::{
    normalize_group_members, random_group_id, sign_group_invite, sign_group_update_with_avatar,
    SocialControl,
};
use serde_json::Value;

impl EchoEngine {
    pub(super) fn cmd_rename_group(
        &self,
        conversation_id: String,
        title: String,
    ) -> Result<Value, String> {
        let new_title = title.trim();
        if new_title.is_empty() {
            return Err("群名称不能为空".to_string());
        }
        let kp = self.keys.guard().clone();
        let my_pk = kp.pubkey_hex();
        let now = now_unix_secs();
        let (conv, gid) = {
            let st = self.storage.guard();
            let mut conv = st
                .get_conversation(conversation_id.trim())
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "群会话不存在".to_string())?;
            if conv.kind != ConversationKind::Group {
                return Err("仅支持修改群聊名称".to_string());
            }
            if conv.group_owner.as_deref() != Some(my_pk.as_str()) {
                return Err("仅群主可修改群名称".to_string());
            }
            if conv.left_or_removed {
                return Err("群已解散，无法修改群名称".to_string());
            }
            let gid = conv
                .id
                .strip_prefix("grp:")
                .ok_or_else(|| "无效群 ID".to_string())?
                .to_string();
            conv.title = new_title.to_string();
            conv.group_version += 1;
            st.upsert_conversation(&conv).map_err(|e| e.to_string())?;
            (conv, gid)
        };
        let targets: Vec<String> = conv
            .members
            .iter()
            .filter(|m| !m.contains('@') && *m != &my_pk)
            .cloned()
            .collect();
        if let Ok(ctrl) = sign_group_update_with_avatar(
            &kp,
            gid,
            conv.title.clone(),
            conv.members.clone(),
            conv.group_version,
            false,
            conv.avatar_sha256.clone(),
            None,
            None,
            None,
            now,
        ) {
            self.send_social_control(&targets, &ctrl);
        }
        Self::push_event(
            &self.events,
            CoreEvent::ConversationUpdated {
                conversation: conv.clone(),
            },
        );
        Ok(serde_json::to_value(conv).unwrap())
    }

    pub(super) fn cmd_update_group_members(
        &self,
        conversation_id: String,
        members: Vec<String>,
    ) -> Result<Value, String> {
        let kp = self.keys.guard().clone();
        let my_pk = kp.pubkey_hex();
        let my_email = self
            .load_hydrated_email_config()
            .ok()
            .filter(|c| !c.email.is_empty())
            .map(|c| c.email);
        let normalized = normalize_group_members(&my_pk, my_email.as_deref(), &members)?;
        let now = now_unix_secs();
        let (conv, gid, notify_targets) = {
            let st = self.storage.guard();
            let mut conv = st
                .get_conversation(conversation_id.trim())
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "群会话不存在".to_string())?;
            if conv.kind != ConversationKind::Group {
                return Err("仅群聊支持管理成员".to_string());
            }
            if conv.group_owner.as_deref() != Some(my_pk.as_str()) {
                return Err("仅群主可增删群成员".to_string());
            }
            if conv.left_or_removed {
                return Err("群已解散，无法修改群成员".to_string());
            }
            let gid = conv
                .id
                .strip_prefix("grp:")
                .ok_or_else(|| "无效群 ID".to_string())?
                .to_string();
            // 既通知剩余成员，也通知被移除成员使其本地锁定为已移出状态
            let mut targets: Vec<String> = conv
                .members
                .iter()
                .chain(normalized.iter())
                .filter(|m| !m.contains('@') && *m != &my_pk)
                .cloned()
                .collect();
            targets.sort();
            targets.dedup();
            conv.members = normalized;
            conv.group_version += 1;
            st.upsert_conversation(&conv).map_err(|e| e.to_string())?;
            (conv, gid, targets)
        };
        if let Ok(ctrl) = sign_group_update_with_avatar(
            &kp,
            gid,
            conv.title.clone(),
            conv.members.clone(),
            conv.group_version,
            false,
            conv.avatar_sha256.clone(),
            None,
            None,
            None,
            now,
        ) {
            self.send_social_control(&notify_targets, &ctrl);
        }
        Self::push_event(
            &self.events,
            CoreEvent::ConversationUpdated {
                conversation: conv.clone(),
            },
        );
        Ok(serde_json::to_value(conv).unwrap())
    }

    pub(super) fn cmd_leave_group(&self, conversation_id: String) -> Result<Value, String> {
        let my_pk = self.keys.guard().pubkey_hex();
        let now = now_unix_secs();
        let (conv, gid, targets) = {
            let st = self.storage.guard();
            let mut conv = st
                .get_conversation(conversation_id.trim())
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "群会话不存在".to_string())?;
            if conv.kind != ConversationKind::Group {
                return Err("仅群聊支持退出".to_string());
            }
            if conv.group_owner.as_deref() == Some(my_pk.as_str()) {
                return Err("群主不能直接退出，请使用解散群聊".to_string());
            }
            if conv.left_or_removed {
                return Err("你已退出或被移出该群".to_string());
            }
            let gid = conv
                .id
                .strip_prefix("grp:")
                .ok_or_else(|| "无效群 ID".to_string())?
                .to_string();
            let targets: Vec<String> = conv
                .members
                .iter()
                .filter(|m| !m.contains('@') && *m != &my_pk)
                .cloned()
                .collect();
            conv.members.retain(|m| m != &my_pk);
            conv.left_or_removed = true;
            conv.last_message = "你已退出该群".to_string();
            st.upsert_conversation(&conv).map_err(|e| e.to_string())?;
            Self::release_avatar_pin_if_unused(
                &st,
                conv.avatar_sha256.as_deref(),
                Some(&conv.id),
                now,
            );
            (conv, gid, targets)
        };
        self.send_social_control(
            &targets,
            &SocialControl::GroupLeave {
                group_id: gid,
                member_pubkey: my_pk,
                ts: now,
            },
        );
        Self::push_event(
            &self.events,
            CoreEvent::ConversationUpdated {
                conversation: conv.clone(),
            },
        );
        Ok(serde_json::to_value(conv).unwrap())
    }

    pub(super) fn cmd_disband_group(&self, conversation_id: String) -> Result<Value, String> {
        let kp = self.keys.guard().clone();
        let my_pk = kp.pubkey_hex();
        let now = now_unix_secs();
        let (conv, gid, targets) = {
            let st = self.storage.guard();
            let mut conv = st
                .get_conversation(conversation_id.trim())
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "群会话不存在".to_string())?;
            if conv.kind != ConversationKind::Group {
                return Err("仅群聊支持解散".to_string());
            }
            if conv.group_owner.as_deref() != Some(my_pk.as_str()) {
                return Err("仅群主可解散群聊".to_string());
            }
            if conv.left_or_removed {
                return Err("该群已解散".to_string());
            }
            let gid = conv
                .id
                .strip_prefix("grp:")
                .ok_or_else(|| "无效群 ID".to_string())?
                .to_string();
            let targets: Vec<String> = conv
                .members
                .iter()
                .filter(|m| !m.contains('@') && *m != &my_pk)
                .cloned()
                .collect();
            conv.group_version += 1;
            conv.left_or_removed = true;
            conv.members.clear();
            conv.last_message = "该群已解散".to_string();
            st.upsert_conversation(&conv).map_err(|e| e.to_string())?;
            Self::release_avatar_pin_if_unused(
                &st,
                conv.avatar_sha256.as_deref(),
                Some(&conv.id),
                now,
            );
            (conv, gid, targets)
        };
        if let Ok(ctrl) = sign_group_update_with_avatar(
            &kp,
            gid,
            conv.title.clone(),
            vec![],
            conv.group_version,
            true,
            conv.avatar_sha256.clone(),
            None,
            None,
            None,
            now,
        ) {
            self.send_social_control(&targets, &ctrl);
        }
        Self::push_event(
            &self.events,
            CoreEvent::ConversationUpdated {
                conversation: conv.clone(),
            },
        );
        Ok(serde_json::to_value(conv).unwrap())
    }

    pub(super) fn cmd_create_group_chat(
        &self,
        title: String,
        members: Vec<String>,
    ) -> Result<Value, String> {
        let clean_title = title.trim();
        if clean_title.is_empty() {
            return Err("群名称不能为空".to_string());
        }
        let kp = self.keys.guard().clone();
        let my_pk = kp.pubkey_hex();
        let my_email = self
            .load_hydrated_email_config()
            .ok()
            .filter(|c| !c.email.is_empty())
            .map(|c| c.email);
        let normalized = normalize_group_members(&my_pk, my_email.as_deref(), &members)?;
        let now = now_unix_secs();
        // 不可预测的随机 128 位群 ID，不再由群名/时间/成员哈希推导
        let gid = random_group_id();
        let conv = Conversation {
            id: format!("grp:{gid}"),
            kind: ConversationKind::Group,
            title: clean_title.to_string(),
            peer_pubkey: None,
            peer_email: None,
            members: normalized.clone(),
            last_message: String::new(),
            last_time: now,
            unread_count: 0,
            preferred_route: RoutePreference::Auto,
            request_state: "accepted".to_string(),
            group_owner: Some(my_pk.clone()),
            group_version: 1,
            left_or_removed: false,
            muted: false,
            avatar_sha256: None,
            avatar_path: None,
        };
        self.storage
            .guard()
            .upsert_conversation(&conv)
            .map_err(|e| e.to_string())?;

        // 建群后主动向所有 Nostr 成员发送带群主签名的加密群邀请，不再等第一条聊天消息才发现群
        let nostr_targets: Vec<String> = normalized
            .iter()
            .filter(|m| !m.contains('@') && *m != &my_pk)
            .cloned()
            .collect();
        if let Ok(inv) = sign_group_invite(&kp, gid, clean_title.to_string(), normalized, 1, now) {
            self.send_social_control(&nostr_targets, &inv);
        }

        Ok(serde_json::to_value(conv).unwrap())
    }
}
