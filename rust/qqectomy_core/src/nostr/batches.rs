use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Mutex;
use tokio::sync::Notify;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelayFailureKind {
    /// 中继明确拒收（如 blocked/invalid/pow/restricted），消息确定未投递成功
    DefinitiveReject,
    /// 限流/临时错误/断线/超时/取消，消息可能已送达，禁止自动补发邮箱造成重复
    Ambiguous,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayFailure {
    pub relay: String,
    pub kind: RelayFailureKind,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PublishError {
    /// 发布前即无已连接中继（明确未投递，允许降级邮箱）
    NoConnectedRelay,
    /// 所有候选均明确拒收（明确未投递，允许自动降级邮箱）
    AllRelaysRejected {
        message: String,
        details: Vec<RelayFailure>,
    },
    /// 存在超时/断线/限流/队列满等不确定结果（消息可能已送达，禁止自动补发邮箱）
    Unconfirmed {
        message: String,
        details: Vec<RelayFailure>,
    },
    /// 发送前编码/内部中断等失败
    Failed { message: String },
}

impl PublishError {
    pub fn can_fallback_to_email(&self) -> bool {
        matches!(self, Self::NoConnectedRelay | Self::AllRelaysRejected { .. })
    }

    pub fn is_unconfirmed(&self) -> bool {
        matches!(self, Self::Unconfirmed { .. })
    }
}

impl fmt::Display for PublishError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoConnectedRelay => f.write_str("Nostr 发布前无可用中继"),
            Self::AllRelaysRejected { message, .. }
            | Self::Unconfirmed { message, .. }
            | Self::Failed { message } => f.write_str(message),
        }
    }
}

pub(super) type Completion = Box<dyn FnOnce(Result<(), PublishError>) + Send>;

fn summarize_failures(details: &[RelayFailure]) -> String {
    let mut parts = Vec::new();
    for item in details.iter().take(3) {
        let entry = format!("{}({})", item.relay, item.message);
        if !parts.contains(&entry) {
            parts.push(entry);
        }
    }
    if details.len() > 3 {
        parts.push(format!("等 {} 个中继", details.len()));
    }
    if parts.is_empty() {
        "部分接收者的中继投递未确认".to_owned()
    } else {
        format!("部分接收者的中继投递未确认：{}", parts.join("；"))
    }
}

struct State {
    remaining: HashMap<String, HashSet<String>>,
    failures: HashMap<String, Vec<RelayFailure>>,
    completion: Option<Completion>,
}

pub(super) struct Batch {
    state: Mutex<State>,
    done: Notify,
}

impl Batch {
    pub fn new(
        ids: impl IntoIterator<Item = String>,
        relays: &[String],
        completion: Completion,
    ) -> Self {
        Self {
            state: Mutex::new(State {
                remaining: ids
                    .into_iter()
                    .map(|id| (id, relays.iter().cloned().collect()))
                    .collect(),
                failures: HashMap::new(),
                completion: Some(completion),
            }),
            done: Notify::new(),
        }
    }

    pub fn record(
        &self,
        relay: &str,
        id: &str,
        result: Result<(), (RelayFailureKind, String)>,
    ) {
        let finished = {
            let mut state = self.state.lock().unwrap();
            let outcome = match result {
                Ok(()) => {
                    // 任意中继（含快照后刚重连上的中继）确认接收均应视为该事件投递成功
                    if state.remaining.remove(id).is_none() {
                        return;
                    }
                    state.failures.remove(id);
                    state.remaining.is_empty().then_some(Ok(()))
                }
                Err((kind, reason)) => {
                    let Some(relays) = state.remaining.get_mut(id) else {
                        return;
                    };
                    if !relays.remove(relay) {
                        return;
                    }
                    let all_tried = relays.is_empty();
                    state
                        .failures
                        .entry(id.to_owned())
                        .or_default()
                        .push(RelayFailure {
                            relay: relay.to_owned(),
                            kind,
                            message: reason,
                        });
                    if all_tried {
                        let details = state.failures.remove(id).unwrap_or_default();
                        let message = summarize_failures(&details);
                        let all_definitive = !details.is_empty()
                            && details
                                .iter()
                                .all(|item| item.kind == RelayFailureKind::DefinitiveReject);
                        let err = if all_definitive {
                            PublishError::AllRelaysRejected { message, details }
                        } else {
                            PublishError::Unconfirmed { message, details }
                        };
                        Some(Err(err))
                    } else {
                        None
                    }
                }
            };
            outcome.and_then(|outcome| state.completion.take().map(|callback| (callback, outcome)))
        };
        if let Some((callback, outcome)) = finished {
            callback(outcome);
            self.done.notify_one();
        }
    }

