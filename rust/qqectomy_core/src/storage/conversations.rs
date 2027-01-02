use super::*;

pub(super) const CONV_COLS: &str = "id, kind, title, peer_pubkey, peer_email, members_json, \
    last_message, last_time, unread_count, preferred_route, \
    request_state, group_owner, group_version, left_or_removed, muted, \
    avatar_sha256, pinned, archived, unread_mentions, group_permissions_json";

impl Storage {
    /// 事务合并重复会话（例如旧 `mail:<email>` 与新绑定 `dm:<pubkey>` 合并，不丢消息/线程/未读）。
    pub fn merge_conversations_tx(&self, from_id: &str, into_id: &str) -> Result<(), StorageError> {
        if from_id == into_id {
            return Ok(());
        }
        let tx = self.conn.unchecked_transaction()?;
        if let Some(old_conv) = tx
            .query_row(
                &format!("SELECT {CONV_COLS} FROM conversations WHERE id = ?1"),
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
                "UPDATE outbox_tasks SET conversation_id = ?2 WHERE conversation_id = ?1",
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
        tx.execute(
            "UPDATE attachment_manifests SET conversation_id = ?2 WHERE conversation_id = ?1",
            params![from_id, into_id],
        )?;
        tx.execute("DELETE FROM contacts WHERE id = ?1", params![from_id])?;
        tx.commit()?;
        Ok(())
    }

    pub fn upsert_conversation(&self, c: &Conversation) -> Result<(), StorageError> {
        let kind = match c.kind {
            ConversationKind::Direct => "direct",
            ConversationKind::Group => "group",
        };
        let route = route_to_str(c.preferred_route);
        let members_json = serde_json::to_string(&c.members)?;
        let perms_json = if c.group_permissions.is_default() {
            String::new()
        } else {
            serde_json::to_string(&c.group_permissions)?
        };
        self.conn.execute(
            &format!(
                "INSERT INTO conversations({CONV_COLS}) \
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20)
                 ON CONFLICT(id) DO UPDATE SET
                    title = CASE WHEN excluded.title != '' THEN excluded.title ELSE conversations.title END,
                    peer_pubkey = COALESCE(excluded.peer_pubkey, conversations.peer_pubkey),
                    peer_email = COALESCE(excluded.peer_email, conversations.peer_email),
                    members_json = excluded.members_json,
                    last_message = CASE
                        WHEN excluded.last_message != '' AND excluded.last_time >= conversations.last_time
                            THEN excluded.last_message
                        ELSE conversations.last_message
                    END,
                    last_time = MAX(conversations.last_time, excluded.last_time),
                    unread_count = CASE
                        WHEN excluded.unread_count > conversations.unread_count THEN excluded.unread_count
                        ELSE conversations.unread_count
                    END,
                    preferred_route = excluded.preferred_route,
                    request_state = excluded.request_state,
                    group_owner = COALESCE(excluded.group_owner, conversations.group_owner),
                    group_version = MAX(conversations.group_version, excluded.group_version),
                    left_or_removed = excluded.left_or_removed,
                    muted = excluded.muted,
                    avatar_sha256 = excluded.avatar_sha256,
                    group_permissions_json = excluded.group_permissions_json"
            ),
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
                if c.pinned { 1 } else { 0 },
                if c.archived { 1 } else { 0 },
                c.unread_mentions,
                perms_json,
            ],
        )?;
        if c.kind == ConversationKind::Group && (c.avatar_sha256.is_some() || c.left_or_removed) {
            self.profiles_dirty.set(true);
        }
        Ok(())
    }

    pub fn last_outgoing_message_time(&self, conversation_id: &str) -> Result<Option<i64>, StorageError> {
        let ts: Option<i64> = self
            .conn
            .query_row(
                "SELECT MAX(created_at) FROM messages WHERE conversation_id = ?1 AND outgoing = 1 AND recalled = 0",
                params![conversation_id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        Ok(ts)
    }

    pub fn get_conversation(&self, id: &str) -> Result<Option<Conversation>, StorageError> {
        let mut conv = self
            .conn
            .query_row(
                &format!("SELECT {CONV_COLS} FROM conversations WHERE id = ?1"),
                params![id],
                row_to_conversation,
            )
            .optional()?;
        if let Some(ref mut c) = conv {
            c.avatar_path = self.avatar_path(c.avatar_sha256.as_deref());
        }
        Ok(conv)
    }

    pub fn list_conversations(&self) -> Result<Vec<Conversation>, StorageError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {CONV_COLS}
             FROM conversations
             WHERE request_state != 'rejected'
             ORDER BY archived ASC, pinned DESC, last_time DESC, id ASC"
        ))?;
        let rows = stmt.query_map([], row_to_conversation)?;
        let mut out = Vec::new();
        for r in rows {
            let mut conv = r?;
            conv.avatar_path = self.avatar_path(conv.avatar_sha256.as_deref());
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
            "UPDATE conversations
             SET unread_count = 0,
                 unread_mentions = 0,
                 read_seq = MAX(read_seq, COALESCE((SELECT MAX(rowid) FROM messages WHERE conversation_id = ?1), 0))
             WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }

