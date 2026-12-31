use super::batches::{Batch, RelayFailureKind};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

const WAIT: Duration = Duration::from_secs(5);
const TRANSIENT_RETRY_WAIT: Duration = Duration::from_secs(2);
const MAX_TRACKED_RECEIPTS: usize = 2048;
const MAX_RETRIES_PER_POLL: usize = 12;
const MAX_RETRY_ATTEMPTS: u8 = 2;

#[derive(Clone)]
pub(super) struct Publication {
    pub id: String,
    pub wire: Arc<str>,
    pub batch: Option<Arc<Batch>>,
    pub target_relays: Option<Arc<HashSet<String>>>,
}

struct Pending {
    event: Publication,
    sent_at: Instant,
    due: Instant,
    retries: u8,
    auth_blocked: bool,
    auth_retried: bool,
}

#[derive(Default)]
pub(super) struct Receipts(HashMap<String, Pending>);

impl Receipts {
    pub(super) fn track(&mut self, event: Publication, now: Instant, relay: &str) -> bool {
        if self.0.contains_key(&event.id) {
            return true;
        }
        // 未追踪事件（如 self 同步副本或控制帧）绝不允许挤爆并失败带 Batch 的正式消息
        if self.0.len() >= MAX_TRACKED_RECEIPTS {
            let evict_id = self
                .0
                .iter()
                .filter(|(_, p)| p.event.batch.is_none())
                .min_by_key(|(_, p)| p.sent_at)
                .map(|(k, _)| k.clone());
            if let Some(id) = evict_id {
                self.0.remove(&id);
            } else if event.batch.is_none() {
                return true;
            } else {
                if let Some(batch) = &event.batch {
                    batch.record(
                        relay,
                        &event.id,
                        Err((RelayFailureKind::Ambiguous, "中继回执队列已满".to_owned())),
                    );
                }
                return false;
            }
        }
        self.0.insert(
            event.id.clone(),
            Pending {
                event,
                sent_at: now,
                due: now + WAIT,
                retries: 0,
                auth_blocked: false,
                auth_retried: false,
            },
        );
        true
    }

    pub(super) fn accept_frame(
        &mut self,
        frame: &[Value],
        now: Instant,
        relay: &str,
    ) -> Option<String> {
        if frame.first()?.as_str()? != "OK" {
            return super::relay_issue(frame);
        }
        let id = frame.get(1)?.as_str()?;
        let accepted = frame.get(2)?.as_bool()?;
        let pending = self.0.get_mut(id)?;
        let reason = frame.get(3).and_then(Value::as_str).unwrap_or("");
        let reason_lower = reason.to_ascii_lowercase();
        // 中继返回 `duplicate:` 表示事件已落库并投递，绝不能误判为“中继拒收”
        if accepted || reason_lower.starts_with("duplicate:") {
            if let Some(batch) = &pending.event.batch {
                batch.record(relay, id, Ok(()));
            }
            self.0.remove(id);
            return None;
        }
        let issue = super::relay_issue(frame)?;
        let is_auth = reason_lower.starts_with("auth-required")
            || (reason_lower.starts_with("restricted:") && reason_lower.contains("auth"));
        let is_transient = is_auth
            || reason_lower.contains("rate-limit")
            || reason_lower.contains("slow")
            || reason_lower.contains("too many")
            || reason_lower.contains("overloaded")
            || reason_lower.starts_with("error:")
            || reason_lower.trim().is_empty();
        if is_auth && !pending.auth_retried {
            pending.auth_blocked = true;
            pending.due = now + WAIT;
            return Some(format!("{issue}，认证通过后立即重试"));
        }
        if pending.retries < MAX_RETRY_ATTEMPTS && is_transient {
            pending.due = now + TRANSIENT_RETRY_WAIT;
            return Some(format!("{issue}，等待重试"));
        }
        if let Some(batch) = &pending.event.batch {
            let kind = if is_transient {
                RelayFailureKind::Ambiguous
            } else {
                RelayFailureKind::DefinitiveReject
            };
            batch.record(relay, id, Err((kind, issue.clone())));
        }
        self.0.remove(id);
        Some(issue)
    }

