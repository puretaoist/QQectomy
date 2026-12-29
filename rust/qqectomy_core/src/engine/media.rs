use super::{EchoEngine, EngineLock};
use crate::models::StorageStats;
use serde_json::{json, Value};

impl EchoEngine {
    pub(super) fn cmd_get_storage_stats(&self) -> Result<Value, String> {
        let stats: StorageStats = self.storage.guard().stats().map_err(|e| e.to_string())?;
        Ok(serde_json::to_value(stats).unwrap())
    }

    pub(super) fn cmd_set_media_quota_mb(&self, quota_mb: u64) -> Result<Value, String> {
        let bytes = quota_mb.max(16) * 1024 * 1024;
        self.storage
            .guard()
            .set_media_quota_bytes(bytes)
            .map_err(|e| e.to_string())?;
        Ok(json!({ "quota_mb": quota_mb.max(16) }))
    }

    pub(super) fn cmd_clear_media_cache(&self) -> Result<Value, String> {
        self.storage
            .guard()
            .clear_media_cache()
            .map_err(|e| e.to_string())?;
        Ok(json!({ "cleared": true }))
    }
}
