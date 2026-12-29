//! 精简纯 Rust P2P 直连引擎（零第三方中继、零 TUN/VPN、零 LGPL 代码）：
//! - 信令：复用现有 Nostr NIP-17 Gift Wrap 加密交换 Offer / Answer / 候选地址与能力协商
//! - 地址发现：内置精简 RFC 5389 STUN Binding（IPv4 优先）+ 本机局域网候选探测
//! - 穿透与保活：UDP 同时探测打洞、NAT 地址变化自适应、3～5s 超时、20s 保活心跳
//! - 安全：Nostr secp256k1 BIP-340 身份验签 + 临时 ECDH 会话密钥 + HKDF 双向密钥
//!   + XChaCha20-Poly1305 AEAD + 64 包滑动窗口防重放
//! - 文件传输：1100B 分块、滑动窗口流控、累计 ACK 重传、取消、进度回调、`.part` 断点续传、
//!   完整 SHA-256 校验后原子改名、同哈希并发去重

use crate::crypto::{
    compute_file_sha256, nip44_conversation_key, parse_pubkey, verify_schnorr, EchoKeyPair,
};
use crate::models::{ContentDescriptor, P2pConfig, P2pPeerStatus, P2pStatus, P2pTransferProgress};
use crate::nostr::now_unix_secs;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use hkdf::Hkdf;
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::net::UdpSocket;
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot};

pub const P2P_PROTOCOL_VERSION: u8 = 1;
pub const P2P_MAGIC: [u8; 4] = *b"QQP2";
pub const P2P_CHUNK_SIZE: usize = 1100;
pub const P2P_WINDOW_CHUNKS: usize = 16;
pub const P2P_KEEPALIVE_SECS: u64 = 20;
pub const P2P_IDLE_SECS: u64 = 60;
pub const P2P_SIGNAL_PREFIX: &str = "\x1eQQECTOMY_P2P_V1:";
pub const NOSTR_SMALL_MEDIA_PREFIX: &str = "\x1eQQECTOMY_MEDIA_V1:";
pub const NOSTR_FILE_MANIFEST_PREFIX: &str = "\x1eQQECTOMY_MANIFEST_V1:";
/// Nostr NIP-44 内嵌小内容原始体积阈值（28KB 原始字节 ≈ 38KB Base64，安全低于 65535B 上限）。
pub const SMALL_MEDIA_NOSTR_LIMIT_BYTES: u64 = 28 * 1024;

const PKT_PROBE: u8 = 0x01;
const PKT_PROBE_ACK: u8 = 0x02;
const PKT_DATA: u8 = 0x03;
const PKT_KEEPALIVE: u8 = 0x04;
const PKT_CLOSE: u8 = 0x05;

const FRAME_JSON: u8 = 0x01;
const FRAME_FILE_CHUNK: u8 = 0x12;
const FRAME_FILE_ACK: u8 = 0x13;

const STUN_MAGIC_COOKIE: [u8; 4] = [0x21, 0x12, 0xA4, 0x42];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum P2pErrorCode {
    Disabled,
    BlockedByProxy,
    VersionMismatch,
    AuthFailed,
    Timeout,
    PeerUnreachable,
    HashMismatch,
    Cancelled,
    ProtocolError,
    IoError,
}

