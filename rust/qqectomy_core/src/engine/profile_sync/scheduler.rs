use super::policy;
use crate::social::{valid_avatar_sha256, SocialControl};
use crate::storage::ProfileTarget;
use std::collections::{HashMap, HashSet};

pub(in crate::engine) struct Job {
    pub peer: String,
    pub direct: bool,
    pub request: SocialControl,
}

struct Attempt {
    hash: Option<String>,
    confirmed: i64,
    count: u32,
    sent: i64,
    retry: i64,
    direct: bool,
}

#[derive(Default)]
pub(super) struct Scheduler {
    attempts: HashMap<(String, Option<String>), Attempt>,
    sessions: HashMap<String, String>,
    relay: bool,
    next: i64,
}

impl Scheduler {
    pub fn needs_scan(&self, sessions: &HashMap<String, String>, relay: bool, now: i64) -> bool {
        self.sessions != *sessions
            || self.relay != relay
            || now >= self.next
            || self.next > now + 60
    }

    pub fn plan(
        &mut self,
        mut targets: Vec<ProfileTarget>,
        account: &str,
        sessions: HashMap<String, String>,
        relay: bool,
        now: i64,
    ) -> Vec<Job> {
        let mut jobs = Vec::new();
        let mut hashes = HashSet::new();
        let mut previous = std::mem::take(&mut self.attempts);
        let mut deferred = HashSet::new();
        self.next = now + 60;
        // 优先处理可直连的好友和已知哈希。每轮限制请求数，重连不清空退避。
        targets.sort_by_cached_key(|t| {
            let attempt = previous.get(&(t.peer.clone(), t.group.clone()));
            (
                !sessions.contains_key(&t.peer),
                t.missing.is_none(),
                attempt.is_none_or(|a| a.retry <= now),
                attempt.map_or(0, |a| a.sent),
            )
        });
        for target in targets {
            let peer = &target.peer;
            let direct = sessions.contains_key(peer);
            if peer == account
                || !valid_avatar_sha256(peer)
                || target
                    .missing
                    .as_deref()
                    .is_some_and(|hash| !valid_avatar_sha256(hash))
            {
                continue;
            }
            let key = (peer.clone(), target.group.clone());
            let last = previous.remove(&key).filter(|a| {
                a.hash == target.missing && a.confirmed == target.confirmed && a.sent <= now
            });
            let connected = direct && self.sessions.get(peer) != sessions.get(peer);
            if last
                .as_ref()
                .is_some_and(|a| a.retry > now && !(connected && !a.direct))
            {
                let a = last.unwrap();
                if let Some(hash) = &a.hash {
                    hashes.insert(hash.clone());
                }
                self.next = self.next.min(a.retry);
                self.attempts.insert(key, a);
                continue;
            }
            let retry_direct_probe = last.as_ref().is_some_and(|a| a.direct && a.count == 1);
            if (!direct && !relay) || !policy::due(&target, connected || retry_direct_probe, now) {
                continue;
            }
            if jobs.len() >= 3 {
                if connected {
                    deferred.insert(peer.clone());
                }
                if let Some(a) = last {
                    self.attempts.insert(key, a);
                }
                self.next = now + 1;
                continue;
            }
            let count = last.map_or(1, |a| a.count.saturating_add(1));
            let request = match &target.missing {
                Some(hash) => {
                    if !hashes.insert(hash.clone()) {
                        continue;
                    }
                    SocialControl::AvatarRequest {
                        sha256: hash.clone(),
                        group_id: target.group,
                        ts: now,
                    }
                }
                None => SocialControl::ProfileRequest { ts: now },
            };
            let direct = direct && (connected || !relay || count % 2 == 1);
            let retry = now + policy::delay(target.missing.is_some(), count);
            self.next = self.next.min(retry);
            self.attempts.insert(
                key,
                Attempt {
                    hash: target.missing,
                    confirmed: target.confirmed,
                    count,
                    sent: now,
                    retry,
                    direct,
                },
            );
            jobs.push(Job {
                peer: target.peer,
                direct,
                request,
            });
        }
        self.sessions = sessions;
        self.sessions.retain(|peer, _| !deferred.contains(peer));
        self.relay = relay;
        jobs
    }
}