    /// NIP-42 AUTH 通过后立即取出所有因 `auth-required:` 挂起的事件重发，避免白等超时窗口。
    pub(super) fn take_auth_retries(&mut self, now: Instant) -> Vec<Publication> {
        let mut out = Vec::new();
        for pending in self.0.values_mut() {
            if pending.auth_blocked && !pending.auth_retried {
                pending.auth_blocked = false;
                pending.auth_retried = true;
                pending.sent_at = now;
                pending.due = now + WAIT;
                out.push(pending.event.clone());
            }
        }
        out
    }

    /// 是否存在发出超过 `threshold` 仍未收到 OK 回执的在途事件（用于主动触发 WS Ping 探活）。
    pub(super) fn has_overdue_unacked(&self, now: Instant, threshold: Duration) -> bool {
        self.0
            .values()
            .any(|p| !p.auth_blocked && now.saturating_duration_since(p.sent_at) >= threshold)
    }

    pub(super) fn mark_retried(&mut self, id: &str, now: Instant) {
        if let Some(pending) = self.0.get_mut(id) {
            pending.retries = pending.retries.saturating_add(1);
            pending.sent_at = now;
            pending.due = now + WAIT;
        }
    }

    /// 中继断线或写入失败时，立刻向所有在途 Batch 上报失败，避免卡满超时。
    pub(super) fn fail_all(&mut self, relay: &str, reason: &str) {
        for (id, pending) in self.0.drain() {
            if let Some(batch) = &pending.event.batch {
                batch.record(
                    relay,
                    &id,
                    Err((RelayFailureKind::Ambiguous, reason.to_owned())),
                );
            }
        }
    }

