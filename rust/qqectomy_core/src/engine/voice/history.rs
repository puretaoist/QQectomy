use super::{Session, Storage};
use serde::{Deserialize, Serialize};

const KEY: &str = concat!("voice", ".", "history", ".v1");

#[derive(Serialize, Deserialize)]
pub(super) struct Entry {
    id: String,
    cid: String,
    started: i64,
    outgoing: bool,
    status: String,
    seconds: i64,
}

pub(super) fn entry(session: &Session, now: i64) -> Entry {
    let outgoing = session.account == session.caller;
    let status = match (session.connected, outgoing, session.joined) {
        (Some(_), _, _) => "connected",
        (_, true, _) => "unanswered",
        (_, false, true) => "failed",
        _ => "missed",
    };
    Entry {
        id: session.id.clone(),
        cid: session.cid.clone(),
        started: session.started,
        outgoing,
        status: status.into(),
        seconds: session.connected.map_or(0, |at| (now - at).max(0)),
    }
}

fn read(store: &Storage) -> Result<Vec<Entry>, String> {
    let raw = store.get_meta(KEY).map_err(|err| err.to_string())?;
    serde_json::from_str(raw.as_deref().unwrap_or("[]")).map_err(|err| err.to_string())
}

pub(super) fn list(store: &Storage, cid: &str) -> Result<Vec<Entry>, String> {
    Ok(read(store)?
        .into_iter()
        .filter(|row| row.cid == cid)
        .take(50)
        .collect())
}

pub(super) fn record(store: &Storage, entry: Entry) {
    let Ok(mut items) = read(store) else { return };
    items.retain(|row| row.id != entry.id || row.cid != entry.cid || row.started != entry.started);
    items.insert(0, entry);
    items.truncate(200);
    if let Ok(raw) = serde_json::to_string(&items) {
        let _ = store.set_meta(KEY, &raw);
    }
}
