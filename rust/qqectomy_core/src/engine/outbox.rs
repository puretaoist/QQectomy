use super::{delivery::SendIntent, EchoEngine, EngineLock};
use crate::models::{MessageStatus, RoutePreference};
use crate::nostr::now_unix_secs;
use serde_json::Value;
use std::time::Duration;

const MAX_AUTO_ATTEMPTS: u32 = 4;

impl EchoEngine {
    pub(super) fn spawn_outbox_worker(&self) {
        let storage = self.storage.clone();
        let events = self.events.clone();
        let active_dir = self.active_account_dir.clone();
        let wakeup = self.outbox_wakeup.clone();
        let nostr_pool = self.nostr_pool.clone();
        let sender = self.send_context();
        self.rt.spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(15));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    _ = interval.tick() => {}
                    _ = wakeup.notified() => {}
                }
                // 离线无任何可用中继时不领取并消耗自动重试次数，待任一中继连上后由 on_status 立刻唤醒
                if !nostr_pool
                    .guard()
                    .as_ref()
                    .is_some_and(|p| p.connected_count() > 0)
                {
                    continue;
                }
                let now = now_unix_secs();
                let expected_media = active_dir.guard().join("media");
                if storage.guard().media_dir() != expected_media.as_path() {
                    continue;
                }
                let tasks = {
                    let store = storage.guard();
                    let _ = store.reset_stale_outbox(now);
                    store.claim_due_outbox(now, MAX_AUTO_ATTEMPTS)
                };
                let Ok(tasks) = tasks else {
                    continue;
                };
                for task in tasks {
                    if storage.guard().media_dir() != expected_media.as_path() {
                        break;
                    }
                    let pending = storage
                        .guard()
                        .message_by_id(&task.message_id)
                        .ok()
                        .flatten();
                    let Some(msg) = pending else {
                        let _ = storage
                            .guard()
                            .finish_outbox_task(&task.message_id, None, None);
                        continue;
                    };
                    if msg.status != MessageStatus::Failed
                        || (msg.attachment_name.is_some()
                            && (msg.transport != crate::models::TransportKind::Nostr
                                || msg.attachment_path.is_none()
                                || !(1..=crate::p2p::SMALL_MEDIA_NOSTR_LIMIT_BYTES as i64)
                                    .contains(&msg.attachment_size)))
                        || msg.conversation_id.starts_with("self:")
                        || msg.conversation_id.starts_with("mail:")
                    {
                        let _ = storage
                            .guard()
                            .finish_outbox_task(&task.message_id, None, None);
                        continue;
                    }
                    let rejected_conv = {
                        let st = storage.guard();
                        match st.get_conversation(&msg.conversation_id).ok().flatten() {
                            None => true,
                            Some(conv) => {
                                conv.request_state == "rejected"
                                    || conv.left_or_removed
                                    || (conv.kind == crate::models::ConversationKind::Direct
                                        && st
                                            .is_blocked_sender(
                                                conv.peer_pubkey.as_deref(),
                                                conv.peer_email.as_deref(),
                                            )
                                            .unwrap_or(false))
                            }
                        }
                    };
                    if rejected_conv {
                        let _ = storage
                            .guard()
                            .finish_outbox_task(&task.message_id, None, None);
                        continue;
                    }
                    // 自动重试固定走 Nostr，避免超时边界自动转邮箱造成重复邮件；手动重试才重新评估全路由。
                    let retry = sender.send_with_intent(
                        msg.conversation_id.clone(),
                        msg.body.clone(),
                        msg.attachment_path.clone(),
                        msg.attachment_name.clone(),
                        Some(RoutePreference::ForceNostr),
                        SendIntent::Retry(msg.id.clone()),
                        Some(&expected_media),
                        true,
                        None,
                    );
                    let store = storage.guard();
                    if store.media_dir() != expected_media.as_path() {
                        break;
                    }
                    match retry {
                        Ok(_) => {
                            // 已重新进入在途投递：成功回执会删任务；无回执时 45s 兜底再试（与 30s Batch 超时匹配）。
                            let _ = store.finish_outbox_task(&task.message_id, None, Some(45));
                        }
                        Err(error) => {
                            // 手动重试可能已抢先取得发送权，不能把它的状态改回失败。
                            if !matches!(store.message_by_id(&msg.id),
                                Ok(Some(current)) if current.status == MessageStatus::Failed)
                            {
                                continue;
                            }
                            let status = MessageStatus::Failed;
                            let delay = Some(match task.attempts + 1 {
                                1 => 10,
                                2 => 30,
                                _ => 120,
                            });
                            if let Ok(Some(updated)) = store.update_message_status(
                                &msg.id,
                                status,
                                msg.transport,
                                Some(&error),
                                None,
                            ) {
                                EchoEngine::push_event(
                                    &events,
                                    crate::models::CoreEvent::MessageUpdated { message: updated },
                                );
                            }
                            let _ = store.finish_outbox_task(&msg.id, Some(&error), delay);
                        }
                    }
                }
            }
        });
    }

    pub(super) fn cmd_retry_message(&self, message_id: String) -> Result<Value, String> {
        let store = self.storage.guard();
        let account_media = store.media_dir().to_owned();
        let msg = store
            .message_by_id(message_id.trim())
            .map_err(|e| e.to_string())?
            .filter(|m| m.outgoing)
            .ok_or_else(|| "原消息不存在".to_string())?;
        drop(store);
        if matches!(msg.status, MessageStatus::Delivered | MessageStatus::Read) {
            return Ok(serde_json::to_value(msg).unwrap());
        }
        if !matches!(
            msg.status,
            MessageStatus::Failed | MessageStatus::Unconfirmed
        ) {
            return Err("消息正在投递或已被接收，请稍后再试".to_string());
        }
        if msg.attachment_name.is_some() && msg.attachment_path.is_none() {
            return Err("原附件已被缓存清理，无法重新发送文件（文字也不会重复发出）".to_string());
        }
        self.send_context().send_with_intent(
            msg.conversation_id,
            msg.body,
            msg.attachment_path,
            msg.attachment_name,
            Some(RoutePreference::Auto),
            SendIntent::Retry(msg.id),
            Some(&account_media),
            true,
            None,
        )
    }
}
