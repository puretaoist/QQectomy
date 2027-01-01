//! 账号数据库仅保留调用来源摘要与时间，不写提示词、模型配置或回复正文。
use super::*;

impl Storage {
    pub(crate) fn bot_invocation_count(&self, bot: &str, day: i64) -> Result<u32, StorageError> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM bot_invocations WHERE bot = ?1 AND started >= ?2 AND started < ?3",
            params![bot, day * 86400, (day + 1) * 86400],
            |row| row.get(0),
        )?)
    }

    pub(crate) fn claim_bot_invocation(
        &self,
        bot: &str,
        source: &str,
        limit: u32,
        now: i64,
    ) -> Result<u32, StorageError> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM bot_invocations WHERE started < ?1",
            [now.saturating_sub(86400)],
        )?;
        let used = self.bot_invocation_count(bot, now.div_euclid(86400))?;
        if limit > 0 && used >= limit {
            return Err(StorageError::Invalid(
                "该 Bot 今日模型调用额度已用完".into(),
            ));
        }
        if tx.execute(
            "INSERT OR IGNORE INTO bot_invocations(source,bot,started) VALUES(?1,?2,?3)",
            params![source, bot, now],
        )? == 0
        {
            return Err(StorageError::Invalid("该消息已调用模型".into()));
        }
        tx.commit()?;
        Ok(used + 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bot_claims_survive_restart_and_roll_over_at_midnight() {
        let dir = std::env::temp_dir().join(format!("qqectomy_claim_{}", rand::random::<u64>()));
        let store = Storage::open(&dir).unwrap();
        assert_eq!(
            store.claim_bot_invocation("a", "first", 1, 86399).unwrap(),
            1
        );
        drop(store);
        let store = Storage::open(&dir).unwrap();
        assert!(store.claim_bot_invocation("a", "second", 1, 86399).is_err());
        assert!(store.claim_bot_invocation("a", "first", 1, 86400).is_err());
        assert_eq!(
            store.claim_bot_invocation("a", "second", 1, 86400).unwrap(),
            1
        );
        drop(store);
        let _ = fs::remove_dir_all(dir);
    }
}
