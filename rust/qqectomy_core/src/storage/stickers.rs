use super::*;
use crate::media_codec::validate_sticker_media;
use crate::models::StickerItem;
use crate::social::valid_avatar_sha256;

const MAX_STICKER_STORED_BYTES: usize = 512 * 1024;
const MAX_AUTO_SAVED_STICKERS: i64 = 200;

impl Storage {
    pub fn sticker_exists(&self, sha256: &str) -> bool {
        let sha = sha256.to_ascii_lowercase();
        self.conn
            .query_row(
                "SELECT 1 FROM sticker_items WHERE sha256 = ?1",
                params![sha],
                |_| Ok(()),
            )
            .optional()
            .ok()
            .flatten()
            .is_some()
    }

    fn sticker_usage(&self, sha256: &str) -> (i64, i64) {
        self.conn
            .query_row(
                "SELECT uses, last_used FROM sticker_items WHERE sha256 = ?1",
                params![sha256],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .ok()
            .flatten()
            .unwrap_or((0, 0))
    }

    fn sticker_count(&self) -> i64 {
        self.conn
            .query_row("SELECT COUNT(*) FROM sticker_items", [], |r| r.get(0))
            .unwrap_or(0)
    }

    pub fn list_stickers(&self, limit: usize) -> Result<Vec<StickerItem>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT sha256, mime, uses, last_used FROM sticker_items
             ORDER BY last_used DESC, created_at DESC LIMIT ?1",
        )?;
        let lim = limit.clamp(1, 500) as i64;
        let rows = stmt.query_map(params![lim], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (sha256, mime, uses, last_used) = row?;
            let path = self
                .find_media_by_sha256(&sha256)?
                .map(|p| p.to_string_lossy().into_owned());
            out.push(StickerItem {
                sha256,
                mime,
                path,
                uses,
                last_used,
            });
        }
        Ok(out)
    }

    pub fn save_sticker_blob(
        &self,
        sha256: &str,
        _mime: &str,
        bytes: &[u8],
        now_secs: i64,
    ) -> Result<StickerItem, StorageError> {
        let sha = sha256.to_ascii_lowercase();
        if !valid_avatar_sha256(&sha)
            || bytes.is_empty()
            || bytes.len() > MAX_STICKER_STORED_BYTES
            || sha256_hex(bytes) != sha
        {
            return Err(StorageError::Invalid("贴纸哈希或大小不合法".into()));
        }
        let (ext, detected_mime, _, _) =
            validate_sticker_media(bytes).map_err(StorageError::Invalid)?;
        let path = self.store_media_blob(&format!("sticker_{sha}.{ext}"), bytes, now_secs)?;
        self.conn.execute(
            "INSERT INTO sticker_items(sha256, mime, uses, last_used, created_at)
             VALUES(?1, ?2, 0, 0, ?3)
             ON CONFLICT(sha256) DO UPDATE SET mime = excluded.mime",
            params![sha, detected_mime, now_secs],
        )?;
        self.set_media_pinned(&sha, true, now_secs)?;
        let (uses, last_used) = self.sticker_usage(&sha);
        Ok(StickerItem {
            sha256: sha,
            mime: detected_mime.to_owned(),
            path: Some(path.to_string_lossy().into_owned()),
            uses,
            last_used,
        })
    }

    /// 收到好友贴纸时自动入库并固定；已存在时若物理文件缺失/损坏则自动修复，且不改动排序权重。
    pub fn auto_save_received_sticker(&self, bytes: &[u8], now_secs: i64) -> Option<StickerItem> {
        if bytes.is_empty() || bytes.len() > MAX_STICKER_STORED_BYTES {
            return None;
        }
        let (ext, detected_mime, _, _) = validate_sticker_media(bytes).ok()?;
        let sha = sha256_hex(bytes);
        if self.sticker_exists(&sha) {
            let path = match self.find_media_by_sha256(&sha).ok().flatten() {
                Some(p) => Some(p),
                None => self
                    .store_media_blob(&format!("sticker_{sha}.{ext}"), bytes, now_secs)
                    .ok(),
            };
            let _ = self.set_media_pinned(&sha, true, now_secs);
            let (uses, last_used) = self.sticker_usage(&sha);
            return Some(StickerItem {
                sha256: sha,
                mime: detected_mime.to_owned(),
                path: path.map(|p| p.to_string_lossy().into_owned()),
                uses,
                last_used,
            });
        }
        if self.sticker_count() >= MAX_AUTO_SAVED_STICKERS {
            return None;
        }
        self.save_sticker_blob(&sha, detected_mime, bytes, now_secs)
            .ok()
    }

    pub fn touch_sticker_use(&self, sha256: &str, now_secs: i64) -> Result<(), StorageError> {
        let sha = sha256.to_ascii_lowercase();
        self.conn.execute(
            "UPDATE sticker_items SET uses = uses + 1, last_used = ?2 WHERE sha256 = ?1",
            params![sha, now_secs],
        )?;
        Ok(())
    }

    /// 供加密备份恢复还原贴纸记录及其使用频次与固定保护。
    pub fn restore_sticker_item(
        &self,
        item: &StickerItem,
        now_secs: i64,
    ) -> Result<(), StorageError> {
        let sha = item.sha256.to_ascii_lowercase();
        if !valid_avatar_sha256(&sha) {
            return Ok(());
        }
        if self.find_media_by_sha256(&sha)?.is_none() {
            return Ok(());
        }
        self.conn.execute(
            "INSERT INTO sticker_items(sha256, mime, uses, last_used, created_at)
             VALUES(?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(sha256) DO UPDATE SET
                mime = excluded.mime,
                uses = MAX(sticker_items.uses, excluded.uses),
                last_used = MAX(sticker_items.last_used, excluded.last_used)",
            params![sha, item.mime, item.uses.max(0), item.last_used.max(0), now_secs],
        )?;
        self.set_media_pinned(&sha, true, now_secs)?;
        Ok(())
    }

    pub fn delete_sticker(&self, sha256: &str, now_secs: i64) -> Result<(), StorageError> {
        let sha = sha256.to_ascii_lowercase();
        self.conn.execute(
            "DELETE FROM sticker_items WHERE sha256 = ?1",
            params![sha],
        )?;
        let still_avatar = self
            .get_meta("avatar_sha256")
            .ok()
            .flatten()
            .as_deref()
            == Some(sha.as_str())
            || self.has_active_group_avatar(&sha, None).unwrap_or(false)
            || self
                .list_contacts()
                .unwrap_or_default()
                .iter()
                .any(|c| c.trust_state == "mutual" && c.avatar_sha256.as_deref() == Some(sha.as_str()));
        if !still_avatar {
            self.set_media_pinned(&sha, false, now_secs)?;
            let _ = self.prune_media_to_quota();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{is_sticker_attachment_name, Message, MessageStatus, TransportKind};
    use crate::social::test_avatar_png;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn sticker_store_pins_and_protects_from_cache_eviction() {
        let dir = std::env::temp_dir().join(format!(
            "qqe_sticker_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut s = Storage::open(&dir).unwrap();
        let mut fake_png = b"\x89PNG\r\n\x1a\n".to_vec();
        fake_png.extend_from_slice(&[1u8; 64]);
        assert!(s
            .save_sticker_blob(&sha256_hex(&fake_png), "image/png", &fake_png, 9)
            .is_err());

        let png = test_avatar_png(64, 48);
        let item = s
            .save_sticker_blob(&sha256_hex(&png), "image/png", &png, 10)
            .unwrap();
        let path = item.path.clone().unwrap();
        s.media_quota_bytes = 1;
        s.prune_media_to_quota().unwrap();
        assert!(std::path::Path::new(&path).exists());
        assert_eq!(s.list_stickers(20).unwrap().len(), 1);
        s.touch_sticker_use(&item.sha256, 15).unwrap();
        let re_saved = s.auto_save_received_sticker(&png, 16).unwrap();
        assert_eq!(re_saved.uses, 1);
        assert_eq!(re_saved.last_used, 15);

        s.conn
            .execute(
                "INSERT INTO conversations(id, kind, title) VALUES('dm:1', 'direct', 'P')",
                [],
            )
            .unwrap();
        s.insert_message(&Message {
            id: "m-sticker".into(),
            conversation_id: "dm:1".into(),
            sender_id: "peer".into(),
            sender_name: "P".into(),
            body: String::new(),
            transport: TransportKind::Nostr,
            encrypted: true,
            outgoing: false,
            status: MessageStatus::Sent,
            created_at: 11,
            attachment_name: Some(format!("sticker_{}.png", item.sha256)),
            attachment_path: Some(path),
            attachment_size: png.len() as i64,
            error: None,
            fallback_reason: None,
            ..Message::default()
        })
        .unwrap();
        let loaded = s.message_by_id("m-sticker").unwrap().unwrap();
        assert!(is_sticker_attachment_name(
            loaded.attachment_name.as_deref().unwrap()
        ));
        assert_eq!(
            s.get_conversation("dm:1").unwrap().unwrap().last_message,
            "[表情]"
        );

        s.delete_sticker(&item.sha256, 12).unwrap();
        assert!(s.list_stickers(20).unwrap().is_empty());
        assert!(!is_sticker_attachment_name("sticker_bad.png"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
