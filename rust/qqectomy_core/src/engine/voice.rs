//! 私聊和小群共用的语音会话。只允许加密控制消息，音频不进入消息队列。
use super::{EchoEngine, EngineLock};
use crate::models::{ConversationKind, CoreEvent, P2pConfig, RoutePreference};
use crate::nostr::now_unix_secs;
use crate::social::{SocialControl, VoicePacket};
use crate::storage::Storage;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};

const RING: i64 = 35;
mod history;

#[derive(Default)]
pub(super) struct Calls {
    active: Option<Session>,
    recent: HashMap<String, i64>,
    rooms: HashMap<(String, String, String), RoomState>,
    serial: u64,
}

struct RoomState {
    serial: u64,
    until: i64,
    roster: String,
    open: bool,
}

struct Session {
    account: String,
    cid: String,
    id: String,
    peers: Vec<String>,
    caller: String,
    joined: bool,
    started: i64,
    connected: Option<i64>,
    until: i64,
    seen: HashMap<(String, String), u64>,
    offers: HashMap<String, u64>,
    left: HashSet<String>,
}

fn roster(st: &Storage, me: &str, cid: &str) -> Result<Vec<String>, String> {
    if st
        .get_meta("p2p_strict_proxy_privacy")
        .map_err(|e| e.to_string())?
        .as_deref()
        == Some("1")
        && st
            .get_meta("nostr_proxy")
            .map_err(|e| e.to_string())?
            .is_some_and(|s| !s.is_empty())
    {
        return Err("代理严格隐私模式禁止语音直连".into());
    }
    let c = st
        .get_conversation(cid)
        .map_err(|e| e.to_string())?
        .ok_or("会话不存在")?;
    if c.request_state != "accepted"
        || c.left_or_removed
        || c.preferred_route == RoutePreference::ForceEmail
    {
        return Err("当前会话不允许通话".into());
    }
    let mut peers = if c.kind == ConversationKind::Group
        && cid.starts_with("grp:")
        && c.members.iter().any(|p| p == me)
    {
        c.members
            .into_iter()
            .filter(|p| p != me)
            .collect::<Vec<_>>()
    } else if c.kind == ConversationKind::Direct {
        let pk = c.peer_pubkey.ok_or("仅支持公钥好友")?;
        if pk == me
            || cid != format!("dm:{pk}")
            || !st
                .find_contact_by_pubkey(&pk)
                .map_err(|e| e.to_string())?
                .is_some_and(|c| c.trust_state == "mutual" && !c.is_bot)
        {
            return Err("仅支持双向好友语音".into());
        }
        vec![pk]
    } else {
        return Err("不支持此会话".into());
    };
    peers.sort_unstable();
    peers.dedup();
    if peers.is_empty() || peers.len() > 5 {
        return Err("语音通话仅支持 2 至 6 人".into());
    }
    for pk in &peers {
        if !crate::social::valid_avatar_sha256(pk)
            || st.is_blocked_sender(Some(pk), None).unwrap_or(true)
        {
            return Err("通话成员无效或已屏蔽".into());
        }
    }
    Ok(peers)
}

fn roster_id(me: &str, peers: &[String]) -> String {
    let mut ids: Vec<_> = peers.iter().map(String::as_str).collect();
    ids.push(me);
    ids.sort_unstable();
    crate::crypto::sha256_hex(ids.join(",").as_bytes())
}

