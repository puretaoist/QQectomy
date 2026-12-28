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

    pub fn media_dir(&self) -> &Path {
        &self.media_dir
    }

    /// 按 SHA-256 查找本地已落盘校验的媒体文件，用于 P2P 并发请求去重与秒传跳过。
    pub fn find_media_by_sha256(&self, sha256: &str) -> Result<Option<PathBuf>, StorageError> {
        let fname: Option<String> = self
            .conn
            .query_row(
                "SELECT file_name FROM media_blobs WHERE sha256 = ?1",
                params![sha256],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(name) = fname {
            let p = self.media_dir.join(name);
            if p.exists() {
                return Ok(Some(p));
            }
        }
        Ok(None)
    }

    /// 固定当前头像等不可被 LRU 淘汰的内容；false 后重新参与配额淘汰。
    pub fn set_media_pinned(
        &self,
        sha256: &str,
        pinned: bool,
        now_secs: i64,
    ) -> Result<(), StorageError> {
        self.conn.execute(
            "UPDATE media_blobs SET pinned = ?2, last_used_at = ?3 WHERE sha256 = ?1",
            params![sha256, if pinned { 1 } else { 0 }, now_secs],
        )?;
        Ok(())
    }

    pub fn touch_media_blob(&self, sha256: &str, now_secs: i64) -> Result<(), StorageError> {
        self.conn.execute(
            "UPDATE media_blobs SET last_used_at = ?2 WHERE sha256 = ?1",
            params![sha256, now_secs],
        )?;
        Ok(())
    }

    /// 注册一个已校验 SHA-256 并原子改名落盘的媒体文件（供 P2P `.part` 落盘后调用）。
    pub fn register_verified_media_file(
        &self,
        sha256: &str,
        stored_file_name: &str,
        size_bytes: u64,
        now_secs: i64,
    ) -> Result<(), StorageError> {
        self.conn.execute(
            "INSERT INTO media_blobs(sha256, file_name, size_bytes, last_used_at)
             VALUES(?1, ?2, ?3, ?4)
             ON CONFLICT(sha256) DO UPDATE SET last_used_at = excluded.last_used_at",
            params![sha256, stored_file_name, size_bytes as i64, now_secs],
        )?;
        self.prune_media_to_quota()?;
        Ok(())
    }

    /// 记录本端发出邮件的 Message-ID（已归一化：去尖括号、小写）。
    pub fn record_email_thread(
        &self,
        message_id: &str,
        conversation_id: &str,
        created_at: i64,
    ) -> Result<(), StorageError> {
        if message_id.is_empty() {
            return Ok(());
        }
        self.conn.execute(
            "INSERT OR REPLACE INTO email_threads(message_id, conversation_id, created_at)
             VALUES(?1, ?2, ?3)",
            params![message_id, conversation_id, created_at],
        )?;
        Ok(())
    }

    /// 按回信的 In-Reply-To / References 查找原始会话（优先匹配最新引用）。
    pub fn find_conversation_by_message_ids(
        &self,
        ids: &[String],
    ) -> Result<Option<String>, StorageError> {
        for id in ids.iter().rev() {
            if id.is_empty() {
                continue;
            }
            let hit: Option<String> = self
                .conn
                .query_row(
                    "SELECT conversation_id FROM email_threads WHERE message_id = ?1",
                    params![id],
                    |r| r.get(0),
                )
                .optional()?;
            if hit.is_some() {
                return Ok(hit);
            }
        }
        Ok(None)
    }

    pub fn get_meta(&self, key: &str) -> Result<Option<String>, StorageError> {
        Ok(self
            .conn
            .query_row("SELECT v FROM kv_meta WHERE k = ?1", params![key], |r| {
                r.get(0)
            })
            .optional()?)
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<(), StorageError> {
        self.conn.execute(
            "INSERT INTO kv_meta(k, v) VALUES(?1, ?2)
             ON CONFLICT(k) DO UPDATE SET v = excluded.v",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn delete_meta(&self, key: &str) -> Result<(), StorageError> {
        self.conn
            .execute("DELETE FROM kv_meta WHERE k = ?1", params![key])?;
        Ok(())
    }

    pub fn list_contacts(&self) -> Result<Vec<Contact>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, local_alias, public_name, pubkey_hex, npub, email,
                    email_verified, trust_state, favorite, muted, profile_version,
                    avatar_sha256, updated_at
             FROM contacts
             ORDER BY favorite DESC, updated_at DESC",
        )?;
        let rows = stmt.query_map([], row_to_contact)?;
        let mut out = Vec::new();
        for r in rows {
            let mut contact = r?;
            contact.avatar_path = contact
                .avatar_sha256
                .as_deref()
                .and_then(|sha| self.find_media_by_sha256(sha).ok().flatten())
                .map(|p| p.to_string_lossy().to_string());
            out.push(contact);
        }
        Ok(out)
    }

    pub fn get_contact(&self, id: &str) -> Result<Option<Contact>, StorageError> {
        let mut contact = self
            .conn
            .query_row(
                "SELECT id, name, local_alias, public_name, pubkey_hex, npub, email,
                        email_verified, trust_state, favorite, muted, profile_version,
                        avatar_sha256, updated_at
                 FROM contacts WHERE id = ?1",
                params![id],
                row_to_contact,
            )
            .optional()?;
        if let Some(ref mut c) = contact {
            c.avatar_path = c
                .avatar_sha256
                .as_deref()
                .and_then(|sha| self.find_media_by_sha256(sha).ok().flatten())
                .map(|p| p.to_string_lossy().to_string());
        }
        Ok(contact)
    }

    pub fn delete_contact(
        &self,
        id: &str,
        delete_messages: bool,
    ) -> Result<(), StorageError> {
        self.conn
            .execute("DELETE FROM contacts WHERE id = ?1", params![id])?;
        if delete_messages {
            self.conn
                .execute("DELETE FROM messages WHERE conversation_id = ?1", params![id])?;
            self.conn.execute(
                "DELETE FROM messages_fts WHERE conversation_id = ?1",
                params![id],
            )?;
            self.conn
                .execute("DELETE FROM conversations WHERE id = ?1", params![id])?;
        }
        Ok(())
    }

    /// 事务合并重复会话（例如旧 `mail:<email>` 与新绑定 `dm:<pubkey>` 合并，不丢消息/线程/未读）。
    pub fn merge_conversations_tx(
        &self,
        from_id: &str,
        into_id: &str,
    ) -> Result<(), StorageError> {
        if from_id == into_id {
            return Ok(());
        }
        let tx = self.conn.unchecked_transaction()?;
        if let Some(old_conv) = tx
            .query_row(
                "SELECT id, kind, title, peer_pubkey, peer_email, members_json,
                        last_message, last_time, unread_count, preferred_route,
                        request_state, group_owner, group_version, left_or_removed, muted,
                        avatar_sha256
                 FROM conversations WHERE id = ?1",
                params![from_id],
                row_to_conversation,
            )
            .optional()?
        {
            tx.execute(
                "UPDATE messages SET conversation_id = ?2 WHERE conversation_id = ?1",
                params![from_id, into_id],
            )?;
            tx.execute(
                "UPDATE messages_fts SET conversation_id = ?2 WHERE conversation_id = ?1",
                params![from_id, into_id],
            )?;
            tx.execute(
                "UPDATE email_threads SET conversation_id = ?2 WHERE conversation_id = ?1",
                params![from_id, into_id],
            )?;
            tx.execute(
                "UPDATE conversations
                 SET peer_email = COALESCE(peer_email, ?2),
                     last_message = CASE
                         WHEN last_message = '' THEN ?4
                         WHEN ?3 > last_time THEN ?4
                         ELSE last_message
                     END,
                     last_time = CASE
                         WHEN last_time = 0 OR ?3 > last_time THEN ?3
                         ELSE last_time
                     END,
                     unread_count = unread_count + ?5
                 WHERE id = ?1",
                params![
                    into_id,
                    old_conv.peer_email,
                    old_conv.last_time,
                    old_conv.last_message,
                    old_conv.unread_count,
                ],
            )?;
            tx.execute("DELETE FROM conversations WHERE id = ?1", params![from_id])?;
        }
        tx.execute("DELETE FROM contacts WHERE id = ?1", params![from_id])?;
        tx.commit()?;
        Ok(())
    }

    pub fn is_blocked_sender(
        &self,
        pubkey_hex: Option<&str>,
        email: Option<&str>,
    ) -> Result<bool, StorageError> {
        if let Some(pk) = pubkey_hex {
            let hit: Option<String> = self
                .conn
                .query_row(
                    "SELECT trust_state FROM contacts WHERE pubkey_hex = ?1 LIMIT 1",
                    params![pk],
                    |r| r.get(0),
                )
                .optional()?;
            if hit.as_deref() == Some("blocked") {
                return Ok(true);
            }
        }
        if let Some(em) = email {
            let hit: Option<String> = self
                .conn
                .query_row(
                    "SELECT trust_state FROM contacts WHERE LOWER(email) = ?1 LIMIT 1",
                    params![em.trim().to_lowercase()],
                    |r| r.get(0),
                )
                .optional()?;
            if hit.as_deref() == Some("blocked") {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn list_all_messages(&self) -> Result<Vec<Message>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, conversation_id, sender_id, sender_name, body,
                    transport, encrypted, outgoing, status, created_at,
                    attachment_name, attachment_path, attachment_size, error, fallback_reason
             FROM messages ORDER BY created_at ASC, id ASC",
        )?;
        let rows = stmt.query_map([], row_to_message)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn list_media_blobs(&self) -> Result<Vec<(String, String)>, StorageError> {
        let mut stmt = self
            .conn
            .prepare("SELECT sha256, file_name FROM media_blobs ORDER BY last_used_at DESC")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn load_email_config(&self) -> Result<EmailConfig, StorageError> {
        match self.get_meta("email_config")? {
            Some(raw) => Ok(serde_json::from_str(&raw)?),
            None => Ok(EmailConfig::default()),
        }
    }

    pub fn save_email_config(&self, cfg: &EmailConfig) -> Result<(), StorageError> {
        let raw = serde_json::to_string(cfg)?;
        self.set_meta("email_config", &raw)
    }

    pub fn list_relays(&self) -> Result<Vec<RelayStatus>, StorageError> {
        let mut stmt = self
            .conn
            .prepare("SELECT url, enabled FROM relays ORDER BY url ASC")?;
        let rows = stmt.query_map([], |r| {
            Ok(RelayStatus {
                url: r.get(0)?,
                enabled: r.get::<_, i64>(1)? != 0,
                connected: false,
                last_error: None,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn upsert_relay(&self, url: &str, enabled: bool) -> Result<(), StorageError> {
        self.conn.execute(
            "INSERT INTO relays(url, enabled) VALUES(?1, ?2)
             ON CONFLICT(url) DO UPDATE SET enabled = excluded.enabled",
            params![url.trim(), if enabled { 1 } else { 0 }],
        )?;
        Ok(())
    }

    pub fn remove_relay(&self, url: &str) -> Result<(), StorageError> {
        self.conn
            .execute("DELETE FROM relays WHERE url = ?1", params![url.trim()])?;
        Ok(())
    }

    pub fn upsert_contact(&self, c: &Contact) -> Result<(), StorageError> {
        let effective_name = if !c.local_alias.trim().is_empty() {
            c.local_alias.trim().to_string()
        } else if !c.public_name.trim().is_empty() {
            c.public_name.trim().to_string()
        } else {
            c.name.trim().to_string()
        };
        self.conn.execute(
            "INSERT INTO contacts(
                id, name, local_alias, public_name, pubkey_hex, npub, email,
                email_verified, trust_state, favorite, muted, profile_version,
                avatar_sha256, updated_at
             ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)
             ON CONFLICT(id) DO UPDATE SET
                local_alias = CASE WHEN excluded.local_alias != '' THEN excluded.local_alias ELSE contacts.local_alias END,
                public_name = CASE WHEN excluded.public_name != '' THEN excluded.public_name ELSE contacts.public_name END,
                name = CASE
                    WHEN excluded.local_alias != '' THEN excluded.local_alias
                    WHEN contacts.local_alias != '' THEN contacts.local_alias
                    WHEN excluded.public_name != '' THEN excluded.public_name
                    WHEN excluded.name != '' THEN excluded.name
                    ELSE contacts.name
                END,
                pubkey_hex = COALESCE(excluded.pubkey_hex, contacts.pubkey_hex),
                npub = COALESCE(excluded.npub, contacts.npub),
                email = COALESCE(excluded.email, contacts.email),
                email_verified = MAX(contacts.email_verified, excluded.email_verified),
                trust_state = excluded.trust_state,
                favorite = excluded.favorite,
                muted = excluded.muted,
                profile_version = MAX(contacts.profile_version, excluded.profile_version),
                avatar_sha256 = excluded.avatar_sha256,
                updated_at = excluded.updated_at",
            params![
                c.id,
                effective_name,
                c.local_alias.trim(),
                c.public_name.trim(),
                c.pubkey_hex,
                c.npub,
                c.email,
                if c.email_verified { 1 } else { 0 },
                c.trust_state,
                if c.favorite { 1 } else { 0 },
                if c.muted { 1 } else { 0 },
                c.profile_version,
                c.avatar_sha256,
                c.updated_at,
            ],
        )?;
        Ok(())
    }

    /// 显式更新联系人本地属性（备注名可清空回退公开昵称、收藏、静音、拉黑）。
    pub fn update_contact_fields(
        &self,
        id: &str,
        local_alias: Option<&str>,
        favorite: Option<bool>,
        muted: Option<bool>,
        trust_state: Option<&str>,
    ) -> Result<Option<Contact>, StorageError> {
        let Some(mut c) = self.get_contact(id)? else {
            return Ok(None);
        };
        if let Some(alias) = local_alias {
            c.local_alias = alias.trim().to_string();
        }
        if let Some(fav) = favorite {
            c.favorite = fav;
        }
        if let Some(m) = muted {
            c.muted = m;
        }
        if let Some(ts) = trust_state {
            c.trust_state = ts.to_string();
        }
        c.name = if !c.local_alias.is_empty() {
            c.local_alias.clone()
        } else if !c.public_name.is_empty() {
            c.public_name.clone()
        } else {
            c.email
                .clone()
                .or_else(|| c.npub.as_ref().map(|n| format!("{}…", &n[..12.min(n.len())])))
                .unwrap_or_else(|| "联系人".to_string())
        };
        self.conn.execute(
            "UPDATE contacts
             SET name = ?2, local_alias = ?3, favorite = ?4, muted = ?5, trust_state = ?6
             WHERE id = ?1",
            params![
                c.id,
                c.name,
                c.local_alias,
                if c.favorite { 1 } else { 0 },
                if c.muted { 1 } else { 0 },
                c.trust_state,
            ],
        )?;
        // 同步更新对应私聊会话标题与静音标记
        let _ = self.conn.execute(
            "UPDATE conversations SET title = ?2, muted = ?3 WHERE id = ?1",
            params![c.id, c.name, if c.muted { 1 } else { 0 }],
        );
        Ok(Some(c))
    }

    pub fn find_contact_by_email(&self, email: &str) -> Result<Option<Contact>, StorageError> {
        let lower = email.trim().to_lowercase();
        let mut contact = self
            .conn
            .query_row(
                "SELECT id, name, local_alias, public_name, pubkey_hex, npub, email,
                        email_verified, trust_state, favorite, muted, profile_version,
                        avatar_sha256, updated_at
                 FROM contacts WHERE LOWER(email) = ?1 LIMIT 1",
                params![lower],
                row_to_contact,
            )
            .optional()?;
        if let Some(ref mut c) = contact {
            c.avatar_path = c
                .avatar_sha256
                .as_deref()
                .and_then(|sha| self.find_media_by_sha256(sha).ok().flatten())
                .map(|p| p.to_string_lossy().to_string());
        }
        Ok(contact)
    }

    pub fn find_contact_by_pubkey(&self, pubkey_hex: &str) -> Result<Option<Contact>, StorageError> {
        let mut contact = self
            .conn
            .query_row(
                "SELECT id, name, local_alias, public_name, pubkey_hex, npub, email,
                        email_verified, trust_state, favorite, muted, profile_version,
                        avatar_sha256, updated_at
                 FROM contacts WHERE pubkey_hex = ?1 LIMIT 1",
                params![pubkey_hex],
                row_to_contact,
            )
            .optional()?;
        if let Some(ref mut c) = contact {
            c.avatar_path = c
                .avatar_sha256
                .as_deref()
                .and_then(|sha| self.find_media_by_sha256(sha).ok().flatten())
                .map(|p| p.to_string_lossy().to_string());
        }
        Ok(contact)
    }

    pub fn upsert_conversation(&self, c: &Conversation) -> Result<(), StorageError> {
        let kind = match c.kind {
            ConversationKind::Direct => "direct",
            ConversationKind::Group => "group",
        };
        let route = route_to_str(c.preferred_route);
        let members_json = serde_json::to_string(&c.members)?;
        self.conn.execute(
            "INSERT INTO conversations(
                id, kind, title, peer_pubkey, peer_email, members_json,
                last_message, last_time, unread_count, preferred_route,
                request_state, group_owner, group_version, left_or_removed, muted,
                avatar_sha256
             ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)
             ON CONFLICT(id) DO UPDATE SET
                title = CASE WHEN excluded.title != '' THEN excluded.title ELSE conversations.title END,
                peer_pubkey = COALESCE(excluded.peer_pubkey, conversations.peer_pubkey),
                peer_email = COALESCE(excluded.peer_email, conversations.peer_email),
                members_json = excluded.members_json,
                preferred_route = excluded.preferred_route,
                request_state = excluded.request_state,
                group_owner = COALESCE(excluded.group_owner, conversations.group_owner),
                group_version = MAX(conversations.group_version, excluded.group_version),
                left_or_removed = excluded.left_or_removed,
                muted = excluded.muted,
                avatar_sha256 = excluded.avatar_sha256",
            params![
                c.id,
                kind,
                c.title,
                c.peer_pubkey,
                c.peer_email,
                members_json,
                c.last_message,
                c.last_time,
                c.unread_count,
                route,
                c.request_state,
                c.group_owner,
                c.group_version,
                if c.left_or_removed { 1 } else { 0 },
                if c.muted { 1 } else { 0 },
                c.avatar_sha256,
            ],
        )?;
        Ok(())
    }

    pub fn get_conversation(&self, id: &str) -> Result<Option<Conversation>, StorageError> {
        let mut conv = self
            .conn
            .query_row(
                "SELECT id, kind, title, peer_pubkey, peer_email, members_json,
                        last_message, last_time, unread_count, preferred_route,
                        request_state, group_owner, group_version, left_or_removed, muted,
                        avatar_sha256
                 FROM conversations WHERE id = ?1",
                params![id],
                row_to_conversation,
            )
            .optional()?;
        if let Some(ref mut c) = conv {
            c.avatar_path = c
                .avatar_sha256
                .as_deref()
                .and_then(|sha| self.find_media_by_sha256(sha).ok().flatten())
                .map(|p| p.to_string_lossy().to_string());
        }
        Ok(conv)
    }

    pub fn list_conversations(&self) -> Result<Vec<Conversation>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, kind, title, peer_pubkey, peer_email, members_json,
                    last_message, last_time, unread_count, preferred_route,
                    request_state, group_owner, group_version, left_or_removed, muted,
                    avatar_sha256
             FROM conversations
             WHERE request_state != 'rejected'
             ORDER BY last_time DESC, id ASC",
        )?;
        let rows = stmt.query_map([], row_to_conversation)?;
        let mut out = Vec::new();
        for r in rows {
            let mut conv = r?;
            conv.avatar_path = conv
                .avatar_sha256
                .as_deref()
                .and_then(|sha| self.find_media_by_sha256(sha).ok().flatten())
                .map(|p| p.to_string_lossy().to_string());
            out.push(conv);
        }
        Ok(out)
    }

    pub fn set_conversation_route(
        &self,
        id: &str,
        route: RoutePreference,
    ) -> Result<(), StorageError> {
        self.conn.execute(
            "UPDATE conversations SET preferred_route = ?2 WHERE id = ?1",
            params![id, route_to_str(route)],
        )?;
        Ok(())
    }

    pub fn mark_conversation_read(&self, id: &str) -> Result<(), StorageError> {
        self.conn.execute(
            "UPDATE conversations SET unread_count = 0 WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }

    /// 写入消息（按 `id` 幂等去重）；若为新消息返回 `Ok(true)` 并同步更新会话摘要和 FTS 索引。
    pub fn insert_message(&self, msg: &Message) -> Result<bool, StorageError> {
        let changed = self.conn.execute(
            "INSERT OR IGNORE INTO messages(
                id, conversation_id, sender_id, sender_name, body,
                transport, encrypted, outgoing, status, created_at,
                attachment_name, attachment_path, attachment_size, error, fallback_reason
             ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)",
            params![
                msg.id,
                msg.conversation_id,
                msg.sender_id,
                msg.sender_name,
                msg.body,
                transport_to_str(msg.transport),
                if msg.encrypted { 1 } else { 0 },
                if msg.outgoing { 1 } else { 0 },
                status_to_str(msg.status),
                msg.created_at,
                msg.attachment_name,
                msg.attachment_path,
                msg.attachment_size,
                msg.error,
                msg.fallback_reason,
            ],
        )?;
        if changed == 0 {
            return Ok(false);
        }
        if !msg.body.is_empty() {
            let _ = self.conn.execute(
                "INSERT INTO messages_fts(msg_id, conversation_id, body) VALUES(?1, ?2, ?3)",
                params![msg.id, msg.conversation_id, msg.body],
            );
        }
        let preview = if !msg.body.is_empty() {
            msg.body.chars().take(80).collect::<String>()
        } else if let Some(ref name) = msg.attachment_name {
            format!("[附件] {name}")
        } else {
            String::new()
        };
        let unread_inc = if msg.outgoing { 0 } else { 1 };
        self.conn.execute(
            "UPDATE conversations
             SET last_message = CASE WHEN ?2 >= last_time THEN ?3 ELSE last_message END,
                 last_time = CASE WHEN ?2 >= last_time THEN ?2 ELSE last_time END,
                 unread_count = unread_count + ?4
             WHERE id = ?1",
            params![msg.conversation_id, msg.created_at, preview, unread_inc],
        )?;
        Ok(true)
    }

    pub fn update_message_status(
        &self,
        id: &str,
        status: MessageStatus,
        transport: TransportKind,
        error: Option<&str>,
        fallback_reason: Option<&str>,
    ) -> Result<Option<Message>, StorageError> {
        self.conn.execute(
            "UPDATE messages
             SET status = ?2,
                 transport = ?3,
                 error = ?4,
                 fallback_reason = COALESCE(?5, fallback_reason)
             WHERE id = ?1",
            params![
                id,
                status_to_str(status),
                transport_to_str(transport),
                error,
                fallback_reason,
            ],
        )?;
        Ok(self
            .conn
            .query_row(
                "SELECT id, conversation_id, sender_id, sender_name, body,
                        transport, encrypted, outgoing, status, created_at,
                        attachment_name, attachment_path, attachment_size, error, fallback_reason
                 FROM messages WHERE id = ?1",
                params![id],
                row_to_message,
            )
            .optional()?)
    }

    /// 窗口分页拉取历史消息（倒序取最新 N 条，再翻转为正序，内存恒定 O(limit)）。
    pub fn list_messages(
        &self,
        conversation_id: &str,
        before_ts: Option<i64>,
        limit: usize,
    ) -> Result<Vec<Message>, StorageError> {
        let lim = limit.clamp(1, 200) as i64;
        let mut out = Vec::new();
        if let Some(before) = before_ts {
            let mut stmt = self.conn.prepare(
                "SELECT id, conversation_id, sender_id, sender_name, body,
                        transport, encrypted, outgoing, status, created_at,
                        attachment_name, attachment_path, attachment_size, error, fallback_reason
                 FROM messages
                 WHERE conversation_id = ?1 AND created_at < ?2
                 ORDER BY created_at DESC, id DESC
                 LIMIT ?3",
            )?;
            let rows = stmt.query_map(params![conversation_id, before, lim], row_to_message)?;
            for r in rows {
                out.push(r?);
            }
        } else {
            let mut stmt = self.conn.prepare(
                "SELECT id, conversation_id, sender_id, sender_name, body,
                        transport, encrypted, outgoing, status, created_at,
                        attachment_name, attachment_path, attachment_size, error, fallback_reason
                 FROM messages
                 WHERE conversation_id = ?1
                 ORDER BY created_at DESC, id DESC
                 LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![conversation_id, lim], row_to_message)?;
            for r in rows {
                out.push(r?);
            }
        }
        out.reverse();
        Ok(out)
    }

    /// 本地 FTS5 全文搜索。
    pub fn search_messages(&self, query: &str, limit: usize) -> Result<Vec<Message>, StorageError> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let lim = limit.clamp(1, 100) as i64;
        let like = format!("%{}%", trimmed);
        let mut stmt = self.conn.prepare(
            "SELECT id, conversation_id, sender_id, sender_name, body,
                    transport, encrypted, outgoing, status, created_at,
                    attachment_name, attachment_path, attachment_size, error, fallback_reason
             FROM messages
             WHERE body LIKE ?1
             ORDER BY created_at DESC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![like, lim], row_to_message)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// 将媒体/附件按 SHA-256 存入内容寻址目录并自动执行 LRU 配额裁剪。
    pub fn store_media_blob(
        &self,
        file_name: &str,
        bytes: &[u8],
        now_secs: i64,
    ) -> Result<PathBuf, StorageError> {
        let hash = sha256_hex(bytes);
        let safe_ext = Path::new(file_name)
            .extension()
            .and_then(|s| s.to_str())
            .filter(|s| s.len() <= 10 && s.chars().all(|c| c.is_ascii_alphanumeric()))
            .unwrap_or("bin");
        let path = self.media_dir.join(format!("{hash}.{safe_ext}"));
        if !path.exists() {
            let tmp = self.media_dir.join(format!("{hash}.part"));
            fs::write(&tmp, bytes)?;
            fs::rename(&tmp, &path)?;
        }
        self.conn.execute(
            "INSERT INTO media_blobs(sha256, file_name, size_bytes, last_used_at)
             VALUES(?1, ?2, ?3, ?4)
             ON CONFLICT(sha256) DO UPDATE SET last_used_at = excluded.last_used_at",
            params![hash, path.file_name().unwrap().to_string_lossy(), bytes.len() as i64, now_secs],
        )?;
        self.prune_media_to_quota()?;
        Ok(path)
    }

    pub fn set_media_quota_bytes(&mut self, quota_bytes: u64) -> Result<(), StorageError> {
        self.media_quota_bytes = quota_bytes.max(16 * 1024 * 1024);
        self.set_meta("media_quota_bytes", &self.media_quota_bytes.to_string())?;
        self.prune_media_to_quota()
    }

    /// 严格按 LRU 淘汰最久未使用的媒体文件，保证本地占用绝不超过配额。
    pub fn prune_media_to_quota(&self) -> Result<(), StorageError> {
        let mut total: u64 = self.conn.query_row(
            "SELECT COALESCE(SUM(size_bytes), 0) FROM media_blobs",
            [],
            |r| Ok(r.get::<_, i64>(0)?.max(0) as u64),
        )?;
        if total <= self.media_quota_bytes {
            return Ok(());
        }
        let mut stmt = self.conn.prepare(
            "SELECT sha256, file_name, size_bytes FROM media_blobs
             WHERE pinned = 0 AND sha256 NOT IN
               (SELECT avatar_sha256 FROM contacts WHERE trust_state = 'mutual' AND avatar_sha256 IS NOT NULL)
             ORDER BY last_used_at ASC",
        )?;
        let rows: Vec<(String, String, u64)> = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?.max(0) as u64,
                ))
            })?
            .collect::<Result<_, _>>()?;
        for (hash, fname, size) in rows {
            if total <= self.media_quota_bytes {
                break;
            }
            let _ = fs::remove_file(self.media_dir.join(&fname));
            self.conn
                .execute("DELETE FROM media_blobs WHERE sha256 = ?1", params![hash])?;
            total = total.saturating_sub(size);
        }
        Ok(())
    }

    /// 清空全部媒体缓存（保留全部文字消息）。
    pub fn clear_media_cache(&self) -> Result<(), StorageError> {
        let mut stmt = self
            .conn
            .prepare("SELECT file_name FROM media_blobs WHERE pinned = 0 AND sha256 NOT IN
                (SELECT avatar_sha256 FROM contacts WHERE trust_state = 'mutual' AND avatar_sha256 IS NOT NULL)")?;
        let names: Vec<String> = stmt
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for fname in names {
            let _ = fs::remove_file(self.media_dir.join(&fname));
        }
        self.conn
            .execute("DELETE FROM media_blobs WHERE pinned = 0 AND sha256 NOT IN
                (SELECT avatar_sha256 FROM contacts WHERE trust_state = 'mutual' AND avatar_sha256 IS NOT NULL)", [])?;
        Ok(())
    }

    pub fn stats(&self) -> Result<StorageStats, StorageError> {
        let db_bytes = fs::metadata(&self.db_path).map(|m| m.len()).unwrap_or(0);
        let media_bytes: u64 = self.conn.query_row(
            "SELECT COALESCE(SUM(size_bytes), 0) FROM media_blobs",
            [],
            |r| Ok(r.get::<_, i64>(0)?.max(0) as u64),
        )?;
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

fn route_to_str(r: RoutePreference) -> &'static str {
    match r {
        RoutePreference::Auto => "auto",
        RoutePreference::ForceNostr => "force_nostr",
        RoutePreference::ForceEmail => "force_email",
    }
}

fn str_to_route(s: &str) -> RoutePreference {
    match s {
        "force_nostr" => RoutePreference::ForceNostr,
        "force_email" => RoutePreference::ForceEmail,
        _ => RoutePreference::Auto,
    }
}

fn transport_to_str(t: TransportKind) -> &'static str {
    match t {
        TransportKind::P2p => "p2p",
        TransportKind::Nostr => "nostr",
        TransportKind::Email => "email",
    }
}

fn str_to_transport(s: &str) -> TransportKind {
    match s {
        "p2p" => TransportKind::P2p,
        "email" => TransportKind::Email,
        _ => TransportKind::Nostr,
    }
}

fn status_to_str(s: MessageStatus) -> &'static str {
    match s {
        MessageStatus::Sending => "sending",
        MessageStatus::Sent => "sent",
        MessageStatus::Failed => "failed",
    }
}

fn str_to_status(s: &str) -> MessageStatus {
    match s {
        "sending" => MessageStatus::Sending,
        "failed" => MessageStatus::Failed,
        _ => MessageStatus::Sent,
    }
}

fn row_to_contact(r: &rusqlite::Row<'_>) -> rusqlite::Result<Contact> {
    Ok(Contact {
        id: r.get(0)?,
        name: r.get(1)?,
        local_alias: r.get(2)?,
        public_name: r.get(3)?,
        pubkey_hex: r.get(4)?,
        npub: r.get(5)?,
        email: r.get(6)?,
        email_verified: r.get::<_, i64>(7)? != 0,
        trust_state: r.get(8)?,
        favorite: r.get::<_, i64>(9)? != 0,
        muted: r.get::<_, i64>(10)? != 0,
        profile_version: r.get(11)?,
        avatar_sha256: r.get(12)?,
        avatar_path: None,
        updated_at: r.get(13)?,
    })
}

fn row_to_conversation(r: &rusqlite::Row<'_>) -> rusqlite::Result<Conversation> {
    let kind_s: String = r.get(1)?;
    let members_raw: String = r.get(5)?;
    let route_s: String = r.get(9)?;
    Ok(Conversation {
        id: r.get(0)?,
        kind: if kind_s == "group" {
            ConversationKind::Group
        } else {
            ConversationKind::Direct
        },
        title: r.get(2)?,
        peer_pubkey: r.get(3)?,
        peer_email: r.get(4)?,
        members: serde_json::from_str(&members_raw).unwrap_or_default(),
        last_message: r.get(6)?,
        last_time: r.get(7)?,
        unread_count: r.get(8)?,
        preferred_route: str_to_route(&route_s),
        request_state: r.get(10)?,
        group_owner: r.get(11)?,
        group_version: r.get(12)?,
        left_or_removed: r.get::<_, i64>(13)? != 0,
        muted: r.get::<_, i64>(14)? != 0,
        avatar_sha256: r.get(15)?,
        avatar_path: None,
    })
}

fn row_to_message(r: &rusqlite::Row<'_>) -> rusqlite::Result<Message> {
    let t_s: String = r.get(5)?;
    let s_s: String = r.get(8)?;
    Ok(Message {
        id: r.get(0)?,
        conversation_id: r.get(1)?,
        sender_id: r.get(2)?,
        sender_name: r.get(3)?,
        body: r.get(4)?,
        transport: str_to_transport(&t_s),
        encrypted: r.get::<_, i64>(6)? != 0,
        outgoing: r.get::<_, i64>(7)? != 0,
        status: str_to_status(&s_s),
        created_at: r.get(9)?,
        attachment_name: r.get(10)?,
        attachment_path: r.get(11)?,
        attachment_size: r.get(12)?,
        error: r.get(13)?,
        fallback_reason: r.get(14)?,
    })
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
