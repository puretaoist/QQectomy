use super::*;

impl Storage {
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

    pub(crate) fn has_active_group_avatar(
        &self,
        hash: &str,
        excluded: Option<&str>,
    ) -> Result<bool, StorageError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM conversations
             WHERE kind = 'group' AND request_state = 'accepted' AND left_or_removed = 0
               AND avatar_sha256 = ?1 AND id IS NOT ?2)",
            params![hash, excluded],
            |row| row.get(0),
        )?)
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
            let p = self.media_dir.join(&name);
            match fs::metadata(&p) {
                Ok(meta) => {
                    if meta.len() == expected_size.max(0) as u64
                        && crate::crypto::compute_file_sha256(&p)? == sha256
                    {
                        return Ok(Some(p));
                    }
                    let quarantine = self.unique_quarantine_path(&name);
                    if let Err(rename_err) = fs::rename(&p, &quarantine) {
                        return Err(rename_err.into());
                    }
                    let _ = self.conn.execute(
                        "UPDATE messages SET attachment_path = NULL WHERE attachment_path = ?1",
                        params![p.to_string_lossy()],
                    );
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    let _ = self.conn.execute(
                        "UPDATE messages SET attachment_path = NULL WHERE attachment_path = ?1",
                        params![p.to_string_lossy()],
                    );
                }
                Err(e) => return Err(e.into()),
            }
            self.conn
                .execute("DELETE FROM media_blobs WHERE sha256 = ?1", params![sha256])?;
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
        let safe_ext = Path::new(file_name)
            .extension()
            .and_then(|s| s.to_str())
            .filter(|s| s.len() <= 10 && s.chars().all(|c| c.is_ascii_alphanumeric()))
            .unwrap_or("bin");
        let stored_name = format!("{hash}.{safe_ext}");
        let path = self.media_dir.join(&stored_name);
        let valid_existing = fs::read(&path)
            .ok()
            .is_some_and(|existing| sha256_hex(&existing) == hash);
        if !valid_existing {
            let mut rnd = [0u8; 6];
            rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut rnd);
            let tmp = self.media_dir.join(format!(
                "{hash}.{}.{}.part",
                std::process::id(),
                hex::encode(rnd)
            ));
            fs::write(&tmp, bytes)?;
            if let Err(err) = fs::rename(&tmp, &path) {
                // 并发写入或 Windows 已存在有效文件时复用现有目标，绝不先删活文件
                let already_valid = fs::read(&path)
                    .ok()
                    .is_some_and(|existing| sha256_hex(&existing) == hash);
                if already_valid {
                    let _ = fs::remove_file(&tmp);
                } else {
                    let _ = fs::remove_file(&path);
                    if let Err(retry_err) = fs::rename(&tmp, &path) {
                        let _ = fs::remove_file(&tmp);
                        return Err(retry_err.into());
                    }
                    let _ = err;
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

        let outgoing_files: std::collections::HashSet<String> = {
            let mut stmt = self.conn.prepare(
                "SELECT attachment_path FROM messages
                 WHERE outgoing = 1 AND attachment_path IS NOT NULL",
            )?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            rows.filter_map(|r| r.ok())
                .filter_map(|p| {
                    Path::new(&p)
                        .file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                })
                .collect()
        };
        let mut stmt = self.conn.prepare(
            "SELECT sha256, file_name, size_bytes FROM media_blobs
             WHERE pinned = 0 AND sha256 IS NOT ?1
               AND sha256 NOT IN (
                   SELECT v FROM kv_meta WHERE k = 'avatar_sha256'
                   UNION ALL
                   SELECT avatar_sha256 FROM contacts
                   WHERE trust_state = 'mutual' AND avatar_sha256 IS NOT NULL
                   UNION ALL
                   SELECT avatar_sha256 FROM conversations
                   WHERE kind = 'group' AND request_state = 'accepted'
                     AND left_or_removed = 0 AND avatar_sha256 IS NOT NULL
                   UNION ALL
                   SELECT sha256 FROM sticker_items
               )
             ORDER BY last_used_at ASC",
        )?;
        let rows: Vec<(String, String, u64)> = stmt
            .query_map(params![pending], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get::<_, i64>(2)?.max(0) as u64,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .filter(|(_, filename, _)| !outgoing_files.contains(filename))
            .collect();
        for (hash, filename, size) in rows {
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
        let rows: Vec<(String, String)> = {
            let mut stmt = self.conn.prepare(
                "SELECT id, attachment_path FROM messages WHERE attachment_path IS NOT NULL",
            )?;
            let mapped = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            mapped.collect::<Result<_, _>>()?
        };
        for (id, path) in rows {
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
