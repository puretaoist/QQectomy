use super::batches::Batch;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

const WAIT: Duration = Duration::from_secs(30);

#[derive(Clone)]
pub(super) struct Publication {
    pub id: String,
    pub wire: Arc<str>,
    pub batch: Option<Arc<Batch>>,
}

struct Pending {
    event: Publication,
    due: Instant,
    rejected: bool,
    retried: bool,
}

#[derive(Default)]
pub(super) struct Receipts(HashMap<String, Pending>);

impl Receipts {
    pub(super) fn track(&mut self, event: Publication, now: Instant, relay: &str) -> bool {
        if self.0.contains_key(&event.id) {
            return true;
        }
        if self.0.len() >= 256 {
            if let Some(batch) = &event.batch {
                batch.record(relay, &event.id, Err("中继回执队列已满".to_owned()));
            }
            return false;
        }
        self.0.insert(
            event.id.clone(),
            Pending {
                event,
                due: now + WAIT,
                rejected: false,
                retried: false,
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
        if accepted {
            if let Some(batch) = &pending.event.batch {
                batch.record(relay, id, Ok(()));
            }
            self.0.remove(id);
            return None;
        }
        let issue = super::relay_issue(frame)?;
        let reason = frame.get(3).and_then(Value::as_str).unwrap_or("");
        if !pending.retried
            && (reason.starts_with("rate-limited:")
                || reason.starts_with("error:")
                || reason.starts_with("auth-required:"))
        {
            if !pending.rejected {
                pending.rejected = true;
                pending.due = now + WAIT;
            }
            return Some(format!("{issue}，等待重试"));
        }
        if let Some(batch) = &pending.event.batch {
            batch.record(relay, id, Err(issue.clone()));
        }
        self.0.remove(id);
        Some(issue)
    }

    pub(super) fn mark_retried(&mut self, id: &str, now: Instant) {
        if let Some(pending) = self.0.get_mut(id) {
            pending.retried = true;
            pending.due = now + WAIT;
        }
    }

    /// 中继断线或写入失败时，立刻向所有在途 Batch 上报失败，避免卡满 120s 超时。
    pub(super) fn fail_all(&mut self, relay: &str, reason: &str) {
        for (id, pending) in self.0.drain() {
            if let Some(batch) = &pending.event.batch {
                batch.record(relay, &id, Err(reason.to_owned()));
            }
        }
    }

    pub(super) fn poll(&mut self, now: Instant, relay: &str) -> (Vec<Publication>, usize) {
        let mut retries = Vec::new();
        let mut expired = 0;
        self.0.retain(|id, pending| {
            if pending.due > now {
                return true;
            }
            if pending.retried {
                expired += 1;
                if let Some(batch) = &pending.event.batch {
                    batch.record(
                        relay,
                        id,
                        Err("重试后仍未收到中继确认，可能已送达".to_owned()),
                    );
                }
                return false;
            }
            if retries.len() < 4 {
                retries.push(pending.event.clone());
            }
            true
        });
        (retries, expired)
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
        assert_eq!(receipts.poll(now + WAIT, "relay").0[0].wire, event.wire);
        assert_eq!(receipts.poll(now + WAIT, "relay").0.len(), 1);
        receipts.mark_retried(&id, now + WAIT);
        let (retries, expired) = receipts.poll(now + WAIT + WAIT, "relay");
        assert!(retries.is_empty());
        assert_eq!(expired, 1);
        receipts.track(event, now, "relay");
        receipts.accept_frame(reply(true, "").as_array().unwrap(), now, "relay");
        assert!(receipts.poll(now + WAIT, "relay").0.is_empty());
    }
}
