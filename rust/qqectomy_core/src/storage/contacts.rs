use super::*;

const CONTACT_COLS: &str = "id, name, local_alias, public_name, pubkey_hex, npub, email, \
    email_verified, trust_state, favorite, muted, profile_version, \
    avatar_sha256, is_bot, updated_at";

impl Storage {
    // 群 Bot 的公开资料不进入通讯录，也不参与私聊信任、路由和好友广播。
    fn group_peers(&self) -> Result<std::collections::HashSet<String>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT members_json FROM conversations WHERE kind = 'group'
             AND request_state = 'accepted' AND left_or_removed = 0",
        )?;
        let mut peers = std::collections::HashSet::new();
        for row in stmt.query_map([], |r| r.get::<_, String>(0))? {
            peers.extend(serde_json::from_str::<Vec<String>>(&row?)?);
        }
        Ok(peers)
    }

    fn cached_group_bot(&self, pk: &str) -> Result<Option<Contact>, StorageError> {
        let Some(raw) = self.get_meta(&format!("group_bot:{pk}"))? else {
            return Ok(None);
        };
        let mut c: Contact = serde_json::from_str(&raw)?;
        c.avatar_path = self.avatar_path(c.avatar_sha256.as_deref());
        Ok(Some(c))
    }

    pub(crate) fn list_display_contacts(&self) -> Result<Vec<Contact>, StorageError> {
        let mut list = self.list_contacts()?;
        // 只在显示层使用旧图。协议校验和下载仍以最新签名哈希为准。
        for contact in &mut list {
            if contact.trust_state == "mutual"
                && contact.avatar_sha256.is_some()
                && contact.avatar_path.is_none()
            {
                contact.avatar_path = self.previous_avatar_path(&contact.id)?;
            }
        }
        let mut peers = self.group_peers()?;
        for c in &list {
            if let Some(pk) = &c.pubkey_hex {
                peers.remove(pk);
            }
        }
        for peer in peers {
            if let Some(bot) = self.cached_group_bot(&peer)? {
                list.push(bot);
            }
        }
        Ok(list)
    }

    pub(crate) fn display_contact(&self, pk: &str) -> Result<Option<Contact>, StorageError> {
        if let Some(c) = self.find_contact_by_pubkey(pk)? {
            return Ok(Some(c));
        }
        let cached = self.cached_group_bot(pk)?;
        if cached.is_some() && self.group_peers()?.contains(pk) {
            return Ok(cached);
        }
        Ok(None)
    }

    pub(crate) fn group_bot_contact(&self, pk: &str) -> Option<Contact> {
        if !self.group_peers().ok()?.contains(pk) {
            return None;
        }
        Some(Contact {
            id: format!("group_bot:{pk}"),
            name: format!("{}…", pk.chars().take(8).collect::<String>()),
            public_name: String::new(),
            local_alias: String::new(),
            pubkey_hex: Some(pk.to_owned()),
            npub: None,
            email: None,
            email_verified: false,
            trust_state: "group_bot".into(),
            favorite: false,
            muted: false,
            profile_version: 0,
            avatar_sha256: None,
            avatar_path: None,
            is_bot: true,
            updated_at: 0,
        })
    }

    pub(crate) fn save_display_contact(&self, c: &Contact) -> Result<(), StorageError> {
        if c.trust_state == "group_bot" {
            self.set_meta(&c.id, &serde_json::to_string(c)?)?;
            self.profiles_dirty.set(true);
            return Ok(());
        }
        self.upsert_contact(c)
    }

    fn find_contact_where(
        &self,
        where_clause: &str,
        param: &str,
    ) -> Result<Option<Contact>, StorageError> {
        let mut contact = self
            .conn
            .query_row(
                &format!("SELECT {CONTACT_COLS} FROM contacts WHERE {where_clause}"),
                params![param],
                row_to_contact,
            )
            .optional()?;
        if let Some(ref mut c) = contact {
            c.avatar_path = self.avatar_path(c.avatar_sha256.as_deref());
        }
        Ok(contact)
    }

    pub fn list_contacts(&self) -> Result<Vec<Contact>, StorageError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {CONTACT_COLS}
             FROM contacts
             ORDER BY favorite DESC, updated_at DESC"
        ))?;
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
        self.find_contact_where("id = ?1", id)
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
        self.profiles_dirty.set(true);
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
            &format!(
                "INSERT INTO contacts({CONTACT_COLS}) \
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)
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
                    previous_avatar = CASE
                        WHEN excluded.trust_state != 'mutual' OR excluded.avatar_sha256 IS NULL
                            OR excluded.pubkey_hex IS NOT contacts.pubkey_hex
                            OR EXISTS(SELECT 1 FROM media_blobs WHERE sha256=excluded.avatar_sha256) THEN NULL
                        WHEN EXISTS(SELECT 1 FROM media_blobs WHERE sha256=contacts.avatar_sha256)
                            THEN contacts.avatar_sha256
                        ELSE contacts.previous_avatar END,
                    avatar_sha256 = excluded.avatar_sha256,
                    is_bot = MAX(contacts.is_bot, excluded.is_bot),
                    updated_at = excluded.updated_at"
            ),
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
                if c.is_bot { 1 } else { 0 },
                c.updated_at,
            ],
        )?;
        self.profiles_dirty.set(true);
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
        if trust_state.is_some() {
            self.profiles_dirty.set(true);
        }
        Ok(Some(c))
    }

    pub fn find_contact_by_email(&self, email: &str) -> Result<Option<Contact>, StorageError> {
        let lower = email.trim().to_lowercase();
        self.find_contact_where("LOWER(email) = ?1 LIMIT 1", &lower)
    }

    pub fn find_contact_by_pubkey(
        &self,
        pubkey_hex: &str,
    ) -> Result<Option<Contact>, StorageError> {
        self.find_contact_where("pubkey_hex = ?1 LIMIT 1", pubkey_hex)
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
        is_bot: r.get::<_, i64>(13)? != 0,
        updated_at: r.get(14)?,
    })
}
