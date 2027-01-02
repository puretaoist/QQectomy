mod outbound;
mod policy;
mod scheduler;
#[cfg(test)]
mod tests;

use crate::p2p::P2pNode;
use crate::social::SocialControl;
use crate::storage::Storage;
pub(super) use outbound::push_pending;
use scheduler::{Job, Scheduler};

pub(super) const PROFILE_RETRY: i64 = policy::PROFILE_RETRY;

#[derive(Default)]
pub(super) struct ProfileSync {
    account: String,
    scheduler: Scheduler,
}

impl ProfileSync {
    pub(super) fn tick(
        &mut self,
        store: &Storage,
        account: &str,
        node: Option<&P2pNode>,
        relay: bool,
        now: i64,
    ) -> Vec<Job> {
        if self.account != account {
            self.account = account.to_owned();
            self.scheduler = Scheduler::default();
        }
        let sessions = node
            .map(|node| {
                node.status()
                    .active_peers
                    .into_iter()
                    .filter(|p| p.connected)
                    .map(|p| (p.peer_pubkey, p.session_id))
                    .collect()
            })
            .unwrap_or_default();
        if !store.profiles_dirty.get() && !self.scheduler.needs_scan(&sessions, relay, now) {
            return Vec::new();
        }
        let Ok(targets) = store.profile_targets() else {
            return Vec::new();
        };
        store.profiles_dirty.set(false);
        let jobs = self.scheduler.plan(targets, account, sessions, relay, now);
        for job in &jobs {
            if matches!(job.request, SocialControl::ProfileRequest { .. }) {
                let _ =
                    store.set_meta(&format!("profile_requested:{}", job.peer), &now.to_string());
            }
        }
        jobs
    }
}
