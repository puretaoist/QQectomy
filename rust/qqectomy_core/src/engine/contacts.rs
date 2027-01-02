use super::{EchoEngine, EngineLock};
use crate::crypto::{encode_npub, parse_pubkey};
use crate::email::{parse_mailbox, sanitize_email_address};
use crate::models::{Contact, Conversation, ConversationKind, CoreEvent, RoutePreference};
use crate::nostr::now_unix_secs;
use crate::social::{valid_avatar_sha256, SocialControl};
use serde_json::{json, Value};

impl EchoEngine {
    pub(super) fn cmd_list_contacts(&self) -> Result<Value, String> {
        let list = self
            .storage
            .guard()
            .list_display_contacts()
            .map_err(|e| e.to_string())?;
        Ok(serde_json::to_value(list).unwrap())
    }

    pub(super) fn cmd_update_contact(
        &self,
        id: String,
        local_alias: Option<String>,
        favorite: Option<bool>,
        muted: Option<bool>,
        trust_state: Option<String>,
    ) -> Result<Value, String> {
        if let Some(ref ts) = trust_state {
            if !matches!(
                ts.as_str(),
                "local" | "invited" | "mutual" | "request" | "blocked"
            ) {
                return Err("无效的联系人信任状态".to_string());
            }
        }
        let updated = self
            .storage
            .guard()
            .update_contact_fields(
                id.trim(),
                local_alias.as_deref(),
                favorite,
                muted,
                trust_state.as_deref(),
            )
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "联系人不存在".to_string())?;
        if updated.trust_state == "blocked" {
            let _ = self
                .storage
                .guard()
                .cancel_outbox_for_conversation(&updated.id);
        }
        if let Ok(Some(conv)) = self.storage.guard().get_conversation(&updated.id) {
            Self::push_event(
                &self.events,
                CoreEvent::ConversationUpdated { conversation: conv },
            );
        }
        Ok(serde_json::to_value(updated).unwrap())
    }

    pub(super) fn cmd_delete_contact(
        &self,
        id: String,
        delete_messages: Option<bool>,
    ) -> Result<Value, String> {
        self.storage
            .guard()
            .delete_contact(id.trim(), delete_messages.unwrap_or(false))
            .map_err(|e| e.to_string())?;
        Ok(json!({ "deleted": id }))
    }

    pub(super) fn cmd_open_saved_messages(&self) -> Result<Value, String> {
        let my_pk = self.keys.guard().pubkey_hex();
        let conv_id = format!("self:{my_pk}");
        let now = now_unix_secs();
        let st = self.storage.guard();
        if let Some(ex) = st.get_conversation(&conv_id).map_err(|e| e.to_string())? {
            return Ok(serde_json::to_value(ex).unwrap());
        }
        let conv = Conversation {
            members: vec![my_pk],
            last_message: "本地私密备忘与文件传输助手".to_string(),
            last_time: now,
            ..Conversation::empty(
                conv_id,
                ConversationKind::Direct,
                "我的设备 / 文件传输助手".to_string(),
                "accepted".to_string(),
            )
        };
        st.upsert_conversation(&conv).map_err(|e| e.to_string())?;
        Ok(serde_json::to_value(conv).unwrap())
    }

    pub(super) fn cmd_respond_message_request(
        &self,
        conversation_id: String,
        action: String,
    ) -> Result<Value, String> {
        let cid = conversation_id.trim().to_string();
        let now = now_unix_secs();
        let mut accept_peer_pk: Option<String> = None;
        let updated_conv = {
            let st = self.storage.guard();
            let mut conv = st
                .get_conversation(&cid)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "会话或请求不存在".to_string())?;
            match action.as_str() {
                "accept" => {
                    conv.request_state = "accepted".to_string();
                    st.upsert_conversation(&conv).map_err(|e| e.to_string())?;
                    if conv.kind == ConversationKind::Group && !conv.left_or_removed {
                        if let Some(ref sha) = conv.avatar_sha256 {
                            if conv.avatar_path.is_some() {
                                let _ = st.set_media_pinned(sha, true, now);
                            }
                        }
                    }
                    if conv.kind == ConversationKind::Direct {
                        if let Some(ref pk) = conv.peer_pubkey {
                            accept_peer_pk = Some(pk.clone());
                            if let Ok(pk_bytes) = parse_pubkey(pk) {
                                let existing_avatar = st
                                    .find_contact_by_pubkey(pk)
                                    .ok()
                                    .flatten()
                                    .and_then(|c| c.avatar_sha256);
                                let pending_avatar = st
                                    .get_meta(&format!("pending_avatar_sha:{pk}"))
                                    .ok()
                                    .flatten();
                                let _ = st.upsert_contact(&Contact {
                                    id: conv.id.clone(),
                                    name: conv.title.clone(),
                                    local_alias: String::new(),
                                    public_name: conv.title.clone(),
                                    pubkey_hex: Some(pk.clone()),
                                    npub: Some(encode_npub(&pk_bytes)),
                                    email: conv.peer_email.clone(),
                                    email_verified: false,
                                    trust_state: "mutual".to_string(),
                                    favorite: false,
                                    muted: false,
                                    profile_version: 0,
                                    avatar_sha256: existing_avatar.or(pending_avatar),
                                    avatar_path: None,
                                    is_bot: false,
                                    updated_at: now,
                                });
                                if let Ok(Some(saved_contact)) = st.get_contact(&conv.id) {
                                    Self::push_event(
                                        &self.events,
                                        CoreEvent::ContactUpdated {
                                            contact: saved_contact,
                                        },
                                    );
                                }
                                let _ = st.delete_meta(&format!("pending_avatar_sha:{pk}"));
                            }
                        }
                    }
                }
                "reject" => {
                    conv.request_state = "rejected".to_string();
                    let rejected_avatar = if conv.kind == ConversationKind::Group {
                        conv.avatar_path = None;
                        conv.avatar_sha256.take()
                    } else {
                        None
                    };
                    st.upsert_conversation(&conv).map_err(|e| e.to_string())?;
                    Self::release_avatar_pin_if_unused(&st, rejected_avatar.as_deref(), None, now);
                    if let Some(ref pk) = conv.peer_pubkey {
                        let _ = st.delete_meta(&format!("pending_avatar_sha:{pk}"));
                    }
                }
                "block" => {
                    conv.request_state = "rejected".to_string();
                    let _ = st.cancel_outbox_for_conversation(&conv.id);
                    let blocked_avatar = if conv.kind == ConversationKind::Group {
                        conv.avatar_path = None;
                        conv.avatar_sha256.take()
                    } else {
                        None
                    };
                    st.upsert_conversation(&conv).map_err(|e| e.to_string())?;
                    Self::release_avatar_pin_if_unused(&st, blocked_avatar.as_deref(), None, now);
                    // 群邀请点击拉黑时，拉黑的是群主公钥而非写入无效的 grp:* 假联系人
                    let (block_contact_id, block_pk, block_email, block_title) =
                        if conv.kind == ConversationKind::Group {
                            if let Some(ref owner_pk) = conv.group_owner {
                                let short = format!("{}…", &owner_pk[..8.min(owner_pk.len())]);
                                (
                                    format!("dm:{owner_pk}"),
                                    Some(owner_pk.clone()),
                                    None,
                                    st.find_contact_by_pubkey(owner_pk)
                                        .ok()
                                        .flatten()
                                        .map(|c| c.name)
                                        .unwrap_or(short),
                                )
                            } else {
                                (String::new(), None, None, String::new())
                            }
                        } else {
                            (
                                conv.id.clone(),
                                conv.peer_pubkey.clone(),
                                conv.peer_email.clone(),
                                conv.title.clone(),
                            )
                        };
                    if !block_contact_id.is_empty() {
                        let existing_avatar = block_pk
                            .as_deref()
                            .and_then(|pk| st.find_contact_by_pubkey(pk).ok().flatten())
                            .and_then(|c| c.avatar_sha256);
                        let npub = block_pk
                            .as_deref()
                            .and_then(|pk| parse_pubkey(pk).ok())
                            .map(|b| encode_npub(&b));
                        let _ = st.upsert_contact(&Contact {
                            id: block_contact_id.clone(),
                            name: block_title.clone(),
                            local_alias: String::new(),
                            public_name: block_title,
                            pubkey_hex: block_pk.clone(),
                            npub,
                            email: block_email,
                            email_verified: false,
                            trust_state: "blocked".to_string(),
                            favorite: false,
                            muted: true,
                            profile_version: 0,
                            avatar_sha256: existing_avatar,
                            avatar_path: None,
                            is_bot: false,
                            updated_at: now,
                        });
                        if let Ok(Some(saved_contact)) = st.get_contact(&block_contact_id) {
                            Self::push_event(
                                &self.events,
                                CoreEvent::ContactUpdated {
                                    contact: saved_contact,
                                },
                            );
                        }
                    }
                    if let Some(ref pk) = conv.peer_pubkey {
                        let _ = st.delete_meta(&format!("pending_avatar_sha:{pk}"));
                    }
                }
                _ => return Err("无效请求操作，仅支持 accept / reject / block".to_string()),
            }
            conv
        };
        // 群邀请待确认期间，成员的签名资料可能已到达并被丢弃。入群后只向缺资料的公钥补询一次。
        if action == "accept"
            && updated_conv.kind == ConversationKind::Group
            && !updated_conv.left_or_removed
        {
            let me = self.keys.guard().pubkey_hex();
            let missing = {
                let st = self.storage.guard();
                updated_conv
                    .members
                    .iter()
                    .filter(|pk| **pk != me && valid_avatar_sha256(pk))
                    .filter(|pk| matches!(st.display_contact(pk), Ok(None)))
                    .cloned()
                    .collect::<Vec<_>>()
            };
            self.send_social_control(&missing, &SocialControl::ProfileRequest { ts: now });
        }
        if let Some(peer_pk) = accept_peer_pk {
            let my_identity = self.current_public_identity();
            let my_name = my_identity.display_name;
            let my_email = self
                .load_hydrated_email_config()
                .ok()
                .filter(|e| e.enabled && !e.email.is_empty())
                .map(|e| e.email);
            let avatar = self.own_avatar_metadata();
            self.send_social_control(
                &[peer_pk],
                &SocialControl::FriendAccept {
                    is_bot: false,
                    display_name: my_name,
                    email_claim: my_email,
                    avatar,
                    avatar_data_b64: None,
                    ts: now,
                },
            );
        }
        Self::push_event(
            &self.events,
            CoreEvent::ConversationUpdated {
                conversation: updated_conv.clone(),
            },
        );
        Ok(serde_json::to_value(updated_conv).unwrap())
    }

    pub(super) fn cmd_upsert_direct_chat(
        &self,
        name: String,
        npub_or_hex: Option<String>,
        email: Option<String>,
    ) -> Result<Value, String> {
        let my_pk = self.keys.guard().pubkey_hex();
        let my_email = self
            .load_hydrated_email_config()
            .ok()
            .filter(|c| !c.email.is_empty())
            .map(|c| c.email.to_lowercase());

        let parsed_pk = match npub_or_hex
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(raw) => {
                let bytes = parse_pubkey(raw).map_err(|e| e.to_string())?;
                let hex_pk = hex::encode(bytes);
                if hex_pk == my_pk {
                    return Err(
                        "不能将自己添加为普通联系人，请使用「我的设备 / 文件传输助手」".to_string(),
                    );
                }
                Some((hex_pk, encode_npub(&bytes)))
            }
            None => None,
        };
        let clean_email = email
            .as_deref()
            .map(|s| sanitize_email_address(s, None).to_lowercase())
            .filter(|s| !s.is_empty());
        if let Some(ref em) = clean_email {
            parse_mailbox(em, None, "联系人邮箱").map_err(|e| e.to_string())?;
            if my_email.as_deref() == Some(em.as_str()) {
                return Err(
                    "不能将自己的邮箱添加为普通联系人，请使用「我的设备 / 文件传输助手」"
                        .to_string(),
                );
            }
        }

        if parsed_pk.is_none() && clean_email.is_none() {
            return Err("请至少填写对方的 Nostr npub 或邮箱地址".to_string());
        }

        let now = now_unix_secs();
        let input_alias = name.trim().to_string();

        let (saved_conv, invite_pk) = {
            let st = self.storage.guard();
            let by_pk = parsed_pk
                .as_ref()
                .and_then(|(h, _)| st.find_contact_by_pubkey(h).ok().flatten());
            let by_mail = clean_email
                .as_deref()
                .and_then(|em| st.find_contact_by_email(em).ok().flatten());

            // 优先以 pubkey 规范化为 dm:<pk>；若此前存在纯邮箱联系人 mail:<email>，在同一事务中合并迁移历史消息与线程
            let conv_id = if let Some((ref pk_hex, _)) = parsed_pk {
                format!("dm:{pk_hex}")
            } else if let Some(ref existing) = by_mail {
                existing.id.clone()
            } else {
                format!("mail:{}", clean_email.as_ref().unwrap())
            };

            let existing_contact = by_pk.or_else(|| by_mail.clone());
            let existing_conv = st.get_conversation(&conv_id).ok().flatten();
            let legacy_conv = by_mail
                .as_ref()
                .filter(|c| c.id != conv_id)
                .and_then(|c| st.get_conversation(&c.id).ok().flatten());
            let base_conv = existing_conv.as_ref().or(legacy_conv.as_ref());

            let merged_alias = match existing_contact.as_ref() {
                Some(c) if !c.local_alias.is_empty() => c.local_alias.clone(),
                _ => input_alias.clone(),
            };
            let public_name = existing_contact
                .as_ref()
                .map(|c| c.public_name.clone())
                .unwrap_or_default();
            let fallback_title = if !merged_alias.is_empty() {
                merged_alias.clone()
            } else if !public_name.is_empty() {
                public_name.clone()
            } else {
                clean_email
                    .clone()
                    .or_else(|| {
                        parsed_pk
                            .as_ref()
                            .map(|(_, npub)| format!("{}…", &npub[..12]))
                    })
                    .unwrap_or_else(|| "联系人".to_string())
            };

            let trust_state = match existing_contact.as_ref().map(|c| c.trust_state.as_str()) {
                Some("local") if parsed_pk.is_some() => "invited".to_string(),
                Some(existing) => existing.to_string(),
                None => {
                    if parsed_pk.is_some() {
                        "invited".to_string()
                    } else {
                        "local".to_string()
                    }
                }
            };

            let merged_pk = parsed_pk
                .as_ref()
                .map(|(h, _)| h.clone())
                .or_else(|| existing_contact.as_ref().and_then(|c| c.pubkey_hex.clone()));
            let merged_npub = parsed_pk
                .as_ref()
                .map(|(_, n)| n.clone())
                .or_else(|| existing_contact.as_ref().and_then(|c| c.npub.clone()));
            let merged_email = clean_email
                .clone()
                .or_else(|| existing_contact.as_ref().and_then(|c| c.email.clone()));
            let pending_key = merged_pk
                .as_ref()
                .map(|pk| format!("pending_avatar_sha:{pk}"));
            let pending_avatar = pending_key
                .as_deref()
                .and_then(|key| st.get_meta(key).ok().flatten())
                .filter(|hash| valid_avatar_sha256(hash));

            st.upsert_contact(&Contact {
                id: conv_id.clone(),
                name: fallback_title.clone(),
                local_alias: merged_alias,
                public_name,
                pubkey_hex: merged_pk.clone(),
                npub: merged_npub,
                email: merged_email.clone(),
                email_verified: existing_contact
                    .as_ref()
                    .map(|c| c.email_verified)
                    .unwrap_or(false),
                trust_state,
                favorite: existing_contact
                    .as_ref()
                    .map(|c| c.favorite)
                    .unwrap_or(false),
                muted: existing_contact.as_ref().map(|c| c.muted).unwrap_or(false),
                profile_version: existing_contact
                    .as_ref()
                    .map(|c| c.profile_version)
                    .unwrap_or(0),
                avatar_sha256: existing_contact
                    .as_ref()
                    .and_then(|c| c.avatar_sha256.clone())
                    .or(pending_avatar),
                avatar_path: None,
                is_bot: existing_contact.as_ref().map(|c| c.is_bot).unwrap_or(false),
                updated_at: now,
            })
            .map_err(|e| e.to_string())?;
            if let Some(key) = pending_key {
                let _ = st.delete_meta(&key);
            }

            let conv = Conversation {
                id: conv_id.clone(),
                kind: ConversationKind::Direct,
                title: fallback_title,
                peer_pubkey: merged_pk.clone(),
                peer_email: merged_email,
                members: vec![],
                last_message: base_conv
                    .map(|c| c.last_message.clone())
                    .unwrap_or_default(),
                last_time: base_conv.map(|c| c.last_time).unwrap_or(now),
                unread_count: existing_conv.as_ref().map(|c| c.unread_count).unwrap_or(0),
                preferred_route: base_conv
                    .map(|c| c.preferred_route)
                    .unwrap_or(RoutePreference::Auto),
                request_state: "accepted".to_string(),
                group_owner: None,
                group_version: 1,
                left_or_removed: false,
                muted: base_conv
                    .map(|c| c.muted)
                    .or_else(|| existing_contact.as_ref().map(|c| c.muted))
                    .unwrap_or(false),
                avatar_sha256: None,
                avatar_path: None,
                pinned: base_conv.map(|c| c.pinned).unwrap_or(false),
                archived: base_conv.map(|c| c.archived).unwrap_or(false),
                unread_mentions: base_conv.map(|c| c.unread_mentions).unwrap_or(0),
                group_permissions: crate::models::GroupPermissions::default(),
            };
            st.upsert_conversation(&conv).map_err(|e| e.to_string())?;

            // 检测到重复纯邮箱会话（mail:<email>）且已升级为 dm:<pk> → 事务合并，保留历史消息与线程
            if let Some(ref em) = clean_email {
                let legacy_mail_id = format!("mail:{em}");
                if legacy_mail_id != conv_id {
                    st.merge_conversations_tx(&legacy_mail_id, &conv_id)
                        .map_err(|e| e.to_string())?;
                }
            }

            let saved = st
                .get_conversation(&conv_id)
                .map_err(|e| e.to_string())?
                .unwrap_or(conv);
            (saved, parsed_pk.map(|(h, _)| h))
        };

        // 有 Nostr 公钥时发出加密好友邀请（无服务器双向确认）
        if let Some(peer_pk) = invite_pk {
            let blocked = self
                .storage
                .guard()
                .get_contact(&saved_conv.id)
                .ok()
                .flatten()
                .is_some_and(|c| c.trust_state == "blocked");
            if !blocked {
                let my_identity = self.current_public_identity();
                let my_name = my_identity.display_name;
                let avatar = self.own_avatar_metadata();
                self.send_social_control(
                    &[peer_pk],
                    &SocialControl::FriendInvite {
                        display_name: my_name,
                        email_claim: my_email,
                        avatar,
                        avatar_data_b64: None,
                        ts: now,
                    },
                );
            }
        }

        Ok(serde_json::to_value(saved_conv).unwrap())
    }
}
