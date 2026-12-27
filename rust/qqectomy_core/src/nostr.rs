//! Nostr 协议主力引擎：NIP-01 事件签名/校验 + NIP-17/NIP-59（Gift Wrap 端到端加密私聊与小群）
//! + 多 Relay 自动退避连接池。

use crate::crypto::{
    nip44_conversation_key, nip44_decrypt, nip44_encrypt, parse_pubkey, verify_schnorr, EchoKeyPair,
};
use crate::models::RelayStatus;
use futures_util::{SinkExt, StreamExt};
use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use thiserror::Error;
use tokio::sync::{broadcast, mpsc};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as WsMsg;

pub const DEFAULT_RELAYS: &[&str] = &[
    "wss://relay.damus.io",
    "wss://nos.lol",
    "wss://relay.primal.net",
    "wss://nostr.oxtr.dev",
];

#[derive(Debug, Error)]
pub enum NostrError {
    #[error("加密错误: {0}")]
    Crypto(String),
    #[error("序列化错误: {0}")]
    Json(#[from] serde_json::Error),
    #[error("没有可用的 Nostr Relay 连接")]
    NoConnectedRelay,
}

/// NIP-01 标准事件结构。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NostrEvent {
    pub id: String,
    pub pubkey: String,
    pub created_at: i64,
    pub kind: u16,
    pub tags: Vec<Vec<String>>,
    pub content: String,
    pub sig: String,
}

/// NIP-59 无签名 Rumor（内层真实消息）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NostrRumor {
    pub id: String,
    pub pubkey: String,
    pub created_at: i64,
    pub kind: u16,
    pub tags: Vec<Vec<String>>,
    pub content: String,
}

/// 解包后的私聊/加密小群消息。
#[derive(Debug, Clone)]
pub struct DecryptedNostrMessage {
    pub rumor_id: String,
    pub sender_pubkey: String,
    pub recipient_pubkeys: Vec<String>,
    pub group_id: Option<String>,
    pub group_title: Option<String>,
    pub content: String,
    pub created_at: i64,
}

pub fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 计算 NIP-01 事件 ID（32 字节 SHA-256）。
pub fn compute_event_id(
    pubkey: &str,
    created_at: i64,
    kind: u16,
    tags: &[Vec<String>],
    content: &str,
) -> Result<[u8; 32], NostrError> {
    let serialized = serde_json::to_string(&json!([0, pubkey, created_at, kind, tags, content]))?;
    let mut h = Sha256::new();
    h.update(serialized.as_bytes());
    Ok(h.finalize().into())
}

pub fn sign_event(
    kp: &EchoKeyPair,
    kind: u16,
    tags: Vec<Vec<String>>,
    content: String,
    created_at: i64,
) -> Result<NostrEvent, NostrError> {
    let pubkey = kp.pubkey_hex();
    let id_bytes = compute_event_id(&pubkey, created_at, kind, &tags, &content)?;
    let sig = kp
        .sign_schnorr(&id_bytes)
        .map_err(|e| NostrError::Crypto(e.to_string()))?;
    Ok(NostrEvent {
        id: hex::encode(id_bytes),
        pubkey,
        created_at,
        kind,
        tags,
        content,
        sig,
    })
}

pub fn verify_event(ev: &NostrEvent) -> bool {
    let Ok(id_bytes) = compute_event_id(&ev.pubkey, ev.created_at, ev.kind, &ev.tags, &ev.content)
    else {
        return false;
    };
    if hex::encode(id_bytes) != ev.id {
        return false;
    }
    verify_schnorr(&ev.pubkey, &id_bytes, &ev.sig)
}

