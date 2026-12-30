//! 精简纯 Rust P2P 直连引擎（零第三方中继、零 TUN/VPN、零 LGPL 代码）：
//! - `protocol`：协议常量、消息/信令类型、SACK 帧编解码与滑动窗口防重放
//! - `stun`：双栈 RFC 5389 STUN 地址发现、多网卡局域网/IPv6 探测与 NAT 类型分类
//! - `session`：BIP-340 身份握手验签、临时 ECDH + HKDF 双向密钥与 XChaCha20-Poly1305 AEAD
//! - `signaling`：Nostr Gift Wrap 加密信令协商、Cone↔Symmetric 非对称打洞与 UDP 分发
//! - `transfer`：SACK 乱序重组、AIMD 拥塞控制、RTT/RTO 指数退避、断点续传与流式 SHA-256 原子落盘

use crate::crypto::EchoKeyPair;
use crate::models::{P2pConfig, P2pPeerStatus, P2pStatus, P2pTransferProgress};
use crate::nostr::now_unix_secs;
use rand::rngs::OsRng;
use rand::RngCore;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot};

mod protocol;
mod session;
mod signaling;
mod stun;
mod transfer;
#[cfg(test)]
mod tests;

pub use protocol::{
    infer_mime_type, safe_media_filename, CandidateKind, NatType, NostrFileManifest,
    NostrInlineMedia, NostrInlineMediaChunk, NostrMediaRef, OutboundSignal, P2pCandidate,
    P2pChatText, P2pError, P2pErrorCode, P2pFileOffer, P2pIncomingEvent, P2pSignalEnvelope,
    ReplayWindow, SignalKind, NOSTR_FILE_MANIFEST_PREFIX, NOSTR_MEDIA_REF_PREFIX,
    NOSTR_SMALL_MEDIA_CHUNK_BYTES, NOSTR_SMALL_MEDIA_CHUNK_PREFIX, NOSTR_SMALL_MEDIA_PREFIX,
    P2P_CHUNK_SIZE, P2P_IDLE_SECS, P2P_KEEPALIVE_SECS, P2P_MAGIC, P2P_PROTOCOL_VERSION,
    P2P_SIGNAL_PREFIX, P2P_STUN_KEEPALIVE_SECS, P2P_WINDOW_CHUNKS, SMALL_MEDIA_NOSTR_LIMIT_BYTES,
};
pub use stun::{build_stun_binding_request, parse_stun_binding_response};

use protocol::*;
use session::*;
use stun::*;
use transfer::*;

const TEXT_ACK_MS: u64 = 1200;
const TEXT_RETRY_MS: [u64; 2] = [240, 600];

struct PendingText {
    reply: oneshot::Sender<Result<(), P2pError>>,
    msg: P2pChatText,
    started: Instant,
    retries: usize,
}

enum ActorCmd {
    HandleSignal {
        from_pubkey: String,
        env: P2pSignalEnvelope,
    },
    ConnectPeer {
        peer_pubkey: String,
        timeout: Duration,
        reply: oneshot::Sender<Result<(), P2pError>>,
    },
    SendText {
        peer_pubkey: String,
        msg: P2pChatText,
        reply: oneshot::Sender<Result<(), P2pError>>,
    },
    SendFile {
        peer_pubkey: String,
        offer: P2pFileOffer,
        file_path: PathBuf,
        timeout: Duration,
        reply: oneshot::Sender<Result<(), P2pError>>,
    },
    CancelTransfer {
        transfer_id: String,
    },
    RefreshStun,
    StunResolved(Vec<SocketAddr>),
    BirthdayWin {
        peer_pubkey: String,
        session_id: [u8; 16],
        socket: Arc<UdpSocket>,
        remote_addr: SocketAddr,
        peer_eph_hex: String,
    },
    AuxPacket {
        peer_pubkey: String,
        session_id: [u8; 16],
        data: Vec<u8>,
        src: SocketAddr,
    },
    Shutdown,
}

/// P2P 后台运行句柄（Android / Windows / Linux 共用纯 Rust 实现）。
pub struct P2pNode {
    cmd_tx: Option<mpsc::UnboundedSender<ActorCmd>>,
    status_snapshot: Arc<Mutex<P2pStatus>>,
    shutdown_flag: Arc<AtomicBool>,
}

