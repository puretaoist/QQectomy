use super::*;

const NOSTR_MEDIA_CHUNK_TTL_SECS: i64 = 24 * 3600;
const NOSTR_MEDIA_MAX_PARTIALS: usize = 64;
const NOSTR_MEDIA_MAX_CHUNKS: usize = 48;

impl Storage {
    /// 持久化暂存 Nostr 小内容分片；收齐全部合法分片后重组校验 SHA-256 并清理暂存表。
    pub fn store_nostr_media_chunk(
        &self,
        sender_pubkey: &str,
        chunk: &crate::p2p::NostrInlineMediaChunk,
        raw: &[u8],
        now_secs: i64,
    ) -> Result<Option<(String, String, crate::models::ContentDescriptor, Vec<u8>)>, StorageError>
    {
        let cutoff = now_secs.saturating_sub(NOSTR_MEDIA_CHUNK_TTL_SECS);
        self.conn.execute(
            "DELETE FROM nostr_media_chunks WHERE updated_at < ?1",
            params![cutoff],
        )?;

        let total = usize::from(chunk.total);
        let idx = usize::from(chunk.idx);
        if total == 0
            || total > NOSTR_MEDIA_MAX_CHUNKS
            || idx >= total
            || chunk.message_id.is_empty()
            || chunk.message_id.len() > 128
            || !crate::social::valid_avatar_sha256(&chunk.descriptor.sha256)
            || chunk.descriptor.size == 0
            || chunk.descriptor.size > crate::p2p::SMALL_MEDIA_NOSTR_LIMIT_BYTES
            || raw.is_empty()
            || raw.len() > crate::p2p::NOSTR_SMALL_MEDIA_CHUNK_BYTES
        {
            return Ok(None);
        }

        let existing: Option<(i64, String, i64, String)> = self
            .conn
            .query_row(
                "SELECT total_chunks, sha256, total_size, file_name
                 FROM nostr_media_chunks
                 WHERE sender_pubkey = ?1 AND message_id = ?2
                 LIMIT 1",
                params![sender_pubkey, &chunk.message_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        if let Some((ex_total, ex_sha, ex_size, ex_name)) = existing {
            if ex_total != total as i64
                || ex_sha != chunk.descriptor.sha256
                || ex_size != chunk.descriptor.size as i64
                || ex_name != chunk.descriptor.file_name
            {
                return Ok(None);
            }
        } else {
            let distinct_count: i64 = self.conn.query_row(
                "SELECT COUNT(*) FROM (SELECT DISTINCT sender_pubkey, message_id FROM nostr_media_chunks)",
                [],
                |r| r.get(0),
            )?;
            if distinct_count >= NOSTR_MEDIA_MAX_PARTIALS as i64 {
                let oldest: Option<(String, String)> = self
                    .conn
                    .query_row(
                        "SELECT sender_pubkey, message_id FROM nostr_media_chunks
                         GROUP BY sender_pubkey, message_id
                         ORDER BY MAX(updated_at) ASC LIMIT 1",
                        [],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;
                if let Some((old_sender, old_mid)) = oldest {
                    self.conn.execute(
                        "DELETE FROM nostr_media_chunks WHERE sender_pubkey = ?1 AND message_id = ?2",
                        params![old_sender, old_mid],
                    )?;
                }
            }
        }

        let chunk_body = if idx == 0 { chunk.body.as_str() } else { "" };
        self.conn.execute(
            "INSERT OR IGNORE INTO nostr_media_chunks(
                 sender_pubkey, message_id, chunk_idx, total_chunks,
                 sha256, file_name, mime, total_size, body, data, updated_at
             ) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                sender_pubkey,
                &chunk.message_id,
                idx as i64,
                total as i64,
                &chunk.descriptor.sha256,
                &chunk.descriptor.file_name,
                &chunk.descriptor.mime,
                chunk.descriptor.size as i64,
                chunk_body,
                raw,
                now_secs,
            ],
        )?;
        self.conn.execute(
            "UPDATE nostr_media_chunks SET updated_at = ?3 WHERE sender_pubkey = ?1 AND message_id = ?2",
            params![sender_pubkey, &chunk.message_id, now_secs],
        )?;

        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM nostr_media_chunks WHERE sender_pubkey = ?1 AND message_id = ?2",
            params![sender_pubkey, &chunk.message_id],
            |r| r.get(0),
        )?;
        if count < total as i64 {
            return Ok(None);
        }

        let rows: Vec<(i64, String, Vec<u8>)> = self.query_all(
            "SELECT chunk_idx, body, data FROM nostr_media_chunks
             WHERE sender_pubkey = ?1 AND message_id = ?2
             ORDER BY chunk_idx ASC",
            params![sender_pubkey, &chunk.message_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        if rows.len() != total {
            return Ok(None);
        }

        let mut combined = Vec::with_capacity(chunk.descriptor.size as usize);
        let mut body = String::new();
        for (i, (cidx, cbody, data)) in rows.into_iter().enumerate() {
            if cidx != i as i64 {
                return Ok(None);
            }
            if i == 0 && !cbody.is_empty() {
                body = cbody;
            }
            combined.extend_from_slice(&data);
        }
        // 所有片齐全后再校验并清理分片表，避免异常残片提前误删
        self.conn.execute(
            "DELETE FROM nostr_media_chunks WHERE sender_pubkey = ?1 AND message_id = ?2",
            params![sender_pubkey, &chunk.message_id],
        )?;
        if combined.len() as u64 != chunk.descriptor.size
            || sha256_hex(&combined) != chunk.descriptor.sha256
        {
            return Ok(None);
        }
        Ok(Some((
            chunk.message_id.clone(),
            body,
            chunk.descriptor.clone(),
            combined,
        )))
    }

    pub(crate) fn schedule_media_ref(&self, id: &str, now: i64) -> Result<(), StorageError> {
        if let Some(msg) = self.message_by_id(id)? {
            if !msg.outgoing
                && !msg.recalled
                && msg
                    .attachment_path
                    .as_deref()
                    .is_some_and(|p| !Path::new(p).is_file())
            {
                self.conn
                    .execute("UPDATE messages SET attachment_path=NULL WHERE id=?1", [id])?;
            }
        }
        self.conn.execute(
            "UPDATE attachment_manifests SET fetch_until = ?2 WHERE message_id = ?1
             AND EXISTS (SELECT 1 FROM messages WHERE id = ?1 AND outgoing = 0 AND recalled=0 AND attachment_path IS NULL)",
            params![id, now + NOSTR_MEDIA_CHUNK_TTL_SECS],
        )?;
        Ok(())
    }

    // 残片以最后活动时间为准，末片本身丢失也能恢复。已收到部分本体时只补缺片。
    pub(crate) fn pending_media_fetches(
        &self,
        account: &str,
        now: i64,
    ) -> Result<Vec<(String, String, String, bool)>, StorageError> {
        self.query_all(
            "SELECT c.sender_pubkey, c.message_id, c.sha256, 1
             FROM nostr_media_chunks c
             WHERE c.sender_pubkey <> ?1 AND c.updated_at >= ?2
               AND NOT EXISTS (SELECT 1 FROM messages m WHERE m.id = c.message_id
                   AND (m.outgoing = 1 OR m.recalled = 1 OR m.attachment_path IS NOT NULL))
             GROUP BY c.sender_pubkey, c.message_id HAVING MAX(c.updated_at) <= ?3
             UNION ALL
             SELECT a.sender_pubkey, a.message_id, a.sha256, 0
             FROM attachment_manifests a JOIN messages m ON a.message_id = m.id
             JOIN conversations v ON v.id = m.conversation_id
             WHERE a.fetch_until > 0 AND a.fetch_until >= ?4 AND a.sender_pubkey <> ?1
               AND m.outgoing = 0 AND m.recalled=0 AND m.attachment_path IS NULL AND v.request_state = 'accepted'
               AND m.conversation_id=a.conversation_id AND m.sender_id=a.sender_pubkey
               AND v.left_or_removed = 0 AND NOT EXISTS (SELECT 1 FROM nostr_media_chunks c
                   WHERE c.sender_pubkey = a.sender_pubkey AND c.message_id = a.message_id AND c.updated_at >= ?2)
             LIMIT 128",
            params![account, now - NOSTR_MEDIA_CHUNK_TTL_SECS, now - 3, now],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
    }

    /// 查询某条未收齐分片消息的缺失分片索引列表（用于缺片位图与选择性补发）。
    pub fn missing_nostr_media_chunks(
        &self,
        sender_pubkey: &str,
        message_id: &str,
    ) -> Result<Option<(String, u16, Vec<u16>)>, StorageError> {
        let meta: Option<(String, i64)> = self
            .conn
            .query_row(
                "SELECT sha256, total_chunks FROM nostr_media_chunks
                 WHERE sender_pubkey = ?1 AND message_id = ?2 LIMIT 1",
                params![sender_pubkey, message_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((sha256, total_i64)) = meta else {
            return Ok(None);
        };
        let Ok(total) = u16::try_from(total_i64) else {
            return Ok(None);
        };
        let mut present = std::collections::HashSet::new();
        {
            let mut stmt = self.conn.prepare(
                "SELECT chunk_idx FROM nostr_media_chunks
                 WHERE sender_pubkey = ?1 AND message_id = ?2",
            )?;
            let rows =
                stmt.query_map(params![sender_pubkey, message_id], |r| r.get::<_, i64>(0))?;
            for row in rows {
                if let Ok(idx) = u16::try_from(row?) {
                    present.insert(idx);
                }
            }
        }
        let missing: Vec<u16> = (0..total).filter(|i| !present.contains(i)).collect();
        if missing.is_empty() {
            Ok(None)
        } else {
            Ok(Some((sha256, total, missing)))
        }
    }

    /// 记录对端已确认持有某 SHA-256 媒体资源（供 Nostr 乐观引用跳过重复传输）。
    pub fn mark_peer_has_media(
        &self,
        peer_pubkey: &str,
        sha256: &str,
        now_secs: i64,
    ) -> Result<(), StorageError> {
        let sha = sha256.to_ascii_lowercase();
        if !crate::social::valid_avatar_sha256(&sha) || peer_pubkey.is_empty() {
            return Ok(());
        }
        self.conn.execute(
            "INSERT INTO peer_known_media(peer_pubkey, sha256, confirmed_at)
             VALUES(?1, ?2, ?3)
             ON CONFLICT(peer_pubkey, sha256) DO UPDATE SET confirmed_at = excluded.confirmed_at",
            params![peer_pubkey, sha, now_secs],
        )?;
        Ok(())
    }

    pub fn peer_has_media(&self, peer_pubkey: &str, sha256: &str) -> bool {
        let sha = sha256.to_ascii_lowercase();
        self.conn
            .query_row(
                "SELECT 1 FROM peer_known_media WHERE peer_pubkey = ?1 AND sha256 = ?2",
                params![peer_pubkey, sha],
                |_| Ok(()),
            )
            .optional()
            .ok()
            .flatten()
            .is_some()
    }

    pub fn unmark_peer_has_media(
        &self,
        peer_pubkey: &str,
        sha256: &str,
    ) -> Result<(), StorageError> {
        let sha = sha256.to_ascii_lowercase();
        self.conn.execute(
            "DELETE FROM peer_known_media WHERE peer_pubkey = ?1 AND sha256 = ?2",
            params![peer_pubkey, sha],
        )?;
        Ok(())
    }

    fn unique_quarantine_path(&self, name: &str) -> PathBuf {
        let base = self.media_dir.join(format!("{name}.corrupt"));
        if !base.exists() {
            return base;
        }
        for index in 1..1000 {
            let candidate = self.media_dir.join(format!("{name}.corrupt.{index}"));
            if !candidate.exists() {
                return candidate;
            }
        }
        self.media_dir
            .join(format!("{name}.corrupt.{}", crate::nostr::now_unix_secs()))
    }

    // 每次按实际所有者计算，删除、撤回、换头像都不需要维护第二份计数。
    pub(super) fn init_media_references(&self) -> Result<(), StorageError> {
        self.conn.execute_batch(
            "CREATE TEMP TABLE IF NOT EXISTS media_root(prefix TEXT PRIMARY KEY);
             DELETE FROM media_root;
             CREATE TEMP VIEW IF NOT EXISTS active_group_bots AS
                SELECT DISTINCT m.value AS peer, json_extract(b.v,'$.avatar_sha256') AS hash
                FROM conversations c JOIN json_each(CASE WHEN json_valid(c.members_json)
                    THEN c.members_json ELSE '[]' END) m
                JOIN kv_meta b ON b.k='group_bot:'||m.value
                WHERE c.kind='group' AND c.request_state='accepted' AND c.left_or_removed=0
                  AND json_valid(b.v) AND NOT EXISTS(SELECT 1 FROM contacts WHERE pubkey_hex=m.value);
             CREATE TEMP VIEW IF NOT EXISTS media_refs AS
                SELECT v AS hash, 'self' AS owner, 1 AS fixed FROM kv_meta WHERE k='avatar_sha256'
                UNION ALL SELECT avatar_sha256, 'contact:'||id, 1 FROM contacts
                  WHERE trust_state='mutual' AND avatar_sha256 IS NOT NULL
                UNION ALL SELECT hash, 'bot:'||peer, 1 FROM active_group_bots WHERE hash IS NOT NULL
                UNION ALL SELECT previous_avatar, 'previous:'||id, 1 FROM contacts
                  WHERE trust_state='mutual' AND previous_avatar IS NOT NULL
                  AND NOT EXISTS(SELECT 1 FROM media_blobs WHERE sha256=contacts.avatar_sha256)
                UNION ALL SELECT avatar_sha256, 'group:'||id, 1 FROM conversations
                  WHERE kind='group' AND request_state='accepted' AND left_or_removed=0 AND avatar_sha256 IS NOT NULL
                UNION ALL SELECT sha256, 'sticker:'||sha256, 1 FROM sticker_items
                UNION ALL SELECT b.sha256, 'sent:'||m.id, 1 FROM media_root r
                  JOIN media_blobs b JOIN messages m ON m.attachment_path=r.prefix||b.file_name
                  WHERE m.outgoing=1 AND m.recalled=0
                UNION ALL SELECT a.sha256, 'msg:'||m.id, 0 FROM attachment_manifests a
                  JOIN messages m ON m.id=a.message_id WHERE m.outgoing=0 AND m.recalled=0;"
        )?;
        self.conn.execute(
            "INSERT INTO media_root VALUES(?1)",
            [self.media_dir.join("").to_string_lossy()],
        )?;
        self.conn.execute(
            "INSERT OR IGNORE INTO attachment_manifests(message_id,conversation_id,sender_pubkey,sha256,size_bytes)
             SELECT m.id,m.conversation_id,m.sender_id,b.sha256,b.size_bytes
             FROM media_root r JOIN media_blobs b JOIN messages m ON m.attachment_path=r.prefix||b.file_name
             WHERE m.outgoing=0 AND m.recalled=0 AND length(m.sender_id)=64", [])?;
        Ok(())
    }

    pub(crate) fn release_media_pin(
        &self,
        sha: &str,
        excluded: Option<&str>,
        now: i64,
    ) -> Result<(), StorageError> {
        let held: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM media_refs WHERE hash=?1 AND fixed=1
             AND owner NOT LIKE 'sent:%' AND owner IS NOT ('group:'||?2))",
            params![sha, excluded],
            |r| r.get(0),
        )?;
        if !held {
            self.set_media_pinned(sha, false, now)?;
            self.prune_media_to_quota()?;
        }
        Ok(())
    }

    pub fn media_dir(&self) -> &Path {
        &self.media_dir
    }

    /// 按 SHA-256 查找本地已落盘校验的媒体文件，用于 P2P 并发请求去重与秒传跳过。
    pub fn find_media_by_sha256(&self, sha256: &str) -> Result<Option<PathBuf>, StorageError> {
        let row: Option<(String, i64)> = self
            .conn
            .query_row(
                "SELECT file_name, size_bytes FROM media_blobs WHERE sha256 = ?1",
                params![sha256],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((name, expected_size)) = row {
            if Path::new(&name).file_name().and_then(|s| s.to_str()) != Some(name.as_str()) {
                return Ok(None);
            }
            let p = self.media_dir.join(&name);
            match fs::metadata(&p) {
                Ok(meta)
                    if meta.len() == expected_size.max(0) as u64
                        && crate::crypto::compute_file_sha256(&p)? == sha256 =>
                {
                    return Ok(Some(p));
                }
                Ok(_) => fs::rename(&p, self.unique_quarantine_path(&name))?,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
            let _ = self.conn.execute(
                "UPDATE messages SET attachment_path = NULL WHERE attachment_path = ?1",
                params![p.to_string_lossy()],
            );
            self.conn
                .execute("DELETE FROM media_blobs WHERE sha256 = ?1", params![sha256])?;
            self.profiles_dirty.set(true);
        }
        Ok(None)
    }

    pub(crate) fn avatar_path(&self, sha256: Option<&str>) -> Option<String> {
        self.find_media_by_sha256(sha256?)
            .ok()
            .flatten()
            .map(|path| path.to_string_lossy().into_owned())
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
        if let Some(existing) = self.find_media_by_sha256(sha256)? {
            let incoming = self.media_dir.join(stored_file_name);
            if existing != incoming {
                let _ = fs::remove_file(&incoming);
                return self.touch_media_blob(sha256, now_secs);
            }
        }
        self.conn.execute(
            "INSERT INTO media_blobs(sha256, file_name, size_bytes, last_used_at)
             VALUES(?1, ?2, ?3, ?4)
             ON CONFLICT(sha256) DO UPDATE SET last_used_at = excluded.last_used_at,
                file_name = excluded.file_name, size_bytes = excluded.size_bytes",
            params![sha256, stored_file_name, size_bytes as i64, now_secs],
        )?;
        self.evict_media(Some(self.media_quota_bytes), Some(sha256))
    }

    pub fn list_media_blobs(&self) -> Result<Vec<(String, String)>, StorageError> {
        self.query_all(
            "SELECT sha256, file_name FROM media_blobs ORDER BY last_used_at DESC",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
    }

    /// 将媒体/附件按 SHA-256 存入内容寻址目录并自动执行 LRU 配额裁剪。
    pub fn store_media_blob(
        &self,
        file_name: &str,
        bytes: &[u8],
        now_secs: i64,
    ) -> Result<PathBuf, StorageError> {
        let hash = sha256_hex(bytes);
        if let Some(path) = self.find_media_by_sha256(&hash)? {
            self.touch_media_blob(&hash, now_secs)?;
            return Ok(path);
        }
        let stored_name = crate::p2p::safe_media_filename(&hash, file_name);
        let path = self.media_dir.join(&stored_name);
        let valid_existing =
            || crate::crypto::compute_file_sha256(&path).is_ok_and(|actual| actual == hash);
        if !valid_existing() {
            let mut rnd = [0u8; 6];
            rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut rnd);
            let tmp = self.media_dir.join(format!(
                "{hash}.{}.{}.part",
                std::process::id(),
                hex::encode(rnd)
            ));
            fs::write(&tmp, bytes)?;
            if fs::rename(&tmp, &path).is_err() {
                // 并发写入或 Windows 已存在有效文件时复用现有目标，绝不先删活文件
                if valid_existing() {
                    let _ = fs::remove_file(&tmp);
                } else {
                    let _ = fs::remove_file(&path);
                    if let Err(retry_err) = fs::rename(&tmp, &path) {
                        let _ = fs::remove_file(&tmp);
                        return Err(retry_err.into());
                    }
                }
            }
        }
        self.register_verified_media_file(&hash, &stored_name, bytes.len() as u64, now_secs)?;
        Ok(path)
    }

    pub fn set_media_quota_bytes(&mut self, quota_bytes: u64) -> Result<(), StorageError> {
        self.media_quota_bytes = quota_bytes.max(16 * 1024 * 1024);
        self.set_meta("media_quota_bytes", &self.media_quota_bytes.to_string())?;
        self.prune_media_to_quota()
    }

    pub fn prune_media_to_quota(&self) -> Result<(), StorageError> {
        self.evict_media(Some(self.media_quota_bytes), None)
    }

    pub fn clear_media_cache(&self) -> Result<(), StorageError> {
        self.evict_media(None, None)
    }

    fn evict_media(&self, quota: Option<u64>, pending: Option<&str>) -> Result<(), StorageError> {
        let mut total = self.media_bytes()?;
        if quota.is_some_and(|limit| total <= limit) {
            return Ok(());
        }

        let rows: Vec<(String, String, u64)> = self.query_all(
            "SELECT sha256, file_name, size_bytes FROM media_blobs
             WHERE pinned = 0 AND sha256 IS NOT ?1
               AND sha256 NOT IN (SELECT hash FROM media_refs WHERE fixed=1 AND hash IS NOT NULL)
             ORDER BY last_used_at ASC",
            params![pending],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get::<_, i64>(2)?.max(0) as u64,
                ))
            },
        )?;
        for (hash, filename, size) in rows {
            if Path::new(&filename).file_name().and_then(|s| s.to_str()) != Some(filename.as_str())
            {
                continue;
            }

            if quota.is_some_and(|limit| total <= limit) {
                break;
            }
            if let Err(error) = fs::remove_file(self.media_dir.join(&filename)) {
                if error.kind() != std::io::ErrorKind::NotFound {
                    return Err(error.into());
                }
            }
            self.conn
                .execute("DELETE FROM media_blobs WHERE sha256 = ?1", params![hash])?;
            self.conn.execute(
                "UPDATE messages SET attachment_path = NULL WHERE attachment_path = ?1",
                params![self.media_dir.join(&filename).to_string_lossy()],
            )?;
            total = total.saturating_sub(size);
        }
        Ok(())
    }

    pub fn clear_missing_attachment_paths(&self) -> Result<(), StorageError> {
        for (id, path) in self.attachment_paths()? {
            if !Path::new(&path).exists() {
                self.conn.execute(
                    "UPDATE messages SET attachment_path = NULL WHERE id = ?1",
                    params![id],
                )?;
            }
        }
        Ok(())
    }

    pub(super) fn media_bytes(&self) -> Result<u64, StorageError> {
        Ok(self.conn.query_row(
            "SELECT COALESCE(SUM(size_bytes), 0) FROM media_blobs",
            [],
            |row| Ok(row.get::<_, i64>(0)?.max(0) as u64),
        )?)
    }
}
