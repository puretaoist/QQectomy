use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use tokio::sync::Notify;

pub(super) type Completion = Box<dyn FnOnce(Result<(), String>) + Send>;

struct State {
    remaining: HashMap<String, HashSet<String>>,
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
                completion: Some(completion),
            }),
            done: Notify::new(),
        }
    }

    pub fn record(&self, relay: &str, id: &str, result: Result<(), String>) {
        let finished = {
            let mut state = self.state.lock().unwrap();
            let Some(relays) = state.remaining.get_mut(id) else {
                return;
            };
            if !relays.remove(relay) {
                return;
            }
            let outcome = match result {
                Ok(()) => {
                    state.remaining.remove(id);
                    state.remaining.is_empty().then_some(Ok(()))
                }
                Err(reason) => relays
                    .is_empty()
                    .then_some(Err(format!("部分接收者的中继投递未确认：{reason}"))),
            };
            outcome.and_then(|outcome| state.completion.take().map(|callback| (callback, outcome)))
        };
        if let Some((callback, outcome)) = finished {
            callback(outcome);
            self.done.notify_one();
        }
    }

    pub fn cancel(&self, reason: &str) {
        let callback = self.state.lock().unwrap().completion.take();
        if let Some(callback) = callback {
            callback(Err(reason.to_owned()));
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
        batch.record("unknown", "recipient-a", Ok(()));
        batch.record("relay-a", "recipient-a", Err("blocked".into()));
        assert!(results.lock().unwrap().is_empty());
        batch.record("relay-b", "recipient-a", Ok(()));
        assert!(results.lock().unwrap().is_empty());
        batch.record("relay-a", "recipient-b", Ok(()));
        batch.record("relay-b", "recipient-b", Err("late failure".into()));
        batch.cancel("late timeout");
        assert_eq!(*results.lock().unwrap(), vec![Ok(())]);
    }

    #[test]
    fn all_relays_failing_or_batch_timeout_completes_once() {
        let results = Arc::new(Mutex::new(Vec::new()));
        let output = results.clone();
        let batch = Batch::new(
            ["peer".into()],
            &["a".into(), "b".into()],
            Box::new(move |result| output.lock().unwrap().push(result)),
        );
        batch.record("a", "peer", Err("rejected".into()));
        assert!(results.lock().unwrap().is_empty());
        batch.record("b", "peer", Err("timeout".into()));
        batch.record("b", "peer", Ok(()));
        batch.cancel("shutdown");
        assert_eq!(results.lock().unwrap().len(), 1);
        assert!(results.lock().unwrap()[0].is_err());
        let timed_out = results.clone();
        let batch = Batch::new(
            ["pending".into()],
            &["offline".into()],
            Box::new(move |result| timed_out.lock().unwrap().push(result)),
        );
        batch.cancel("中继确认超时，消息可能已送达");
        batch.record("offline", "pending", Ok(()));
        assert_eq!(results.lock().unwrap().len(), 2);
        assert!(results.lock().unwrap()[1].is_err());
    }
}
