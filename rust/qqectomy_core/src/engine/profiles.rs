use super::{avatar, delivery, EchoEngine, EngineLock};
use crate::accounts::save_registry;
use crate::crypto::{parse_pubkey, sha256_hex};
use crate::models::{ConversationKind, CoreEvent};
use crate::nostr::now_unix_secs;
use crate::social::{
    sign_group_update_with_avatar, valid_avatar_sha256, validate_avatar_png, AvatarMeta,
    SocialControl, AVATAR_MIME_PNG, SOCIAL_CTRL_PREFIX,
};
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use serde_json::{json, Value};

impl EchoEngine {
    pub(super) fn cmd_set_display_name(&self, name: String) -> Result<Value, String> {
        let n = name.trim();
        if n.is_empty() {
            return Err("昵称不能为空".to_string());
        }
        let next_ver = {
            let st = self.storage.guard();
            st.set_meta("display_name", n).map_err(|e| e.to_string())?;
            avatar::next_profile_version(&st)?
        };
        let kp = self.keys.guard().clone();
        let pk = kp.pubkey_hex();
        {
            let mut reg = self.registry.guard();
            if let Some(a) = reg.accounts.iter_mut().find(|a| a.pubkey_hex == pk) {
                a.display_name = n.to_string();
            }
            let _ = save_registry(&self.root_dir, &reg);
        }
        // 向已绑定公钥的联系人广播带签名和版本号的公开资料更新（不覆盖对方本地备注）
        self.broadcast_profile_update(&kp, next_ver, n.to_string(), self.own_avatar_metadata());
        Ok(json!({ "display_name": n, "profile_version": next_ver }))
    }

    pub(super) fn cmd_set_avatar(&self, data_b64: String) -> Result<Value, String> {
        let bytes = B64
            .decode(data_b64.trim())
            .map_err(|_| "头像数据不是有效 Base64".to_string())?;
        let (width, height) = validate_avatar_png(&bytes)?;
        let sha = sha256_hex(&bytes);
        let kp = self.keys.guard().clone();
        let now = now_unix_secs();
        let next_ver = {
            let st = self.storage.guard();
            let old_sha = st.get_meta("avatar_sha256").ok().flatten();
            st.store_media_blob("avatar.png", &bytes, now)
                .map_err(|e| e.to_string())?;
            st.set_media_pinned(&sha, true, now)
                .map_err(|e| e.to_string())?;
            st.set_meta("avatar_sha256", &sha)
                .map_err(|e| e.to_string())?;
            let _ = st.delete_meta("avatar_cleared");
            if let Some(old) = old_sha.as_deref().filter(|old| *old != sha) {
                Self::release_avatar_pin_if_unused(&st, Some(old), None, now);
            }
            st.set_meta("avatar_mime", AVATAR_MIME_PNG)
                .map_err(|e| e.to_string())?;
            st.set_meta("avatar_size", &bytes.len().to_string())
                .map_err(|e| e.to_string())?;
            let nv = avatar::next_profile_version(&st)?;
            let _ = st.prune_media_to_quota();
            nv
        };
        let display_name = self.current_public_identity().display_name;
        self.broadcast_profile_update(
            &kp,
            next_ver,
            display_name,
            AvatarMeta {
                sha256: Some(sha.clone()),
                mime: Some(AVATAR_MIME_PNG.to_string()),
                size: Some(bytes.len() as u64),
            },
        );
        let id = self.current_public_identity();
        Ok(json!({
            "avatar_sha256": sha,
            "avatar_path": id.avatar_path,
            "width": width,
            "height": height,
            "profile_version": next_ver,
        }))
    }

    pub(super) fn cmd_clear_avatar(&self) -> Result<Value, String> {
        let kp = self.keys.guard().clone();
        let now = now_unix_secs();
        let next_ver = {
            let st = self.storage.guard();
            let old_sha = st.get_meta("avatar_sha256").ok().flatten();
            st.delete_meta("avatar_sha256").map_err(|e| e.to_string())?;
            st.set_meta("avatar_cleared", "1")
                .map_err(|e| e.to_string())?;
            let _ = st.delete_meta("avatar_mime");
            let _ = st.delete_meta("avatar_size");
            if let Some(old) = old_sha.as_deref() {
                Self::release_avatar_pin_if_unused(&st, Some(old), None, now);
            }
            avatar::next_profile_version(&st)?
        };
        let display_name = self.current_public_identity().display_name;
        self.broadcast_profile_update(
            &kp,
            next_ver,
            display_name,
            AvatarMeta {
                sha256: Some(String::new()),
                ..AvatarMeta::default()
            },
        );
        Ok(serde_json::to_value(self.current_public_identity()).unwrap())
    }