    pub(super) fn poll(&mut self, now: Instant, relay: &str) -> (Vec<Publication>, usize) {
        let mut tracked_retries = Vec::new();
        let mut untracked_retries = Vec::new();
        let mut expired = 0;
        self.0.retain(|id, pending| {
            // 已由其他中继确认或已取消的 Batch 直接清理，不浪费重传带宽
            if pending
                .event
                .batch
                .as_ref()
                .is_some_and(|b| b.is_finished())
            {
                return false;
            }
            if pending.auth_blocked || pending.due > now {
                return true;
            }
            if pending.retries >= MAX_RETRY_ATTEMPTS {
                expired += 1;
                if let Some(batch) = &pending.event.batch {
                    batch.record(
                        relay,
                        id,
                        Err((
                            RelayFailureKind::Ambiguous,
                            "重试后仍未收到中继确认，可能已送达".to_owned(),
                        )),
                    );
                }
                return false;
            }
            if pending.event.batch.is_some() {
                if tracked_retries.len() < MAX_RETRIES_PER_POLL {
                    tracked_retries.push(pending.event.clone());
                }
            } else if untracked_retries.len() < MAX_RETRIES_PER_POLL {
                untracked_retries.push(pending.event.clone());
            }
            true
        });
        let remaining = MAX_RETRIES_PER_POLL.saturating_sub(tracked_retries.len());
        tracked_retries.extend(untracked_retries.into_iter().take(remaining));
        (tracked_retries, expired)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn publication_reports_relay_results_to_the_message_batch() {
        let id = "b".repeat(64);
        let results = Arc::new(std::sync::Mutex::new(Vec::new()));
        let output = results.clone();
        let batch = Arc::new(Batch::new(
            [id.clone()],
            &["relay-a".into(), "relay-b".into()],
            Box::new(move |result| output.lock().unwrap().push(result)),
        ));
        let event = Publication {
            id: id.clone(),
            wire: "original".into(),
            batch: Some(batch.clone()),
            target_relays: None,
        };
        let now = Instant::now();
        let mut first = Receipts::default();
        let mut second = Receipts::default();
        first.track(event.clone(), now, "relay-a");
        second.track(event, now, "relay-b");
        first.accept_frame(
            json!(["OK", id, false, "blocked: no"]).as_array().unwrap(),
            now,
            "relay-a",
        );
        assert!(results.lock().unwrap().is_empty());
        second.accept_frame(
            json!(["OK", id, false, "rate-limited: busy"])
                .as_array()
                .unwrap(),
            now,
            "relay-b",
        );
        assert_eq!(second.poll(now + WAIT, "relay-b").0.len(), 1);
        second.mark_retried(&id, now + WAIT);
        second.accept_frame(
            json!(["OK", id, true, ""]).as_array().unwrap(),
            now + WAIT,
            "relay-b",
        );
        assert_eq!(*results.lock().unwrap(), vec![Ok(())]);
        assert_eq!(second.poll(now + WAIT + WAIT, "relay-b").1, 0);
        batch.cancel("late shutdown");
        assert_eq!(results.lock().unwrap().len(), 1);
    }

    #[test]
    fn only_matching_transient_failures_retry_once() {
        let mut receipts = Receipts::default();
        let now = Instant::now();
        let id = "a".repeat(64);
        let event = Publication {
            id: id.clone(),
            wire: "original".into(),
            batch: None,
            target_relays: None,
        };
        let reply = |accepted: bool, reason: &str| json!(["OK", id, accepted, reason]);
        for reason in ["blocked: denied", "invalid: bad"] {
            receipts.track(event.clone(), now, "relay");
            receipts.accept_frame(reply(false, reason).as_array().unwrap(), now, "relay");
            assert!(receipts.0.is_empty());
        }
        receipts.track(event.clone(), now, "relay");
        let unknown = json!(["OK", "b".repeat(64), true, ""]);
        receipts.accept_frame(unknown.as_array().unwrap(), now, "relay");
        receipts.accept_frame(
            reply(false, "rate-limited: busy").as_array().unwrap(),
            now,
            "relay",
        );
        assert!(receipts.poll(now, "relay").0.is_empty());
        assert_eq!(
            receipts.poll(now + TRANSIENT_RETRY_WAIT, "relay").0[0].wire,
            event.wire
        );
        receipts.mark_retried(&id, now + TRANSIENT_RETRY_WAIT);
        let t2 = now + TRANSIENT_RETRY_WAIT + WAIT;
        assert_eq!(receipts.poll(t2, "relay").0.len(), 1);
        receipts.mark_retried(&id, t2);
        let (retries, expired) = receipts.poll(t2 + WAIT, "relay");
        assert!(retries.is_empty());
        assert_eq!(expired, 1);
        receipts.track(event, now, "relay");
        receipts.accept_frame(reply(true, "").as_array().unwrap(), now, "relay");
        assert!(receipts.poll(now + WAIT, "relay").0.is_empty());
    }

    #[test]
    fn duplicate_ok_counts_as_accepted_and_does_not_reject() {
        let id = "d".repeat(64);
        let results = Arc::new(std::sync::Mutex::new(Vec::new()));
        let output = results.clone();
        let batch = Arc::new(Batch::new(
            [id.clone()],
            &["relay-a".into()],
            Box::new(move |result| output.lock().unwrap().push(result)),
        ));
        let event = Publication {
            id: id.clone(),
            wire: "dup".into(),
            batch: Some(batch),
            target_relays: None,
        };
        let now = Instant::now();
        let mut receipts = Receipts::default();
        receipts.track(event, now, "relay-a");
        let issue = receipts.accept_frame(
            json!(["OK", id, false, "duplicate: already have this event"])
                .as_array()
                .unwrap(),
            now,
            "relay-a",
        );
        assert!(issue.is_none());
        assert_eq!(*results.lock().unwrap(), vec![Ok(())]);
        assert!(receipts.0.is_empty());
    }

    #[test]
    fn auth_required_flushes_immediately_after_auth() {
        let mut receipts = Receipts::default();
        let now = Instant::now();
        let id = "c".repeat(64);
        let event = Publication {
            id: id.clone(),
            wire: "auth-event".into(),
            batch: None,
            target_relays: None,
        };
        receipts.track(event, now, "relay");
        assert!(!receipts.has_overdue_unacked(now, Duration::from_secs(5)));
        assert!(receipts.has_overdue_unacked(now + Duration::from_secs(6), Duration::from_secs(5)));

        let msg = receipts.accept_frame(
            json!(["OK", id, false, "auth-required: sign in"])
                .as_array()
                .unwrap(),
            now,
            "relay",
        );
        assert!(msg.is_some());
        // 认证等待期间 poll 不会提前消耗重试次数
        assert!(receipts.poll(now + WAIT + WAIT, "relay").0.is_empty());
        // 认证通过后立刻取出重发，无需等待 WAIT
        let flushed = receipts.take_auth_retries(now + Duration::from_millis(50));
        assert_eq!(flushed.len(), 1);
        assert_eq!(flushed[0].id, id);
        // 不会无限重复取出
        assert!(receipts
            .take_auth_retries(now + Duration::from_millis(100))
            .is_empty());
    }
}