fn valid_packet(p: &VoicePacket, now: i64) -> bool {
    if p.id.len() != 32
        || !p.id.bytes().all(|b| b.is_ascii_hexdigit())
        || p.ts < now - RING
        || p.ts > now + 8
        || (p.serial != 0 && p.serial.abs_diff((p.ts as u64).saturating_mul(1000)) > 5000)
        || (p.action != "answer" && p.answer_to.is_some())
    {
        return false;
    }
    match p.action.as_str() {
        "invite" | "join" | "ready" | "leave" | "retry" => p.sdp.is_none(),
        "room" => p.group.is_some() && p.sdp.is_none() && p.ts >= now - 24,
        "offer" | "answer" => p.sdp.as_deref().is_some_and(|s| {
            let mut media = s.lines().filter(|line| line.starts_with("m="));
            s.len() <= 16384
                && s.starts_with("v=0")
                && !s.contains('\0')
                && media
                    .next()
                    .is_some_and(|m| m.starts_with("m=audio ") && m.contains("UDP/TLS/RTP/SAVPF"))
                && match media.next() {
                    None => true,
                    Some(line) => {
                        p.group.is_some()
                            && p.serial != 0
                            && line.starts_with("m=application ")
                            && line.ends_with(" UDP/DTLS/SCTP webrtc-datachannel")
                            && media.next().is_none()
                    }
                }
        }),
        _ => false,
    }
}

impl Calls {
    fn expire(&mut self, now: i64) {
        self.recent.retain(|_, until| *until > now);
        self.rooms.retain(|_, state| state.until > now);
        if self.active.as_ref().is_some_and(|a| a.until <= now) {
            self.active = None;
        }
    }

    fn open(
        &mut self,
        me: &str,
        cid: &str,
        caller: &str,
        peers: Vec<String>,
        id: &str,
        now: i64,
    ) -> bool {
        self.expire(now);
        if self.active.is_some() || self.recent.contains_key(id) || self.recent.len() >= 128 {
            return false;
        }
        self.recent.insert(id.into(), now + 90);
        self.active = Some(Session {
            account: me.into(),
            cid: cid.into(),
            id: id.into(),
            caller: caller.into(),
            peers,
            joined: caller == me,
            started: now,
            connected: None,
            until: now + RING,
            seen: HashMap::new(),
            offers: HashMap::new(),
            left: HashSet::new(),
        });
        true
    }

    fn incoming(
        &mut self,
        me: &str,
        peer: &str,
        cid: &str,
        peers: Vec<String>,
        p: &VoicePacket,
        now: i64,
    ) -> bool {
        self.expire(now);
        if !peers.iter().any(|pk| pk == peer)
            || !valid_packet(p, now)
            || p.roster != roster_id(me, &peers)
        {
            return false;
        }
        if p.group.is_some() && matches!(p.action.as_str(), "room" | "leave") {
            let key = (cid.to_owned(), p.id.clone(), peer.to_owned());
            let previous = self.rooms.get(&key);
            if previous.is_some_and(|state| state.serial >= p.serial) {
                return false;
            }
            if self.rooms.len() < 128 || previous.is_some() {
                self.rooms.insert(
                    key,
                    RoomState {
                        serial: p.serial,
                        until: p.ts + 30,
                        roster: p.roster.clone(),
                        open: p.action == "room",
                    },
                );
            }
            if p.action == "room" {
                return false;
            }
        }
        if p.action == "invite" {
            if self.active.is_some() {
                if self.recent.len() < 128 {
                    self.recent.insert(p.id.clone(), now + 90);
                }
                return false;
            }
            return self.open(me, cid, peer, peers, &p.id, now);
        }
        let Some(a) = self.active.as_mut() else {
            return false;
        };
        if a.id != p.id
            || a.account != me
            || a.cid != cid
            || a.peers != peers
            || (a.left.contains(peer) && (p.action != "join" || p.group.is_none()))
            || (p.action == "answer"
                && p.serial != 0
                && (p.answer_to.is_none() || a.offers.get(peer).copied() != p.answer_to))
        {
            return false;
        }
        let key = (peer.to_owned(), p.action.clone());
        if a.seen.get(&key).is_some_and(|last| p.serial <= *last)
            || ["join", "leave"].iter().any(|action| {
                a.seen
                    .get(&(peer.to_owned(), (*action).into()))
                    .is_some_and(|last| *last > 0 && p.serial <= *last)
            })
        {
            return false;
        }
        if p.action == "leave" {
            a.seen.insert(key, p.serial);
            a.offers.remove(peer);
            a.left.insert(peer.into());
            if a.left.len() == a.peers.len() || (!a.joined && a.caller == peer) {
                self.active = None;
            }
            return true;
        }
        if !a.joined || (p.action == "offer" && peer >= me) || (p.action == "answer" && peer <= me)
        {
            return false;
        }
        if p.action == "join" {
            a.left.remove(peer);
        } else if p.action == "answer" {
            a.offers.remove(peer);
        }
        a.seen.insert(key, p.serial);
        true
    }
}

