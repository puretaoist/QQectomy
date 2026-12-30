use super::EchoEngine;
use crate::models::{EmailConfig, RoutePreference};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Debug, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum CommandRequest {
    GetIdentity,
    ExportNsec {
        confirm: bool,
        pin: Option<String>,
    },
    ListAccounts,
    CreateAccount {
        display_name: Option<String>,
        local_note: Option<String>,
    },
    ImportAccount {
        nsec: String,
        display_name: Option<String>,
        local_note: Option<String>,
        switch_immediately: Option<bool>,
    },
    SwitchAccount {
        pubkey_hex: String,
    },
    UpdateAccountNote {
        pubkey_hex: String,
        local_note: String,
    },
    DeleteAccount {
        pubkey_hex: String,
        confirm_npub_prefix: String,
    },
    SetAppLockPin {
        pin: String,
    },
    ClearAppLockPin {
        current_pin: String,
    },
    VerifyAppLockPin {
        pin: String,
    },
    ExportAccountBackup {
        passphrase: String,
        include_media: Option<bool>,
        out_path: Option<String>,
    },
    PreviewAccountBackup {
        file_path: String,
    },
    ImportAccountBackup {
        file_path: String,
        passphrase: String,
        overwrite_existing: Option<bool>,
        switch_immediately: Option<bool>,
    },
    ImportNsec {
        nsec: String,
    },
    SetDisplayName {
        name: String,
    },
    SetAvatar {
        data_b64: String,
    },
    ClearAvatar,
    SetGroupAvatar {
        conversation_id: String,
        data_b64: String,
    },
    ClearGroupAvatar {
        conversation_id: String,
    },
    RequestAvatar {
        peer_pubkey: String,
        group_id: Option<String>,
        #[serde(default)]
        relay_only: bool,
        #[serde(default)]
        refresh_profile: bool,
    },
    ListConversations,
    ListContacts,
    UpdateContact {
        id: String,
        local_alias: Option<String>,
        favorite: Option<bool>,
        muted: Option<bool>,
        trust_state: Option<String>,
    },
    DeleteContact {
        id: String,
        delete_messages: Option<bool>,
    },
    OpenSavedMessages,
    RespondMessageRequest {
        conversation_id: String,
        action: String,
    },
    UpsertDirectChat {
        name: String,
        npub_or_hex: Option<String>,
        email: Option<String>,
    },
    CreateGroupChat {
        title: String,
        members: Vec<String>,
    },
    RenameGroup {
        conversation_id: String,
        title: String,
    },
    UpdateGroupMembers {
        conversation_id: String,
        members: Vec<String>,
    },
    LeaveGroup {
        conversation_id: String,
    },
    DisbandGroup {
        conversation_id: String,
    },
    SetRoutePreference {
        conversation_id: String,
        route: RoutePreference,
    },
    ListMessages {
        conversation_id: String,
        before_ts: Option<i64>,
        #[serde(default)]
        before_id: Option<String>,
        limit: Option<usize>,
    },
    SearchMessages {
        query: String,
        limit: Option<usize>,
    },
    MarkRead {
        conversation_id: String,
        #[serde(default)]
        up_to_ts: Option<i64>,
        #[serde(default)]
        up_to_id: Option<String>,
        #[serde(default)]
        rendered_ids: Option<Vec<String>>,
    },
    SendMessage {
        conversation_id: String,
        body: String,
        attachment_path: Option<String>,
        attachment_name: Option<String>,
        route_override: Option<RoutePreference>,
        #[serde(default)]
        send_original: bool,
    },
    RetryMessage {
        message_id: String,
    },
    GetDraft {
        conversation_id: String,
        #[serde(default)]
        expected_account: Option<String>,
    },
    SetDraft {
        conversation_id: String,
        text: String,
        #[serde(default)]
        expected_account: Option<String>,
    },
    ListRelays,
    AddRelay {
        url: String,
    },
    RemoveRelay {
        url: String,
    },
    ToggleRelay {
        url: String,
        enabled: bool,
    },
    GetNostrProxy,
    SetNostrProxy {
        proxy: String,
    },
    GetP2pStatus,
    SetP2pStrictPrivacy {
        enabled: bool,
    },
    ConnectP2pPeer {
        pubkey_hex: String,
    },
    CancelP2pTransfer {
        transfer_id: String,
    },
    ReconnectRelays,
    ResetDefaultRelays,
    GetEmailConfig,
    SaveEmailConfig {
        config: EmailConfig,
    },
    SyncEmailNow,
    GetStorageStats,
    SetMediaQuotaMb {
        quota_mb: u64,
    },
    ClearMediaCache,
    ListStickers {
        limit: Option<usize>,
    },
    SaveSticker {
        #[serde(default)]
        data_b64: String,
        #[serde(default)]
        file_path: Option<String>,
    },
    DeleteSticker {
        sha256: String,
    },
}