#[derive(Debug, Error)]
pub enum P2pError {
    #[error("P2P 未启用")]
    Disabled,
    #[error("代理策略禁止 P2P 直连: {0}")]
    BlockedByProxy(String),
    #[error("P2P 连接超时（{0}ms）")]
    Timeout(u64),
    #[error("P2P 身份认证失败: {0}")]
    AuthFailed(String),
    #[error("P2P 对端无活跃直连")]
    NotConnected,
    #[error("P2P 传输已取消")]
    Cancelled,
    #[error("P2P 完整性校验失败: {0}")]
    HashMismatch(String),
    #[error("P2P IO/网络错误: {0}")]
    Io(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateKind {
    Host,
    Srflx,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct P2pCandidate {
    pub kind: CandidateKind,
    pub addr: String,
    pub priority: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignalKind {
    Offer,
    Answer,
    Candidates,
    Close,
}

/// 通过 Nostr Gift Wrap 端到端加密交换的 P2P 信令包。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct P2pSignalEnvelope {
    pub v: u8,
    pub session_id: String,
    pub kind: SignalKind,
    pub ephemeral_pubkey_hex: String,
    pub candidates: Vec<P2pCandidate>,
    pub capabilities: Vec<String>,
    pub ts: i64,
    #[serde(default)]
    pub error_code: Option<P2pErrorCode>,
}

/// 经 Nostr 发送的加密小内容（头像/缩略图等 <= 28KB）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NostrInlineMedia {
    pub v: u8,
    pub message_id: String,
    pub body: String,
    pub descriptor: ContentDescriptor,
    pub data_b64: String,
}

/// 经 Nostr 发送的大文件加密 manifest（绝不包含文件本体）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NostrFileManifest {
    pub v: u8,
    pub message_id: String,
    pub body: String,
    pub descriptor: ContentDescriptor,
    pub delivered_via: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct P2pChatText {
    pub message_id: String,
    pub conversation_id: String,
    pub group_id: Option<String>,
    pub group_title: Option<String>,
    pub body: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct P2pFileOffer {
    pub transfer_id: String,
    pub message_id: String,
    pub conversation_id: String,
    pub group_id: Option<String>,
    pub group_title: Option<String>,
    pub body: String,
    pub created_at: i64,
    pub descriptor: ContentDescriptor,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
enum ControlFrame {
    ChatText(P2pChatText),
    ChatAck { message_id: String },
    FileOffer(P2pFileOffer),
    FileAccept { transfer_id: String, resume_offset: u64 },
    FileDone { transfer_id: String, sha256: String },
    FileVerified {
        transfer_id: String,
        ok: bool,
        error: Option<String>,
    },
    FileCancel { transfer_id: String, reason: String },
    Keepalive,
    KeepaliveAck,
    Close,
}

/// P2P 收到的应用层事件（回调给 `EchoEngine` 入库与通知前端）。
#[derive(Debug, Clone)]
pub enum P2pIncomingEvent {
    TextMessage {
        peer_pubkey: String,
        msg: P2pChatText,
    },
    FileReceived {
        peer_pubkey: String,
        offer: P2pFileOffer,
        final_path: PathBuf,
        stored_file_name: String,
    },
}

/// 需要通过 Nostr Gift Wrap 发往对端的信令消息。
#[derive(Debug, Clone)]
pub struct OutboundSignal {
    pub peer_pubkey: String,
    pub envelope: P2pSignalEnvelope,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ProbePayload {
    sender_pubkey: String,
    sender_eph_pubkey: String,
    role: u8,
    sig_hex: String,
}

/// 64 包滑动窗口防重放器（拒绝重复包和落后超过 64 的旧包）。
#[derive(Debug, Default)]
pub struct ReplayWindow {
    initialized: bool,
    max_seq: u64,
    bitmap: u64,
}

impl ReplayWindow {
    pub fn check_and_record(&mut self, seq: u64) -> bool {
        if seq == 0 {
            return false;
        }
        if !self.initialized {
            self.initialized = true;
            self.max_seq = seq;
            self.bitmap = 1;
            return true;
        }
        if seq > self.max_seq {
            let shift = seq - self.max_seq;
            if shift >= 64 {
                self.bitmap = 1;
            } else {
                self.bitmap = (self.bitmap << shift) | 1;
            }
            self.max_seq = seq;
            true
        } else {
            let diff = self.max_seq - seq;
            if diff >= 64 {
                return false;
            }
            let mask = 1u64 << diff;
            if (self.bitmap & mask) != 0 {
                return false;
            }
            self.bitmap |= mask;
            true
        }
    }
}

/// 根据文件名推断常见 MIME 类型。
pub fn infer_mime_type(file_name: &str) -> String {
    let ext = Path::new(file_name)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "mp4" | "m4v" => "video/mp4",
        "mkv" => "video/x-matroska",
        "webm" => "video/webm",
        "m4a" => "audio/mp4",
        "mp3" => "audio/mpeg",
        "ogg" | "opus" => "audio/ogg",
        "wav" => "audio/wav",
        "pdf" => "application/pdf",
        "txt" | "md" => "text/plain",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
    .to_string()
}

pub fn safe_media_filename(sha256: &str, original_name: &str) -> String {
    let ext = Path::new(original_name)
        .extension()
        .and_then(|s| s.to_str())
        .filter(|s| s.len() <= 10 && s.chars().all(|c| c.is_ascii_alphanumeric()))
        .unwrap_or("bin");
    format!("{sha256}.{ext}")
}

/// 构造 RFC 5389 STUN Binding Request（20 字节）。
pub fn build_stun_binding_request(tx_id: [u8; 12]) -> [u8; 20] {
    let mut pkt = [0u8; 20];
    pkt[0] = 0x00;
    pkt[1] = 0x01; // Binding Request
    pkt[2] = 0x00;
    pkt[3] = 0x00; // Message Length = 0
    pkt[4..8].copy_from_slice(&STUN_MAGIC_COOKIE);
    pkt[8..20].copy_from_slice(&tx_id);
    pkt
}

/// 解析 RFC 5389 STUN Binding Success Response 中的 IPv4 映射地址（XOR-MAPPED-ADDRESS 优先）。
pub fn parse_stun_binding_response(buf: &[u8], expected_tx_id: &[u8; 12]) -> Option<SocketAddr> {
    if buf.len() < 20 {
        return None;
    }
    if buf[0] != 0x01 || buf[1] != 0x01 {
        return None; // 非 Binding Success Response
    }
    if buf[4..8] != STUN_MAGIC_COOKIE || &buf[8..20] != expected_tx_id {
        return None;
    }
    let msg_len = u16::from_be_bytes([buf[2], buf[3]]) as usize;
    let end = (20 + msg_len).min(buf.len());
    let mut pos = 20;
    let mut mapped_fallback: Option<SocketAddr> = None;

    while pos + 4 <= end {
        let attr_type = u16::from_be_bytes([buf[pos], buf[pos + 1]]);
        let attr_len = u16::from_be_bytes([buf[pos + 2], buf[pos + 3]]) as usize;
        pos += 4;
        if pos + attr_len > end {
            break;
        }
        let val = &buf[pos..pos + attr_len];
        if attr_type == 0x0020 && attr_len >= 8 && val[1] == 0x01 {
            // XOR-MAPPED-ADDRESS IPv4
            let xport = u16::from_be_bytes([val[2], val[3]]) ^ 0x2112;
            let ip = Ipv4Addr::new(
                val[4] ^ STUN_MAGIC_COOKIE[0],
                val[5] ^ STUN_MAGIC_COOKIE[1],
                val[6] ^ STUN_MAGIC_COOKIE[2],
                val[7] ^ STUN_MAGIC_COOKIE[3],
            );
            return Some(SocketAddr::new(IpAddr::V4(ip), xport));
        } else if attr_type == 0x0001 && attr_len >= 8 && val[1] == 0x01 {
            // MAPPED-ADDRESS IPv4
            let port = u16::from_be_bytes([val[2], val[3]]);
            let ip = Ipv4Addr::new(val[4], val[5], val[6], val[7]);
            mapped_fallback = Some(SocketAddr::new(IpAddr::V4(ip), port));
        }
        let padded = (attr_len + 3) & !3;
        pos += padded;
    }
    mapped_fallback
}

fn handshake_digest(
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

fn derive_directional_keys(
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

fn make_nonce(session_id: &[u8; 16], seq: u64) -> [u8; 24] {
    let mut nonce = [0u8; 24];
    nonce[..16].copy_from_slice(session_id);
    nonce[16..24].copy_from_slice(&seq.to_be_bytes());
    nonce
}

fn encode_packet(pkt_type: u8, session_id: &[u8; 16], body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(22 + body.len());
    out.extend_from_slice(&P2P_MAGIC);
    out.push(P2P_PROTOCOL_VERSION);
    out.push(pkt_type);
    out.extend_from_slice(session_id);
    out.extend_from_slice(body);
    out
}

fn encode_chunk_frame(transfer_id: &str, offset: u64, data: &[u8]) -> Vec<u8> {
    let tid = transfer_id.as_bytes();
    let mut out = Vec::with_capacity(1 + 1 + tid.len() + 8 + data.len());
    out.push(FRAME_FILE_CHUNK);
    out.push(tid.len().min(255) as u8);
    out.extend_from_slice(&tid[..tid.len().min(255)]);
    out.extend_from_slice(&offset.to_be_bytes());
    out.extend_from_slice(data);
    out
}

fn decode_chunk_frame(buf: &[u8]) -> Option<(String, u64, &[u8])> {
    if buf.len() < 10 || buf[0] != FRAME_FILE_CHUNK {
        return None;
    }
    let tlen = buf[1] as usize;
    if buf.len() < 2 + tlen + 8 {
        return None;
    }
    let tid = std::str::from_utf8(&buf[2..2 + tlen]).ok()?.to_string();
    let mut off_b = [0u8; 8];
    off_b.copy_from_slice(&buf[2 + tlen..2 + tlen + 8]);
    let offset = u64::from_be_bytes(off_b);
    Some((tid, offset, &buf[2 + tlen + 8..]))
}

fn encode_ack_frame(transfer_id: &str, next_offset: u64) -> Vec<u8> {
    let tid = transfer_id.as_bytes();
    let mut out = Vec::with_capacity(1 + 1 + tid.len() + 8);
    out.push(FRAME_FILE_ACK);
    out.push(tid.len().min(255) as u8);
    out.extend_from_slice(&tid[..tid.len().min(255)]);
    out.extend_from_slice(&next_offset.to_be_bytes());
    out
}

fn decode_ack_frame(buf: &[u8]) -> Option<(String, u64)> {
    if buf.len() < 10 || buf[0] != FRAME_FILE_ACK {
        return None;
    }
    let tlen = buf[1] as usize;
    if buf.len() < 2 + tlen + 8 {
        return None;
    }
    let tid = std::str::from_utf8(&buf[2..2 + tlen]).ok()?.to_string();
    let mut off_b = [0u8; 8];
    off_b.copy_from_slice(&buf[2 + tlen..2 + tlen + 8]);
    Some((tid, u64::from_be_bytes(off_b)))
}

fn detect_local_ipv4() -> Option<Ipv4Addr> {
    // 通过本地路由表探测默认出网 IPv4（UDP connect 不发包）
    for target in ["223.5.5.5:53", "1.1.1.1:53"] {
        if let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0") {
            if sock.connect(target).is_ok() {
                if let Ok(SocketAddr::V4(v4)) = sock.local_addr() {
                    if !v4.ip().is_unspecified() && !v4.ip().is_loopback() {
                        return Some(*v4.ip());
                    }
                }
            }
        }
    }
    None
}

fn parse_session_id_hex(hex_str: &str) -> Option<[u8; 16]> {
    let raw = hex::decode(hex_str).ok()?;
    if raw.len() != 16 {
        return None;
    }
    let mut out = [0u8; 16];
    out.copy_from_slice(&raw);
    Some(out)
}

fn random_session_id() -> [u8; 16] {
    let mut id = [0u8; 16];
    OsRng.fill_bytes(&mut id);
    id
}

struct PeerSession {
    peer_pubkey: String,
    session_id: [u8; 16],
    initiator: bool,
    my_eph: EchoKeyPair,
    peer_eph_hex: Option<String>,
    candidates: Vec<SocketAddr>,
    remote_addr: Option<SocketAddr>,
    connected: bool,
    tx_key: Option<[u8; 32]>,
    rx_key: Option<[u8; 32]>,
    tx_seq: u64,
    replay: ReplayWindow,
    last_activity: Instant,
    last_keepalive_sent: Option<Instant>,
    last_seen_unix: i64,
    connect_waiters: Vec<oneshot::Sender<Result<(), P2pError>>>,
}

impl PeerSession {
    fn session_id_hex(&self) -> String {
        hex::encode(self.session_id)
    }

    fn ensure_keys(&mut self, peer_eph: &str) -> Result<(), P2pError> {
        if self.tx_key.is_some() && self.peer_eph_hex.as_deref() == Some(peer_eph) {
            return Ok(());
        }
        let (tx, rx) = derive_directional_keys(&self.my_eph, peer_eph, &self.session_id, self.initiator)?;
        self.peer_eph_hex = Some(peer_eph.to_string());
        self.tx_key = Some(tx);
        self.rx_key = Some(rx);
        Ok(())
    }

    fn encrypt_data(&mut self, plaintext: &[u8]) -> Result<Vec<u8>, P2pError> {
        let key = self.tx_key.ok_or(P2pError::NotConnected)?;
        self.tx_seq = self.tx_seq.wrapping_add(1).max(1);
        let seq = self.tx_seq;
        let mut header = Vec::with_capacity(30);
        header.extend_from_slice(&P2P_MAGIC);
        header.push(P2P_PROTOCOL_VERSION);
        header.push(PKT_DATA);
        header.extend_from_slice(&self.session_id);
        header.extend_from_slice(&seq.to_be_bytes());

        let cipher = XChaCha20Poly1305::new((&key).into());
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
        let mut pkt = header;
        pkt.extend_from_slice(&ct);
        Ok(pkt)
    }

    fn decrypt_data(&mut self, raw_pkt: &[u8]) -> Result<Vec<u8>, P2pError> {
        if raw_pkt.len() < 30 {
            return Err(P2pError::AuthFailed("数据包长度不足".to_string()));
        }
        let key = self.rx_key.ok_or(P2pError::NotConnected)?;
        let header = &raw_pkt[..30];
        let mut seq_b = [0u8; 8];
        seq_b.copy_from_slice(&raw_pkt[22..30]);
        let seq = u64::from_be_bytes(seq_b);

        // 先验 AEAD，通过后再推进防重放窗口（防止伪造大 seq 毒化窗口）
        let cipher = XChaCha20Poly1305::new((&key).into());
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

    fn notify_connected(&mut self) {
        self.connected = true;
        self.last_activity = Instant::now();
        self.last_seen_unix = now_unix_secs();
        for w in self.connect_waiters.drain(..) {
            let _ = w.send(Ok(()));
        }
    }
}

struct OutgoingTransfer {
    offer: P2pFileOffer,
    peer_pubkey: String,
    file_path: PathBuf,
    accepted: bool,
    acked_offset: u64,
    next_send_offset: u64,
    started_at: Instant,
    connect_timeout: Duration,
    last_tx: Instant,
    retries: u8,
    done_sent: bool,
    done_tx: Option<oneshot::Sender<Result<(), P2pError>>>,
}

struct IncomingTransfer {
    peer_pubkey: String,
    offer: P2pFileOffer,
    part_path: PathBuf,
    file: File,
    received_offset: u64,
    last_progress_bytes: u64,
    last_activity: Instant,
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
        let snap_clone = status_snapshot.clone();
        let stop_clone = shutdown_flag.clone();

        rt.spawn(async move {
            let bind_target =
                bind_addr.unwrap_or_else(|| SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0));
            let socket = match UdpSocket::bind(bind_target).await {
                Ok(s) => s,
                Err(e) => {
                    let mut st = snap_clone.lock().unwrap();
                    st.block_reason = Some(format!("UDP 端口绑定失败: {e}"));
                    let cur = st.clone();
                    drop(st);
                    on_status(cur);
                    return;
                }
            };
            let local_port = socket.local_addr().map(|a| a.port()).unwrap_or(0);
            let mut local_cands = Vec::new();
            if let Ok(local_addr) = socket.local_addr() {
                if local_addr.ip().is_loopback() {
                    local_cands.push(P2pCandidate {
                        kind: CandidateKind::Host,
                        addr: local_addr.to_string(),
                        priority: 200,
                    });
                } else if let Some(lan_ip) = detect_local_ipv4() {
                    local_cands.push(P2pCandidate {
                        kind: CandidateKind::Host,
                        addr: SocketAddr::new(IpAddr::V4(lan_ip), local_port).to_string(),
                        priority: 150,
                    });
                }
            }

            let mut actor = P2pActor {
                socket,
                keys,
                media_dir,
                config,
                local_cands,
                public_addr: None,
                pending_stun: HashMap::new(),
                sessions_by_peer: HashMap::new(),
                peer_by_session: HashMap::new(),
                outgoing_transfers: HashMap::new(),
                incoming_transfers: HashMap::new(),
                in_flight_hashes: HashSet::new(),
                pending_text_acks: HashMap::new(),
                outbound_signal_tx,
                incoming_tx,
                status_snapshot: snap_clone,
                on_status,
                on_progress,
                shutdown_flag: stop_clone,
            };
            actor.publish_status();
            actor.trigger_stun_queries().await;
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
        match tokio::time::timeout(Duration::from_millis(2500), reply_rx).await {
            Ok(Ok(res)) => res,
            _ => Err(P2pError::Timeout(2500)),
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
    socket: UdpSocket,
    keys: EchoKeyPair,
    media_dir: PathBuf,
    config: P2pConfig,
    local_cands: Vec<P2pCandidate>,
    public_addr: Option<SocketAddr>,
    pending_stun: HashMap<[u8; 12], Instant>,
    sessions_by_peer: HashMap<String, PeerSession>,
    peer_by_session: HashMap<[u8; 16], String>,
    outgoing_transfers: HashMap<String, OutgoingTransfer>,
    incoming_transfers: HashMap<String, IncomingTransfer>,
    in_flight_hashes: HashSet<String>,
    pending_text_acks: HashMap<(String, String), oneshot::Sender<Result<(), P2pError>>>,
    outbound_signal_tx: mpsc::UnboundedSender<OutboundSignal>,
    incoming_tx: mpsc::UnboundedSender<P2pIncomingEvent>,
    status_snapshot: Arc<Mutex<P2pStatus>>,
    on_status: Arc<dyn Fn(P2pStatus) + Send + Sync>,
    on_progress: Arc<dyn Fn(P2pTransferProgress) + Send + Sync>,
    shutdown_flag: Arc<AtomicBool>,
}

impl P2pActor {
    fn all_candidates(&self) -> Vec<P2pCandidate> {
        let mut out = self.local_cands.clone();
        if let Some(pub_addr) = self.public_addr {
            let s = pub_addr.to_string();
            if !out.iter().any(|c| c.addr == s) {
                out.push(P2pCandidate {
                    kind: CandidateKind::Srflx,
                    addr: s,
                    priority: 100,
                });
            }
        }
        out
    }

    fn publish_status(&self) {
        let active_peers: Vec<P2pPeerStatus> = self
            .sessions_by_peer
            .values()
            .filter(|s| s.connected)
            .map(|s| P2pPeerStatus {
                peer_pubkey: s.peer_pubkey.clone(),
                session_id: s.session_id_hex(),
                remote_addr: s
                    .remote_addr
                    .map(|a| a.to_string())
                    .unwrap_or_default(),
                connected: s.connected,
                last_seen_at: s.last_seen_unix,
            })
            .collect();
        let st = P2pStatus {
            enabled: self.config.enabled,
            blocked_by_proxy: false,
            block_reason: None,
            local_candidates: self.local_cands.iter().map(|c| c.addr.clone()).collect(),
            public_candidate: self.public_addr.map(|a| a.to_string()),
            active_peers,
        };
        *self.status_snapshot.lock().unwrap() = st.clone();
        (self.on_status)(st);
    }

    async fn trigger_stun_queries(&mut self) {
        for srv in self.config.stun_servers.clone() {
            if let Ok(mut addrs) = tokio::net::lookup_host(&srv).await {
                if let Some(v4_addr) = addrs.find(|a| a.is_ipv4()) {
                    let mut tx_id = [0u8; 12];
                    OsRng.fill_bytes(&mut tx_id);
                    let pkt = build_stun_binding_request(tx_id);
                    if self.socket.send_to(&pkt, v4_addr).await.is_ok() {
                        self.pending_stun.insert(tx_id, Instant::now());
                    }
                }
            }
        }
    }

    async fn run(&mut self, mut cmd_rx: mpsc::UnboundedReceiver<ActorCmd>) {
        let mut recv_buf = vec![0u8; 65535];
        let mut tick = tokio::time::interval(Duration::from_millis(120));
        loop {
            if self.shutdown_flag.load(Ordering::SeqCst) {
                break;
            }
            tokio::select! {
                Some(cmd) = cmd_rx.recv() => {
                    match cmd {
                        ActorCmd::Shutdown => break,
                        ActorCmd::RefreshStun => self.trigger_stun_queries().await,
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
                Ok((n, src)) = self.socket.recv_from(&mut recv_buf) => {
                    self.on_udp_packet(&recv_buf[..n], src).await;
                }
                _ = tick.tick() => {
                    self.on_tick().await;
                }
            }
        }
    }

    async fn send_probe_burst(&self, sess: &PeerSession, pkt_type: u8) {
        let role = if sess.initiator { 1 } else { 2 };
        let my_pk = self.keys.pubkey_hex();
        let my_eph = sess.my_eph.pubkey_hex();
        let digest = handshake_digest(&sess.session_id, &my_pk, &my_eph, &sess.peer_pubkey, role);
        let Ok(sig_hex) = self.keys.sign_schnorr(&digest) else {
            return;
        };
        let payload = ProbePayload {
            sender_pubkey: my_pk,
            sender_eph_pubkey: my_eph,
            role,
            sig_hex,
        };
        let Ok(body) = serde_json::to_vec(&payload) else {
            return;
        };
        let pkt = encode_packet(pkt_type, &sess.session_id, &body);
        if let Some(addr) = sess.remote_addr {
            let _ = self.socket.send_to(&pkt, addr).await;
        }
        for c in &sess.candidates {
            let _ = self.socket.send_to(&pkt, c).await;
        }
    }

    async fn on_connect_peer(
        &mut self,
        peer_pubkey: String,
        timeout: Duration,
        reply: oneshot::Sender<Result<(), P2pError>>,
    ) {
        if let Some(sess) = self.sessions_by_peer.get(&peer_pubkey) {
            if sess.connected && sess.last_activity.elapsed() < Duration::from_secs(P2P_IDLE_SECS) {
                let _ = reply.send(Ok(()));
                return;
            }
        }
        let session_id = random_session_id();
        let my_eph = EchoKeyPair::generate();
        let env = P2pSignalEnvelope {
            v: P2P_PROTOCOL_VERSION,
            session_id: hex::encode(session_id),
            kind: SignalKind::Offer,
            ephemeral_pubkey_hex: my_eph.pubkey_hex(),
            candidates: self.all_candidates(),
            capabilities: vec![
                "text".to_string(),
                "file_chunk_v1".to_string(),
                "resume".to_string(),
            ],
            ts: now_unix_secs(),
            error_code: None,
        };

        let mut sess = PeerSession {
            peer_pubkey: peer_pubkey.clone(),
            session_id,
            initiator: true,
            my_eph,
            peer_eph_hex: None,
            candidates: vec![],
            remote_addr: None,
            connected: false,
            tx_key: None,
            rx_key: None,
            tx_seq: 0,
            replay: ReplayWindow::default(),
            last_activity: Instant::now(),
            last_keepalive_sent: None,
            last_seen_unix: now_unix_secs(),
            connect_waiters: vec![reply],
        };
        if let Some(mut old) = self.sessions_by_peer.remove(&peer_pubkey) {
            self.peer_by_session.remove(&old.session_id);
            sess.connect_waiters.append(&mut old.connect_waiters);
        }
        self.sessions_by_peer.insert(peer_pubkey.clone(), sess);
        self.peer_by_session.insert(session_id, peer_pubkey.clone());
        let _ = self.outbound_signal_tx.send(OutboundSignal {
            peer_pubkey,
            envelope: env,
        });
        let _ = timeout; // 超时由外层 + tick 统一兜底
    }

    async fn on_signal(&mut self, from_pubkey: String, env: P2pSignalEnvelope) {
        if env.v != P2P_PROTOCOL_VERSION {
            return;
        }
        let Some(sid) = parse_session_id_hex(&env.session_id) else {
            return;
        };
        let parsed_cands: Vec<SocketAddr> = env
            .candidates
            .iter()
            .filter_map(|c| c.addr.parse::<SocketAddr>().ok())
            .filter(|a| a.is_ipv4())
            .collect();

        match env.kind {
            SignalKind::Offer => {
                // 同一 session_id 重复 Offer 直接忽略；若对端发来新 session_id 的 Offer，
                // 只有在双方同时握手中（!connected）才按公钥字典序破局；
                // 若本地仅残留旧已连会话（对端已断线重连或切网），必须接受新 Offer 替换旧会话。
                if let Some(existing) = self.sessions_by_peer.get(&from_pubkey) {
                    if existing.session_id == sid && existing.connected {
                        return;
                    }
                    if !existing.connected && existing.initiator && self.keys.pubkey_hex() > from_pubkey {
                        return;
                    }
                }
                let my_eph = EchoKeyPair::generate();
                let answer = P2pSignalEnvelope {
                    v: P2P_PROTOCOL_VERSION,
                    session_id: env.session_id.clone(),
                    kind: SignalKind::Answer,
                    ephemeral_pubkey_hex: my_eph.pubkey_hex(),
                    candidates: self.all_candidates(),
                    capabilities: vec![
                        "text".to_string(),
                        "file_chunk_v1".to_string(),
                        "resume".to_string(),
                    ],
                    ts: now_unix_secs(),
                    error_code: None,
                };
                let mut sess = PeerSession {
                    peer_pubkey: from_pubkey.clone(),
                    session_id: sid,
                    initiator: false,
                    my_eph,
                    peer_eph_hex: None,
                    candidates: parsed_cands,
                    remote_addr: None,
                    connected: false,
                    tx_key: None,
                    rx_key: None,
                    tx_seq: 0,
                    replay: ReplayWindow::default(),
                    last_activity: Instant::now(),
                    last_keepalive_sent: None,
                    last_seen_unix: now_unix_secs(),
                    connect_waiters: vec![],
                };
                if sess.ensure_keys(&env.ephemeral_pubkey_hex).is_err() {
                    return;
                }
                if let Some(mut old) = self.sessions_by_peer.remove(&from_pubkey) {
                    self.peer_by_session.remove(&old.session_id);
                    sess.connect_waiters.append(&mut old.connect_waiters);
                }
                self.sessions_by_peer.insert(from_pubkey.clone(), sess);
                self.peer_by_session.insert(sid, from_pubkey.clone());
                let _ = self.outbound_signal_tx.send(OutboundSignal {
                    peer_pubkey: from_pubkey.clone(),
                    envelope: answer,
                });
                if let Some(s) = self.sessions_by_peer.get(&from_pubkey) {
                    self.send_probe_burst(s, PKT_PROBE).await;
                }
            }
            SignalKind::Answer | SignalKind::Candidates => {
                let mut ready = false;
                if let Some(sess) = self.sessions_by_peer.get_mut(&from_pubkey) {
                    if sess.session_id == sid {
                        for a in parsed_cands {
                            if !sess.candidates.contains(&a) {
                                sess.candidates.push(a);
                            }
                        }
                        if env.kind == SignalKind::Answer
                            && sess.ensure_keys(&env.ephemeral_pubkey_hex).is_ok()
                        {
                            ready = true;
                        }
                    }
                }
                if ready {
                    if let Some(s) = self.sessions_by_peer.get(&from_pubkey) {
                        self.send_probe_burst(s, PKT_PROBE).await;
                    }
                }
            }
            SignalKind::Close => {
                let matches_sid = self
                    .sessions_by_peer
                    .get(&from_pubkey)
                    .is_some_and(|s| s.session_id == sid);
                if matches_sid {
                    if let Some(old) = self.sessions_by_peer.remove(&from_pubkey) {
                        self.peer_by_session.remove(&old.session_id);
                        self.publish_status();
                    }
                }
            }
        }
    }

    async fn on_udp_packet(&mut self, buf: &[u8], src: SocketAddr) {
        // 1. 优先识别 STUN 响应包
        if buf.len() >= 20 && buf[4..8] == STUN_MAGIC_COOKIE {
            let mut tx_id = [0u8; 12];
            tx_id.copy_from_slice(&buf[8..20]);
            if self.pending_stun.remove(&tx_id).is_some() {
                if let Some(mapped) = parse_stun_binding_response(buf, &tx_id) {
                    if self.public_addr != Some(mapped) {
                        self.public_addr = Some(mapped);
                        self.publish_status();
                    }
                }
            }
            return;
        }

        // 2. 校验 QQP2 包头
        if buf.len() < 22 || buf[..4] != P2P_MAGIC || buf[4] != P2P_PROTOCOL_VERSION {
            return;
        }
        let pkt_type = buf[5];
        let mut sid = [0u8; 16];
        sid.copy_from_slice(&buf[6..22]);
        let Some(peer_pubkey) = self.peer_by_session.get(&sid).cloned() else {
            return;
        };

        match pkt_type {
            PKT_PROBE | PKT_PROBE_ACK => {
                let Ok(probe) = serde_json::from_slice::<ProbePayload>(&buf[22..]) else {
                    return;
                };
                if probe.sender_pubkey != peer_pubkey {
                    return;
                }
                let my_pk = self.keys.pubkey_hex();
                let digest = handshake_digest(
                    &sid,
                    &probe.sender_pubkey,
                    &probe.sender_eph_pubkey,
                    &my_pk,
                    probe.role,
                );
                if !verify_schnorr(&probe.sender_pubkey, &digest, &probe.sig_hex) {
                    return;
                }

                let mut became_connected = false;
                let mut need_ack = false;
                if let Some(sess) = self.sessions_by_peer.get_mut(&peer_pubkey) {
                    let expected_role = if sess.initiator { 2 } else { 1 };
                    if probe.role != expected_role {
                        return;
                    }
                    if let Some(ref known_eph) = sess.peer_eph_hex {
                        if known_eph != &probe.sender_eph_pubkey {
                            return;
                        }
                    }
                    if sess.ensure_keys(&probe.sender_eph_pubkey).is_err() {
                        return;
                    }
                    // 已建立连接后不再信任可重放的握手 Probe 改写 remote_addr（NAT 漂移只由 AEAD PKT_DATA 刷新）
                    if !sess.connected {
                        sess.remote_addr = Some(src);
                        if !sess.candidates.contains(&src) {
                            sess.candidates.push(src);
                        }
                        became_connected = true;
                        sess.notify_connected();
                    }
                    if pkt_type == PKT_PROBE {
                        need_ack = true;
                    }
                }
                if need_ack {
                    if let Some(sess) = self.sessions_by_peer.get(&peer_pubkey) {
                        self.send_probe_burst(sess, PKT_PROBE_ACK).await;
                    }
                }
                if became_connected {
                    self.publish_status();
                    self.kick_outgoing_offers(&peer_pubkey).await;
                }
            }
            PKT_DATA => {
                let decrypted = {
                    let Some(sess) = self.sessions_by_peer.get_mut(&peer_pubkey) else {
                        return;
                    };
                    match sess.decrypt_data(buf) {
                        Ok(pt) => {
                            // NAT 地址变化自适应：验签解密成功后刷新 remote_addr
                            sess.remote_addr = Some(src);
                            sess.last_activity = Instant::now();
                            sess.last_seen_unix = now_unix_secs();
                            pt
                        }
                        Err(_) => return,
                    }
                };
                self.on_app_frame(&peer_pubkey, &decrypted).await;
            }
            PKT_KEEPALIVE | PKT_CLOSE => {
                // 拒绝未认证明文 KEEPALIVE/CLOSE 包（保活与关闭改由 AEAD 加密控制帧承载，防止会话劫持与伪造断连）
            }
            _ => {}
        }
    }

    async fn send_encrypted_frame(&mut self, peer_pubkey: &str, payload: &[u8]) -> Result<(), P2pError> {
        let (pkt, addr) = {
            let sess = self
                .sessions_by_peer
                .get_mut(peer_pubkey)
                .ok_or(P2pError::NotConnected)?;
            if !sess.connected {
                return Err(P2pError::NotConnected);
            }
            let addr = sess.remote_addr.ok_or(P2pError::NotConnected)?;
            let pkt = sess.encrypt_data(payload)?;
            (pkt, addr)
        };
        self.socket
            .send_to(&pkt, addr)
            .await
            .map_err(|e| P2pError::Io(e.to_string()))?;
        Ok(())
    }

    async fn send_control_frame(&mut self, peer_pubkey: &str, frame: &ControlFrame) -> Result<(), P2pError> {
        let json_bytes = serde_json::to_vec(frame).map_err(|e| P2pError::Io(e.to_string()))?;
        let mut payload = Vec::with_capacity(1 + json_bytes.len());
        payload.push(FRAME_JSON);
        payload.extend_from_slice(&json_bytes);
        self.send_encrypted_frame(peer_pubkey, &payload).await
    }

    async fn on_send_text(
        &mut self,
        peer_pubkey: String,
        msg: P2pChatText,
        reply: oneshot::Sender<Result<(), P2pError>>,
    ) {
        let mid = msg.message_id.clone();
        let frame = ControlFrame::ChatText(msg);
        match self.send_control_frame(&peer_pubkey, &frame).await {
            Ok(()) => {
                self.pending_text_acks.insert((peer_pubkey, mid), reply);
            }
            Err(e) => {
                let _ = reply.send(Err(e));
            }
        }
    }

    async fn on_send_file(
        &mut self,
        peer_pubkey: String,
        offer: P2pFileOffer,
        file_path: PathBuf,
        timeout: Duration,
        reply: oneshot::Sender<Result<(), P2pError>>,
    ) {
        let tid = offer.transfer_id.clone();
        let conv_id = offer.conversation_id.clone();
        let desc = offer.descriptor.clone();
        let already_connected = self
            .sessions_by_peer
            .get(&peer_pubkey)
            .map(|s| s.connected)
            .unwrap_or(false);

        let now = Instant::now();
        self.outgoing_transfers.insert(
            tid.clone(),
            OutgoingTransfer {
                offer: offer.clone(),
                peer_pubkey: peer_pubkey.clone(),
                file_path,
                accepted: false,
                acked_offset: 0,
                next_send_offset: 0,
                started_at: now,
                connect_timeout: timeout,
                last_tx: now,
                retries: 0,
                done_sent: false,
                done_tx: Some(reply),
            },
        );
        (self.on_progress)(P2pTransferProgress {
            transfer_id: tid,
            conversation_id: conv_id,
            sha256: desc.sha256,
            file_name: desc.file_name,
            total_bytes: desc.size,
            transferred_bytes: 0,
            outgoing: true,
            status: "in_progress".to_string(),
            error: None,
        });

        if already_connected {
            let _ = self
                .send_control_frame(&peer_pubkey, &ControlFrame::FileOffer(offer))
                .await;
        } else {
            let (conn_tx, _conn_rx) = oneshot::channel();
            self.on_connect_peer(peer_pubkey, timeout, conn_tx).await;
        }
    }

    async fn kick_outgoing_offers(&mut self, peer_pubkey: &str) {
        let pending: Vec<P2pFileOffer> = self
            .outgoing_transfers
            .values()
            .filter(|t| t.peer_pubkey == peer_pubkey && !t.accepted)
            .map(|t| t.offer.clone())
            .collect();
        for offer in pending {
            let _ = self
                .send_control_frame(peer_pubkey, &ControlFrame::FileOffer(offer))
                .await;
        }
    }

    async fn on_cancel_transfer(&mut self, transfer_id: &str) {
        if let Some(mut out) = self.outgoing_transfers.remove(transfer_id) {
            let _ = self
                .send_control_frame(
                    &out.peer_pubkey,
                    &ControlFrame::FileCancel {
                        transfer_id: transfer_id.to_string(),
                        reason: "发送方取消".to_string(),
                    },
                )
                .await;
            (self.on_progress)(P2pTransferProgress {
                transfer_id: out.offer.transfer_id,
                conversation_id: out.offer.conversation_id,
                sha256: out.offer.descriptor.sha256,
                file_name: out.offer.descriptor.file_name,
                total_bytes: out.offer.descriptor.size,
                transferred_bytes: out.acked_offset,
                outgoing: true,
                status: "cancelled".to_string(),
                error: Some("已取消".to_string()),
            });
            if let Some(tx) = out.done_tx.take() {
                let _ = tx.send(Err(P2pError::Cancelled));
            }
        }
        if let Some(inc) = self.incoming_transfers.remove(transfer_id) {
            self.in_flight_hashes.remove(&inc.offer.descriptor.sha256);
            (self.on_progress)(P2pTransferProgress {
                transfer_id: inc.offer.transfer_id,
                conversation_id: inc.offer.conversation_id,
                sha256: inc.offer.descriptor.sha256,
                file_name: inc.offer.descriptor.file_name,
                total_bytes: inc.offer.descriptor.size,
                transferred_bytes: inc.received_offset,
                outgoing: false,
                status: "cancelled".to_string(),
                error: Some("已取消".to_string()),
            });
        }
    }

    async fn on_app_frame(&mut self, peer_pubkey: &str, payload: &[u8]) {
        if payload.is_empty() {
            return;
        }
        match payload[0] {
            FRAME_JSON => {
                let Ok(frame) = serde_json::from_slice::<ControlFrame>(&payload[1..]) else {
                    return;
                };
                self.on_control_frame(peer_pubkey, frame).await;
            }
            FRAME_FILE_CHUNK => {
                if let Some((tid, offset, data)) = decode_chunk_frame(payload) {
                    self.on_file_chunk(peer_pubkey, &tid, offset, data).await;
                }
            }
            FRAME_FILE_ACK => {
                if let Some((tid, next_offset)) = decode_ack_frame(payload) {
                    self.on_file_ack(peer_pubkey, &tid, next_offset).await;
                }
            }
            _ => {}
        }
    }

    async fn on_control_frame(&mut self, peer_pubkey: &str, frame: ControlFrame) {
        match frame {
            ControlFrame::ChatText(msg) => {
                let mid = msg.message_id.clone();
                let _ = self.incoming_tx.send(P2pIncomingEvent::TextMessage {
                    peer_pubkey: peer_pubkey.to_string(),
                    msg,
                });
                let _ = self
                    .send_control_frame(peer_pubkey, &ControlFrame::ChatAck { message_id: mid })
                    .await;
            }
            ControlFrame::ChatAck { message_id } => {
                if let Some(tx) = self
                    .pending_text_acks
                    .remove(&(peer_pubkey.to_string(), message_id))
                {
                    let _ = tx.send(Ok(()));
                }
            }
            ControlFrame::FileOffer(offer) => {
                self.on_file_offer(peer_pubkey, offer).await;
            }
            ControlFrame::FileAccept {
                transfer_id,
                resume_offset,
            } => {
                let mut matched = false;
                if let Some(t) = self.outgoing_transfers.get_mut(&transfer_id) {
                    if t.peer_pubkey == peer_pubkey {
                        t.accepted = true;
                        t.acked_offset = resume_offset.min(t.offer.descriptor.size);
                        t.next_send_offset = t.acked_offset;
                        t.retries = 0;
                        matched = true;
                    }
                }
                if matched {
                    self.pump_outgoing_window(&transfer_id).await;
                }
            }
            ControlFrame::FileDone {
                transfer_id,
                sha256,
            } => {
                self.on_file_done(peer_pubkey, &transfer_id, &sha256).await;
            }
            ControlFrame::FileVerified {
                transfer_id,
                ok,
                error,
            } => {
                let owns = self
                    .outgoing_transfers
                    .get(&transfer_id)
                    .is_some_and(|t| t.peer_pubkey == peer_pubkey);
                if !owns {
                    return;
                }
                if let Some(mut out) = self.outgoing_transfers.remove(&transfer_id) {
                    let status = if ok { "completed" } else { "failed" };
                    (self.on_progress)(P2pTransferProgress {
                        transfer_id: out.offer.transfer_id,
                        conversation_id: out.offer.conversation_id,
                        sha256: out.offer.descriptor.sha256,
                        file_name: out.offer.descriptor.file_name,
                        total_bytes: out.offer.descriptor.size,
                        transferred_bytes: if ok {
                            out.offer.descriptor.size
                        } else {
                            out.acked_offset
                        },
                        outgoing: true,
                        status: status.to_string(),
                        error: error.clone(),
                    });
                    if let Some(tx) = out.done_tx.take() {
                        if ok {
                            let _ = tx.send(Ok(()));
                        } else {
                            let _ = tx.send(Err(P2pError::HashMismatch(
                                error.unwrap_or_else(|| "对端校验失败".to_string()),
                            )));
                        }
                    }
                }
            }
            ControlFrame::FileCancel { transfer_id, .. } => {
                let owns_out = self
                    .outgoing_transfers
                    .get(&transfer_id)
                    .is_some_and(|t| t.peer_pubkey == peer_pubkey);
                let owns_in = self
                    .incoming_transfers
                    .get(&transfer_id)
                    .is_some_and(|t| t.peer_pubkey == peer_pubkey);
                if owns_out || owns_in {
                    self.on_cancel_transfer(&transfer_id).await;
                }
            }
            ControlFrame::Keepalive => {
                let _ = self
                    .send_control_frame(peer_pubkey, &ControlFrame::KeepaliveAck)
                    .await;
            }
            ControlFrame::KeepaliveAck => {}
            ControlFrame::Close => {
                if let Some(old) = self.sessions_by_peer.remove(peer_pubkey) {
                    self.peer_by_session.remove(&old.session_id);
                    self.publish_status();
                }
            }
        }
    }

    async fn on_file_offer(&mut self, peer_pubkey: &str, offer: P2pFileOffer) {
        let sha = offer.descriptor.sha256.clone();
        // 严格校验 sha256 为 64 位小写 hex 及文件体积上限，防止 `../` 路径穿越与磁盘耗尽
        if !crate::social::valid_avatar_sha256(&sha)
            || offer.descriptor.size == 0
            || offer.descriptor.size > 48 * 1024 * 1024
        {
            return;
        }
        let tid = offer.transfer_id.clone();
        let stored_name = safe_media_filename(&sha, &offer.descriptor.file_name);
        let final_path = self.media_dir.join(&stored_name);

        // 1. 本地已存在完全一致的校验文件 → 秒传跳过，不重复传输也不重复写盘
        if final_path.exists() {
            if let Ok(actual) = compute_file_sha256(&final_path) {
                if actual == sha {
                    let _ = self.incoming_tx.send(P2pIncomingEvent::FileReceived {
                        peer_pubkey: peer_pubkey.to_string(),
                        offer: offer.clone(),
                        final_path,
                        stored_file_name: stored_name,
                    });
                    let _ = self
                        .send_control_frame(
                            peer_pubkey,
                            &ControlFrame::FileVerified {
                                transfer_id: tid,
                                ok: true,
                                error: None,
                            },
                        )
                        .await;
                    return;
                }
            }
        }

        // 2. 并发同哈希请求去重（同一 transfer_id 重发 Offer 允许重回 Accept）
        if let Some(existing) = self.incoming_transfers.get_mut(&tid) {
            if existing.peer_pubkey != peer_pubkey {
                return;
            }
            existing.last_activity = Instant::now();
            let off = existing.received_offset;
            let _ = self
                .send_control_frame(
                    peer_pubkey,
                    &ControlFrame::FileAccept {
                        transfer_id: tid,
                        resume_offset: off,
                    },
                )
                .await;
            return;
        }
        if self.in_flight_hashes.contains(&sha) || self.incoming_transfers.len() >= 8 {
            return;
        }

        let _ = fs::create_dir_all(&self.media_dir);
        let part_path = self.media_dir.join(format!("{sha}.part"));
        let mut resume_offset = fs::metadata(&part_path)
            .map(|m| m.len())
            .unwrap_or(0);
        if resume_offset > offer.descriptor.size {
            let _ = fs::remove_file(&part_path);
            resume_offset = 0;
        }
        let Ok(mut file) = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(&part_path)
        else {
            return;
        };
        if file.seek(SeekFrom::Start(resume_offset)).is_err() {
            return;
        }

        self.in_flight_hashes.insert(sha.clone());
        self.incoming_transfers.insert(
            tid.clone(),
            IncomingTransfer {
                peer_pubkey: peer_pubkey.to_string(),
                offer: offer.clone(),
                part_path,
                file,
                received_offset: resume_offset,
                last_progress_bytes: resume_offset,
                last_activity: Instant::now(),
            },
        );
        let _ = self
            .send_control_frame(
                peer_pubkey,
                &ControlFrame::FileAccept {
                    transfer_id: tid,
                    resume_offset,
                },
            )
            .await;
    }

    async fn on_file_chunk(
        &mut self,
        peer_pubkey: &str,
        transfer_id: &str,
        offset: u64,
        data: &[u8],
    ) {
        let mut ack_offset = None;
        let mut progress_ev = None;
        if let Some(inc) = self.incoming_transfers.get_mut(transfer_id) {
            if inc.peer_pubkey != peer_pubkey {
                return;
            }
            inc.last_activity = Instant::now();
            if offset == inc.received_offset
                && inc.received_offset.saturating_add(data.len() as u64)
                    <= inc.offer.descriptor.size
            {
                if inc.file.write_all(data).is_ok() {
                    inc.received_offset += data.len() as u64;
                    if inc.received_offset - inc.last_progress_bytes >= 32 * 1024
                        || inc.received_offset >= inc.offer.descriptor.size
                    {
                        inc.last_progress_bytes = inc.received_offset;
                        progress_ev = Some(P2pTransferProgress {
                            transfer_id: transfer_id.to_string(),
                            conversation_id: inc.offer.conversation_id.clone(),
                            sha256: inc.offer.descriptor.sha256.clone(),
                            file_name: inc.offer.descriptor.file_name.clone(),
                            total_bytes: inc.offer.descriptor.size,
                            transferred_bytes: inc.received_offset,
                            outgoing: false,
                            status: "in_progress".to_string(),
                            error: None,
                        });
                    }
                }
            }
            // 始终回累计 ACK（即使收到乱序包也能通知发送方精确重传点）
            ack_offset = Some(inc.received_offset);
        }
        if let Some(ev) = progress_ev {
            (self.on_progress)(ev);
        }
        if let Some(next_off) = ack_offset {
            let ack = encode_ack_frame(transfer_id, next_off);
            let _ = self.send_encrypted_frame(peer_pubkey, &ack).await;
        }
    }

    async fn on_file_done(&mut self, peer_pubkey: &str, transfer_id: &str, expected_sha: &str) {
        if !self
            .incoming_transfers
            .get(transfer_id)
            .is_some_and(|inc| inc.peer_pubkey == peer_pubkey)
        {
            return;
        }
        let Some(mut inc) = self.incoming_transfers.remove(transfer_id) else {
            return;
        };
        let _ = inc.file.flush();
        drop(inc.file);
        self.in_flight_hashes.remove(&inc.offer.descriptor.sha256);

        let verify_res = compute_file_sha256(&inc.part_path);
        match verify_res {
            Ok(actual) if actual == expected_sha && actual == inc.offer.descriptor.sha256 => {
                let stored_name = safe_media_filename(&actual, &inc.offer.descriptor.file_name);
                let final_path = self.media_dir.join(&stored_name);
                if fs::rename(&inc.part_path, &final_path).is_ok() {
                    let _ = self.incoming_tx.send(P2pIncomingEvent::FileReceived {
                        peer_pubkey: peer_pubkey.to_string(),
                        offer: inc.offer.clone(),
                        final_path,
                        stored_file_name: stored_name,
                    });
                    (self.on_progress)(P2pTransferProgress {
                        transfer_id: transfer_id.to_string(),
                        conversation_id: inc.offer.conversation_id,
                        sha256: actual,
                        file_name: inc.offer.descriptor.file_name,
                        total_bytes: inc.offer.descriptor.size,
                        transferred_bytes: inc.offer.descriptor.size,
                        outgoing: false,
                        status: "completed".to_string(),
                        error: None,
                    });
                    let _ = self
                        .send_control_frame(
                            peer_pubkey,
                            &ControlFrame::FileVerified {
                                transfer_id: transfer_id.to_string(),
                                ok: true,
                                error: None,
                            },
                        )
                        .await;
                } else {
                    let _ = fs::remove_file(&inc.part_path);
                    let _ = self
                        .send_control_frame(
                            peer_pubkey,
                            &ControlFrame::FileVerified {
                                transfer_id: transfer_id.to_string(),
                                ok: false,
                                error: Some("文件原子落盘失败".to_string()),
                            },
                        )
                        .await;
                }
            }
            _ => {
                let _ = fs::remove_file(&inc.part_path);
                (self.on_progress)(P2pTransferProgress {
                    transfer_id: transfer_id.to_string(),
                    conversation_id: inc.offer.conversation_id,
                    sha256: inc.offer.descriptor.sha256,
                    file_name: inc.offer.descriptor.file_name,
                    total_bytes: inc.offer.descriptor.size,
                    transferred_bytes: inc.received_offset,
                    outgoing: false,
                    status: "failed".to_string(),
                    error: Some("SHA-256 校验失败，已清理损坏临时文件".to_string()),
                });
                let _ = self
                    .send_control_frame(
                        peer_pubkey,
                        &ControlFrame::FileVerified {
                            transfer_id: transfer_id.to_string(),
                            ok: false,
                            error: Some("SHA-256 校验失败".to_string()),
                        },
                    )
                    .await;
            }
        }
    }

    async fn on_file_ack(&mut self, peer_pubkey: &str, transfer_id: &str, next_offset: u64) {
        let mut progress_ev = None;
        let mut matched = false;
        if let Some(t) = self.outgoing_transfers.get_mut(transfer_id) {
            if t.peer_pubkey != peer_pubkey {
                return;
            }
            matched = true;
            if next_offset > t.acked_offset {
                t.acked_offset = next_offset.min(t.offer.descriptor.size);
                t.retries = 0;
                t.last_tx = Instant::now();
                progress_ev = Some(P2pTransferProgress {
                    transfer_id: t.offer.transfer_id.clone(),
                    conversation_id: t.offer.conversation_id.clone(),
                    sha256: t.offer.descriptor.sha256.clone(),
                    file_name: t.offer.descriptor.file_name.clone(),
                    total_bytes: t.offer.descriptor.size,
                    transferred_bytes: t.acked_offset,
                    outgoing: true,
                    status: "in_progress".to_string(),
                    error: None,
                });
            }
        }
        if let Some(ev) = progress_ev {
            (self.on_progress)(ev);
        }
        if matched {
            self.pump_outgoing_window(transfer_id).await;
        }
    }

    async fn pump_outgoing_window(&mut self, transfer_id: &str) {
        let (peer_pubkey, file_path, total, acked, mut next_off, sha, already_done) = {
            let Some(t) = self.outgoing_transfers.get(transfer_id) else {
                return;
            };
            if !t.accepted {
                return;
            }
            (
                t.peer_pubkey.clone(),
                t.file_path.clone(),
                t.offer.descriptor.size,
                t.acked_offset,
                t.next_send_offset,
                t.offer.descriptor.sha256.clone(),
                t.done_sent,
            )
        };

        if acked >= total {
            if !already_done {
                if let Some(t) = self.outgoing_transfers.get_mut(transfer_id) {
                    t.done_sent = true;
                    t.last_tx = Instant::now();
                }
                let _ = self
                    .send_control_frame(
                        &peer_pubkey,
                        &ControlFrame::FileDone {
                            transfer_id: transfer_id.to_string(),
                            sha256: sha,
                        },
                    )
                    .await;
            }
            return;
        }

        let max_window_bytes = (P2P_WINDOW_CHUNKS * P2P_CHUNK_SIZE) as u64;
        let Ok(mut f) = File::open(&file_path) else {
            return;
        };
        let mut buf = [0u8; P2P_CHUNK_SIZE];
        while next_off < total && (next_off - acked) < max_window_bytes {
            if f.seek(SeekFrom::Start(next_off)).is_err() {
                break;
            }
            let Ok(n) = f.read(&mut buf) else {
                break;
            };
            if n == 0 {
                break;
            }
            let frame = encode_chunk_frame(transfer_id, next_off, &buf[..n]);
            if self.send_encrypted_frame(&peer_pubkey, &frame).await.is_err() {
                break;
            }
            next_off += n as u64;
        }
        if let Some(t) = self.outgoing_transfers.get_mut(transfer_id) {
            t.next_send_offset = next_off;
            t.last_tx = Instant::now();
        }
    }

    async fn on_tick(&mut self) {
        let now = Instant::now();
        let timeout_ms = self.config.timeout_ms.clamp(3000, 5000);
        let connect_timeout = Duration::from_millis(timeout_ms);

        // 1. 清理过期 STUN 请求
        self.pending_stun
            .retain(|_, ts| now.duration_since(*ts) < Duration::from_secs(4));

        // 2. 处理连接中重探 / 超时 / 活跃会话认证保活（节流发送）与过期回收
        let mut to_probe: Vec<String> = Vec::new();
        let mut to_keepalive: Vec<String> = Vec::new();
        let mut expired: Vec<String> = Vec::new();
        for (peer, sess) in self.sessions_by_peer.iter_mut() {
            if !sess.connected {
                if now.duration_since(sess.last_activity) > connect_timeout {
                    for w in sess.connect_waiters.drain(..) {
                        let _ = w.send(Err(P2pError::Timeout(timeout_ms)));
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
            .filter(|(_, inc)| now.duration_since(inc.last_activity) > Duration::from_secs(P2P_IDLE_SECS))
            .map(|(tid, _)| tid.clone())
            .collect();
        for tid in stale_incoming {
            if let Some(inc) = self.incoming_transfers.remove(&tid) {
                self.in_flight_hashes.remove(&inc.offer.descriptor.sha256);
                (self.on_progress)(P2pTransferProgress {
                    transfer_id: inc.offer.transfer_id,
                    conversation_id: inc.offer.conversation_id,
                    sha256: inc.offer.descriptor.sha256,
                    file_name: inc.offer.descriptor.file_name,
                    total_bytes: inc.offer.descriptor.size,
                    transferred_bytes: inc.received_offset,
                    outgoing: false,
                    status: "failed".to_string(),
                    error: Some("P2P 接收超时".to_string()),
                });
            }
        }

        // 3. 文件传输重传与超时检测
        let mut resend_offers: Vec<(String, P2pFileOffer)> = Vec::new();
        let mut retry_ids: Vec<String> = Vec::new();
        let mut failed_ids: Vec<String> = Vec::new();
        for (tid, t) in self.outgoing_transfers.iter_mut() {
            if !t.accepted {
                if now.duration_since(t.started_at) >= t.connect_timeout {
                    failed_ids.push(tid.clone());
                } else if now.duration_since(t.last_tx) >= Duration::from_millis(500) {
                    t.last_tx = now;
                    resend_offers.push((t.peer_pubkey.clone(), t.offer.clone()));
                }
                continue;
            }
            if now.duration_since(t.last_tx) >= Duration::from_millis(350) {
                t.retries += 1;
                if t.retries > 10 {
                    failed_ids.push(tid.clone());
                } else {
                    t.next_send_offset = t.acked_offset;
                    t.done_sent = false;
                    retry_ids.push(tid.clone());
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
        for tid in retry_ids {
            self.pump_outgoing_window(&tid).await;
        }
        for tid in failed_ids {
            if let Some(mut out) = self.outgoing_transfers.remove(&tid) {
                (self.on_progress)(P2pTransferProgress {
                    transfer_id: out.offer.transfer_id,
                    conversation_id: out.offer.conversation_id,
                    sha256: out.offer.descriptor.sha256,
                    file_name: out.offer.descriptor.file_name,
                    total_bytes: out.offer.descriptor.size,
                    transferred_bytes: out.acked_offset,
                    outgoing: true,
                    status: "failed".to_string(),
                    error: Some("P2P 文件传输超时".to_string()),
                });
                if let Some(tx) = out.done_tx.take() {
                    let _ = tx.send(Err(P2pError::Timeout(timeout_ms)));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::sha256_hex;

    fn tmp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let p = std::env::temp_dir().join(format!("qqectomy_p2p_{tag}_{nanos}"));
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn stun_binding_encode_and_xor_mapped_decode() {
        let tx = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        let req = build_stun_binding_request(tx);
        assert_eq!(req.len(), 20);
        assert_eq!(&req[4..8], &STUN_MAGIC_COOKIE);

        // 构造模拟 XOR-MAPPED-ADDRESS = 203.0.113.42:54321
        let port: u16 = 54321 ^ 0x2112;
        let ip = [203u8 ^ 0x21, 0u8 ^ 0x12, 113u8 ^ 0xA4, 42u8 ^ 0x42];
        let mut resp = Vec::new();
        resp.extend_from_slice(&[0x01, 0x01, 0x00, 0x0C]); // Success, len=12
        resp.extend_from_slice(&STUN_MAGIC_COOKIE);
        resp.extend_from_slice(&tx);
        resp.extend_from_slice(&[0x00, 0x20, 0x00, 0x08]); // XOR-MAPPED-ADDRESS
        resp.extend_from_slice(&[0x00, 0x01]); // IPv4
        resp.extend_from_slice(&port.to_be_bytes());
        resp.extend_from_slice(&ip);

        let parsed = parse_stun_binding_response(&resp, &tx).unwrap();
        assert_eq!(parsed.to_string(), "203.0.113.42:54321");
    }

    #[test]
    fn replay_window_blocks_duplicates_and_old_packets() {
        let mut w = ReplayWindow::default();
        assert!(!w.check_and_record(0));
        assert!(w.check_and_record(1));
        assert!(!w.check_and_record(1)); // 重放被拒
        assert!(w.check_and_record(5));
        assert!(w.check_and_record(3)); // 窗口内乱序允许
        assert!(!w.check_and_record(3)); // 二次重放被拒
        assert!(w.check_and_record(100));
        assert!(!w.check_and_record(36)); // 落后 >= 64 被拒
        assert!(w.check_and_record(37)); // 恰好在窗口内允许
    }

    #[tokio::test]
    async fn loopback_handshake_text_and_chunked_file_with_resume() {
        let alice_keys = EchoKeyPair::generate();
        let bob_keys = EchoKeyPair::generate();
        let dir_a = tmp_dir("alice");
        let dir_b = tmp_dir("bob");

        let (sig_a_tx, mut sig_a_rx) = mpsc::unbounded_channel::<OutboundSignal>();
        let (sig_b_tx, mut sig_b_rx) = mpsc::unbounded_channel::<OutboundSignal>();
        let (inc_a_tx, _inc_a_rx) = mpsc::unbounded_channel::<P2pIncomingEvent>();
        let (inc_b_tx, mut inc_b_rx) = mpsc::unbounded_channel::<P2pIncomingEvent>();

        let cfg = P2pConfig {
            enabled: true,
            stun_servers: vec![], // 环回测试不连公网 STUN
            timeout_ms: 3500,
        };
        let rt = Handle::current();
        let noop_status = Arc::new(|_: P2pStatus| {});
        let noop_prog = Arc::new(|_: P2pTransferProgress| {});

        let node_a = Arc::new(P2pNode::spawn(
            &rt,
            alice_keys.clone(),
            dir_a.clone(),
            cfg.clone(),
            false,
            None,
            Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)),
            sig_a_tx,
            inc_a_tx,
            noop_status.clone(),
            noop_prog.clone(),
        ));
        let node_b = Arc::new(P2pNode::spawn(
            &rt,
            bob_keys.clone(),
            dir_b.clone(),
            cfg,
            false,
            None,
            Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)),
            sig_b_tx,
            inc_b_tx,
            noop_status,
            noop_prog,
        ));

        // 模拟 Nostr Gift Wrap 双向信令桥
        let a_pk = alice_keys.pubkey_hex();
        let b_pk = bob_keys.pubkey_hex();
        let nb = node_b.clone();
        let a_pk_c = a_pk.clone();
        let bridge_ab = tokio::spawn(async move {
            while let Some(sig) = sig_a_rx.recv().await {
                nb.handle_signal(a_pk_c.clone(), sig.envelope);
            }
        });
        let na = node_a.clone();
        let b_pk_c = b_pk.clone();
        let bridge_ba = tokio::spawn(async move {
            while let Some(sig) = sig_b_rx.recv().await {
                na.handle_signal(b_pk_c.clone(), sig.envelope);
            }
        });

        tokio::time::sleep(Duration::from_millis(80)).await;

        // 1. 认证打洞建立 E2EE 会话
        node_a
            .connect_peer(b_pk.clone(), Duration::from_secs(3))
            .await
            .expect("loopback P2P handshake should succeed");
        assert!(node_a.has_active_session(&b_pk));

        // 2. 加密文字直发
        node_a
            .send_text(
                b_pk.clone(),
                P2pChatText {
                    message_id: "msg:p2p-hello".to_string(),
                    conversation_id: format!("dm:{b_pk}"),
                    group_id: None,
                    group_title: None,
                    body: "P2P 直连加密消息".to_string(),
                    created_at: now_unix_secs(),
                },
            )
            .await
            .expect("P2P text should ack");

        match tokio::time::timeout(Duration::from_secs(2), inc_b_rx.recv())
            .await
            .unwrap()
            .unwrap()
        {
            P2pIncomingEvent::TextMessage { peer_pubkey, msg } => {
                assert_eq!(peer_pubkey, a_pk);
                assert_eq!(msg.body, "P2P 直连加密消息");
            }
            _ => panic!("expected TextMessage"),
        }

        // 3. 大文件分块传输 + 预先写入半截 .part 验证断点续传 + SHA-256 原子落盘
        let payload: Vec<u8> = (0..45_000).map(|i| (i % 251) as u8).collect();
        let sha = sha256_hex(&payload);
        let src_file = dir_a.join("video_sample.bin");
        fs::write(&src_file, &payload).unwrap();
        // 预先在 Bob 目录放置前 11_000 字节的 .part 模拟断线续传
        fs::write(dir_b.join(format!("{sha}.part")), &payload[..11_000]).unwrap();

        let offer = P2pFileOffer {
            transfer_id: "tx-resume-1".to_string(),
            message_id: "msg:file-1".to_string(),
            conversation_id: format!("dm:{b_pk}"),
            group_id: None,
            group_title: None,
            body: "视频文件".to_string(),
            created_at: now_unix_secs(),
            descriptor: ContentDescriptor {
                sha256: sha.clone(),
                mime: "application/octet-stream".to_string(),
                size: payload.len() as u64,
                file_name: "video_sample.bin".to_string(),
            },
        };
        node_a
            .send_file(b_pk.clone(), offer, src_file, Duration::from_secs(4))
            .await
            .expect("chunked P2P file with resume should verify SHA-256");

        match tokio::time::timeout(Duration::from_secs(2), inc_b_rx.recv())
            .await
            .unwrap()
            .unwrap()
        {
            P2pIncomingEvent::FileReceived {
                final_path,
                offer,
                ..
            } => {
                assert_eq!(offer.descriptor.sha256, sha);
                assert_eq!(fs::read(&final_path).unwrap(), payload);
                assert!(!dir_b.join(format!("{sha}.part")).exists());
            }
            _ => panic!("expected FileReceived"),
        }

        node_a.shutdown();
        node_b.shutdown();
        bridge_ab.abort();
        bridge_ba.abort();
        let _ = fs::remove_dir_all(&dir_a);
        let _ = fs::remove_dir_all(&dir_b);
    }

    #[tokio::test]
    async fn sha256_mismatch_is_rejected_and_part_cleaned() {
        let alice_keys = EchoKeyPair::generate();
        let bob_keys = EchoKeyPair::generate();
        let dir_a = tmp_dir("corrupt_a");
        let dir_b = tmp_dir("corrupt_b");
        let (sig_a_tx, mut sig_a_rx) = mpsc::unbounded_channel::<OutboundSignal>();
        let (sig_b_tx, mut sig_b_rx) = mpsc::unbounded_channel::<OutboundSignal>();
        let (inc_a_tx, _) = mpsc::unbounded_channel();
        let (inc_b_tx, _) = mpsc::unbounded_channel();
        let cfg = P2pConfig {
            enabled: true,
            stun_servers: vec![],
            timeout_ms: 3500,
        };
        let rt = Handle::current();
        let noop_s = Arc::new(|_: P2pStatus| {});
        let noop_p = Arc::new(|_: P2pTransferProgress| {});
        let node_a = Arc::new(P2pNode::spawn(
            &rt,
            alice_keys.clone(),
            dir_a.clone(),
            cfg.clone(),
            false,
            None,
            Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)),
            sig_a_tx,
            inc_a_tx,
            noop_s.clone(),
            noop_p.clone(),
        ));
        let node_b = Arc::new(P2pNode::spawn(
            &rt,
            bob_keys.clone(),
            dir_b.clone(),
            cfg,
            false,
            None,
            Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)),
            sig_b_tx,
            inc_b_tx,
            noop_s,
            noop_p,
        ));
        let a_pk = alice_keys.pubkey_hex();
        let b_pk = bob_keys.pubkey_hex();
        let nb = node_b.clone();
        let a_pk_c = a_pk.clone();
        let t1 = tokio::spawn(async move {
            while let Some(s) = sig_a_rx.recv().await {
                nb.handle_signal(a_pk_c.clone(), s.envelope);
            }
        });
        let na = node_a.clone();
        let b_pk_c = b_pk.clone();
        let t2 = tokio::spawn(async move {
            while let Some(s) = sig_b_rx.recv().await {
                na.handle_signal(b_pk_c.clone(), s.envelope);
            }
        });
        tokio::time::sleep(Duration::from_millis(80)).await;
        node_a
            .connect_peer(b_pk.clone(), Duration::from_secs(3))
            .await
            .unwrap();

        let src_file = dir_a.join("tampered.bin");
        fs::write(&src_file, b"real bytes that do not match claimed hash").unwrap();
        let fake_sha = "00".repeat(32);
        let offer = P2pFileOffer {
            transfer_id: "tx-bad".to_string(),
            message_id: "msg:bad".to_string(),
            conversation_id: format!("dm:{b_pk}"),
            group_id: None,
            group_title: None,
            body: String::new(),
            created_at: now_unix_secs(),
            descriptor: ContentDescriptor {
                sha256: fake_sha.clone(),
                mime: "application/octet-stream".to_string(),
                size: 41,
                file_name: "tampered.bin".to_string(),
            },
        };
        let err = node_a
            .send_file(b_pk, offer, src_file, Duration::from_secs(3))
            .await
            .unwrap_err();
        assert!(matches!(err, P2pError::HashMismatch(_)));
        assert!(!dir_b.join(format!("{fake_sha}.part")).exists());

        node_a.shutdown();
        node_b.shutdown();
        t1.abort();
        t2.abort();
        let _ = fs::remove_dir_all(&dir_a);
        let _ = fs::remove_dir_all(&dir_b);
    }

    #[tokio::test]
    async fn unreachable_peer_times_out_cleanly() {
        let keys = EchoKeyPair::generate();
        let dir = tmp_dir("timeout");
        let (sig_tx, _sig_rx) = mpsc::unbounded_channel();
        let (inc_tx, _inc_rx) = mpsc::unbounded_channel();
        let node = P2pNode::spawn(
            &Handle::current(),
            keys,
            dir.clone(),
            P2pConfig {
                enabled: true,
                stun_servers: vec![],
                timeout_ms: 3000,
            },
            false,
            None,
            Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)),
            sig_tx,
            inc_tx,
            Arc::new(|_| {}),
            Arc::new(|_| {}),
        );
        let res = node
            .connect_peer("ff".repeat(32), Duration::from_millis(300))
            .await;
        assert!(matches!(res, Err(P2pError::Timeout(_))));
        node.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn proxy_policy_forbids_direct_p2p() {
        let keys = EchoKeyPair::generate();
        let dir = tmp_dir("proxy_block");
        let (sig_tx, _) = mpsc::unbounded_channel();
        let (inc_tx, _) = mpsc::unbounded_channel();
        let node = P2pNode::spawn(
            &Handle::current(),
            keys,
            dir.clone(),
            P2pConfig {
                enabled: true,
                stun_servers: vec![],
                timeout_ms: 3500,
            },
            true,
            Some("已配置 HTTP/SOCKS5 代理且不支持 UDP 转发".to_string()),
            None,
            sig_tx,
            inc_tx,
            Arc::new(|_| {}),
            Arc::new(|_| {}),
        );
        let st = node.status();
        assert!(st.blocked_by_proxy);
        let err = node
            .connect_peer("aa".repeat(32), Duration::from_secs(1))
            .await
            .unwrap_err();
        assert!(matches!(err, P2pError::BlockedByProxy(_)));
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn peer_close_and_reconnect_reestablishes_session() {
        let alice_keys = EchoKeyPair::generate();
        let bob_keys = EchoKeyPair::generate();
        let dir_a = tmp_dir("reconn_a");
        let dir_b = tmp_dir("reconn_b");
        let (sig_a_tx, mut sig_a_rx) = mpsc::unbounded_channel::<OutboundSignal>();
        let (sig_b_tx, mut sig_b_rx) = mpsc::unbounded_channel::<OutboundSignal>();
        let (inc_a_tx, _) = mpsc::unbounded_channel();
        let (inc_b_tx, mut inc_b_rx) = mpsc::unbounded_channel();
        let cfg = P2pConfig {
            enabled: true,
            stun_servers: vec![],
            timeout_ms: 3500,
        };
        let rt = Handle::current();
        let noop_s = Arc::new(|_: P2pStatus| {});
        let noop_p = Arc::new(|_: P2pTransferProgress| {});

        let node_a = Arc::new(P2pNode::spawn(
            &rt,
            alice_keys.clone(),
            dir_a.clone(),
            cfg.clone(),
            false,
            None,
            Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)),
            sig_a_tx,
            inc_a_tx,
            noop_s.clone(),
            noop_p.clone(),
        ));
        let node_b = Arc::new(P2pNode::spawn(
            &rt,
            bob_keys.clone(),
            dir_b.clone(),
            cfg,
            false,
            None,
            Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)),
            sig_b_tx,
            inc_b_tx,
            noop_s,
            noop_p,
        ));

        let a_pk = alice_keys.pubkey_hex();
        let b_pk = bob_keys.pubkey_hex();
        let nb = node_b.clone();
        let a_pk_c = a_pk.clone();
        let t1 = tokio::spawn(async move {
            while let Some(s) = sig_a_rx.recv().await {
                nb.handle_signal(a_pk_c.clone(), s.envelope);
            }
        });
        let na = node_a.clone();
        let b_pk_c = b_pk.clone();
        let t2 = tokio::spawn(async move {
            while let Some(s) = sig_b_rx.recv().await {
                na.handle_signal(b_pk_c.clone(), s.envelope);
            }
        });

        tokio::time::sleep(Duration::from_millis(80)).await;
        node_a
            .connect_peer(b_pk.clone(), Duration::from_secs(3))
            .await
            .unwrap();
        assert!(node_a.has_active_session(&b_pk));

        // 模拟远端断线（发送 Close 信令）
        let sid = node_a.status().active_peers[0].session_id.clone();
        node_a.handle_signal(
            b_pk.clone(),
            P2pSignalEnvelope {
                v: P2P_PROTOCOL_VERSION,
                session_id: sid,
                kind: SignalKind::Close,
                ephemeral_pubkey_hex: String::new(),
                candidates: vec![],
                capabilities: vec![],
                ts: now_unix_secs(),
                error_code: None,
            },
        );
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(!node_a.has_active_session(&b_pk));

        // 断线后重新打洞建连并正常收发消息
        node_a
            .connect_peer(b_pk.clone(), Duration::from_secs(3))
            .await
            .unwrap();
        assert!(node_a.has_active_session(&b_pk));

        node_a
            .send_text(
                b_pk.clone(),
                P2pChatText {
                    message_id: "msg:after-reconnect".to_string(),
                    conversation_id: format!("dm:{b_pk}"),
                    group_id: None,
                    group_title: None,
                    body: "断线重连后消息".to_string(),
                    created_at: now_unix_secs(),
                },
            )
            .await
            .unwrap();

        match tokio::time::timeout(Duration::from_secs(2), inc_b_rx.recv())
            .await
            .unwrap()
            .unwrap()
        {
            P2pIncomingEvent::TextMessage { msg, .. } => {
                assert_eq!(msg.body, "断线重连后消息");
            }
            _ => panic!("expected TextMessage after reconnect"),
        }

        node_a.shutdown();
        node_b.shutdown();
        t1.abort();
        t2.abort();
        let _ = fs::remove_dir_all(&dir_a);
        let _ = fs::remove_dir_all(&dir_b);
    }
}
