use super::*;

/// 只读元数据，调度时不逐个打开、校验整本通讯录的图片。
#[derive(Debug)]
pub(crate) struct ProfileTarget {
    pub peer: String,
    pub group: Option<String>,
    pub missing: Option<String>,
    pub confirmed: i64,
    pub attempted: i64,
}

impl Storage {
    pub(crate) fn queue_profile(&self, version: i64) -> Result<(), StorageError> {
        self.conn.execute(
            "UPDATE contacts SET pending_profile=?1,profile_retry_at=0
             WHERE trust_state='mutual' AND pubkey_hex IS NOT NULL",
            [version],
        )?;
        Ok(())
    }

    pub(crate) fn pending_profiles(&self, now: i64) -> Result<Vec<(String, i64)>, StorageError> {
        self.query_all(
            "SELECT pubkey_hex,pending_profile FROM contacts WHERE pending_profile>0
             AND trust_state='mutual' AND pubkey_hex IS NOT NULL
             AND (profile_retry_at<=?1 OR profile_retry_at>?1+90) ORDER BY profile_retry_at",
            [now],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
    }

    pub(crate) fn mark_profile_push(
        &self,
        peer: &str,
        version: i64,
        retry_at: Option<i64>,
    ) -> Result<(), StorageError> {
        // 迟到的回执只能确认当时发送的版本。
        self.conn.execute(
            "UPDATE contacts SET pending_profile=CASE WHEN ?3 IS NULL THEN 0 ELSE pending_profile END,
             profile_retry_at=COALESCE(?3,0) WHERE pubkey_hex=?1 AND pending_profile=?2",
            params![peer, version, retry_at],
        )?;
        Ok(())
    }

    pub(crate) fn profile_push_current(
        &self,
        peer: &str,
        version: i64,
    ) -> Result<bool, StorageError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM contacts WHERE pubkey_hex=?1 AND trust_state='mutual'
             AND pending_profile=?2) AND NOT EXISTS(SELECT 1 FROM contacts WHERE pubkey_hex=?1 AND trust_state='blocked')",
            params![peer, version], |r| r.get(0),
        )?)
    }

    pub(super) fn previous_avatar_path(&self, id: &str) -> Result<Option<String>, StorageError> {
        let hash: Option<String> = self.conn.query_row(
            "SELECT previous_avatar FROM contacts WHERE id=?1",
            [id],
            |row| row.get(0),
        )?;
        Ok(self.avatar_path(hash.as_deref()))
    }

    pub(crate) fn confirm_profile(
        &self,
        peer: &str,
        signed_at: i64,
        now: i64,
    ) -> Result<(), StorageError> {
        if signed_at > now.saturating_add(300) {
            return Ok(());
        }
        self.conn.execute(
            "INSERT INTO kv_meta(k,v) VALUES(?1,?2)
             ON CONFLICT(k) DO UPDATE SET v=excluded.v WHERE CAST(v AS INTEGER) < ?2",
            params![format!("profile_confirmed:{peer}"), signed_at.min(now)],
        )?;
        Ok(())
    }

    pub(crate) fn profile_targets(&self) -> Result<Vec<ProfileTarget>, StorageError> {
        let mut stmt = self.conn.prepare_cached(
            "WITH owners(peer,gid,hash) AS (
                SELECT pubkey_hex,NULL,avatar_sha256 FROM contacts
                  WHERE trust_state='mutual' AND pubkey_hex IS NOT NULL
                UNION ALL
                SELECT peer,NULL,hash FROM active_group_bots
                UNION ALL
                SELECT group_owner,substr(id,5),avatar_sha256 FROM conversations
                  WHERE kind='group' AND id LIKE 'grp:%' AND request_state='accepted'
                    AND left_or_removed=0 AND group_owner IS NOT NULL AND avatar_sha256 IS NOT NULL
             )
             SELECT peer,gid,CASE WHEN blob.sha256 IS NULL THEN hash END,
                    COALESCE(CAST(ok.v AS INTEGER),0), COALESCE(CAST(sent.v AS INTEGER),0)
             FROM owners
             LEFT JOIN media_blobs blob ON blob.sha256=hash
             LEFT JOIN kv_meta ok ON ok.k='profile_confirmed:'||peer
             LEFT JOIN kv_meta sent ON sent.k='profile_requested:'||peer
             WHERE (gid IS NULL OR blob.sha256 IS NULL)
               AND NOT EXISTS(SELECT 1 FROM contacts WHERE pubkey_hex=peer AND trust_state='blocked')"
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(ProfileTarget {
                peer: r.get(0)?,
                group: r.get(1)?,
                missing: r.get(2)?,
                confirmed: r.get(3)?,
                attempted: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}
