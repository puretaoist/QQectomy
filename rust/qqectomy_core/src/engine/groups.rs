use super::{EchoEngine, EngineLock};
use crate::crypto::EchoKeyPair;
use crate::models::{Conversation, ConversationKind, CoreEvent, GroupPermissions};
use crate::nostr::now_unix_secs;
use crate::social::{
    normalize_group_members, random_group_id, sign_group_invite, sign_group_update_full,
    valid_avatar_sha256, SocialControl,
};
use serde_json::Value;

impl EchoEngine {
    pub(super) fn load_owned_group(
        &self,
        conversation_id: &str,
    ) -> Result<(Conversation, String, String, EchoKeyPair), String> {
        let kp = self.keys.guard().clone();
        let my_pk = kp.pubkey_hex();
        let conv = self
            .storage
            .guard()
            .get_conversation(conversation_id.trim())
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "群会话不存在".to_string())?;
        if conv.kind != ConversationKind::Group {
            return Err("仅群聊支持此操作".to_string());
        }
        if conv.group_owner.as_deref() != Some(my_pk.as_str()) {
            return Err("仅群主可执行此操作".to_string());
        }
        if conv.left_or_removed {
            return Err("该群已解散".to_string());
        }
        let gid = conv
            .id
            .strip_prefix("grp:")
            .ok_or_else(|| "无效群 ID".to_string())?
            .to_string();
        Ok((conv, gid, my_pk, kp))
    }

    pub(super) fn broadcast_owned_group_update(
        &self,
        conv: &Conversation,
        gid: &str,
        kp: &EchoKeyPair,
        avatar_sha: Option<String>,
        include_extra_targets: &[String],
    ) {
        let my_pk = kp.pubkey_hex();
        let mut targets: Vec<String> = conv
            .members
            .iter()
            .chain(include_extra_targets.iter())
            .filter(|m| !m.contains('@') && *m != &my_pk)
            .cloned()
            .collect();
        targets.sort();
        targets.dedup();
        let members = if conv.left_or_removed {
            Vec::new()
        } else {
            conv.members.clone()
        };
        let owner_pubkey = conv
            .group_owner
            .clone()
            .unwrap_or_else(|| kp.pubkey_hex());
        let perms = if conv.left_or_removed || conv.group_permissions.is_default() {
            None
        } else {
            Some(conv.group_permissions.clone())
        };
        if let Ok(ctrl) = sign_group_update_full(
            kp,
            owner_pubkey,
            gid.to_string(),
            conv.title.clone(),
            members,
            conv.group_version,
            conv.left_or_removed,
            avatar_sha,
            perms,
            now_unix_secs(),
        ) {
            self.send_social_control(&targets, &ctrl);
        }
        Self::push_event(
            &self.events,
            CoreEvent::ConversationUpdated {
                conversation: conv.clone(),
            },
        );
    }

    pub(super) fn cmd_rename_group(
        &self,
        conversation_id: String,
        title: String,
    ) -> Result<Value, String> {
        let new_title = title.trim();
        if new_title.is_empty() {
            return Err("群名称不能为空".to_string());
        }
        let (mut conv, gid, _my_pk, kp) = self.load_owned_group(&conversation_id)?;
        conv.title = new_title.to_string();
        conv.group_version += 1;
        self.storage
            .guard()
            .upsert_conversation(&conv)
            .map_err(|e| e.to_string())?;
        self.broadcast_owned_group_update(&conv, &gid, &kp, conv.avatar_sha256.clone(), &[]);
        Ok(serde_json::to_value(conv).unwrap())
    }

    pub(super) fn cmd_update_group_members(
        &self,
        conversation_id: String,
        members: Vec<String>,
    ) -> Result<Value, String> {
        let my_pk = self.keys.guard().pubkey_hex();
        let my_email = self
            .load_hydrated_email_config()
            .ok()
            .filter(|c| !c.email.is_empty())
            .map(|c| c.email);
        let normalized = normalize_group_members(&my_pk, my_email.as_deref(), &members)?;
        let (mut conv, gid, _my_pk, kp) = self.load_owned_group(&conversation_id)?;
        // 既通知剩余成员，也通知被移除成员使其本地锁定为已移出状态
        let old_members = std::mem::replace(&mut conv.members, normalized);
        conv.group_permissions
            .sanitize(&my_pk, &conv.members, now_unix_secs());
        conv.group_version += 1;
        self.storage
            .guard()
            .upsert_conversation(&conv)
            .map_err(|e| e.to_string())?;
        self.broadcast_owned_group_update(
            &conv,
            &gid,
            &kp,
            conv.avatar_sha256.clone(),
            &old_members,
        );
        Ok(serde_json::to_value(conv).unwrap())
    }

    pub(super) fn cmd_update_group_permissions(
        &self,
        conversation_id: String,
        mut permissions: GroupPermissions,
    ) -> Result<Value, String> {
        let (mut conv, gid, my_pk, kp) = self.load_owned_group(&conversation_id)?;
        let now = now_unix_secs();
        permissions.sanitize(&my_pk, &conv.members, now);
        conv.group_permissions = permissions;
        conv.group_version += 1;
        self.storage
            .guard()
            .upsert_conversation(&conv)
            .map_err(|e| e.to_string())?;
        self.broadcast_owned_group_update(&conv, &gid, &kp, conv.avatar_sha256.clone(), &[]);
        Ok(serde_json::to_value(conv).unwrap())
    }

    pub(super) fn cmd_transfer_group_owner(
        &self,
        conversation_id: String,
        new_owner_pubkey: String,
    ) -> Result<Value, String> {
        let target = new_owner_pubkey.trim().to_lowercase();
        if !valid_avatar_sha256(&target) {
            return Err("目标新群主公钥无效".to_string());
        }
        let (mut conv, gid, my_pk, kp) = self.load_owned_group(&conversation_id)?;
        if target == my_pk {
            return Err("你已经是当前群主".to_string());
        }
        if !conv.members.iter().any(|m| m == &target) {
            return Err("目标成员不在当前群内".to_string());
        }
        let is_bot = self
            .storage
            .guard()
            .display_contact(&target)
            .ok()
            .flatten()
            .is_some_and(|c| c.is_bot);
        if is_bot {
            return Err("不能将群主转让给 Bot 账号".to_string());
        }
        let now = now_unix_secs();
        conv.group_owner = Some(target.clone());
        conv.group_permissions
            .sanitize(&target, &conv.members, now);
        conv.group_version += 1;
        self.storage
            .guard()
            .upsert_conversation(&conv)
            .map_err(|e| e.to_string())?;
        self.broadcast_owned_group_update(&conv, &gid, &kp, conv.avatar_sha256.clone(), &[]);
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
        let (mut conv, gid, _my_pk, kp) = self.load_owned_group(&conversation_id)?;
        let now = now_unix_secs();
        let old_members = std::mem::take(&mut conv.members);
        conv.group_version += 1;
        conv.left_or_removed = true;
        conv.last_message = "该群已解散".to_string();
        {
            let st = self.storage.guard();
            st.upsert_conversation(&conv).map_err(|e| e.to_string())?;
            Self::release_avatar_pin_if_unused(
                &st,
                conv.avatar_sha256.as_deref(),
                Some(&conv.id),
                now,
            );
        }
        self.broadcast_owned_group_update(
            &conv,
            &gid,
            &kp,
            conv.avatar_sha256.clone(),
            &old_members,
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
            members: normalized.clone(),
            last_time: now,
            group_owner: Some(my_pk.clone()),
            ..Conversation::empty(
                format!("grp:{gid}"),
                ConversationKind::Group,
                clean_title.to_string(),
                "accepted".to_string(),
            )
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
