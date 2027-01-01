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

#[derive(Default)]
pub(super) struct Calls {
    active: Option<Session>,
    recent: HashMap<String, i64>,
}

struct Session {
    account: String,
    cid: String,
    id: String,
    peers: Vec<String>,
    caller: String,
    joined: bool,
    until: i64,
    seen: HashSet<(String, String)>,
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
    {
        return false;
    }
    match p.action.as_str() {
        "invite" | "join" | "ready" | "leave" => p.sdp.is_none(),
        "offer" | "answer" => p.sdp.as_deref().is_some_and(|s| {
            let mut media = s.lines().filter(|line| line.starts_with("m="));
            s.len() <= 16384
                && s.starts_with("v=0")
                && !s.contains('\0')
                && media
                    .next()
                    .is_some_and(|m| m.starts_with("m=audio ") && m.contains("UDP/TLS/RTP/SAVPF"))
                && media.next().is_none()
        }),
        _ => false,
    }
}

impl Calls {
    fn expire(&mut self, now: i64) {
        self.recent.retain(|_, until| *until > now);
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
            until: now + RING,
            seen: HashSet::new(),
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
            || a.left.contains(peer)
        {
            return false;
        }
        if p.action == "leave" {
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
        a.seen.insert((peer.into(), p.action.clone()))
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
    let Ok(peers) = roster(&storage.guard(), account, &cid) else {
        return;
    };
    if calls
        .guard()
        .incoming(account, peer, &cid, peers, &packet, now_unix_secs())
    {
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
        let allowed = roster(&self.storage.guard(), &account, &cid);
        let mut calls = self.voice.guard();
        let now = now_unix_secs();
        calls.expire(now);
        let id = if action == "invite" {
            let id = hex::encode(rand::random::<[u8; 16]>());
            if !calls.open(&account, &cid, &account, allowed.clone()?, &id, now) {
                return Err("已有通话或呼叫过于频繁".into());
            }
            id
        } else {
            call_id.ok_or("缺少通话标识")?
        };
        let session = calls.active.as_mut().ok_or("通话已结束")?;
        if session.id != id || session.account != account || session.cid != cid {
            return Err("会话已切换".into());
        }
        if allowed.as_ref().ok() != Some(&session.peers) {
            calls.active = None;
            return Err("通话权限或群成员已变化".into());
        }
        if action == "check" && session.joined {
            session.until = now + 50;
            return Ok(json!(true));
        }
        let packet = VoicePacket {
            id: id.clone(),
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
            "invite" => session.peers.clone(),
            "join" if !session.joined => {
                session.joined = true;
                session.until = now + 50;
                session
                    .peers
                    .iter()
                    .filter(|pk| !session.left.contains(*pk))
                    .cloned()
                    .collect()
            }
            "leave" => {
                let targets = if session.joined {
                    session.peers.clone()
                } else {
                    vec![session.caller.clone()]
                };
                calls.active = None;
                targets
            }
            "ready" | "offer" | "answer" if session.joined => {
                let pk = peer
                    .filter(|pk| session.peers.contains(pk) && !session.left.contains(pk))
                    .ok_or("对方不在通话中")?;
                vec![pk]
            }
            _ => return Err("通话状态已变化".into()),
        };
        drop(calls);
        self.send_social_control(&targets, &SocialControl::Voice { packet });
        Ok(json!({"id":id,"stun":P2pConfig::default().stun_servers}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_replay_strangers_and_sdp_before_answer() {
        let mut calls = Calls::default();
        let mut p = VoicePacket {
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