/// 构造 NIP-17 + NIP-59 加密消息（Rumor kind 14 -> Seal kind 13 -> Gift Wrap kind 1059）。
///
/// 返回 `(rumor_id, Vec<NostrEvent>)`：为每个接收方（含自己一份用于多端同步）各生成一个 Gift Wrap。
pub fn build_nip17_gift_wraps(
    sender: &EchoKeyPair,
    recipients_hex: &[String],
    content: &str,
    group_id: Option<&str>,
    group_title: Option<&str>,
) -> Result<(String, Vec<NostrEvent>), NostrError> {
    let now = now_unix_secs();
    let mut tags: Vec<Vec<String>> = recipients_hex
        .iter()
        .map(|pk| vec!["p".to_string(), pk.clone()])
        .collect();
    if let Some(gid) = group_id {
        tags.push(vec!["echo-group".to_string(), gid.to_string()]);
    }
    if let Some(title) = group_title {
        tags.push(vec!["subject".to_string(), title.to_string()]);
    }
    let sender_pk = sender.pubkey_hex();
    let rumor_id_bytes = compute_event_id(&sender_pk, now, 14, &tags, content)?;
    let rumor_id = hex::encode(rumor_id_bytes);
    let rumor = NostrRumor {
        id: rumor_id.clone(),
        pubkey: sender_pk.clone(),
        created_at: now,
        kind: 14,
        tags,
        content: content.to_string(),
    };
    let rumor_json = serde_json::to_string(&rumor)?;

    // 目标集合 = 所有接收方 + 发送方自己（用于跨设备历史同步）
    let mut targets: Vec<String> = recipients_hex.to_vec();
    if !targets.iter().any(|p| p == &sender_pk) {
        targets.push(sender_pk);
    }

    let mut wraps = Vec::with_capacity(targets.len());
    let mut rng = rand::thread_rng();
    for target_hex in targets {
        let target_pk =
            parse_pubkey(&target_hex).map_err(|e| NostrError::Crypto(e.to_string()))?;

        // 1. Seal (kind 13)：真实发送者私钥与接收方公钥 NIP-44 加密 Rumor
        let seal_key = nip44_conversation_key(&sender.secret_bytes(), &target_pk)
            .map_err(|e| NostrError::Crypto(e.to_string()))?;
        let seal_content = nip44_encrypt(&seal_key, &rumor_json)
            .map_err(|e| NostrError::Crypto(e.to_string()))?;
        let seal_ts = now - rng.gen_range(0..=172_800);
        let seal = sign_event(sender, 13, vec![], seal_content, seal_ts)?;
        let seal_json = serde_json::to_string(&seal)?;

        // 2. Gift Wrap (kind 1059)：一次性随机密钥加密 Seal，隐藏元数据关系图
        let ephemeral = EchoKeyPair::generate();
        let wrap_key = nip44_conversation_key(&ephemeral.secret_bytes(), &target_pk)
            .map_err(|e| NostrError::Crypto(e.to_string()))?;
        let wrap_content = nip44_encrypt(&wrap_key, &seal_json)
            .map_err(|e| NostrError::Crypto(e.to_string()))?;
        let wrap_ts = now - rng.gen_range(0..=172_800);
        let wrap = sign_event(
            &ephemeral,
            1059,
            vec![vec!["p".to_string(), target_hex]],
            wrap_content,
            wrap_ts,
        )?;
        wraps.push(wrap);
    }

    Ok((rumor_id, wraps))
}

/// 解包收到的 kind 1059 Gift Wrap，严格校验 Seal 签名与 Rumor 发送者一致性（防伪造）。
pub fn unwrap_nip17_gift_wrap(
    my_keys: &EchoKeyPair,
    wrap: &NostrEvent,
) -> Result<DecryptedNostrMessage, NostrError> {
    if wrap.kind != 1059 || !verify_event(wrap) {
        return Err(NostrError::Crypto("Gift Wrap 签名或 kind 无效".to_string()));
    }
    let eph_pk = parse_pubkey(&wrap.pubkey).map_err(|e| NostrError::Crypto(e.to_string()))?;
    let wrap_key = nip44_conversation_key(&my_keys.secret_bytes(), &eph_pk)
        .map_err(|e| NostrError::Crypto(e.to_string()))?;
    let seal_json = nip44_decrypt(&wrap_key, &wrap.content)
        .map_err(|e| NostrError::Crypto(e.to_string()))?;
    let seal: NostrEvent = serde_json::from_str(&seal_json)?;
    if seal.kind != 13 || !verify_event(&seal) {
        return Err(NostrError::Crypto("Seal 签名或 kind 无效".to_string()));
    }

    let sender_pk = parse_pubkey(&seal.pubkey).map_err(|e| NostrError::Crypto(e.to_string()))?;
    let seal_key = nip44_conversation_key(&my_keys.secret_bytes(), &sender_pk)
        .map_err(|e| NostrError::Crypto(e.to_string()))?;
    let rumor_json = nip44_decrypt(&seal_key, &seal.content)
        .map_err(|e| NostrError::Crypto(e.to_string()))?;
    let rumor: NostrRumor = serde_json::from_str(&rumor_json)?;

    // 关键安全校验：Rumor 声称的发送者必须等于已验签的 Seal 发送者
    if rumor.pubkey != seal.pubkey {
        return Err(NostrError::Crypto("Rumor 发送者与 Seal 不匹配".to_string()));
    }

    let mut recipients = Vec::new();
    let mut group_id = None;
    let mut group_title = None;
    for tag in &rumor.tags {
        if tag.len() >= 2 {
            match tag[0].as_str() {
                "p" => recipients.push(tag[1].clone()),
                "echo-group" => group_id = Some(tag[1].clone()),
                "subject" => group_title = Some(tag[1].clone()),
                _ => {}
            }
        }
    }

    Ok(DecryptedNostrMessage {
        rumor_id: rumor.id,
        sender_pubkey: rumor.pubkey,
        recipient_pubkeys: recipients,
        group_id,
        group_title,
        content: rumor.content,
        created_at: rumor.created_at,
    })
}