    pub fn is_finished(&self) -> bool {
        self.state.lock().unwrap().completion.is_none()
    }

    pub fn cancel(&self, reason: &str) {
        let (callback, details) = {
            let mut state = self.state.lock().unwrap();
            let details: Vec<RelayFailure> = state
                .failures
                .values()
                .flatten()
                .cloned()
                .collect();
            (state.completion.take(), details)
        };
        if let Some(callback) = callback {
            callback(Err(PublishError::Unconfirmed {
                message: reason.to_owned(),
                details,
            }));
            self.done.notify_one();
        }
    }

    pub async fn finished(&self) {
        self.done.notified().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn each_recipient_needs_one_acceptance_and_self_is_not_counted() {
        let results = Arc::new(Mutex::new(Vec::new()));
        let output = results.clone();
        let batch = Batch::new(
            ["recipient-a".into(), "recipient-b".into()],
            &["relay-a".into(), "relay-b".into()],
            Box::new(move |result| output.lock().unwrap().push(result)),
        );
        batch.record("relay-a", "self", Ok(()));
        // 快照外中继的失败不会误伤原快照集合
        batch.record(
            "unknown",
            "recipient-a",
            Err((RelayFailureKind::DefinitiveReject, "blocked".into())),
        );
        batch.record(
            "relay-a",
            "recipient-a",
            Err((RelayFailureKind::DefinitiveReject, "blocked".into())),
        );
        assert!(results.lock().unwrap().is_empty());
        // 快照后刚重连上的中继返回 OK true 必须能确认送达，避免误报中继拒收
        batch.record("relay-late", "recipient-a", Ok(()));
        assert!(results.lock().unwrap().is_empty());
        batch.record("relay-a", "recipient-b", Ok(()));
        batch.record(
            "relay-b",
            "recipient-b",
            Err((RelayFailureKind::Ambiguous, "late failure".into())),
        );
        batch.cancel("late timeout");
        assert!(batch.is_finished());
        assert_eq!(*results.lock().unwrap(), vec![Ok(())]);
    }

    #[test]
    fn mixed_relay_failures_aggregate_and_block_unsafe_email_fallback() {
        let results = Arc::new(Mutex::new(Vec::new()));
        let output = results.clone();
        let batch = Batch::new(
            ["peer".into()],
            &["a".into(), "b".into()],
            Box::new(move |result| output.lock().unwrap().push(result)),
        );
        // 第一个中继超时（不确定），第二个中继明确拒收 → 整体必须判 Unconfirmed，禁止自动补发邮箱
        batch.record(
            "a",
            "peer",
            Err((RelayFailureKind::Ambiguous, "timeout".into())),
        );
        assert!(results.lock().unwrap().is_empty());
        batch.record(
            "b",
            "peer",
            Err((RelayFailureKind::DefinitiveReject, "blocked".into())),
        );
        let err = results.lock().unwrap()[0].as_ref().unwrap_err().clone();
        assert!(err.is_unconfirmed());
        assert!(!err.can_fallback_to_email());
        assert!(err.to_string().contains("a(timeout)"));
        assert!(err.to_string().contains("b(blocked)"));

        // 全部中继都明确拒收 → AllRelaysRejected，允许自动降级邮箱
        let rejected = results.clone();
        let batch2 = Batch::new(
            ["peer".into()],
            &["a".into(), "b".into()],
            Box::new(move |result| rejected.lock().unwrap().push(result)),
        );
        batch2.record(
            "a",
            "peer",
            Err((RelayFailureKind::DefinitiveReject, "blocked".into())),
        );
        batch2.record(
            "b",
            "peer",
            Err((RelayFailureKind::DefinitiveReject, "invalid".into())),
        );
        let err2 = results.lock().unwrap()[1].as_ref().unwrap_err().clone();
        assert!(err2.can_fallback_to_email());
        assert!(!err2.is_unconfirmed());
    }
}
