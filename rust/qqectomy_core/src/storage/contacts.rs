use super::*;

impl Storage {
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
            contact.avatar_path = self.avatar_path(contact.avatar_sha256.as_deref());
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
            c.avatar_path = self.avatar_path(c.avatar_sha256.as_deref());
        }
        Ok(contact)
    }

    pub fn delete_contact(&self, id: &str, delete_messages: bool) -> Result<(), StorageError> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM contacts WHERE id = ?1", params![id])?;
        if delete_messages {
            tx.execute(
                "DELETE FROM outbox_tasks WHERE conversation_id = ?1",
                params![id],
            )?;
            tx.execute(
                "DELETE FROM attachment_manifests WHERE conversation_id = ?1",
                params![id],
            )?;
            tx.execute(
                "DELETE FROM email_threads WHERE conversation_id = ?1",
                params![id],
            )?;
            tx.execute(
                "DELETE FROM message_recipients
                 WHERE message_id IN (SELECT id FROM messages WHERE conversation_id = ?1)",
                params![id],
            )?;
            tx.execute(
                "DELETE FROM messages WHERE conversation_id = ?1",
                params![id],
            )?;
            tx.execute(
                "DELETE FROM messages_fts WHERE conversation_id = ?1",
                params![id],
            )?;
            tx.execute("DELETE FROM conversations WHERE id = ?1", params![id])?;
            tx.execute(
                "DELETE FROM kv_meta WHERE k = ?1",
                params![format!("draft:{id}")],
            )?;
        }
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
                    WHEN contacts.public_name != '' THEN contacts.public_name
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
                .or_else(|| {
                    c.npub
                        .as_ref()
                        .map(|n| format!("{}…", &n[..12.min(n.len())]))
                })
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
            c.avatar_path = self.avatar_path(c.avatar_sha256.as_deref());
        }
        Ok(contact)
    }

    pub fn find_contact_by_pubkey(
        &self,
        pubkey_hex: &str,
    ) -> Result<Option<Contact>, StorageError> {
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
            c.avatar_path = self.avatar_path(c.avatar_sha256.as_deref());
        }
        Ok(contact)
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