/// 多 Relay 异步连接池句柄。
pub struct NostrPool {
    publish_tx: broadcast::Sender<String>,
    statuses: Arc<Mutex<HashMap<String, RelayStatus>>>,
    stop_tx: broadcast::Sender<()>,
}

impl NostrPool {
    pub fn spawn(
        rt: &tokio::runtime::Handle,
        my_pubkey_hex: String,
        relays: Vec<RelayStatus>,
        incoming_tx: mpsc::UnboundedSender<NostrEvent>,
        on_status: Arc<dyn Fn(Vec<RelayStatus>) + Send + Sync>,
    ) -> Self {
        let (publish_tx, _) = broadcast::channel::<String>(256);
        let (stop_tx, _) = broadcast::channel::<()>(8);
        let statuses = Arc::new(Mutex::new(HashMap::new()));

        for r in relays {
            statuses.lock().unwrap().insert(r.url.clone(), r.clone());
            if r.enabled {
                spawn_relay_worker(
                    rt,
                    r.url,
                    my_pubkey_hex.clone(),
                    publish_tx.subscribe(),
                    stop_tx.subscribe(),
                    incoming_tx.clone(),
                    statuses.clone(),
                    on_status.clone(),
                );
            }
        }

        Self {
            publish_tx,
            statuses,
            stop_tx,
        }
    }

    pub fn connected_count(&self) -> usize {
        self.statuses
            .lock()
            .unwrap()
            .values()
            .filter(|s| s.enabled && s.connected)
            .count()
    }

    pub fn statuses(&self) -> Vec<RelayStatus> {
        let mut list: Vec<RelayStatus> = self.statuses.lock().unwrap().values().cloned().collect();
        list.sort_by(|a, b| a.url.cmp(&b.url));
        list
    }

    pub fn publish_events(&self, events: &[NostrEvent]) -> Result<(), NostrError> {
        if self.connected_count() == 0 {
            return Err(NostrError::NoConnectedRelay);
        }
        for ev in events {
            let wire = serde_json::to_string(&json!(["EVENT", ev]))?;
            let _ = self.publish_tx.send(wire);
        }
        Ok(())
    }