    pub(super) fn cmd_set_group_avatar(
        &self,
        conversation_id: String,
        data_b64: String,
    ) -> Result<Value, String> {
        let bytes = B64
            .decode(data_b64.trim())
            .map_err(|_| "群头像数据不是有效 Base64".to_string())?;
        let (width, height) = validate_avatar_png(&bytes)?;
        let sha = sha256_hex(&bytes);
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
                return Err("仅群聊支持设置群头像".to_string());
            }
            if conv.group_owner.as_deref() != Some(my_pk.as_str()) {
                return Err("仅群主可修改群头像".to_string());
            }
            if conv.left_or_removed {
                return Err("群已解散，无法修改群头像".to_string());
            }
            let gid = conv
                .id
                .strip_prefix("grp:")
                .ok_or_else(|| "无效群 ID".to_string())?
                .to_string();
            let old_avatar = conv.avatar_sha256.clone();
            st.store_media_blob("avatar.png", &bytes, now)
                .map_err(|e| e.to_string())?;
            st.set_media_pinned(&sha, true, now)
                .map_err(|e| e.to_string())?;
            conv.avatar_sha256 = Some(sha.clone());
            conv.avatar_path = st.avatar_path(conv.avatar_sha256.as_deref());
            conv.group_version += 1;
            st.upsert_conversation(&conv).map_err(|e| e.to_string())?;
            Self::release_avatar_pin_if_unused(&st, old_avatar.as_deref(), None, now);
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
            Some(sha.clone()),
            Some(AVATAR_MIME_PNG.to_string()),
            Some(bytes.len() as u64),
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
        let mut value = serde_json::to_value(conv).unwrap();
        value["width"] = json!(width);
        value["height"] = json!(height);
        Ok(value)
    }

    pub(super) fn cmd_clear_group_avatar(&self, conversation_id: String) -> Result<Value, String> {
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
                return Err("仅群聊支持清除群头像".to_string());
            }
            if conv.group_owner.as_deref() != Some(my_pk.as_str()) {
                return Err("仅群主可修改群头像".to_string());
            }
            if conv.left_or_removed {
                return Err("群已解散，无法修改群头像".to_string());
            }
            let gid = conv
                .id
                .strip_prefix("grp:")
                .ok_or_else(|| "无效群 ID".to_string())?
                .to_string();
            let old_avatar = conv.avatar_sha256.clone();
            conv.avatar_sha256 = None;
            conv.avatar_path = None;
            conv.group_version += 1;
            st.upsert_conversation(&conv).map_err(|e| e.to_string())?;
            Self::release_avatar_pin_if_unused(&st, old_avatar.as_deref(), None, now);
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
            Some(String::new()),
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

    pub(super) fn cmd_request_avatar(
        &self,
        peer_pubkey: String,
        group_id: Option<String>,
        relay_only: bool,
        refresh_profile: bool,
    ) -> Result<Value, String> {
        let peer_pk = hex::encode(parse_pubkey(peer_pubkey.trim()).map_err(|e| e.to_string())?);
        let normalized_group_id = group_id
            .map(|gid| gid.trim().to_string())
            .filter(|gid| !gid.is_empty());
        let avatar_sha256 = {
            let st = self.storage.guard();
            if let Some(ref gid) = normalized_group_id {
                st.get_conversation(&format!("grp:{gid}"))
                    .ok()
                    .flatten()
                    .filter(|conv| {
                        conv.kind == ConversationKind::Group
                            && conv.request_state == "accepted"
                            && !conv.left_or_removed
                            && conv.group_owner.as_deref() == Some(peer_pk.as_str())
                    })
                    .and_then(|conv| conv.avatar_sha256)
                    .filter(|sha| valid_avatar_sha256(sha))
            } else {
                st.find_contact_by_pubkey(&peer_pk)
                    .map_err(|e| e.to_string())?
                    .filter(|contact| contact.trust_state == "mutual")
                    .and_then(|c| c.avatar_sha256)
                    .filter(|sha| valid_avatar_sha256(sha))
            }
        };
        let now = now_unix_secs();
        let sync_key = format!("profile_requested:{peer_pk}");
        let request = if let Some(sha256) =
            avatar_sha256.filter(|_| !refresh_profile || normalized_group_id.is_some())
        {
            SocialControl::AvatarRequest {
                sha256,
                group_id: normalized_group_id,
                ts: now,
            }
        } else if normalized_group_id.is_none() {
            let storage = self.storage.guard();
            let mutual = storage
                .find_contact_by_pubkey(&peer_pk)
                .map_err(|err| err.to_string())?
                .is_some_and(|contact| contact.trust_state == "mutual");
            let previous = storage
                .get_meta(&sync_key)
                .ok()
                .flatten()
                .and_then(|value| value.parse::<i64>().ok())
                .unwrap_or_default();
            if !mutual {
                return Ok(json!({ "requested": false }));
            }
            let elapsed = now.abs_diff(previous);
            if elapsed < 3600 {
                return Ok(json!({ "requested": false, "retry_after": 3600 - elapsed }));
            }
            SocialControl::ProfileRequest { ts: now }
        } else {
            return Ok(json!({ "requested": false, "peer_pubkey": peer_pk }));
        };
        let direct = !relay_only && self.send_p2p_social_control(&peer_pk, &request);
        let requested = if direct {
            true
        } else {
            let json = serde_json::to_string(&request).map_err(|err| err.to_string())?;
            let keys = self.keys.guard().clone();
            delivery::publish_control(
                &self.nostr_pool,
                &keys,
                std::slice::from_ref(&peer_pk),
                &format!("{SOCIAL_CTRL_PREFIX}{json}"),
            )
        };
        if requested && matches!(request, SocialControl::ProfileRequest { .. }) {
            let _ = self.storage.guard().set_meta(&sync_key, &now.to_string());
        }
        Ok(json!({ "requested": requested, "peer_pubkey": peer_pk, "direct": direct }))
    }
}
