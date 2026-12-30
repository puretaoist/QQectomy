use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxTask {
    pub message_id: String,
    pub conversation_id: String,
    pub attempts: u32,
}

impl Storage {
    pub fn enqueue_outbox_task(&self, message_id: &str, now: i64) -> Result<(), StorageError> {
        self.conn.execute(
            "INSERT OR IGNORE INTO outbox_tasks(
                message_id, conversation_id, attempts, next_attempt_at, status, updated_at
             )
             SELECT id, conversation_id, 0, ?2, 'pending', ?2
             FROM messages
             WHERE id = ?1 AND outgoing = 1 AND transport = 'nostr' AND status = 'failed'
               AND (attachment_name IS NULL OR (attachment_path IS NOT NULL
                    AND attachment_size BETWEEN 1 AND ?3))",
            params![
                message_id,
                now,
                crate::p2p::SMALL_MEDIA_NOSTR_LIMIT_BYTES as i64
            ],
        )?;
        Ok(())
    }

    pub fn claim_due_outbox(
        &self,
        now: i64,
        max_attempts: u32,
    ) -> Result<Vec<OutboxTask>, StorageError> {
        let due = self.query_all(
            "SELECT message_id, conversation_id, attempts
             FROM outbox_tasks
             WHERE status IN ('pending', 'retry')
               AND next_attempt_at <= ?1
               AND attempts < ?2
             ORDER BY next_attempt_at ASC
             LIMIT 4",
            params![now, max_attempts as i64],
            |r| {
                Ok(OutboxTask {
                    message_id: r.get(0)?,
                    conversation_id: r.get(1)?,
                    attempts: r.get::<_, i64>(2)?.max(0) as u32,
                })
            },
        )?;
        let mut claimed = Vec::new();
        for task in due {
            let changed = self.conn.execute(
                "UPDATE outbox_tasks
                 SET status = 'running', attempts = attempts + 1, updated_at = ?2
                 WHERE message_id = ?1 AND status IN ('pending', 'retry')",
                params![task.message_id, now],
            )?;
            if changed == 1 {
                claimed.push(task);
            }
        }
        Ok(claimed)
    }

    pub fn finish_outbox_task(
        &self,
        message_id: &str,
        error: Option<&str>,
        retry_delay_secs: Option<i64>,
    ) -> Result<(), StorageError> {
        match retry_delay_secs {
            None => {
                self.conn.execute(
                    "DELETE FROM outbox_tasks WHERE message_id = ?1",
                    params![message_id],
                )?;
            }
            Some(delay) => {
                self.conn.execute(
                    "UPDATE outbox_tasks
                     SET status = 'retry', next_attempt_at = ?2, last_error = ?3,
                         updated_at = ?4
                     WHERE message_id = ?1",
                    params![message_id, now_unix() + delay.max(5), error, now_unix()],
                )?;
            }
        }
        Ok(())
    }

    pub fn reset_stale_outbox(&self, now: i64) -> Result<(), StorageError> {
        self.conn.execute(
            "UPDATE outbox_tasks
             SET status = 'retry', next_attempt_at = ?1
             WHERE status = 'running' AND updated_at < ?1 - 60",
            params![now],
        )?;
        Ok(())
    }

    /// 中继重连恢复或回到前台时，立刻提前所有待重试 Outbox 任务，消除 15~600s 静默等待。
    pub fn expedite_outbox(&self, now: i64) -> Result<usize, StorageError> {
        Ok(self.conn.execute(
            "UPDATE outbox_tasks
             SET next_attempt_at = ?1, updated_at = ?1
             WHERE status IN ('pending', 'retry') AND next_attempt_at > ?1",
            params![now],
        )?)
    }

    pub fn cancel_outbox_for_conversation(
        &self,
        conversation_id: &str,
    ) -> Result<usize, StorageError> {
        Ok(self.conn.execute(
            "DELETE FROM outbox_tasks WHERE conversation_id = ?1",
            params![conversation_id],
        )?)
    }
}

fn now_unix() -> i64 {
    crate::nostr::now_unix_secs()
}
