use crate::storage::ProfileTarget;

pub(super) const PROFILE_RETRY: i64 = 90;
const FRESH: i64 = 24 * 60 * 60;

pub(super) fn due(target: &ProfileTarget, connected: bool, now: i64) -> bool {
    if target.missing.is_some() {
        return true;
    }
    if target.group.is_some() {
        return false;
    }
    let ttl = if connected { 60 } else { FRESH };
    let fresh = |ts: i64, limit: i64| ts > 0 && ts <= now && now - ts < limit;
    !fresh(target.confirmed, ttl) && (connected || !fresh(target.attempted, PROFILE_RETRY))
}

pub(super) fn delay(download: bool, attempts: u32) -> i64 {
    match (download, attempts) {
        (true, 1) => 15,
        (true, 2) => 45,
        (true, 3) => 120,
        (true, _) => 600,
        (false, 1) => PROFILE_RETRY,
        (false, 2) => 600,
        (false, 3) => 3600,
        (false, _) => 6 * 3600,
    }
}
