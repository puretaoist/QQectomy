use super::*;

impl Storage {
    pub fn get_meta(&self, key: &str) -> Result<Option<String>, StorageError> {
        Ok(self
            .conn
            .query_row("SELECT v FROM kv_meta WHERE k = ?1", params![key], |r| {
                r.get(0)
            })
            .optional()?)
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<(), StorageError> {
        self.conn.execute(
            "INSERT INTO kv_meta(k, v) VALUES(?1, ?2)
             ON CONFLICT(k) DO UPDATE SET v = excluded.v",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn delete_meta(&self, key: &str) -> Result<(), StorageError> {
        self.conn
            .execute("DELETE FROM kv_meta WHERE k = ?1", params![key])?;
        Ok(())
    }

    pub fn load_email_config(&self) -> Result<EmailConfig, StorageError> {
        match self.get_meta("email_config")? {
            Some(raw) => Ok(serde_json::from_str(&raw)?),
            None => Ok(EmailConfig::default()),
        }
    }

    pub fn save_email_config(&self, cfg: &EmailConfig) -> Result<(), StorageError> {
        let raw = serde_json::to_string(cfg)?;
        self.set_meta("email_config", &raw)
    }

    pub fn list_relays(&self) -> Result<Vec<RelayStatus>, StorageError> {
        let mut stmt = self
            .conn
            .prepare("SELECT url, enabled FROM relays ORDER BY url ASC")?;
        let rows = stmt.query_map([], |r| {
            Ok(RelayStatus {
                url: r.get(0)?,
                enabled: r.get::<_, i64>(1)? != 0,
                connected: false,
                last_error: None,
                rtt_ms: None,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn upsert_relay(&self, url: &str, enabled: bool) -> Result<(), StorageError> {
        self.conn.execute(
            "INSERT INTO relays(url, enabled) VALUES(?1, ?2)
             ON CONFLICT(url) DO UPDATE SET enabled = excluded.enabled",
            params![url.trim(), if enabled { 1 } else { 0 }],
        )?;
        Ok(())
    }

    pub fn remove_relay(&self, url: &str) -> Result<(), StorageError> {
        self.conn
            .execute("DELETE FROM relays WHERE url = ?1", params![url.trim()])?;
        Ok(())
    }
}
