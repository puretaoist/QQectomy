//! P2P 认证握手加密会话：BIP-340 身份验签、临时 ECDH + HKDF 双向密钥与 XChaCha20-Poly1305 AEAD 通道。

use super::*;
use crate::crypto::{nip44_conversation_key, parse_pubkey, verify_schnorr};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use hkdf::Hkdf;

pub(super) fn handshake_digest(
    session_id: &[u8; 16],
    sender_pubkey: &str,
    sender_eph_pubkey: &str,
    peer_pubkey: &str,
    role: u8,
) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"qqectomy-p2p-v1");
    h.update(session_id);
    h.update(sender_pubkey.as_bytes());
    h.update(sender_eph_pubkey.as_bytes());
    h.update(peer_pubkey.as_bytes());
    h.update([role]);
    h.finalize().into()
}

pub(super) fn derive_directional_keys(
    my_eph: &EchoKeyPair,
    peer_eph_hex: &str,
    session_id: &[u8; 16],
    initiator: bool,
) -> Result<([u8; 32], [u8; 32]), P2pError> {
    let peer_pk =
        parse_pubkey(peer_eph_hex).map_err(|e| P2pError::AuthFailed(e.to_string()))?;
    let shared = nip44_conversation_key(&my_eph.secret_bytes(), &peer_pk)
        .map_err(|e| P2pError::AuthFailed(e.to_string()))?;
    let hk = Hkdf::<Sha256>::new(Some(session_id), &shared);
    let mut i2r = [0u8; 32];
    let mut r2i = [0u8; 32];
    hk.expand(b"qqectomy-p2p-v1-i2r", &mut i2r)
        .map_err(|_| P2pError::AuthFailed("HKDF expand failed".to_string()))?;
    hk.expand(b"qqectomy-p2p-v1-r2i", &mut r2i)
        .map_err(|_| P2pError::AuthFailed("HKDF expand failed".to_string()))?;
    if initiator {
        Ok((i2r, r2i))
    } else {
        Ok((r2i, i2r))
    }
}

pub(super) fn make_nonce(session_id: &[u8; 16], seq: u64) -> [u8; 24] {
    let mut nonce = [0u8; 24];
    nonce[..16].copy_from_slice(session_id);
    nonce[16..24].copy_from_slice(&seq.to_be_bytes());
    nonce
}

pub(super) fn build_probe_packet(
    keys: &EchoKeyPair,
    session_id: &[u8; 16],
    my_eph_hex: &str,
    peer_pubkey: &str,
    initiator: bool,
    pkt_type: u8,
) -> Option<Vec<u8>> {
    let role = if initiator { 1 } else { 2 };
    let my_pk = keys.pubkey_hex();
    let digest = handshake_digest(session_id, &my_pk, my_eph_hex, peer_pubkey, role);
    let sig_hex = keys.sign_schnorr(&digest).ok()?;
    let payload = ProbePayload {
        sender_pubkey: my_pk,
        sender_eph_pubkey: my_eph_hex.to_string(),
        role,
        sig_hex,
    };
    let body = serde_json::to_vec(&payload).ok()?;
    Some(encode_packet(pkt_type, session_id, &body))
}

pub(super) fn verify_probe_packet(
    buf: &[u8],
    expected_sid: &[u8; 16],
    expected_peer_pubkey: &str,
    my_pubkey: &str,
    expected_role: u8,
    known_peer_eph: Option<&str>,
) -> Option<(u8, ProbePayload)> {
    if buf.len() < 22 || buf[..4] != P2P_MAGIC || buf[4] != P2P_PROTOCOL_VERSION {
        return None;
    }
    let pkt_type = buf[5];
    if pkt_type != PKT_PROBE && pkt_type != PKT_PROBE_ACK {
        return None;
    }
    if &buf[6..22] != expected_sid {
        return None;
    }
    let probe = serde_json::from_slice::<ProbePayload>(&buf[22..]).ok()?;
    if probe.sender_pubkey != expected_peer_pubkey || probe.role != expected_role {
        return None;
    }
    if let Some(known_eph) = known_peer_eph {
        if known_eph != probe.sender_eph_pubkey {
            return None;
        }
    }
    let digest = handshake_digest(
        expected_sid,
        &probe.sender_pubkey,
        &probe.sender_eph_pubkey,
        my_pubkey,
        probe.role,
    );
    if !verify_schnorr(&probe.sender_pubkey, &digest, &probe.sig_hex) {
        return None;
    }
    Some((pkt_type, probe))
}