impl EchoEngine {
    /// 统一 JSON 命令分发入口（被 C ABI `echo_command` 调用）。
    pub fn handle_command(&self, raw_json: &str) -> Value {
        let req: CommandRequest = match serde_json::from_str(raw_json) {
            Ok(v) => v,
            Err(e) => return json!({ "ok": false, "error": format!("命令 JSON 无效: {e}") }),
        };
        match self.dispatch(req) {
            Ok(data) => json!({ "ok": true, "data": data }),
            Err(err) => json!({ "ok": false, "error": err }),
        }
    }

    fn dispatch(&self, req: CommandRequest) -> Result<Value, String> {
        match req {
            CommandRequest::GetIdentity => self.cmd_get_identity(),
            CommandRequest::ExportNsec { confirm, pin } => self.cmd_export_nsec(confirm, pin),
            CommandRequest::ListAccounts => self.cmd_list_accounts(),
            CommandRequest::CreateAccount {
                display_name,
                local_note,
            } => self.cmd_create_account(display_name, local_note),
            CommandRequest::ImportAccount {
                nsec,
                display_name,
                local_note,
                switch_immediately,
            } => self.cmd_import_account(nsec, display_name, local_note, switch_immediately),
            CommandRequest::SwitchAccount { pubkey_hex } => self.cmd_switch_account(pubkey_hex),
            CommandRequest::UpdateAccountNote {
                pubkey_hex,
                local_note,
            } => self.cmd_update_account_note(pubkey_hex, local_note),
            CommandRequest::DeleteAccount {
                pubkey_hex,
                confirm_npub_prefix,
            } => self.cmd_delete_account(pubkey_hex, confirm_npub_prefix),
            CommandRequest::SetAppLockPin { pin } => self.cmd_set_app_lock_pin(pin),
            CommandRequest::ClearAppLockPin { current_pin } => {
                self.cmd_clear_app_lock_pin(current_pin)
            }
            CommandRequest::VerifyAppLockPin { pin } => self.cmd_verify_app_lock_pin(pin),
            CommandRequest::ExportAccountBackup {
                passphrase,
                include_media,
                out_path,
            } => self.cmd_export_account_backup(passphrase, include_media, out_path),
            CommandRequest::PreviewAccountBackup { file_path } => {
                self.cmd_preview_account_backup(file_path)
            }
            CommandRequest::ImportAccountBackup {
                file_path,
                passphrase,
                overwrite_existing,
                switch_immediately,
            } => self.cmd_import_account_backup(
                file_path,
                passphrase,
                overwrite_existing,
                switch_immediately,
            ),
            CommandRequest::ImportNsec { nsec } => self.cmd_import_nsec(nsec),
            CommandRequest::SetDisplayName { name } => self.cmd_set_display_name(name),
            CommandRequest::SetAvatar { data_b64 } => self.cmd_set_avatar(data_b64),
            CommandRequest::ClearAvatar => self.cmd_clear_avatar(),
            CommandRequest::SetGroupAvatar {
                conversation_id,
                data_b64,
            } => self.cmd_set_group_avatar(conversation_id, data_b64),
            CommandRequest::ClearGroupAvatar { conversation_id } => {
                self.cmd_clear_group_avatar(conversation_id)
            }
            CommandRequest::RequestAvatar {
                peer_pubkey,
                group_id,
                relay_only,
                refresh_profile,
            } => self.cmd_request_avatar(peer_pubkey, group_id, relay_only, refresh_profile),
            CommandRequest::ListContacts => self.cmd_list_contacts(),
            CommandRequest::UpdateContact {
                id,
                local_alias,
                favorite,
                muted,
                trust_state,
            } => self.cmd_update_contact(id, local_alias, favorite, muted, trust_state),
            CommandRequest::DeleteContact {
                id,
                delete_messages,
            } => self.cmd_delete_contact(id, delete_messages),
            CommandRequest::OpenSavedMessages => self.cmd_open_saved_messages(),
            CommandRequest::RespondMessageRequest {
                conversation_id,
                action,
            } => self.cmd_respond_message_request(conversation_id, action),
            CommandRequest::RenameGroup {
                conversation_id,
                title,
            } => self.cmd_rename_group(conversation_id, title),
            CommandRequest::UpdateGroupMembers {
                conversation_id,
                members,
            } => self.cmd_update_group_members(conversation_id, members),
            CommandRequest::LeaveGroup { conversation_id } => self.cmd_leave_group(conversation_id),
            CommandRequest::DisbandGroup { conversation_id } => {
                self.cmd_disband_group(conversation_id)
            }
            CommandRequest::ListConversations => self.cmd_list_conversations(),
            CommandRequest::UpsertDirectChat {
                name,
                npub_or_hex,
                email,
            } => self.cmd_upsert_direct_chat(name, npub_or_hex, email),
            CommandRequest::CreateGroupChat { title, members } => {
                self.cmd_create_group_chat(title, members)
            }
            CommandRequest::SetRoutePreference {
                conversation_id,
                route,
            } => self.cmd_set_route_preference(conversation_id, route),
            CommandRequest::ListMessages {
                conversation_id,
                before_ts,
                before_id,
                limit,
            } => self.cmd_list_messages(conversation_id, before_ts, before_id, limit),
            CommandRequest::SearchMessages { query, limit } => {
                self.cmd_search_messages(query, limit)
            }
            CommandRequest::MarkRead {
                conversation_id,
                up_to_ts,
                up_to_id,
                rendered_ids,
            } => self.cmd_mark_read(conversation_id, up_to_ts, up_to_id, rendered_ids),
            CommandRequest::SendMessage {
                conversation_id,
                body,
                attachment_path,
                attachment_name,
                route_override,
                send_original,
            } => self.send_message(
                conversation_id,
                body,
                attachment_path,
                attachment_name,
                route_override,
                send_original,
            ),
            CommandRequest::RetryMessage { message_id } => self.cmd_retry_message(message_id),
            CommandRequest::GetDraft {
                conversation_id,
                expected_account,
            } => self.cmd_get_draft(conversation_id, expected_account),
            CommandRequest::SetDraft {
                conversation_id,
                text,
                expected_account,
            } => self.cmd_set_draft(conversation_id, text, expected_account),
            CommandRequest::ListRelays => self.cmd_list_relays(),
            CommandRequest::AddRelay { url } => self.cmd_add_relay(url),
            CommandRequest::RemoveRelay { url } => self.cmd_remove_relay(url),
            CommandRequest::ToggleRelay { url, enabled } => self.cmd_toggle_relay(url, enabled),
            CommandRequest::GetNostrProxy => self.cmd_get_nostr_proxy(),
            CommandRequest::SetNostrProxy { proxy } => self.cmd_set_nostr_proxy(proxy),
            CommandRequest::GetP2pStatus => self.cmd_get_p2p_status(),
            CommandRequest::SetP2pStrictPrivacy { enabled } => {
                self.cmd_set_p2p_strict_privacy(enabled)
            }
            CommandRequest::ConnectP2pPeer { pubkey_hex } => self.cmd_connect_p2p_peer(pubkey_hex),
            CommandRequest::CancelP2pTransfer { transfer_id } => {
                self.cmd_cancel_p2p_transfer(transfer_id)
            }
            CommandRequest::ReconnectRelays => self.cmd_reconnect_relays(),
            CommandRequest::ResetDefaultRelays => self.cmd_reset_default_relays(),
            CommandRequest::GetEmailConfig => self.cmd_get_email_config(),
            CommandRequest::SaveEmailConfig { config } => self.cmd_save_email_config(config),
            CommandRequest::SyncEmailNow => self.cmd_sync_email_now(),
            CommandRequest::GetStorageStats => self.cmd_get_storage_stats(),
            CommandRequest::SetMediaQuotaMb { quota_mb } => self.cmd_set_media_quota_mb(quota_mb),
            CommandRequest::ClearMediaCache => self.cmd_clear_media_cache(),
            CommandRequest::ListStickers { limit } => self.cmd_list_stickers(limit),
            CommandRequest::SaveSticker {
                data_b64,
                file_path,
            } => self.cmd_save_sticker(data_b64, file_path),
            CommandRequest::DeleteSticker { sha256 } => self.cmd_delete_sticker(sha256),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[derive(Debug)]
    struct CommandTags(&'static [&'static str]);

    impl std::fmt::Display for CommandTags {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(formatter, "{:?}", self.0)
        }
    }

    impl std::error::Error for CommandTags {}

    impl serde::de::Error for CommandTags {
        fn custom<T: std::fmt::Display>(message: T) -> Self {
            panic!("Unexpected command decoder error: {message}")
        }

        fn unknown_variant(_: &str, expected: &'static [&'static str]) -> Self {
            Self(expected)
        }
    }

    #[test]
    fn dart_commands_match_serde_tags() {
        let probe = serde::de::value::MapDeserializer::<_, CommandTags>::new(
            [("cmd", "__unknown__")].into_iter(),
        );
        let CommandTags(tags) = CommandRequest::deserialize(probe).unwrap_err();
        let dart: Vec<_> = include_str!("../../../../lib/ffi/cmd.dart")
            .lines()
            .filter(|line| line.trim_start().starts_with("static const "))
            .map(|line| line.split('\'').nth(1).expect("command literal"))
            .collect();
        assert_eq!(tags.len(), dart.len());
        assert_eq!(
            tags.iter().copied().collect::<BTreeSet<_>>(),
            dart.into_iter().collect::<BTreeSet<_>>()
        );
    }
}