    pub fn shutdown(&self) {
        let _ = self.stop_tx.send(());
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_relay_worker(
    rt: &tokio::runtime::Handle,
    url: String,
    my_pubkey: String,
    mut publish_rx: broadcast::Receiver<String>,
    mut stop_rx: broadcast::Receiver<()>,
    incoming_tx: mpsc::UnboundedSender<NostrEvent>,
    statuses: Arc<Mutex<HashMap<String, RelayStatus>>>,
    on_status: Arc<dyn Fn(Vec<RelayStatus>) + Send + Sync>,
) {
    rt.spawn(async move {
        let mut backoff_secs = 2u64;
        loop {
            if stop_rx.try_recv().is_ok() {
                break;
            }
            let conn = tokio::select! {
                _ = stop_rx.recv() => break,
                res = tokio::time::timeout(Duration::from_secs(12), connect_async(&url)) => res,
            };

            match conn {
                Ok(Ok((ws_stream, _))) => {
                    backoff_secs = 2;
                    update_relay_status(&statuses, &url, true, None, &on_status);
                    let (mut write, mut read) = ws_stream.split();

                    // 订阅过去 7 天内的 Gift Wrap（NIP-59 随机时间偏移最多 2 天，留 5 天冗余）
                    let since = now_unix_secs().saturating_sub(7 * 86_400);
                    let req = json!([
                        "REQ",
                        "echo_gw",
                        { "kinds": [1059], "#p": [my_pubkey], "since": since }
                    ])
                    .to_string();
                    if write.send(WsMsg::Text(req.into())).await.is_err() {
                        update_relay_status(
                            &statuses,
                            &url,
                            false,
                            Some("订阅发送失败".to_string()),
                            &on_status,
                        );
                        continue;
                    }

                    let mut ping_iv = tokio::time::interval(Duration::from_secs(45));
                    loop {
                        tokio::select! {
                            _ = stop_rx.recv() => {
                                let _ = write.close().await;
                                update_relay_status(&statuses, &url, false, None, &on_status);
                                return;
                            }
                            _ = ping_iv.tick() => {
                                if write.send(WsMsg::Ping(Vec::new().into())).await.is_err() {
                                    break;
                                }
                            }
                            pub_res = publish_rx.recv() => {
                                if let Ok(wire) = pub_res {
                                    if write.send(WsMsg::Text(wire.into())).await.is_err() {
                                        break;
                                    }
                                }
                            }
                            msg_opt = read.next() => {
                                match msg_opt {
                                    Some(Ok(WsMsg::Text(text))) => {
                                        if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&text) {
                                            if arr.len() >= 3 && arr[0] == "EVENT" {
                                                if let Ok(ev) = serde_json::from_value::<NostrEvent>(arr[2].clone()) {
                                                    let _ = incoming_tx.send(ev);
                                                }
                                            }
                                        }
                                    }
                                    Some(Ok(WsMsg::Ping(p))) => {
                                        let _ = write.send(WsMsg::Pong(p)).await;
                                    }
                                    Some(Ok(WsMsg::Close(_))) | None => break,
                                    Some(Err(_)) => break,
                                    _ => {}
                                }
                            }
                        }
                    }
                    update_relay_status(
                        &statuses,
                        &url,
                        false,
                        Some("连接断开，准备重连".to_string()),
                        &on_status,
                    );
                }
                Ok(Err(e)) => {
                    update_relay_status(&statuses, &url, false, Some(e.to_string()), &on_status);
                }
                Err(_) => {
                    update_relay_status(
                        &statuses,
                        &url,
                        false,
                        Some("连接超时".to_string()),
                        &on_status,
                    );
                }
            }

            tokio::select! {
                _ = stop_rx.recv() => break,
                _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {}
            }
            backoff_secs = (backoff_secs * 2).min(60);
        }
    });
}

fn update_relay_status(
    statuses: &Arc<Mutex<HashMap<String, RelayStatus>>>,
    url: &str,
    connected: bool,
    err: Option<String>,
    on_status: &Arc<dyn Fn(Vec<RelayStatus>) + Send + Sync>,
) {
    let snapshot = {
        let mut map = statuses.lock().unwrap();
        if let Some(entry) = map.get_mut(url) {
            entry.connected = connected;
            entry.last_error = err;
        }
        let mut list: Vec<RelayStatus> = map.values().cloned().collect();
        list.sort_by(|a, b| a.url.cmp(&b.url));
        list
    };
    on_status(snapshot);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nip17_gift_wrap_and_unwrap_roundtrip() {
        let alice = EchoKeyPair::generate();
        let bob = EchoKeyPair::generate();

        let (rumor_id, wraps) = build_nip17_gift_wraps(
            &alice,
            &[bob.pubkey_hex()],
            "你好 Bob，这是 NIP-17 加密私聊",
            None,
            None,
        )
        .unwrap();
        assert_eq!(wraps.len(), 2); // 给 Bob 一份 + 给 Alice 自己多端同步一份

        let bob_wrap = wraps
            .iter()
            .find(|w| w.tags.iter().any(|t| t.len() >= 2 && t[1] == bob.pubkey_hex()))
            .unwrap();
        // 外层发布者是随机一次性密钥，不是 Alice
        assert_ne!(bob_wrap.pubkey, alice.pubkey_hex());

        let dec = unwrap_nip17_gift_wrap(&bob, bob_wrap).unwrap();
        assert_eq!(dec.rumor_id, rumor_id);
        assert_eq!(dec.sender_pubkey, alice.pubkey_hex());
        assert_eq!(dec.content, "你好 Bob，这是 NIP-17 加密私聊");
    }
}