pub(super) struct PeerSession {
    pub(super) peer_pubkey: String,
    pub(super) session_id: [u8; 16],
    pub(super) initiator: bool,
    pub(super) my_eph: EchoKeyPair,
    pub(super) peer_eph_hex: Option<String>,
    pub(super) peer_nat_type: Option<NatType>,
    pub(super) peer_srflx_v4: Option<SocketAddr>,
    pub(super) peer_public_ipv4s: Vec<IpAddr>,
    pub(super) peer_offer_ts: Option<i64>,
    pub(super) candidates: Vec<SocketAddr>,
    pub(super) remote_addr: Option<SocketAddr>,
    pub(super) aux_socket: Option<Arc<UdpSocket>>,
    pub(super) aux_cancel: Option<Arc<AtomicBool>>,
    pub(super) aux_reader: Option<tokio::task::JoinHandle<()>>,
    /// 辅助套接字收到单向 PROBE 后的双向确认截止时间；超时未收 PROBE_ACK/PKT_DATA 则归还持久化池继续打洞。
    pub(super) aux_confirm_deadline: Option<Instant>,
    pub(super) punch_started: bool,
    pub(super) punch_cancel: Option<Arc<AtomicBool>>,
    pub(super) connected: bool,
    pub(super) connect_timeout: Duration,
    pub(super) tx_cipher: Option<XChaCha20Poly1305>,
    pub(super) rx_cipher: Option<XChaCha20Poly1305>,
    pub(super) tx_seq: u64,
    pub(super) replay: BitReplayWindow<128>,
    pub(super) last_activity: Instant,
    /// 自上次收到有效回包后的首次发包时刻（用于 `tx && !rx` 单向黑洞检测，收到回包即清零）。
    pub(super) tx_since_rx: Option<Instant>,
    pub(super) health: PeerHealth,
    pub(super) last_signal_sent: Instant,
    pub(super) signal_retries: u8,
    pub(super) last_seen_unix: i64,
    pub(super) connect_waiters: Vec<oneshot::Sender<Result<(), P2pError>>>,
}

impl Drop for PeerSession {
    fn drop(&mut self) {
        self.cancel_punch();
        self.clear_aux_socket();
    }
}

impl PeerSession {
    pub(super) fn new(
        peer_pubkey: String,
        session_id: [u8; 16],
        initiator: bool,
        my_eph: EchoKeyPair,
        connect_timeout: Duration,
    ) -> Self {
        let now = Instant::now();
        Self {
            peer_pubkey,
            session_id,
            initiator,
            my_eph,
            peer_eph_hex: None,
            peer_nat_type: None,
            peer_srflx_v4: None,
            peer_public_ipv4s: Vec::new(),
            peer_offer_ts: None,
            candidates: Vec::new(),
            remote_addr: None,
            aux_socket: None,
            aux_cancel: None,
            aux_reader: None,
            aux_confirm_deadline: None,
            punch_started: false,
            punch_cancel: None,
            connected: false,
            connect_timeout,
            tx_cipher: None,
            rx_cipher: None,
            tx_seq: 0,
            replay: BitReplayWindow::default(),
            last_activity: now,
            tx_since_rx: None,
            health: PeerHealth::new(now),
            last_signal_sent: now,
            signal_retries: 0,
            last_seen_unix: now_unix_secs(),
            connect_waiters: Vec::new(),
        }
    }

    pub(super) fn session_id_hex(&self) -> String {
        hex::encode(self.session_id)
    }

    pub(super) fn cancel_punch(&mut self) {
        if let Some(cancel) = self.punch_cancel.take() {
            cancel.store(true, Ordering::SeqCst);
        }
    }

    pub(super) fn clear_aux_socket(&mut self) {
        let _ = self.take_aux_socket();
    }

    pub(super) fn take_aux_socket(&mut self) -> Option<Arc<UdpSocket>> {
        if let Some(cancel) = self.aux_cancel.take() {
            cancel.store(true, Ordering::SeqCst);
        }
        // 立刻中止旧的 aux 读循环，避免把套接字归还持久化池后出现 250ms 双 recv_from 竞态偷包
        if let Some(reader) = self.aux_reader.take() {
            reader.abort();
        }
        self.aux_confirm_deadline = None;
        self.aux_socket.take()
    }

    pub(super) fn ensure_keys(&mut self, peer_eph: &str) -> Result<(), P2pError> {
        if self.tx_cipher.is_some() && self.peer_eph_hex.as_deref() == Some(peer_eph) {
            return Ok(());
        }
        let (tx, rx) =
            derive_directional_keys(&self.my_eph, peer_eph, &self.session_id, self.initiator)?;
        self.peer_eph_hex = Some(peer_eph.to_string());
        self.tx_cipher = Some(XChaCha20Poly1305::new((&tx).into()));
        self.rx_cipher = Some(XChaCha20Poly1305::new((&rx).into()));
        Ok(())
    }

