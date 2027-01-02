use super::EchoEngine;
use crate::models::{EmailConfig, GroupPermissions, RoutePreference};
use serde::Deserialize;
use serde_json::{json, Value};

// 让反序列化与分发共用同一份字段列表，声明顺序即处理函数的参数顺序。
macro_rules! commands {
    ($(
        $name:ident $({ $($(#[$attr:meta])* $field:ident: $ty:ty),+ $(,)? })? => $handler:ident,
    )+) => {
        #[derive(Debug, Deserialize)]
        #[serde(tag = "cmd", rename_all = "snake_case")]
        enum CommandRequest {
            $($name $({ $($(#[$attr])* $field: $ty),+ })?,)+
        }

        impl EchoEngine {
            fn dispatch(&self, req: CommandRequest) -> Result<Value, String> {
                match req {
                    $(CommandRequest::$name $({ $($field),+ })? => self.$handler($($($field),+)?),)+
                }
            }
        }
    };
}

commands! {
    GetIdentity => cmd_get_identity,
    ListBots { account: String } => cmd_list_bots,
    CreateBot {
        account: String,
        name: String,
        #[serde(default)]
        bio: Option<String>,
        #[serde(default)]
        role: Option<String>,
        #[serde(default)]
        model_config: Option<Value>,
    } => cmd_create_bot,
    SaveBot {
        account: String,
        bot_pubkey: String,
        config: Value,
    } => cmd_save_bot,
    DeleteBot {
        account: String,
        bot_pubkey: String,
    } => cmd_delete_bot,
    SetBotAvatar {
        account: String,
        bot_pubkey: String,
        #[serde(default)]
        data_b64: String,
        #[serde(default)]
        file_path: Option<String>,
    } => cmd_set_bot_avatar,
    ClearBotAvatar {
        account: String,
        bot_pubkey: String,
    } => cmd_clear_bot_avatar,
    ExportBotNsec {
        account: String,
        bot_pubkey: String,
        confirm: bool,
        pin: Option<String>,
    } => cmd_export_bot_nsec,
    ResetBots { account: String } => cmd_reset_bots,
    ClearBotContext { account: String, bot_pubkey: String } => cmd_clear_bot_context,
    BeginBotRequest {
        account: String,
        bot_pubkey: String,
        conversation_id: String,
        message_id: String,
    } => cmd_begin_bot_request,
    BotReply {
        account: String,
        bot_pubkey: String,
        conversation_id: String,
        message_id: String,
        request_id: String,
        reply: String,
    } => cmd_bot_reply,
    ExportNsec { confirm: bool, pin: Option<String> } => cmd_export_nsec,
    ListAccounts => cmd_list_accounts,

    CreateAccount {
        display_name: Option<String>,
        local_note: Option<String>,
    } => cmd_create_account,
    ImportAccount {
        nsec: String,
        display_name: Option<String>,
        local_note: Option<String>,
        switch_immediately: Option<bool>,
    } => cmd_import_account,
    SwitchAccount { pubkey_hex: String } => cmd_switch_account,
    UpdateAccountNote { pubkey_hex: String, local_note: String } => cmd_update_account_note,
    DeleteAccount { pubkey_hex: String, confirm_npub_prefix: String } => cmd_delete_account,
    SetAppLockPin { pin: String } => cmd_set_app_lock_pin,
    ClearAppLockPin { current_pin: String } => cmd_clear_app_lock_pin,
    VerifyAppLockPin { pin: String } => cmd_verify_app_lock_pin,
    ExportAccountBackup {
        passphrase: String,
        include_media: Option<bool>,
        out_path: Option<String>,
    } => cmd_export_account_backup,
    PreviewAccountBackup { file_path: String } => cmd_preview_account_backup,
    ImportAccountBackup {
        file_path: String,
        passphrase: String,
        overwrite_existing: Option<bool>,
        switch_immediately: Option<bool>,
    } => cmd_import_account_backup,
    ImportNsec { nsec: String } => cmd_import_nsec,

    SetDisplayName { name: String } => cmd_set_display_name,
    SetAvatar {
        #[serde(default)]
        data_b64: String,
        #[serde(default)]
        file_path: Option<String>,
    } => cmd_set_avatar,
    ClearAvatar => cmd_clear_avatar,
    SetGroupAvatar {
        conversation_id: String,
        #[serde(default)]
        data_b64: String,
        #[serde(default)]
        file_path: Option<String>,
    } => cmd_set_group_avatar,
    ClearGroupAvatar { conversation_id: String } => cmd_clear_group_avatar,
    RequestAvatar {
        peer_pubkey: String,
        group_id: Option<String>,
        #[serde(default)]
        relay_only: bool,
        #[serde(default)]
        refresh_profile: bool,
    } => cmd_request_avatar,

    ListConversations => cmd_list_conversations,

    ListContacts => cmd_list_contacts,
    UpdateContact {
        id: String,
        local_alias: Option<String>,
        favorite: Option<bool>,
        muted: Option<bool>,
        trust_state: Option<String>,
    } => cmd_update_contact,
    DeleteContact { id: String, delete_messages: Option<bool> } => cmd_delete_contact,
    OpenSavedMessages => cmd_open_saved_messages,
    RespondMessageRequest {
        conversation_id: String,
        action: String,
    } => cmd_respond_message_request,
    UpsertDirectChat {
        name: String,
        npub_or_hex: Option<String>,
        email: Option<String>,
    } => cmd_upsert_direct_chat,
    CreateGroupChat { title: String, members: Vec<String> } => cmd_create_group_chat,
    RenameGroup { conversation_id: String, title: String } => cmd_rename_group,
    UpdateGroupMembers {
        conversation_id: String,
        members: Vec<String>,
    } => cmd_update_group_members,
    UpdateGroupPermissions {
        conversation_id: String,
        permissions: GroupPermissions,
    } => cmd_update_group_permissions,
    TransferGroupOwner {
        conversation_id: String,
        new_owner_pubkey: String,
    } => cmd_transfer_group_owner,
    LeaveGroup { conversation_id: String } => cmd_leave_group,
    DisbandGroup { conversation_id: String } => cmd_disband_group,
    SetRoutePreference {
        conversation_id: String,
        route: RoutePreference,
    } => cmd_set_route_preference,

    ListMessages {
        conversation_id: String,
        before_ts: Option<i64>,
        #[serde(default)]
        before_id: Option<String>,
        limit: Option<usize>,
        #[serde(default)]
        around_id: Option<String>,
    } => cmd_list_messages,
    SearchMessages {
        query: String,
        limit: Option<usize>,
        #[serde(default)]
        conversation_id: Option<String>,
    } => cmd_search_messages,
    MarkRead {
        conversation_id: String,
        #[serde(default)]
        up_to_ts: Option<i64>,
        #[serde(default)]
        up_to_id: Option<String>,
        #[serde(default)]
        rendered_ids: Option<Vec<String>>,
    } => cmd_mark_read,
    SendMessage {
        conversation_id: String,
        body: String,
        attachment_path: Option<String>,
        attachment_name: Option<String>,
        route_override: Option<RoutePreference>,
        #[serde(default)]
        send_original: bool,
        #[serde(default)]
        reply_to_id: Option<String>,
    } => send_message,
    EditMessage {
        message_id: String,
        new_body: String,
    } => cmd_edit_message,
    RecallMessage { message_id: String } => cmd_recall_message,
    ReactMessage {
        message_id: String,
        emoji: String,
        #[serde(default)]
        remove: bool,
    } => cmd_react_message,
    DeleteMessages {
        conversation_id: String,
        message_ids: Vec<String>,
    } => cmd_delete_messages,
    ClearConversation { conversation_id: String } => cmd_clear_conversation,
    ForwardMessages {
        message_ids: Vec<String>,
        target_conversation_id: String,
    } => cmd_forward_messages,
    SetConversationFlags {
        conversation_id: String,
        pinned: Option<bool>,
        archived: Option<bool>,
    } => cmd_set_conversation_flags,
    SendTyping { conversation_id: String } => cmd_send_typing,
    GetReadReceiptsEnabled => cmd_get_read_receipts_enabled,
    SetReadReceiptsEnabled { enabled: bool } => cmd_set_read_receipts_enabled,
    ListConversationMedia {
        conversation_id: String,
        category: String,
        limit: Option<usize>,
    } => cmd_list_conversation_media,
    RetryMessage { message_id: String } => cmd_retry_message,
    GetDraft {
        conversation_id: String,
        #[serde(default)]
        expected_account: Option<String>,
    } => cmd_get_draft,
    SetDraft {
        conversation_id: String,
        text: String,
        #[serde(default)]
        expected_account: Option<String>,
    } => cmd_set_draft,

    ListRelays => cmd_list_relays,
    AddRelay { url: String } => cmd_add_relay,
    RemoveRelay { url: String } => cmd_remove_relay,
    ToggleRelay { url: String, enabled: bool } => cmd_toggle_relay,
    GetNostrProxy => cmd_get_nostr_proxy,
    SetNostrProxy { proxy: String } => cmd_set_nostr_proxy,
    GetVoiceTurnConfig => cmd_get_voice_turn_config,
    SetVoiceTurnConfig {
        url: String,
        username: String,
        credential: String,
    } => cmd_set_voice_turn_config,
    GetP2pStatus => cmd_get_p2p_status,
    SetP2pStrictPrivacy { enabled: bool } => cmd_set_p2p_strict_privacy,
    ConnectP2pPeer { pubkey_hex: String } => cmd_connect_p2p_peer,
    CancelP2pTransfer { transfer_id: String } => cmd_cancel_p2p_transfer,
    KickNetwork => cmd_kick_network,
    ReconnectRelays => cmd_reconnect_relays,
    ResetDefaultRelays => cmd_reset_default_relays,

    GetEmailConfig => cmd_get_email_config,
    SaveEmailConfig { config: EmailConfig } => cmd_save_email_config,
    SyncEmailNow => cmd_sync_email_now,

    GetStorageStats => cmd_get_storage_stats,
    VoiceAction {
        account: String,
        conversation_id: String,
        action: String,
        call_id: Option<String>,
        peer: Option<String>,
        sdp: Option<String>,
    } => cmd_voice_action,
    SetMediaQuotaMb { quota_mb: u64 } => cmd_set_media_quota_mb,
    ClearMediaCache => cmd_clear_media_cache,
    FetchMedia { account: String, conversation_id: String, message_id: String } => cmd_fetch_media,
    ListStickers { limit: Option<usize> } => cmd_list_stickers,
    SaveSticker {
        #[serde(default)]
        data_b64: String,
        #[serde(default)]
        file_path: Option<String>,
    } => cmd_save_sticker,
    DeleteSticker { sha256: String } => cmd_delete_sticker,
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
    fn old_clients_can_omit_new_command_fields() {
        let send = r#"{"cmd":"send_message","conversation_id":"dm:alice","body":"hi"}"#;
        assert!(matches!(
            serde_json::from_str::<CommandRequest>(send).unwrap(),
            CommandRequest::SendMessage {
                send_original: false,
                ..
            }
        ));
        let save = r#"{"cmd":"save_sticker","file_path":"image.png"}"#;
        assert!(matches!(
            serde_json::from_str::<CommandRequest>(save).unwrap(),
            CommandRequest::SaveSticker { data_b64, file_path: Some(path) }
                if data_b64.is_empty() && path == "image.png"
        ));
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