pub(super) fn receive(
    calls: &Mutex<Calls>,
    storage: &Mutex<Storage>,
    events: &Arc<Mutex<VecDeque<CoreEvent>>>,
    account: &str,
    peer: &str,
    packet: VoicePacket,
) {
    let cid = packet
        .group
        .as_ref()
        .map_or_else(|| format!("dm:{peer}"), |gid| format!("grp:{gid}"));
    let store = storage.guard();
    let Ok(peers) = roster(&store, account, &cid) else {
        return;
    };
    let now = now_unix_secs();
    if packet.action == "invite" && cid.starts_with("grp:") {
        if let Ok(Some(conv)) = store.get_conversation(&cid) {
            if conv.can_start_group_voice(peer, now).is_err() {
                return;
            }
        }
    }
    let mut calls = calls.guard();
    let ending = if packet.action == "leave" {
        calls
            .active
            .as_ref()
            .map(|session| history::entry(session, now))
    } else {
        None
    };
    if calls.incoming(account, peer, &cid, peers, &packet, now) {
        if packet.action == "invite" {
            if let Some(session) = &calls.active {
                history::record(&store, history::entry(session, now));
            }
        } else if calls.active.is_none() {
            if let Some(entry) = ending {
                history::record(&store, entry);
            }
        }
        drop(calls);
        drop(store);
        EchoEngine::push_event(
            events,
            CoreEvent::VoiceSignal {
                account: account.into(),
                peer: peer.into(),
                conversation_id: cid,
                packet,
            },
        );
    }
}

