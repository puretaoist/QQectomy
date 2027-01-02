//! 轻量本地存储：SQLite WAL + FTS5 全文检索 + 2MB 内存页缓存上限
//! + SHA-256 内容寻址媒体库（CAS）+ 严格 LRU 存储配额淘汰。

use crate::crypto::sha256_hex;
use crate::models::{
    Contact, Conversation, ConversationKind, EmailConfig, Message, MessageStatus, RelayStatus,
    RoutePreference, StorageStats, TransportKind,
};
use rusqlite::{params, Connection, OptionalExtension};
use std::fs;
use std::path::{Path, PathBuf};
use thiserror::Error;

mod bot_requests;
mod contacts;
mod conversations;
mod email_threads;
mod interactions;
mod kv_relays;
mod media;
mod messages;
mod outbox;
mod profile_sync;
pub(crate) use profile_sync::ProfileTarget;
mod stickers;

/// 默认媒体缓存硬上限：128 MB（防止像传统 IM 一样吃光手机存储）。
pub const DEFAULT_MEDIA_QUOTA_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("数据库错误: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("文件 IO 错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("序列化错误: {0}")]
    Serde(#[from] serde_json::Error),
    #[error("数据无效: {0}")]
    Invalid(String),
}

pub struct Storage {
    conn: Connection,
    db_path: PathBuf,
    media_dir: PathBuf,
    media_quota_bytes: u64,
    pub(crate) profiles_dirty: std::cell::Cell<bool>,
}

impl Storage {
    pub fn open(data_dir: &Path) -> Result<Self, StorageError> {
        fs::create_dir_all(data_dir)?;
        let media_dir = data_dir.join("media");
        fs::create_dir_all(&media_dir)?;
        let db_path = data_dir.join("echo.db");

        let conn = Connection::open(&db_path)?;
        // 关键低内存/高性能 PRAGMA：WAL 并发读 + 2MB 页缓存上限 + 内存临时表
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA cache_size = -2000;
            PRAGMA temp_store = MEMORY;
            PRAGMA foreign_keys = ON;
            ",
        )?;