impl P2pNode {
    /// 启动 P2P 节点；若配置禁用或被代理策略禁止，则不绑定任何 UDP 端口，零网络/IP 泄露。
    #[allow(clippy::too_many_arguments)]
    pub fn spawn(
        rt: &Handle,
        keys: EchoKeyPair,
        media_dir: PathBuf,
        config: P2pConfig,
        blocked_by_proxy: bool,
        block_reason: Option<String>,
        bind_addr: Option<SocketAddr>,
        outbound_signal_tx: mpsc::UnboundedSender<OutboundSignal>,
        incoming_tx: mpsc::UnboundedSender<P2pIncomingEvent>,
        on_status: Arc<dyn Fn(P2pStatus) + Send + Sync>,
        on_progress: Arc<dyn Fn(P2pTransferProgress) + Send + Sync>,
    ) -> Self {
        let initial = P2pStatus {
            enabled: config.enabled,
            blocked_by_proxy,
            block_reason: block_reason.clone(),
            local_candidates: vec![],
            public_candidate: None,
            ipv6_candidates: vec![],
            nat_type: NatType::Unknown.as_status_str().to_string(),
            strict_proxy_privacy: blocked_by_proxy,
            active_peers: vec![],
        };
        let status_snapshot = Arc::new(Mutex::new(initial.clone()));
        let shutdown_flag = Arc::new(AtomicBool::new(false));

        if !config.enabled || blocked_by_proxy {
            on_status(initial);
            return Self {
                cmd_tx: None,
                status_snapshot,
                shutdown_flag,
            };
        }

        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let actor_cmd_tx = cmd_tx.clone();
        let snap_clone = status_snapshot.clone();
        let stop_clone = shutdown_flag.clone();

        rt.spawn(async move {
            let has_explicit_bind = bind_addr.is_some();
            let bind_target =
                bind_addr.unwrap_or_else(|| SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0));
            let socket = match UdpSocket::bind(bind_target).await {
                Ok(s) => Arc::new(s),
                Err(e) => {
                    let mut st = snap_clone.lock().unwrap();
                    st.block_reason = Some(format!("UDP 端口绑定失败: {e}"));
                    let cur = st.clone();
                    drop(st);
                    on_status(cur);
                    return;
                }
            };
            // 未显式指定 bind_addr 时尝试绑定双栈 IPv6 套接字（环回测试跳过以保持行为一致）
            let socket_v6 = if !has_explicit_bind {
                UdpSocket::bind(SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0))
                    .await
                    .ok()
                    .map(Arc::new)
            } else {
                None
            };

            let mut actor = P2pActor {
                socket,
                socket_v6,
                has_explicit_bind,
                cmd_tx: actor_cmd_tx,
                keys,
                media_dir,
                config,
                local_cands: Vec::new(),
                local_cands_v6: Vec::new(),
                public_addr: None,
                public_addr_v6: None,
                nat_type_v4: NatType::Unknown,
                pending_stun: HashMap::new(),
                stun_observations_v4: HashMap::new(),
                resolved_stun_addrs: Vec::new(),
                last_stun_keepalive: Instant::now(),
                sessions_by_peer: HashMap::new(),
                peer_by_session: HashMap::new(),
                outgoing_transfers: HashMap::new(),
                incoming_transfers: HashMap::new(),
                in_flight_hashes: HashSet::new(),
                verified_transfers: VecDeque::new(),
                pending_text_acks: HashMap::new(),
                recent_offers: VecDeque::new(),
                outbound_signal_tx,
                incoming_tx,
                status_snapshot: snap_clone,
                on_status,
                on_progress,
                shutdown_flag: stop_clone,
            };
            actor.refresh_local_candidates();
            actor.publish_status();
            actor.trigger_stun_queries();
            actor.run(cmd_rx).await;
        });

        Self {
            cmd_tx: Some(cmd_tx),
            status_snapshot,
            shutdown_flag,
        }
    }

    pub fn status(&self) -> P2pStatus {
        self.status_snapshot.lock().unwrap().clone()
    }

    pub fn has_active_session(&self, peer_pubkey: &str) -> bool {
        self.status_snapshot
            .lock()
            .unwrap()
            .active_peers
            .iter()
            .any(|p| p.peer_pubkey == peer_pubkey && p.connected)
    }

    pub fn handle_signal(&self, from_pubkey: String, env: P2pSignalEnvelope) {
        if let Some(ref tx) = self.cmd_tx {
            let _ = tx.send(ActorCmd::HandleSignal { from_pubkey, env });
        }
    }

    pub fn refresh_stun(&self) {
        if let Some(ref tx) = self.cmd_tx {
            let _ = tx.send(ActorCmd::RefreshStun);
        }
    }

    pub fn cancel_transfer(&self, transfer_id: String) {
        if let Some(ref tx) = self.cmd_tx {
            let _ = tx.send(ActorCmd::CancelTransfer { transfer_id });
        }
    }

    pub async fn connect_peer(&self, peer_pubkey: String, timeout: Duration) -> Result<(), P2pError> {
        let Some(ref tx) = self.cmd_tx else {
            let st = self.status();
            if st.blocked_by_proxy {
                return Err(P2pError::BlockedByProxy(
                    st.block_reason
                        .unwrap_or_else(|| "代理不支持 UDP 转发".to_string()),
                ));
            }
            return Err(P2pError::Disabled);
        };
        let (reply_tx, reply_rx) = oneshot::channel();
        tx.send(ActorCmd::ConnectPeer {
            peer_pubkey,
            timeout,
            reply: reply_tx,
        })
        .map_err(|_| P2pError::Disabled)?;
        match tokio::time::timeout(timeout + Duration::from_millis(300), reply_rx).await {
            Ok(Ok(res)) => res,
            _ => Err(P2pError::Timeout(timeout.as_millis() as u64)),
        }
    }

    pub async fn send_text(&self, peer_pubkey: String, msg: P2pChatText) -> Result<(), P2pError> {
        let Some(ref tx) = self.cmd_tx else {
            return Err(P2pError::Disabled);
        };
        let (reply_tx, reply_rx) = oneshot::channel();
        tx.send(ActorCmd::SendText {
            peer_pubkey,
            msg,
            reply: reply_tx,
        })
        .map_err(|_| P2pError::Disabled)?;
        let deadline = TEXT_ACK_MS + 400;
        match tokio::time::timeout(Duration::from_millis(deadline), reply_rx).await {
            Ok(Ok(res)) => res,
            _ => Err(P2pError::Timeout(deadline)),
        }
    }

    pub async fn send_file(
        &self,
        peer_pubkey: String,
        offer: P2pFileOffer,
        file_path: PathBuf,
        timeout: Duration,
    ) -> Result<(), P2pError> {
        let Some(ref tx) = self.cmd_tx else {
            let st = self.status();
            if st.blocked_by_proxy {
                return Err(P2pError::BlockedByProxy(
                    st.block_reason
                        .unwrap_or_else(|| "代理不支持 UDP 转发".to_string()),
                ));
            }
            return Err(P2pError::Disabled);
        };
        let (reply_tx, reply_rx) = oneshot::channel();
        tx.send(ActorCmd::SendFile {
            peer_pubkey,
            offer,
            file_path,
            timeout,
            reply: reply_tx,
        })
        .map_err(|_| P2pError::Disabled)?;
        reply_rx.await.map_err(|_| P2pError::Cancelled)?
    }

    pub fn shutdown(&self) {
        self.shutdown_flag.store(true, Ordering::SeqCst);
        if let Some(ref tx) = self.cmd_tx {
            let _ = tx.send(ActorCmd::Shutdown);
        }
    }
}

