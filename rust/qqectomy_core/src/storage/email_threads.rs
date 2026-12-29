use super::*;

impl Storage {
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
}