        let mut store = Self {
            conn,
            db_path,
            media_dir,
            media_quota_bytes: DEFAULT_MEDIA_QUOTA_BYTES,
            profiles_dirty: std::cell::Cell::new(true),
        };
        store.migrate()?;
        if let Some(q) = store.get_meta("media_quota_bytes")? {
            if let Ok(v) = q.parse::<u64>() {
                store.media_quota_bytes = v.max(16 * 1024 * 1024);
            }
        }
        Ok(store)
    }

    /// 内存临时占位库（用于在覆盖恢复当前活跃账号目录前释放磁盘 SQLite 文件句柄）。
    pub(crate) fn open_in_memory() -> Result<Self, StorageError> {
        let conn = Connection::open_in_memory()?;
        let store = Self {
            conn,
            db_path: PathBuf::new(),
            media_dir: PathBuf::new(),
            media_quota_bytes: DEFAULT_MEDIA_QUOTA_BYTES,
            profiles_dirty: std::cell::Cell::new(true),
        };
        store.migrate()?;
        Ok(store)
    }

    fn query_all<T>(
        &self,
        sql: &str,
        params: impl rusqlite::Params,
        map: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>, StorageError> {
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map(params, map)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    fn attachment_paths(&self) -> Result<Vec<(String, String)>, StorageError> {
        self.query_all(
            "SELECT id, attachment_path FROM messages WHERE attachment_path IS NOT NULL",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
    }

    /// 将 `messages.attachment_path` 中指向旧目录的文件路径重写为当前账号 `media_dir`。
    pub fn rewrite_attachment_paths_to_media_dir(&self) -> Result<(), StorageError> {
        for (id, old_path) in self.attachment_paths()? {
            if let Some(fname) = old_path.rsplit(['/', '\\']).find(|s| !s.is_empty()) {
                let candidate = self.media_dir.join(fname);
                if candidate.exists() {
                    let new_path = candidate.to_string_lossy().to_string();
                    if new_path != old_path {
                        self.conn.execute(
                            "UPDATE messages SET attachment_path = ?2 WHERE id = ?1",
                            params![id, new_path],
                        )?;
                    }
                }
            }
        }
        Ok(())
    }

    fn migrate(&self) -> Result<(), StorageError> {
        self.conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS kv_meta (
                k TEXT PRIMARY KEY,
                v TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS bot_invocations (
                source TEXT PRIMARY KEY,
                bot TEXT NOT NULL,
                started INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_bot_invocations ON bot_invocations(bot, started);

            CREATE TABLE IF NOT EXISTS contacts (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                pubkey_hex TEXT,
                npub TEXT,
                email TEXT,
                updated_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_contacts_pubkey ON contacts(pubkey_hex);
            CREATE INDEX IF NOT EXISTS idx_contacts_email ON contacts(email);

            CREATE TABLE IF NOT EXISTS conversations (
                id TEXT PRIMARY KEY,
                kind TEXT NOT NULL,
                title TEXT NOT NULL,
                peer_pubkey TEXT,
                peer_email TEXT,
                members_json TEXT NOT NULL DEFAULT '[]',
                last_message TEXT NOT NULL DEFAULT '',
                last_time INTEGER NOT NULL DEFAULT 0,
                unread_count INTEGER NOT NULL DEFAULT 0,
                preferred_route TEXT NOT NULL DEFAULT 'auto',
                avatar_sha256 TEXT
            );
            CREATE INDEX IF NOT EXISTS idx_conv_last_time ON conversations(last_time DESC);

            CREATE TABLE IF NOT EXISTS messages (
                id TEXT PRIMARY KEY,
                conversation_id TEXT NOT NULL,
                sender_id TEXT NOT NULL,
                sender_name TEXT NOT NULL,
                body TEXT NOT NULL,
                transport TEXT NOT NULL,
                encrypted INTEGER NOT NULL,
                outgoing INTEGER NOT NULL,
                status TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                attachment_name TEXT,
                attachment_path TEXT,
                attachment_size INTEGER NOT NULL DEFAULT 0,
                error TEXT
            );
            CREATE INDEX IF NOT EXISTS idx_msg_conv_time
                ON messages(conversation_id, created_at DESC, id DESC);

            CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(
                msg_id UNINDEXED,
                conversation_id UNINDEXED,
                body,
                tokenize='unicode61'
            );

            CREATE TABLE IF NOT EXISTS relays (
                url TEXT PRIMARY KEY,
                enabled INTEGER NOT NULL DEFAULT 1
            );

            CREATE TABLE IF NOT EXISTS media_blobs (
                sha256 TEXT PRIMARY KEY,
                file_name TEXT NOT NULL,
                size_bytes INTEGER NOT NULL,
                last_used_at INTEGER NOT NULL,
                pinned INTEGER NOT NULL DEFAULT 0
            );
            CREATE INDEX IF NOT EXISTS idx_media_lru ON media_blobs(last_used_at ASC);

            -- 已发邮件 Message-ID → 会话映射：普通邮箱客户端回信时靠 In-Reply-To/References 归位
            CREATE TABLE IF NOT EXISTS email_threads (
                message_id TEXT PRIMARY KEY,
                conversation_id TEXT NOT NULL,
                created_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS attachment_manifests (
                message_id TEXT PRIMARY KEY,
                conversation_id TEXT NOT NULL,
                sender_pubkey TEXT NOT NULL,
                sha256 TEXT NOT NULL,
                size_bytes INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS sticker_items (
                sha256 TEXT PRIMARY KEY,
                mime TEXT NOT NULL DEFAULT 'image/png',
                uses INTEGER NOT NULL DEFAULT 0,
                last_used INTEGER NOT NULL DEFAULT 0,
                created_at INTEGER NOT NULL DEFAULT 0
            );
            CREATE INDEX IF NOT EXISTS idx_sticker_recent
                ON sticker_items(last_used DESC, created_at DESC);

            CREATE TABLE IF NOT EXISTS outbox_tasks (
                message_id TEXT PRIMARY KEY,
                conversation_id TEXT NOT NULL,
                attempts INTEGER NOT NULL DEFAULT 0,
                next_attempt_at INTEGER NOT NULL,
                status TEXT NOT NULL DEFAULT 'pending',
                last_error TEXT,
                updated_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_outbox_due
                ON outbox_tasks(status, next_attempt_at ASC);

            -- Nostr 小内容分片持久化重组暂存表（支持跨重连/重启恢复，24h 自动清理）
            CREATE TABLE IF NOT EXISTS nostr_media_chunks (
                sender_pubkey TEXT NOT NULL,
                message_id TEXT NOT NULL,
                chunk_idx INTEGER NOT NULL,
                total_chunks INTEGER NOT NULL,
                sha256 TEXT NOT NULL,
                file_name TEXT NOT NULL,
                mime TEXT NOT NULL,
                total_size INTEGER NOT NULL,
                body TEXT NOT NULL DEFAULT '',
                data BLOB NOT NULL,
                updated_at INTEGER NOT NULL,
                PRIMARY KEY(sender_pubkey, message_id, chunk_idx)
            );
            CREATE INDEX IF NOT EXISTS idx_nostr_chunks_updated
                ON nostr_media_chunks(updated_at ASC);

            -- 统一媒体 SHA-256 已知持有记录（用于 Nostr 乐观哈希引用跳过重复传输）
            CREATE TABLE IF NOT EXISTS peer_known_media (
                peer_pubkey TEXT NOT NULL,
                sha256 TEXT NOT NULL,
                confirmed_at INTEGER NOT NULL,
                PRIMARY KEY(peer_pubkey, sha256)
            );
            ",
        )?;
        // 兼容老数据库：安全补充缺失列（messages / contacts / conversations）
        self.ensure_column("messages", "fallback_reason", "TEXT")?;
        self.ensure_column("messages", "reply_to_id", "TEXT")?;
        self.ensure_column("messages", "reply_to_sender", "TEXT")?;
        self.ensure_column("messages", "reply_to_snippet", "TEXT")?;
        self.ensure_column("messages", "edited_at", "INTEGER")?;
        self.ensure_column("messages", "recalled", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column("messages", "reactions_json", "TEXT NOT NULL DEFAULT '{}'")?;
        self.ensure_column("messages", "bot_source_id", "TEXT")?;
        // 旧库的 bot_source_id 继续作为唯一回复索引；通道限制单独存储。
        self.ensure_column("messages", "no_email", "INTEGER")?;
        self.conn.execute(
            "CREATE UNIQUE INDEX IF NOT EXISTS idx_bot_source ON messages(bot_source_id)
             WHERE bot_source_id IS NOT NULL",
            [],
        )?;
        self.ensure_column(
            "attachment_manifests",
            "fetch_until",
            "INTEGER NOT NULL DEFAULT 0",
        )?;
        self.conn.execute("CREATE INDEX IF NOT EXISTS idx_manifest_fetch ON attachment_manifests(fetch_until) WHERE fetch_until > 0", [])?;
        self.ensure_column("contacts", "local_alias", "TEXT NOT NULL DEFAULT ''")?;
        self.ensure_column("contacts", "public_name", "TEXT NOT NULL DEFAULT ''")?;
        self.ensure_column("contacts", "email_verified", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column("contacts", "trust_state", "TEXT NOT NULL DEFAULT 'local'")?;
        self.ensure_column("contacts", "favorite", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column("contacts", "muted", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column("contacts", "profile_version", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column("contacts", "avatar_sha256", "TEXT")?;
        self.ensure_column("contacts", "previous_avatar", "TEXT")?;
        self.ensure_column("contacts", "pending_profile", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column("contacts", "profile_retry_at", "INTEGER NOT NULL DEFAULT 0")?;
        self.conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_pending_profile ON contacts(profile_retry_at)
               WHERE pending_profile>0;
             CREATE TRIGGER IF NOT EXISTS drop_pending_profile AFTER UPDATE OF trust_state,pubkey_hex ON contacts
               WHEN NEW.trust_state!='mutual' OR OLD.pubkey_hex IS NOT NEW.pubkey_hex
               BEGIN
                 UPDATE contacts SET pending_profile=0,previous_avatar=NULL WHERE id=NEW.id;
               END;"
        )?;
        self.ensure_column("contacts", "is_bot", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column(
            "conversations",
            "request_state",
            "TEXT NOT NULL DEFAULT 'accepted'",
        )?;
        self.ensure_column("conversations", "group_owner", "TEXT")?;
        self.ensure_column(
            "conversations",
            "group_version",
            "INTEGER NOT NULL DEFAULT 1",
        )?;
        self.ensure_column(
            "conversations",
            "left_or_removed",
            "INTEGER NOT NULL DEFAULT 0",
        )?;
        self.ensure_column("conversations", "muted", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column("conversations", "avatar_sha256", "TEXT")?;
        self.ensure_column("conversations", "pinned", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column("conversations", "archived", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column(
            "conversations",
            "unread_mentions",
            "INTEGER NOT NULL DEFAULT 0",
        )?;
        self.ensure_column(
            "conversations",
            "group_permissions_json",
            "TEXT NOT NULL DEFAULT ''",
        )?;
        self.ensure_column("conversations", "read_ts", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column("conversations", "read_id", "TEXT NOT NULL DEFAULT ''")?;
        self.ensure_column("conversations", "read_seq", "INTEGER NOT NULL DEFAULT 0")?;
        // 兼容老库升级：已读会话（unread_count = 0）回填 read_seq = MAX(rowid)，避免历史消息重新冒红点
        self.conn.execute(
            "UPDATE conversations
             SET read_seq = COALESCE((SELECT MAX(rowid) FROM messages WHERE conversation_id = conversations.id), 0)
             WHERE read_seq = 0 AND unread_count = 0",
            [],
        )?;
        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS message_recipients (
                message_id TEXT NOT NULL,
                pubkey TEXT NOT NULL,
                PRIMARY KEY(message_id, pubkey)
             );
             CREATE INDEX IF NOT EXISTS idx_msg_conv_rowid ON messages(conversation_id);",
        )?;
        self.ensure_column(
            "message_recipients",
            "accepted",
            "INTEGER NOT NULL DEFAULT 0",
        )?;
        self.ensure_column("media_blobs", "pinned", "INTEGER NOT NULL DEFAULT 0")?;
        self.init_media_references()?;
        self.clear_missing_attachment_paths()?;
        Ok(())
    }

    fn ensure_column(&self, table: &str, col: &str, def: &str) -> Result<(), StorageError> {
        let mut exists = false;
        {
            let mut stmt = self.conn.prepare(&format!("PRAGMA table_info({table})"))?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
            for name in rows.flatten() {
                if name == col {
                    exists = true;
                    break;
                }
            }
        }
        if !exists {
            self.conn
                .execute(&format!("ALTER TABLE {table} ADD COLUMN {col} {def}"), [])?;
        }
        Ok(())
    }

    pub fn stats(&self) -> Result<StorageStats, StorageError> {
        let db_bytes = fs::metadata(&self.db_path).map(|m| m.len()).unwrap_or(0);
        let media_bytes = self.media_bytes()?;
        let message_count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM messages", [], |r| r.get(0))?;
        let conversation_count: i64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM conversations", [], |r| r.get(0))?;
        Ok(StorageStats {
            db_bytes,
            media_bytes,
            media_quota_bytes: self.media_quota_bytes,
            message_count,
            conversation_count,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn tmp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("echo_im_test_{tag}_{nanos}"))
    }

    #[test]
    fn delivery_policy_and_reply_dedup_are_independent() {
        use crate::models::{DeliveryOptions, DeliveryPolicy};
        let store = Storage::open_in_memory().unwrap();
        store
            .conn
            .execute(
                "INSERT INTO messages(id, conversation_id, sender_id, sender_name, body,
                transport, encrypted, outgoing, status, created_at, bot_source_id)
             VALUES('legacy', 'chat', 'me', 'Me', '', 'nostr', 1, 1, 'failed', 1, 'old')",
                [],
            )
            .unwrap();
        let old = store.delivery_options("legacy").unwrap();
        assert_eq!(old.policy, DeliveryPolicy::NoEmail);
        assert_eq!(old.unique_reply_to.as_deref(), Some("old"));
        let mut msg = store.message_by_id("legacy").unwrap().unwrap();
        for (id, policy, source) in [
            ("limited", DeliveryPolicy::NoEmail, None),
            ("unique", DeliveryPolicy::Standard, Some("another")),
            ("normal", DeliveryPolicy::Standard, None),
        ] {
            msg.id = id.to_owned();
            let options = DeliveryOptions {
                policy,
                unique_reply_to: source.map(str::to_owned),
            };
            store
                .insert_with_recipients(&msg, &[], &[], &options)
                .unwrap();
            assert_eq!(store.delivery_options(id).unwrap(), options);
        }
        assert_eq!(store.delivery_overrides().unwrap().len(), 3);
        assert!(store.has_unique_reply("another").unwrap());
    }

    #[test]
    fn relay_acceptance_survives_database_reopen_without_changing_legacy_sent() {
        let dir = tmp_dir("relay_status");
        let storage = Storage::open(&dir).unwrap();
        storage
            .conn
            .execute(
                "INSERT INTO messages(id, conversation_id, sender_id, sender_name, body,
                transport, encrypted, outgoing, status, created_at)
             VALUES('new', 'chat', 'self', 'Self', '', 'nostr', 1, 1, 'sending', 1),
                   ('legacy', 'chat', 'self', 'Self', '', 'nostr', 1, 1, 'sent', 2)",
                [],
            )
            .unwrap();
        let message = storage
            .update_message_status(
                "new",
                MessageStatus::RelayAccepted,
                TransportKind::Nostr,
                None,
                None,
            )
            .unwrap()
            .unwrap();
        assert_eq!(message.status, MessageStatus::RelayAccepted);
        drop(storage);
        let storage = Storage::open(&dir).unwrap();
        let messages = storage.list_all_messages().unwrap();
        assert_eq!(messages[0].status, MessageStatus::RelayAccepted);
        assert_eq!(messages[1].status, MessageStatus::Sent);
        drop(storage);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn shared_media_survives_until_the_last_owner_is_removed() {
        let dir = tmp_dir("media_owners");
        let mut storage = Storage::open(&dir).unwrap();
        let bytes = b"shared";
        let sha = sha256_hex(bytes);
        let path = storage.store_media_blob("first.png", bytes, 1).unwrap();
        assert_eq!(
            storage.store_media_blob("second.bin", bytes, 2).unwrap(),
            path
        );
        storage.set_meta("avatar_sha256", &sha).unwrap();
        storage
            .conn
            .execute(
                "INSERT INTO contacts(id, name, updated_at, trust_state, avatar_sha256)
             VALUES('friend', 'Alice', 1, 'mutual', ?1)",
                params![sha],
            )
            .unwrap();
        storage
            .conn
            .execute(
                "INSERT INTO conversations(id, kind, title, avatar_sha256)
             VALUES('grp:test', 'group', 'Test', ?1)",
                params![sha],
            )
            .unwrap();
        storage.set_media_pinned(&sha, false, 3).unwrap();
        storage.clear_media_cache().unwrap();
        assert!(path.exists());
        storage.delete_meta("avatar_sha256").unwrap();
        storage.delete_contact("friend", false).unwrap();
        storage.media_quota_bytes = 1;
        storage.prune_media_to_quota().unwrap();
        let group = storage.get_conversation("grp:test").unwrap().unwrap();
        assert_eq!(group.avatar_path.as_deref(), path.to_str());
        storage
            .insert_message(&Message {
                id: "sent".into(),
                conversation_id: group.id.clone(),
                sender_id: "self".into(),
                sender_name: "Self".into(),
                body: String::new(),
                transport: TransportKind::P2p,
                encrypted: true,
                outgoing: true,
                status: MessageStatus::Sent,
                created_at: 4,
                attachment_name: Some("first.png".into()),
                attachment_path: group.avatar_path,
                attachment_size: bytes.len() as i64,
                error: None,
                fallback_reason: None,
                ..Message::default()
            })
            .unwrap();
        storage
            .conn
            .execute(
                "UPDATE conversations SET left_or_removed = 1 WHERE id = ?1",
                params![group.id],
            )
            .unwrap();
        storage.prune_media_to_quota().unwrap();
        storage.clear_media_cache().unwrap();
        assert!(path.exists());
        storage
            .conn
            .execute("DELETE FROM messages WHERE id = 'sent'", [])
            .unwrap();
        storage.clear_media_cache().unwrap();
        assert!(!path.exists());
        assert_eq!(storage.avatar_path(Some(&sha)), None);
        drop(storage);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn sqlite_pagination_dedup_and_lru_quota() {
        let dir = tmp_dir("storage");
        let mut s = Storage::open(&dir).unwrap();
        let conv = Conversation {
            id: "dm:alice".to_string(),
            kind: ConversationKind::Direct,
            title: "Alice".to_string(),
            peer_pubkey: Some("aa".repeat(32)),
            peer_email: Some("alice@qq.com".to_string()),
            members: vec![],
            last_message: String::new(),
            last_time: 0,
            unread_count: 0,
            preferred_route: RoutePreference::Auto,
            request_state: "accepted".to_string(),
            group_owner: None,
            group_version: 1,
            left_or_removed: false,
            muted: false,
            avatar_sha256: None,
            avatar_path: None,
            pinned: false,
            archived: false,
            unread_mentions: 0,
            group_permissions: crate::models::GroupPermissions::default(),
        };
        s.upsert_conversation(&conv).unwrap();

        for i in 1..=5 {
            let m = Message {
                id: format!("m{i}"),
                conversation_id: conv.id.clone(),
                sender_id: "alice".to_string(),
                sender_name: "Alice".to_string(),
                body: format!("第 {i} 条消息"),
                transport: TransportKind::Nostr,
                encrypted: true,
                outgoing: false,
                status: MessageStatus::Sent,
                created_at: 1700000000 + i,
                attachment_name: None,
                attachment_path: None,
                attachment_size: 0,
                error: None,
                fallback_reason: None,
                ..Message::default()
            };
            assert!(s.insert_message(&m).unwrap());
            // 重复写入幂等去重
            assert!(!s.insert_message(&m).unwrap());
        }

        let page1 = s.list_messages(&conv.id, None, 2).unwrap();
        assert_eq!(page1.len(), 2);
        assert_eq!(page1[0].id, "m4");
        assert_eq!(page1[1].id, "m5");

        let page2 = s
            .list_messages(&conv.id, Some(page1[0].created_at), 2)
            .unwrap();
        assert_eq!(page2.len(), 2);
        assert_eq!(page2[0].id, "m2");
        assert_eq!(page2[1].id, "m3");

        let hits = s.search_messages("第 3 条", None, 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "m3");

        // 多关键词 AND、会话范围过滤、附件文件名大小写无关搜索与上下文定位
        let multi = s.search_messages("第 3", Some(&conv.id), 10).unwrap();
        assert_eq!(multi.len(), 1);
        assert_eq!(multi[0].id, "m3");
        assert!(s
            .search_messages("第 3", Some("dm:other"), 10)
            .unwrap()
            .is_empty());

        let file_msg = Message {
            id: "m_pdf".to_string(),
            conversation_id: conv.id.clone(),
            sender_id: "alice".to_string(),
            sender_name: "Alice".to_string(),
            body: "季度材料".to_string(),
            transport: TransportKind::Nostr,
            encrypted: true,
            outgoing: false,
            status: MessageStatus::Sent,
            created_at: 1700000006,
            attachment_name: Some("Report_Q4.PDF".to_string()),
            attachment_path: None,
            attachment_size: 128,
            error: None,
            fallback_reason: None,
            ..Message::default()
        };
        assert!(s.insert_message(&file_msg).unwrap());
        let file_hits = s.search_messages("季度 pdf", Some(&conv.id), 10).unwrap();
        assert_eq!(file_hits.len(), 1);
        assert_eq!(file_hits[0].id, "m_pdf");

        let around = s.list_messages_around(&conv.id, "m3", 10).unwrap();
        assert!(around.iter().any(|m| m.id == "m3"));
        assert_eq!(around.first().unwrap().id, "m1");
        assert_eq!(around.last().unwrap().id, "m_pdf");

        // 媒体 LRU 淘汰测试
        s.media_quota_bytes = 100;
        let p1 = s.store_media_blob("a.bin", &vec![1u8; 60], 100).unwrap();
        let p2 = s.store_media_blob("b.bin", &vec![2u8; 60], 200).unwrap();
        assert!(!p1.exists());
        assert!(p2.exists());

        // 跨通道（P2P -> Nostr -> Email）同消息 ID 严格去重 + fallback_reason 持久化测试
        let p2p_msg = Message {
            id: "msg:unified-001".to_string(),
            conversation_id: conv.id.clone(),
            sender_id: "alice".to_string(),
            sender_name: "Alice".to_string(),
            body: "统一去重消息".to_string(),
            transport: TransportKind::P2p,
            encrypted: true,
            outgoing: false,
            status: MessageStatus::Sent,
            created_at: 1700000100,
            attachment_name: None,
            attachment_path: None,
            attachment_size: 0,
            error: None,
            fallback_reason: Some("P2P 降级测试".to_string()),
            ..Message::default()
        };
        assert!(s.insert_message(&p2p_msg).unwrap());
        let dup_email = Message {
            transport: TransportKind::Email,
            ..p2p_msg.clone()
        };
        assert!(!s.insert_message(&dup_email).unwrap());
        let latest = s.list_messages(&conv.id, None, 1).unwrap();
        assert_eq!(latest[0].transport, TransportKind::P2p);
        assert_eq!(latest[0].fallback_reason.as_deref(), Some("P2P 降级测试"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn same_second_cursor_pagination_and_conditional_read() {
        let dir = tmp_dir("same_second_page");
        let s = Storage::open(&dir).unwrap();
        let cid = "dm:alice".to_string();
        s.upsert_conversation(&Conversation {
            id: cid.clone(),
            kind: ConversationKind::Direct,
            title: "Alice".to_string(),
            peer_pubkey: Some("aa".repeat(32)),
            peer_email: None,
            members: vec![],
            last_message: String::new(),
            last_time: 0,
            unread_count: 0,
            preferred_route: RoutePreference::Auto,
            request_state: "accepted".to_string(),
            group_owner: None,
            group_version: 1,
            left_or_removed: false,
            muted: false,
            avatar_sha256: None,
            avatar_path: None,
            pinned: false,
            archived: false,
            unread_mentions: 0,
            group_permissions: crate::models::GroupPermissions::default(),
        })
        .unwrap();
        for i in 0..121 {
            let msg = Message {
                id: format!("m{i:03}"),
                conversation_id: cid.clone(),
                sender_id: "alice".to_string(),
                sender_name: "Alice".to_string(),
                body: format!("body {i}"),
                transport: TransportKind::Nostr,
                encrypted: true,
                outgoing: false,
                status: MessageStatus::Sent,
                created_at: 100,
                attachment_name: None,
                attachment_path: None,
                attachment_size: 0,
                error: None,
                fallback_reason: None,
                ..Message::default()
            };
            assert!(s.insert_message(&msg).unwrap());
        }
        let mut seen = Vec::new();
        let mut cursor: Option<Message> = None;
        loop {
            let page = s
                .list_messages_page(
                    &cid,
                    cursor.as_ref().map(|m| m.created_at),
                    cursor.as_ref().map(|m| m.id.as_str()),
                    37,
                )
                .unwrap();
            if page.is_empty() {
                break;
            }
            cursor = page.first().cloned();
            seen.extend(page.into_iter().map(|m| m.id));
        }
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len(), 121);

        let c1 = s
            .mark_conversation_read_through(&cid, Some(100), Some("m050"))
            .unwrap()
            .unwrap();
        assert_eq!(c1.unread_count, 70);
        s.mark_conversation_read_through(&cid, None, None).unwrap();
        assert_eq!(s.get_conversation(&cid).unwrap().unwrap().unread_count, 0);
        let late = Message {
            id: "m000-late".to_string(),
            conversation_id: cid.clone(),
            sender_id: "alice".to_string(),
            sender_name: "Alice".to_string(),
            body: "delayed".to_string(),
            transport: TransportKind::Nostr,
            encrypted: true,
            outgoing: false,
            status: MessageStatus::Sent,
            created_at: 50,
            attachment_name: None,
            attachment_path: None,
            attachment_size: 0,
            error: None,
            fallback_reason: None,
            ..Message::default()
        };
        assert!(s.insert_message(&late).unwrap());
        assert_eq!(s.get_conversation(&cid).unwrap().unwrap().unread_count, 1);
        s.mark_conversation_read_through(&cid, Some(100), Some("m060"))
            .unwrap();
        assert_eq!(s.get_conversation(&cid).unwrap().unwrap().unread_count, 1);
        s.mark_rendered_messages_read(&cid, &["missing".into(), "m120".into()])
            .unwrap();
        assert_eq!(s.get_conversation(&cid).unwrap().unwrap().unread_count, 1);
        s.mark_rendered_messages_read(&cid, &[late.id, "m120".into()])
            .unwrap();
        assert_eq!(s.get_conversation(&cid).unwrap().unwrap().unread_count, 0);
        let mut earlier = s.message_by_id("m120").unwrap().unwrap();
        earlier.id = "m119-late".to_owned();
        earlier.body = "earlier".to_owned();
        assert!(s.insert_message(&earlier).unwrap());
        let chat = s.get_conversation(&cid).unwrap().unwrap();
        assert_eq!(chat.last_message, "body 120");
        assert_eq!(chat.unread_count, 1);
        drop(s);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn manifest_attachment_completion_and_corrupt_blob_repair() {
        let dir = tmp_dir("manifest_complete");
        let s = Storage::open(&dir).unwrap();
        let cid = "dm:bob".to_string();
        let sender = "bb".repeat(32);
        s.upsert_conversation(&Conversation {
            id: cid.clone(),
            kind: ConversationKind::Direct,
            title: "Bob".to_string(),
            peer_pubkey: Some(sender.clone()),
            peer_email: Some("{{EMAIL_qfspbwpb}}".to_string()),
            members: vec![],
            last_message: String::new(),
            last_time: 0,
            unread_count: 0,
            preferred_route: RoutePreference::Auto,
            request_state: "accepted".to_string(),
            group_owner: None,
            group_version: 1,
            left_or_removed: false,
            muted: false,
            avatar_sha256: None,
            avatar_path: None,
            pinned: false,
            archived: false,
            unread_mentions: 0,
            group_permissions: crate::models::GroupPermissions::default(),
        })
        .unwrap();
        let bytes = b"verified attachment bytes".to_vec();
        let sha = sha256_hex(&bytes);
        s.record_attachment_manifest("msg:one", &cid, &sender, &sha, bytes.len() as u64)
            .unwrap();
        let placeholder = Message {
            id: "msg:one".to_string(),
            conversation_id: cid.clone(),
            sender_id: sender.clone(),
            sender_name: "Bob".to_string(),
            body: "manifest".to_string(),
            transport: TransportKind::Nostr,
            encrypted: true,
            outgoing: false,
            status: MessageStatus::Sent,
            created_at: 10,
            attachment_name: Some("a.bin".to_string()),
            attachment_path: None,
            attachment_size: bytes.len() as i64,
            error: None,
            fallback_reason: None,
            ..Message::default()
        };
        assert!(s.insert_message(&placeholder).unwrap());
        let saved = s.store_media_blob("a.bin", &bytes, 11).unwrap();
        assert!(s.complete_from_manifest("msg:one").unwrap().is_some());
        assert_eq!(
            s.message_by_id("msg:one")
                .unwrap()
                .unwrap()
                .attachment_path
                .as_deref(),
            Some(saved.to_string_lossy().as_ref())
        );
        assert!(s.get_conversation(&cid).unwrap().unwrap().unread_count == 1);
        assert!(s.complete_from_manifest("msg:one").unwrap().is_none());

        let name = saved.file_name().unwrap().to_string_lossy();
        for old in [format!("old/{name}"), format!(r"old\{name}")] {
            s.conn
                .execute(
                    "UPDATE messages SET attachment_path = ?1 WHERE id = 'msg:one'",
                    params![old],
                )
                .unwrap();
            s.rewrite_attachment_paths_to_media_dir().unwrap();
            s.clear_missing_attachment_paths().unwrap();
            let msg = s.message_by_id("msg:one").unwrap().unwrap();
            assert_eq!(msg.attachment_path.as_deref(), saved.to_str());
        }

        fs::write(&saved, b"corrupted").unwrap();
        assert!(s.find_media_by_sha256(&sha).unwrap().is_none());
        assert!(s
            .message_by_id("msg:one")
            .unwrap()
            .unwrap()
            .attachment_path
            .is_none());
        let repaired = s.store_media_blob("a.bin", &bytes, 12).unwrap();
        assert_eq!(fs::read(&repaired).unwrap(), bytes);
        assert!(s.complete_from_manifest("msg:one").unwrap().is_some());
        s.clear_media_cache().unwrap();
        assert!(!repaired.exists());
        s.schedule_media_ref("msg:one", 13).unwrap();
        let queued = s.pending_media_fetches("me", 14).unwrap();
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].2, sha);
        s.conn
            .execute("UPDATE messages SET recalled=1 WHERE id='msg:one'", [])
            .unwrap();
        assert!(s.pending_media_fetches("me", 15).unwrap().is_empty());
        s.store_media_blob("a.bin", &bytes, 16).unwrap();
        assert!(s.complete_from_manifest("msg:one").unwrap().is_none());
        drop(s);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn email_first_manifest_late_completes_once_and_rejects_conflict() {
        let dir = tmp_dir("email_first_manifest_late");
        let s = Storage::open(&dir).unwrap();
        let cid = "dm:bob".to_string();
        let sender = "cc".repeat(32);
        s.upsert_conversation(&Conversation {
            id: cid.clone(),
            kind: ConversationKind::Direct,
            title: "Bob".to_string(),
            peer_pubkey: Some(sender.clone()),
            peer_email: Some("{{EMAIL_qfspbwpb}}".to_string()),
            members: vec![],
            last_message: String::new(),
            last_time: 0,
            unread_count: 0,
            preferred_route: RoutePreference::Auto,
            request_state: "accepted".to_string(),
            group_owner: None,
            group_version: 1,
            left_or_removed: false,
            muted: false,
            avatar_sha256: None,
            avatar_path: None,
            pinned: false,
            archived: false,
            unread_mentions: 0,
            group_permissions: crate::models::GroupPermissions::default(),
        })
        .unwrap();
        let payload = b"late manifest payload".to_vec();
        let sha = sha256_hex(&payload);
        let saved = s.store_media_blob("doc.pdf", &payload, 10).unwrap();
        // 邮件先到（正文非占位清单文案），初始 attachment_path 暂缺。
        s.insert_message(&Message {
            id: "msg:email-first".to_string(),
            conversation_id: cid.clone(),
            sender_id: "{{EMAIL_qfspbwpb}}".to_string(),
            sender_name: "Bob".to_string(),
            body: "real body".to_string(),
            transport: TransportKind::Email,
            encrypted: true,
            outgoing: false,
            status: MessageStatus::Sent,
            created_at: 10,
            attachment_name: Some("doc.pdf".to_string()),
            attachment_path: None,
            attachment_size: payload.len() as i64,
            error: None,
            fallback_reason: None,
            ..Message::default()
        })
        .unwrap();
        assert_eq!(s.get_conversation(&cid).unwrap().unwrap().unread_count, 1);
        let other_sha = sha256_hex(b"other content");
        let accepted = s
            .record_attachment_manifest("msg:email-first", &cid, &sender, &other_sha, 13)
            .unwrap();
        assert!(accepted);
        // 错误哈希不匹配已落盘文件，不会补全到消息上。
        assert!(s
            .message_by_id("msg:email-first")
            .unwrap()
            .unwrap()
            .attachment_path
            .is_none());

        // 冲突清单（同 ID 不同哈希/大小）被拒绝，原记录不变。
        let conflict_accepted = s
            .record_attachment_manifest(
                "msg:email-first",
                &cid,
                &sender,
                &sha,
                payload.len() as u64,
            )
            .unwrap();
        assert!(!conflict_accepted);

        // 清理冲突 manifest 后按正确哈希记录，邮件先到的行立即补全且未读仍为 1。
        s.conn
            .execute(
                "DELETE FROM attachment_manifests WHERE message_id = ?1",
                params!["msg:email-first"],
            )
            .unwrap();
        let ok = s
            .record_attachment_manifest(
                "msg:email-first",
                &cid,
                &sender,
                &sha,
                payload.len() as u64,
            )
            .unwrap();
        assert!(ok);
        let completed = s
            .complete_from_manifest("msg:email-first")
            .unwrap()
            .expect("existing email file should complete");
        assert_eq!(completed.attachment_path.as_deref(), saved.to_str());
        assert_eq!(completed.body, "real body");
        assert_eq!(s.get_conversation(&cid).unwrap().unwrap().unread_count, 1);
        assert_eq!(s.list_messages(&cid, None, 10).unwrap().len(), 1);

        // 跨会话同 ID 清单直接拒绝。
        let cross = s
            .record_attachment_manifest(
                "msg:email-first",
                "dm:other",
                &sender,
                &sha,
                payload.len() as u64,
            )
            .unwrap();
        assert!(!cross);
        drop(s);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn same_size_large_blob_is_repaired_before_reuse() {
        let dir = tmp_dir("large_blob");
        let s = Storage::open(&dir).unwrap();
        let original = vec![3u8; 96 * 1024];
        let path = s.store_media_blob("a.bin", &original, 10).unwrap();
        fs::write(&path, vec![4u8; original.len()]).unwrap();
        let repaired = s.store_media_blob("a.bin", &original, 11).unwrap();
        assert_eq!(fs::read(repaired).unwrap(), original);
        drop(s);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn outbox_claim_retry_and_stale_recovery() {
        let dir = tmp_dir("outbox_tasks");
        let s = Storage::open(&dir).unwrap();
        let msg = Message {
            id: "msg:outbox1".to_string(),
            conversation_id: "dm:alice".to_string(),
            sender_id: "me".to_string(),
            sender_name: "我".to_string(),
            body: "retry me".to_string(),
            transport: TransportKind::Nostr,
            encrypted: true,
            outgoing: true,
            status: MessageStatus::Failed,
            created_at: 10,
            attachment_name: None,
            attachment_path: None,
            attachment_size: 0,
            error: Some("部分接收者的中继投递未确认：中继拒收 — blocked: spam".to_string()),
            fallback_reason: None,
            ..Message::default()
        };
        s.conn
            .execute(
                "INSERT INTO messages(
                    id, conversation_id, sender_id, sender_name, body,
                    transport, encrypted, outgoing, status, created_at, attachment_size
                 ) VALUES(?1,?2,?3,?4,?5,'nostr',1,1,'failed',10,0)",
                params![
                    msg.id,
                    msg.conversation_id,
                    msg.sender_id,
                    msg.sender_name,
                    msg.body
                ],
            )
            .unwrap();
        s.enqueue_outbox_task(&msg.id, 100).unwrap();
        let claimed = s.claim_due_outbox(100, 4).unwrap();
        assert_eq!(claimed.len(), 1);
        assert!(s.claim_due_outbox(100, 4).unwrap().is_empty());
        s.reset_stale_outbox(159).unwrap();
        assert!(s.claim_due_outbox(159, 4).unwrap().is_empty());
        s.reset_stale_outbox(160).unwrap();
        assert!(s.claim_due_outbox(160, 4).unwrap().is_empty());
        s.reset_stale_outbox(161).unwrap();
        let recovered = s.claim_due_outbox(161, 4).unwrap();
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].message_id, msg.id);
        assert_eq!(recovered[0].attempts, 1);
        assert!(s.claim_due_outbox(161, 4).unwrap().is_empty());
        s.reset_stale_outbox(200).unwrap();
        assert!(s.claim_due_outbox(200, 4).unwrap().is_empty());
        s.reset_stale_outbox(500).unwrap();
        let again = s.claim_due_outbox(500, 4).unwrap();
        assert_eq!(again.len(), 1);
        s.finish_outbox_task(&msg.id, None, None).unwrap();
        assert!(s.claim_due_outbox(999, 4).unwrap().is_empty());
        for (size, should_retry) in [(131_073, false), (131_072, true)] {
            s.conn
                .execute(
                    "UPDATE messages SET attachment_name='a.webp', attachment_path='a.webp',
                 attachment_size=?2 WHERE id=?1",
                    params![msg.id, size],
                )
                .unwrap();
            s.update_message_status(
                &msg.id,
                MessageStatus::Failed,
                TransportKind::Nostr,
                Some("offline"),
                None,
            )
            .unwrap();
            let due = s
                .claim_due_outbox(crate::nostr::now_unix_secs() + 100, 4)
                .unwrap();
            assert_eq!(!due.is_empty(), should_retry);
        }
        s.finish_outbox_task(&msg.id, None, None).unwrap();
        let group = Message {
            id: "msg:group".into(),
            conversation_id: "grp:mixed".into(),
            status: MessageStatus::Sending,
            ..msg
        };
        let peers = vec!["peer".to_owned(), "second".to_owned()];
        let mail = vec!["other@example.org".to_owned()];
        assert!(s.insert_group_message(&group, &peers, &mail).unwrap());
        assert!(!s
            .insert_group_message(&group, &["new".into()], &[])
            .unwrap());
        assert_eq!(s.pending_recipients(&group.id).unwrap().len(), 3);
        s.accept_recipient(&group.id, "peer").unwrap();
        s.accept_recipient(&group.id, "peer").unwrap();
        let pending = s.pending_recipients(&group.id).unwrap();
        assert_eq!(pending.len(), 2);
        assert!(pending.contains(&peers[1]));
        assert!(pending.contains(&mail[0]));
        s.accept_recipient(&group.id, "second").unwrap();
        assert_eq!(s.pending_recipients(&group.id).unwrap(), mail);
        s.update_message_status(
            &group.id,
            MessageStatus::Failed,
            TransportKind::P2p,
            Some("smtp failed"),
            None,
        )
        .unwrap();
        assert!(s.claim_due_outbox(i64::MAX, 4).unwrap().is_empty());
        s.accept_recipient(&group.id, &mail[0]).unwrap();
        assert!(s.pending_recipients(&group.id).unwrap().is_empty());
        drop(s);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn outgoing_attachment_survives_cache_eviction_but_incoming_does_not() {
        let dir = tmp_dir("evict_pins");
        let mut s = Storage::open(&dir).unwrap();
        let cid = "dm:alice".to_string();
        let out_bytes = vec![7u8; 4096];
        let in_bytes = vec![8u8; 4096];
        let out_path = s.store_media_blob("keep.pdf", &out_bytes, 10).unwrap();
        let in_path = s.store_media_blob("drop.pdf", &in_bytes, 11).unwrap();
        for (id, outgoing, path) in [
            ("sent_keep", true, &out_path),
            ("recv_drop", false, &in_path),
        ] {
            s.insert_message(&Message {
                id: id.to_string(),
                conversation_id: cid.clone(),
                sender_id: "me".to_string(),
                sender_name: "me".to_string(),
                body: String::new(),
                transport: TransportKind::P2p,
                encrypted: true,
                outgoing,
                status: MessageStatus::Sent,
                created_at: 10,
                attachment_name: Some("a.pdf".to_string()),
                attachment_path: Some(path.to_string_lossy().to_string()),
                attachment_size: 4096,
                error: None,
                fallback_reason: None,
                ..Message::default()
            })
            .unwrap();
        }
        s.set_media_quota_bytes(16 * 1024 * 1024).unwrap();
        s.clear_media_cache().unwrap();
        assert!(out_path.exists());
        assert!(!in_path.exists());
        assert_eq!(
            s.message_by_id("recv_drop")
                .unwrap()
                .unwrap()
                .attachment_path,
            None
        );
        drop(s);
        let _ = fs::remove_dir_all(&dir);
    }
}
