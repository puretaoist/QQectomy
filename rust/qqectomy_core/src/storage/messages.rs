use super::*;

impl Storage {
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

    pub fn recover_interrupted_messages(&self) -> Result<(), StorageError> {
        self.conn.execute(
            "UPDATE messages SET status = 'unconfirmed'
             WHERE outgoing = 1 AND status = 'sending'",
            [],
        )?;
        Ok(())
    }

    pub fn has_mutual_chat(&self, peer: &str) -> Result<bool, StorageError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM conversations AS chat
                JOIN contacts AS contact ON contact.pubkey_hex = chat.peer_pubkey
                WHERE chat.id = ?1 AND chat.kind = 'direct' AND chat.peer_pubkey = ?2
                    AND chat.request_state = 'accepted' AND contact.trust_state = 'mutual'
            )",
            params![format!("dm:{peer}"), peer],
            |row| row.get(0),
        )?)
    }

    pub fn awaiting_p2p_fallback(&self, id: &str) -> Result<bool, StorageError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM messages WHERE id = ?1 AND outgoing = 1
                    AND transport = 'p2p' AND status = 'sending'
            )",
            params![id],
            |row| row.get(0),
        )?)
    }

    pub fn confirm_direct_delivery(
        &self,
        id: &str,
        account: &str,
        peer: &str,
    ) -> Result<Option<Message>, StorageError> {
        let changed = self.conn.execute(
            "UPDATE messages SET status = 'delivered', error = NULL
             WHERE id = ?1 AND conversation_id = ?2 AND sender_id = ?3
               AND outgoing = 1 AND encrypted = 1 AND transport IN ('nostr', 'p2p')
               AND status <> 'delivered'",
            params![id, format!("dm:{peer}"), account],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        self.message_by_id(id)
    }

    pub fn update_message_status(
        &self,
        id: &str,
        status: MessageStatus,
        transport: TransportKind,
        error: Option<&str>,
        fallback_reason: Option<&str>,
    ) -> Result<Option<Message>, StorageError> {
        let changed = self.conn.execute(
            "UPDATE messages
             SET status = ?2,
                 transport = ?3,
                 error = ?4,
                 fallback_reason = COALESCE(?5, fallback_reason)
             WHERE id = ?1 AND status <> 'delivered'",
            params![
                id,
                status_to_str(status),
                transport_to_str(transport),
                error,
                fallback_reason,
            ],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        self.message_by_id(id)
    }

    fn message_by_id(&self, id: &str) -> Result<Option<Message>, StorageError> {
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
        MessageStatus::RelayAccepted => "relay_accepted",
        MessageStatus::Delivered => "delivered",
        MessageStatus::Unconfirmed => "unconfirmed",
        MessageStatus::Sent => "sent",
        MessageStatus::Failed => "failed",
    }
}

fn str_to_status(s: &str) -> MessageStatus {
    match s {
        "sending" => MessageStatus::Sending,
        "relay_accepted" => MessageStatus::RelayAccepted,
        "delivered" => MessageStatus::Delivered,
        "unconfirmed" => MessageStatus::Unconfirmed,
        "failed" => MessageStatus::Failed,
        _ => MessageStatus::Sent,
    }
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