impl EchoEngine {
    pub(super) fn cmd_voice_action(
        &self,
        account: String,
        conversation_id: String,
        action: String,
        call_id: Option<String>,
        peer: Option<String>,
        sdp: Option<String>,
    ) -> Result<Value, String> {
        if self.keys.guard().pubkey_hex() != account {
            return Err("账号已切换".into());
        }
        let cid = conversation_id;
        let store = self.storage.guard();
        let mut calls = self.voice.guard();
        let now = now_unix_secs();
        calls.expire(now);
        let allowed = roster(&store, &account, &cid);
        let entering = action == "enter";
        let room = if entering || action == "history" {
            let roster = allowed
                .as_ref()
                .ok()
                .map(|peers| roster_id(&account, peers));
            calls
                .rooms
                .iter()
                .filter(|((chat, _, _), state)| {
                    chat == &cid && state.open && Some(&state.roster) == roster.as_ref()
                })
                .max_by_key(|(_, state)| state.until)
                .map(|((_, id, _), _)| id.clone())
        } else {
            None
        };
        if action == "history" {
            let entries = history::list(&store, &cid)?;
            return Ok(json!({"calls":entries, "room":room}));
        }
        let id = if entering {
            let id = room
                .filter(|id| Some(id) == call_id.as_ref())
                .ok_or("语音房已结束")?;
            if calls.active.is_some() {
                return Err("已有通话".into());
            }
            calls.recent.remove(&id);
            if !calls.open(&account, &cid, &account, allowed.clone()?, &id, now) {
                return Err("暂时无法加入语音房".into());
            }
            id
        } else if action == "invite" {
            if cid.starts_with("grp:") {
                if let Ok(Some(conv)) = store.get_conversation(&cid) {
                    conv.can_start_group_voice(&account, now)?;
                }
            }
            let id = hex::encode(rand::random::<[u8; 16]>());
            if !calls.open(&account, &cid, &account, allowed.clone()?, &id, now) {
                return Err("已有通话或呼叫过于频繁".into());
            }
            id
        } else {
            call_id.ok_or("缺少通话标识")?
        };
        calls.serial = (calls.serial + 1).max(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
        );
        let serial = calls.serial;
        let session = calls.active.as_mut().ok_or("通话已结束")?;
        if session.id != id || session.account != account || session.cid != cid {
            return Err("会话已切换".into());
        }
        if allowed.as_ref().ok() != Some(&session.peers) {
            calls.active = None;
            return Err("通话权限或群成员已变化".into());
        }
        if action == "connected" && session.joined {
            session.connected.get_or_insert(now);
            history::record(&store, history::entry(session, now));
            return Ok(json!(true));
        }
        let mut action = action;
        if action == "check" && session.joined {
            session.until = now + 50;
            if session.connected.is_some() {
                history::record(&store, history::entry(session, now));
            }
            if session.connected.is_none() || !cid.starts_with("grp:") {
                return Ok(json!(true));
            }
            action = "room".into();
        } else if entering {
            action = "join".into();
        }
        let answer_to = if action == "answer" {
            let pk = peer.as_ref().ok_or("缺少应答目标")?;
            session.seen.get(&(pk.clone(), "offer".into())).copied()
        } else {
            None
        };
        let packet = VoicePacket {
            id: id.clone(),
            serial,
            answer_to,
            roster: roster_id(&account, &session.peers),
            group: cid.strip_prefix("grp:").map(str::to_owned),
            action: action.clone(),
            ts: now,
            sdp,
        };
        if !valid_packet(&packet, now) {
            return Err("语音信令无效".into());
        }
        let targets = match action.as_str() {
            "room" if session.joined && session.connected.is_some() => session.peers.clone(),
            "invite" => {
                history::record(&store, history::entry(session, now));
                session.peers.clone()
            }
            "join" if !session.joined || entering => {
                session.joined = true;
                session.until = now + 50;
                history::record(&store, history::entry(session, now));
                session
                    .peers
                    .iter()
                    .filter(|pk| !session.left.contains(*pk))
                    .cloned()
                    .collect()
            }
            "leave" => {
                history::record(&store, history::entry(session, now));
                let targets = if session.joined {
                    session.peers.clone()
                } else {
                    vec![session.caller.clone()]
                };
                calls.active = None;
                targets
            }
            "ready" | "offer" | "answer" | "retry" if session.joined => {
                let pk = peer
                    .filter(|pk| session.peers.contains(pk) && !session.left.contains(pk))
                    .ok_or("对方不在通话中")?;
                if action == "offer" {
                    session.offers.insert(pk.clone(), serial);
                }
                vec![pk]
            }
            _ => return Err("通话状态已变化".into()),
        };
        drop(calls);
        drop(store);
        self.send_social_control(&targets, &SocialControl::Voice { packet });
        let turn = self.load_voice_turn_config_for_ice();
        Ok(json!({
            "id": id,
            "stun": P2pConfig::default().stun_servers,
            "turn": turn,
            "serial": serial,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signal(action: &str, serial: u64) -> VoicePacket {
        VoicePacket {
            id: "ab".repeat(16),
            serial,
            answer_to: None,
            roster: roster_id("a", &["b".into(), "c".into()]),
            group: Some("x".into()),
            action: action.into(),
            ts: 100,
            sdp: None,
        }
    }

    #[test]
    fn room_discovery_is_silent_and_expires() {
        let mut calls = Calls::default();
        let beacon = signal("room", 100000);
        assert!(!calls.incoming(
            "a",
            "b",
            "grp:x",
            vec!["b".into(), "c".into()],
            &beacon,
            101
        ));
        assert!(calls.active.is_none());
        assert_eq!(calls.rooms.len(), 1);
        let leave = signal("leave", 100001);
        for packet in [&leave, &beacon] {
            assert!(!calls.incoming("a", "b", "grp:x", vec!["b".into(), "c".into()], packet, 101));
        }
        assert!(!calls.rooms.values().next().unwrap().open);
        calls.expire(131);
        assert!(calls.rooms.is_empty());
        assert!(!valid_packet(&beacon, 131));
    }

    #[test]
    fn old_answers_and_departures_cannot_replace_a_new_connection() {
        let mut calls = Calls::default();
        let peers = vec!["b".into(), "c".into()];
        let join = signal("join", 100000);
        assert!(calls.open("a", "grp:x", "a", peers.clone(), &join.id, 100));
        let receive = |calls: &mut Calls, packet: &VoicePacket| {
            calls.incoming("a", "b", "grp:x", peers.clone(), packet, 101)
        };
        assert!(receive(&mut calls, &join));
        let leave = signal("leave", 100001);
        assert!(receive(&mut calls, &leave));
        assert!(!receive(&mut calls, &join));
        assert!(receive(&mut calls, &signal("join", 100002)));
        assert!(!receive(&mut calls, &leave));
        let mut answer = signal("answer", 100003);
        answer.sdp = Some("v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\n".into());
        calls.active.as_mut().unwrap().offers.insert("b".into(), 77);
        answer.answer_to = Some(76);
        assert!(!receive(&mut calls, &answer));
        answer.answer_to = Some(77);
        assert!(receive(&mut calls, &answer));
        assert!(!receive(&mut calls, &answer));
        answer.group = None;
        assert!(!valid_packet(&answer, 101));
    }

    #[test]
    fn history_updates_one_local_entry_and_filters_by_conversation() {
        let store = Storage::open_in_memory().unwrap();
        let mut calls = Calls::default();
        assert!(calls.open("a", "dm:b", "b", vec!["b".into()], "call", 100));
        let session = calls.active.as_mut().unwrap();
        history::record(&store, history::entry(session, 100));
        let read = || json!(history::list(&store, "dm:b").unwrap());
        assert_eq!(read()[0]["status"], "missed");
        session.connected = Some(105);
        history::record(&store, history::entry(session, 170));
        let rows = read();
        assert_eq!(rows.as_array().unwrap().len(), 1);
        assert_eq!(rows[0]["seconds"], 65);
        assert!(history::list(&store, "dm:c").unwrap().is_empty());
    }

    #[test]
    fn reject_replay_strangers_and_sdp_before_answer() {
        let mut calls = Calls::default();
        let mut p = VoicePacket {
            serial: 0,
            answer_to: None,
            roster: roster_id("a", &["b".into()]),
            id: "ab".repeat(16),
            group: None,
            action: "invite".into(),
            ts: 100,
            sdp: None,
        };
        let receive = |calls: &mut Calls, peer: &str, p: &VoicePacket| {
            calls.incoming("b", peer, "dm:a", vec!["a".into()], p, 100)
        };
        assert!(!valid_packet(&p, 140));
        assert!(!calls.incoming("b", "a", "grp:x", vec!["a".into(), "c".into()], &p, 100));
        assert!(!receive(&mut calls, "c", &p));
        assert!(receive(&mut calls, "a", &p));
        assert!(!receive(&mut calls, "a", &p));
        p.action = "offer".into();
        p.sdp = Some("v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\n".into());
        assert!(!receive(&mut calls, "a", &p));
        calls.active.as_mut().unwrap().joined = true;
        assert!(receive(&mut calls, "a", &p));
        assert!(!receive(&mut calls, "a", &p));
        p.sdp
            .as_mut()
            .unwrap()
            .push_str("m=video 9 UDP/TLS/RTP/SAVPF 96\r\n");
        assert!(!valid_packet(&p, 100));
        p.sdp = None;
        p.action = "leave".into();
        assert!(receive(&mut calls, "a", &p));
        p.action = "invite".into();
        assert!(!receive(&mut calls, "a", &p));
    }
}
