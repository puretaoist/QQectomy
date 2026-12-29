use super::{EchoEngine, EngineLock};
use crate::models::RoutePreference;
use serde_json::{json, Value};

impl EchoEngine {
    pub(super) fn cmd_list_conversations(&self) -> Result<Value, String> {
        let list = self
            .storage
            .guard()
            .list_conversations()
            .map_err(|e| e.to_string())?;
        Ok(serde_json::to_value(list).unwrap())
    }

    pub(super) fn cmd_set_route_preference(
        &self,
        conversation_id: String,
        route: RoutePreference,
    ) -> Result<Value, String> {
        self.storage
            .guard()
            .set_conversation_route(&conversation_id, route)
            .map_err(|e| e.to_string())?;
        Ok(json!({ "conversation_id": conversation_id, "route": route }))
    }

    pub(super) fn cmd_list_messages(
        &self,
        conversation_id: String,
        before_ts: Option<i64>,
        limit: Option<usize>,
    ) -> Result<Value, String> {
        let list = self
            .storage
            .guard()
            .list_messages(&conversation_id, before_ts, limit.unwrap_or(50))
            .map_err(|e| e.to_string())?;
        Ok(serde_json::to_value(list).unwrap())
    }

    pub(super) fn cmd_search_messages(
        &self,
        query: String,
        limit: Option<usize>,
    ) -> Result<Value, String> {
        let list = self
            .storage
            .guard()
            .search_messages(&query, limit.unwrap_or(40))
            .map_err(|e| e.to_string())?;
        Ok(serde_json::to_value(list).unwrap())
    }

    pub(super) fn cmd_mark_read(&self, conversation_id: String) -> Result<Value, String> {
        self.storage
            .guard()
            .mark_conversation_read(&conversation_id)
            .map_err(|e| e.to_string())?;
        Ok(json!({ "ok": true }))
    }
}