    pub fn mark_rendered_messages_read(
        &self,
        id: &str,
        rendered_ids: &[String],
    ) -> Result<Option<Conversation>, StorageError> {
        // 显示顺序按发送时间，已读水位按这帧中最新的本地入库记录。
        let newest: Option<String> = self
            .conn
            .query_row(
                "SELECT id FROM messages
             WHERE conversation_id = ?1 AND id IN (SELECT value FROM json_each(?2))
             ORDER BY rowid DESC LIMIT 1",
                params![id, serde_json::to_string(rendered_ids)?],
                |row| row.get(0),
            )
            .optional()?;
        match newest {
            Some(mid) => self.mark_conversation_read_through(id, None, Some(&mid)),
            None => self.get_conversation(id),
        }
    }

    /// 备份恢复后还原会话原始未读数并校准 `read_seq` 水位。
    pub fn restore_conversation_read_state(
        &self,
        id: &str,
        unread_count: i64,
    ) -> Result<(), StorageError> {
        let clamped = unread_count.max(0);
        let read_seq: i64 = if clamped == 0 {
            self.conn
                .query_row(
                    "SELECT COALESCE(MAX(rowid), 0) FROM messages WHERE conversation_id = ?1",
                    params![id],
                    |r| r.get(0),
                )
                .unwrap_or(0)
        } else {
            self.conn
                .query_row(
                    "SELECT COALESCE(MAX(rowid), 0) FROM (
                        SELECT rowid FROM messages
                        WHERE conversation_id = ?1 AND outgoing = 0
                        ORDER BY rowid DESC LIMIT -1 OFFSET ?2
                     )",
                    params![id, clamped],
                    |r| r.get(0),
                )
                .unwrap_or(0)
        };
        self.conn.execute(
            "UPDATE conversations SET unread_count = ?2, read_seq = ?3 WHERE id = ?1",
            params![id, clamped, read_seq],
        )?;
        Ok(())
    }

    pub(super) fn recount_unread(&self, conversation_id: &str) -> Result<(), StorageError> {
        self.conn.execute(
            "UPDATE conversations
             SET unread_count = (
                 SELECT COUNT(*) FROM messages
                 WHERE conversation_id = ?1 AND outgoing = 0
                   AND rowid > read_seq
             ),
             unread_mentions = CASE
                 WHEN (
                     SELECT COUNT(*) FROM messages
                     WHERE conversation_id = ?1 AND outgoing = 0
                       AND rowid > read_seq
                 ) = 0 THEN 0
                 ELSE unread_mentions
             END
             WHERE id = ?1",
            params![conversation_id],
        )?;
        Ok(())
    }

    pub fn mark_conversation_read_through(
        &self,
        id: &str,
        up_to_ts: Option<i64>,
        up_to_id: Option<&str>,
    ) -> Result<Option<Conversation>, StorageError> {
        if let Some(msg_id) = up_to_id.filter(|s| !s.is_empty()) {
            self.conn.execute(
                "UPDATE conversations
                 SET read_seq = MAX(read_seq, COALESCE((SELECT rowid FROM messages WHERE id = ?2 AND conversation_id = ?1), read_seq))
                 WHERE id = ?1",
                params![id, msg_id],
            )?;
            self.recount_unread(id)?;
        } else if let Some(ts) = up_to_ts {
            self.conn.execute(
                "UPDATE conversations
                 SET read_seq = MAX(read_seq, COALESCE((SELECT MAX(rowid) FROM messages WHERE conversation_id = ?1 AND created_at <= ?2), read_seq))
                 WHERE id = ?1",
                params![id, ts],
            )?;
            self.recount_unread(id)?;
        } else {
            self.mark_conversation_read(id)?;
        }
        self.get_conversation(id)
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

pub(super) fn row_to_conversation(r: &rusqlite::Row<'_>) -> rusqlite::Result<Conversation> {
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
        pinned: r.get::<_, i64>(16).unwrap_or(0) != 0,
        archived: r.get::<_, i64>(17).unwrap_or(0) != 0,
        unread_mentions: r.get::<_, i64>(18).unwrap_or(0),
        group_permissions: r
            .get::<_, String>(19)
            .ok()
            .filter(|s| !s.is_empty())
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default(),
    })
}