struct P2pActor {
    socket: Arc<UdpSocket>,
    socket_v6: Option<Arc<UdpSocket>>,
    has_explicit_bind: bool,
    cmd_tx: mpsc::UnboundedSender<ActorCmd>,
    keys: EchoKeyPair,
    media_dir: PathBuf,
    config: P2pConfig,
    local_cands: Vec<P2pCandidate>,
    local_cands_v6: Vec<P2pCandidate>,
    public_addr: Option<SocketAddr>,
    public_addr_v6: Option<SocketAddr>,
    nat_type_v4: NatType,
    pending_stun: HashMap<[u8; 12], (SocketAddr, Instant)>,
    stun_observations_v4: HashMap<SocketAddr, SocketAddr>,
    resolved_stun_addrs: Vec<SocketAddr>,
    last_stun_keepalive: Instant,
    sessions_by_peer: HashMap<String, PeerSession>,
    peer_by_session: HashMap<[u8; 16], String>,
    outgoing_transfers: HashMap<String, OutgoingTransfer>,
    incoming_transfers: HashMap<String, IncomingTransfer>,
    in_flight_hashes: HashSet<String>,
    verified_transfers: VecDeque<VerifiedTransfer>,
    pending_text_acks: HashMap<(String, String), PendingText>,
    recent_offers: VecDeque<(String, [u8; 16], i64)>,
    outbound_signal_tx: mpsc::UnboundedSender<OutboundSignal>,
    incoming_tx: mpsc::UnboundedSender<P2pIncomingEvent>,
    status_snapshot: Arc<Mutex<P2pStatus>>,
    on_status: Arc<dyn Fn(P2pStatus) + Send + Sync>,
    on_progress: Arc<dyn Fn(P2pTransferProgress) + Send + Sync>,
    shutdown_flag: Arc<AtomicBool>,
}

