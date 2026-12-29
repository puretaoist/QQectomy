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

mod contacts;
mod conversations;
mod email_threads;
mod kv_relays;
mod media;
mod messages;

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
}

pub struct Storage {
    conn: Connection,
    db_path: PathBuf,
    media_dir: PathBuf,
    media_quota_bytes: u64,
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
        };
        store.migrate()?;
        if let Some(q) = store.get_meta("media_quota_bytes")? {
            if let Ok(v) = q.parse::<u64>() {
                store.media_quota_bytes = v.max(16 * 1024 * 1024);
            }
        }
        Ok(store)
    }

    fn migrate(&self) -> Result<(), StorageError> {
        self.conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS kv_meta (
                k TEXT PRIMARY KEY,
                v TEXT NOT NULL
            );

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
            ",
        )?;
        // 兼容老数据库：安全补充缺失列（messages / contacts / conversations）
        self.ensure_column("messages", "fallback_reason", "TEXT")?;
        self.ensure_column("contacts", "local_alias", "TEXT NOT NULL DEFAULT ''")?;
        self.ensure_column("contacts", "public_name", "TEXT NOT NULL DEFAULT ''")?;
        self.ensure_column("contacts", "email_verified", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column("contacts", "trust_state", "TEXT NOT NULL DEFAULT 'local'")?;
        self.ensure_column("contacts", "favorite", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column("contacts", "muted", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column("contacts", "profile_version", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column("contacts", "avatar_sha256", "TEXT")?;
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
        self.ensure_column(
            "media_blobs",
            "pinned",
            "INTEGER NOT NULL DEFAULT 0",
        )?;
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
        let message_count: i64 =
            self.conn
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
        ).unwrap();
        let message = storage.update_message_status(
            "new", MessageStatus::RelayAccepted, TransportKind::Nostr, None, None,
        ).unwrap().unwrap();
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
        assert_eq!(storage.store_media_blob("second.bin", bytes, 2).unwrap(), path);
        storage.set_meta("avatar_sha256", &sha).unwrap();
        storage.conn.execute(
            "INSERT INTO contacts(id, name, updated_at, trust_state, avatar_sha256)
             VALUES('friend', 'Alice', 1, 'mutual', ?1)",
            params![sha],
        ).unwrap();
        storage.conn.execute(
            "INSERT INTO conversations(id, kind, title, avatar_sha256)
             VALUES('grp:test', 'group', 'Test', ?1)",
            params![sha],
        ).unwrap();
        storage.set_media_pinned(&sha, false, 3).unwrap();
        storage.clear_media_cache().unwrap();
        assert!(path.exists());
        storage.delete_meta("avatar_sha256").unwrap();
        storage.delete_contact("friend", false).unwrap();
        storage.media_quota_bytes = 1;
        storage.prune_media_to_quota().unwrap();
        let group = storage.get_conversation("grp:test").unwrap().unwrap();
        assert_eq!(group.avatar_path.as_deref(), path.to_str());
        storage.insert_message(&Message {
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
        }).unwrap();
        storage.conn.execute(
            "UPDATE conversations SET left_or_removed = 1 WHERE id = ?1",
            params![group.id],
        ).unwrap();
        storage.prune_media_to_quota().unwrap();
        storage.clear_media_cache().unwrap();
        assert!(path.exists());
        storage.conn.execute("DELETE FROM messages WHERE id = 'sent'", []).unwrap();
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
            };
            assert!(s.insert_message(&m).unwrap());
            // 重复写入幂等去重
            assert!(!s.insert_message(&m).unwrap());
        }

        let page1 = s.list_messages(&conv.id, None, 2).unwrap();
        assert_eq!(page1.len(), 2);
        assert_eq!(page1[0].id, "m4");
        assert_eq!(page1[1].id, "m5");

        let page2 = s.list_messages(&conv.id, Some(page1[0].created_at), 2).unwrap();
        assert_eq!(page2.len(), 2);
        assert_eq!(page2[0].id, "m2");
        assert_eq!(page2[1].id, "m3");

        let hits = s.search_messages("第 3 条", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "m3");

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
}