    pub(super) fn encrypt_data(&mut self, plaintext: &[u8]) -> Result<Vec<u8>, P2pError> {
        let cipher = self.tx_cipher.as_ref().ok_or(P2pError::NotConnected)?;
        self.tx_seq = self.tx_seq.wrapping_add(1).max(1);
        let seq = self.tx_seq;
        let mut header = [0u8; 30];
        header[0..4].copy_from_slice(&P2P_MAGIC);
        header[4] = P2P_PROTOCOL_VERSION;
        header[5] = PKT_DATA;
        header[6..22].copy_from_slice(&self.session_id);
        header[22..30].copy_from_slice(&seq.to_be_bytes());

        let nonce = make_nonce(&self.session_id, seq);
        let ct = cipher
            .encrypt(
                XNonce::from_slice(&nonce),
                Payload {
                    msg: plaintext,
                    aad: &header,
                },
            )
            .map_err(|_| P2pError::AuthFailed("AEAD 加密失败".to_string()))?;
        let mut pkt = Vec::with_capacity(30 + ct.len());
        pkt.extend_from_slice(&header);
        pkt.extend_from_slice(&ct);
        Ok(pkt)
    }

    pub(super) fn decrypt_data(&mut self, raw_pkt: &[u8]) -> Result<Vec<u8>, P2pError> {
        if raw_pkt.len() < 30 {
            return Err(P2pError::AuthFailed("数据包长度不足".to_string()));
        }
        let cipher = self.rx_cipher.as_ref().ok_or(P2pError::NotConnected)?;
        let header = &raw_pkt[..30];
        let mut seq_b = [0u8; 8];
        seq_b.copy_from_slice(&raw_pkt[22..30]);
        let seq = u64::from_be_bytes(seq_b);

        // 先验 AEAD，通过后再推进 2048 宽防重放窗口（防止伪造大 seq 毒化窗口）
        let nonce = make_nonce(&self.session_id, seq);
        let pt = cipher
            .decrypt(
                XNonce::from_slice(&nonce),
                Payload {
                    msg: &raw_pkt[30..],
                    aad: header,
                },
            )
            .map_err(|_| P2pError::AuthFailed("AEAD 认证解密失败".to_string()))?;
        if !self.replay.check_and_record(seq) {
            return Err(P2pError::AuthFailed("重放或过期数据包被拒绝".to_string()));
        }
        Ok(pt)
    }

    pub(super) fn notify_connected(&mut self) {
        let now = Instant::now();
        self.connected = true;
        self.aux_confirm_deadline = None;
        self.last_activity = now;
        self.tx_since_rx = None;
        self.health.reset_connected(now);
        self.last_seen_unix = now_unix_secs();
        for w in self.connect_waiters.drain(..) {
            let _ = w.send(Ok(()));
        }
    }
}

impl P2pActor {
    pub(super) async fn send_encrypted_frame_inner(
        &mut self,
        peer_pubkey: &str,
        payload: &[u8],
        track_tx: bool,
    ) -> Result<(), P2pError> {
        let (pkt, addr, aux_socket) = {
            let sess = self
                .sessions_by_peer
                .get_mut(peer_pubkey)
                .ok_or(P2pError::NotConnected)?;
            if !sess.connected {
                return Err(P2pError::NotConnected);
            }
            let addr = sess.remote_addr.ok_or(P2pError::NotConnected)?;
            let pkt = sess.encrypt_data(payload)?;
            if track_tx {
                sess.tx_since_rx.get_or_insert_with(Instant::now);
            }
            (pkt, addr, sess.aux_socket.clone())
        };
        self.send_raw_to(&pkt, addr, aux_socket.as_ref()).await
    }

    pub(super) async fn send_encrypted_frame(
        &mut self,
        peer_pubkey: &str,
        payload: &[u8],
    ) -> Result<(), P2pError> {
        // 仅用于发送 FRAME_FILE_ACK 等纯确认帧，不触发发送侧 tx_since_rx 单向黑洞计时
        self.send_encrypted_frame_inner(peer_pubkey, payload, false)
            .await
    }

    pub(super) async fn send_control_frame(
        &mut self,
        peer_pubkey: &str,
        frame: &ControlFrame,
    ) -> Result<(), P2pError> {
        let json_bytes = serde_json::to_vec(frame).map_err(|e| P2pError::Io(e.to_string()))?;
        let mut payload = Vec::with_capacity(1 + json_bytes.len());
        payload.push(FRAME_JSON);
        payload.extend_from_slice(&json_bytes);
        // 仅对明确期待对端回包的请求帧启用 tx_since_rx 黑洞检测，避免 ChatAck/FileVerified 等叶节点确认帧误杀会话
        let track_tx = matches!(
            frame,
            ControlFrame::ChatText(_)
                | ControlFrame::FileOffer(_)
                | ControlFrame::FileAccept { .. }
                | ControlFrame::FileDone { .. }
        );
        self.send_encrypted_frame_inner(peer_pubkey, &payload, track_tx)
            .await
    }

    pub(super) async fn send_keepalive(&mut self, peer_pubkey: &str) {
        if self
            .send_control_frame(peer_pubkey, &ControlFrame::Keepalive)
            .await
            .is_ok()
        {
            if let Some(sess) = self.sessions_by_peer.get_mut(peer_pubkey) {
                sess.health.on_ping_sent(Instant::now());
            }
        }
    }
}