impl P2pActor {
    async fn drain_udp_packets(
        &mut self,
        sock: &UdpSocket,
        buf: &mut [u8],
        first_n: usize,
        first_src: SocketAddr,
    ) {
        self.on_udp_packet(&buf[..first_n], first_src, false).await;
        // 批量排空就绪 UDP 包，消除逐包 select! 调度开销
        for _ in 0..63 {
            match sock.try_recv_from(buf) {
                Ok((n, src)) => self.on_udp_packet(&buf[..n], src, false).await,
                Err(_) => break,
            }
        }
    }

    async fn send_raw_to(
        &self,
        pkt: &[u8],
        addr: SocketAddr,
        aux_socket: Option<&Arc<UdpSocket>>,
    ) -> Result<(), P2pError> {
        if addr.is_ipv6() {
            if let Some(ref s6) = self.socket_v6 {
                s6.send_to(pkt, addr)
                    .await
                    .map_err(|e| P2pError::Io(e.to_string()))?;
                return Ok(());
            }
            return Err(P2pError::Io("IPv6 套接字不可用".to_string()));
        }
        if let Some(aux) = aux_socket {
            aux.send_to(pkt, addr)
                .await
                .map_err(|e| P2pError::Io(e.to_string()))?;
        } else {
            self.socket
                .send_to(pkt, addr)
                .await
                .map_err(|e| P2pError::Io(e.to_string()))?;
        }
        Ok(())
    }

    async fn run(&mut self, mut cmd_rx: mpsc::UnboundedReceiver<ActorCmd>) {
        let socket_v4 = self.socket.clone();
        let socket_v6 = self.socket_v6.clone();
        let mut recv_buf_v4 = vec![0u8; 65535];
        let mut recv_buf_v6 = if socket_v6.is_some() {
            vec![0u8; 65535]
        } else {
            Vec::new()
        };
        let mut tick = tokio::time::interval(Duration::from_millis(120));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut fast_tick = tokio::time::interval(Duration::from_millis(P2P_FAST_TICK_MS));
        fast_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            if self.shutdown_flag.load(Ordering::SeqCst) {
                break;
            }
            let has_active_transfers =
                !self.outgoing_transfers.is_empty() || !self.incoming_transfers.is_empty();
            tokio::select! {
                Some(cmd) = cmd_rx.recv() => {
                    match cmd {
                        ActorCmd::Shutdown => break,
                        ActorCmd::RefreshStun => {
                            self.stun_observations_v4.clear();
                            self.resolved_stun_addrs.clear();
                            if !self.has_explicit_bind {
                                self.refresh_local_candidates();
                                self.publish_status();
                            }
                            self.trigger_stun_queries();
                        }
                        ActorCmd::StunResolved(addrs) => {
                            if !addrs.is_empty() {
                                self.resolved_stun_addrs = addrs;
                                self.send_stun_requests_to_cached().await;
                            }
                        }
                        ActorCmd::BirthdayWin {
                            peer_pubkey,
                            session_id,
                            socket,
                            remote_addr,
                            peer_eph_hex,
                        } => {
                            self.on_birthday_win(
                                peer_pubkey,
                                session_id,
                                socket,
                                remote_addr,
                                peer_eph_hex,
                            )
                            .await;
                        }
                        ActorCmd::AuxPacket {
                            peer_pubkey,
                            session_id,
                            data,
                            src,
                        } => {
                            let valid_aux = self.sessions_by_peer.get(&peer_pubkey).is_some_and(
                                |s| s.session_id == session_id && s.aux_socket.is_some(),
                            );
                            if valid_aux {
                                self.on_udp_packet(&data, src, true).await;
                            }
                        }
                        ActorCmd::HandleSignal { from_pubkey, env } => {
                            self.on_signal(from_pubkey, env).await;
                        }
                        ActorCmd::ConnectPeer { peer_pubkey, timeout, reply } => {
                            self.on_connect_peer(peer_pubkey, timeout, reply).await;
                        }
                        ActorCmd::SendText { peer_pubkey, msg, reply } => {
                            self.on_send_text(peer_pubkey, msg, reply).await;
                        }
                        ActorCmd::SendFile { peer_pubkey, offer, file_path, timeout, reply } => {
                            self.on_send_file(peer_pubkey, offer, file_path, timeout, reply).await;
                        }
                        ActorCmd::CancelTransfer { transfer_id } => {
                            self.on_cancel_transfer(&transfer_id).await;
                        }
                    }
                }
                res = socket_v4.recv_from(&mut recv_buf_v4) => {
                    if let Ok((n, src)) = res {
                        self.drain_udp_packets(&socket_v4, &mut recv_buf_v4, n, src).await;
                    }
                }
                res = recv_optional_udp(socket_v6.as_ref(), &mut recv_buf_v6) => {
                    if let Ok((n, src)) = res {
                        if let Some(ref s6) = socket_v6 {
                            self.drain_udp_packets(s6, &mut recv_buf_v6, n, src).await;
                        }
                    }
                }
                _ = fast_tick.tick(), if has_active_transfers => {
                    self.on_transfer_tick().await;
                }
                _ = tick.tick() => {
                    self.on_tick().await;
                }
            }
        }
    }

    fn expire_silent_peer(&mut self, peer: &str, since: Instant) {
        if self
            .sessions_by_peer
            .get(peer)
            .is_some_and(|s| s.connected && s.last_activity <= since)
        {
            if let Some(old) = self.sessions_by_peer.remove(peer) {
                self.peer_by_session.remove(&old.session_id);
                self.publish_status();
            }
        }
    }

    async fn retry_texts(&mut self, now: Instant) {
        let mut due = Vec::new();
        let mut expired = Vec::new();
        self.pending_text_acks.retain(|key, pending| {
            if pending.reply.is_closed() {
                return false;
            }
            let elapsed = now.saturating_duration_since(pending.started);
            if elapsed >= Duration::from_millis(TEXT_ACK_MS) {
                expired.push(key.clone());
            } else if TEXT_RETRY_MS
                .get(pending.retries)
                .is_some_and(|ms| elapsed >= Duration::from_millis(*ms))
            {
                pending.retries += 1;
                due.push((key.0.clone(), ControlFrame::ChatText(pending.msg.clone())));
            }
            true
        });
        for key in expired {
            if let Some(pending) = self.pending_text_acks.remove(&key) {
                self.expire_silent_peer(&key.0, pending.started);
                let _ = pending.reply.send(Err(P2pError::Timeout(TEXT_ACK_MS)));
            }
        }
        for (peer, frame) in due {
            let _ = self.send_control_frame(&peer, &frame).await;
        }
    }

    async fn on_tick(&mut self) {
        self.retry_texts(Instant::now()).await;
        let now = Instant::now();
        let timeout_ms = self.config.timeout_ms.clamp(3000, 10_000);

        // 1. 清理过期 STUN 请求并每 25s 刷新 STUN 保持 NAT UDP 映射活跃
        self.pending_stun
            .retain(|_, (_, ts)| now.duration_since(*ts) < Duration::from_secs(4));
        if now.duration_since(self.last_stun_keepalive)
            >= Duration::from_secs(P2P_STUN_KEEPALIVE_SECS)
        {
            if !self.resolved_stun_addrs.is_empty() {
                self.send_stun_requests_to_cached().await;
            } else if !self.config.stun_servers.is_empty() {
                self.trigger_stun_queries();
            } else {
                self.last_stun_keepalive = now;
            }
        }

        // 2. 处理连接中重探 / 超时 / 活跃会话认证保活（节流发送）与过期回收
        let mut to_probe: Vec<String> = Vec::new();
        let mut to_keepalive: Vec<String> = Vec::new();
        let mut expired: Vec<String> = Vec::new();
        for (peer, sess) in self.sessions_by_peer.iter_mut() {
            if !sess.connected {
                let effective_timeout = sess.connect_timeout;
                if now.duration_since(sess.last_activity) > effective_timeout {
                    let ms = effective_timeout.as_millis() as u64;
                    for w in sess.connect_waiters.drain(..) {
                        let _ = w.send(Err(P2pError::Timeout(ms)));
                    }
                    expired.push(peer.clone());
                } else if !sess.candidates.is_empty() {
                    to_probe.push(peer.clone());
                }
            } else if now.duration_since(sess.last_activity) > Duration::from_secs(P2P_IDLE_SECS) {
                expired.push(peer.clone());
            } else if now.duration_since(sess.last_activity) > Duration::from_secs(P2P_KEEPALIVE_SECS)
            {
                let due = sess
                    .last_keepalive_sent
                    .is_none_or(|last| now.duration_since(last) >= Duration::from_secs(15));
                if due {
                    sess.last_keepalive_sent = Some(now);
                    to_keepalive.push(peer.clone());
                }
            }
        }
        for peer in to_probe {
            if let Some(s) = self.sessions_by_peer.get(&peer) {
                self.send_probe_burst(s, PKT_PROBE).await;
            }
        }
        for peer in to_keepalive {
            let _ = self
                .send_control_frame(&peer, &ControlFrame::Keepalive)
                .await;
        }
        if !expired.is_empty() {
            for peer in expired {
                if let Some(old) = self.sessions_by_peer.remove(&peer) {
                    self.peer_by_session.remove(&old.session_id);
                }
            }
            self.publish_status();
        }

        // 2.5 回收超时无进展的入站文件传输，防止 FD 与 in_flight_hashes 永久泄漏
        let stale_incoming: Vec<String> = self
            .incoming_transfers
            .iter()
            .filter(|(_, inc)| {
                now.duration_since(inc.last_activity) > Duration::from_secs(P2P_IDLE_SECS)
            })
            .map(|(tid, _)| tid.clone())
            .collect();
        for tid in stale_incoming {
            if let Some(inc) = self.take_incoming(&tid) {
                self.emit_progress(
                    &inc.offer,
                    &inc.peer_pubkey,
                    inc.received_offset,
                    false,
                    "failed",
                    Some("P2P 接收超时".to_string()),
                );
            }
        }

        // 3. 未接受的 FileOffer 重试与建连超时检测（已接受传输由 10ms fast_tick 处理选择性 RTO 与续发）
        let mut resend_offers: Vec<(String, P2pFileOffer)> = Vec::new();
        let mut failed_ids: Vec<(String, String)> = Vec::new();
        for (tid, t) in self.outgoing_transfers.iter_mut() {
            if !t.accepted {
                if now.duration_since(t.started_at) >= t.connect_timeout {
                    failed_ids.push((tid.clone(), "P2P 文件传输超时".to_string()));
                } else if now.duration_since(t.last_tx) >= Duration::from_millis(250) {
                    t.last_tx = now;
                    resend_offers.push((t.peer_pubkey.clone(), t.offer.clone()));
                }
            }
        }
        for (peer, offer) in resend_offers {
            if self
                .sessions_by_peer
                .get(&peer)
                .is_some_and(|s| s.connected)
            {
                let _ = self
                    .send_control_frame(&peer, &ControlFrame::FileOffer(offer))
                    .await;
            }
        }
        self.fail_outgoing_transfers(failed_ids, timeout_ms);
    }
}
