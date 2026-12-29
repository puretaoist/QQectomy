//! 精简纯 Rust P2P 直连引擎（零第三方中继、零 TUN/VPN、零 LGPL 代码）：
//! - 信令：复用现有 Nostr NIP-17 Gift Wrap 加密交换 Offer / Answer / Trickle Candidates 与 NAT 能力协商
//! - 地址发现：内置 RFC 5389 双栈多 STUN（IPv4 + IPv6）并发探测 + NAT 类型分类 + 多网卡局域网/IPv6 发现
//! - 穿透与保活：UDP 同时探测打洞、EasyTier 风格 Cone↔Symmetric 端口预测与生日悖论多套接字打洞、
//!   NAT 地址变化自适应、25s STUN 映射保活、20s 加密会话保活心跳
//! - 安全：Nostr secp256k1 BIP-340 身份验签 + 临时 ECDH 会话密钥 + HKDF 双向密钥
//!   + 缓存 XChaCha20-Poly1305 AEAD + 2048 包宽滑动窗口防重放
//! - 文件传输（v3 高吞吐）：IPv4 1340B / IPv6 1120B 自适应分块、选择性重传 + 乱序重组 + 字节区间 SACK、
//!   动态 AIMD 拥塞窗口（32～1024 块 ≈ 1.37MB）、1:16 合并延迟 SACK、256KB 零重开缓冲 I/O + 流式 SHA-256、
//!   64 包批量 UDP 收包、RTT 自适应 RTO、取消、节流进度回调、`.part` 断点续传、原子改名、同哈希并发去重

use crate::crypto::{
    compute_file_sha256, nip44_conversation_key, parse_pubkey, verify_schnorr, EchoKeyPair,
};
use crate::models::{ContentDescriptor, P2pConfig, P2pPeerStatus, P2pStatus, P2pTransferProgress};
use crate::nostr::now_unix_secs;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use futures_util::future::join_all;
use hkdf::Hkdf;
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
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
/// 给移动网络和隧道预留封装空间，限制加密后 UDP 载荷为 1200 字节。
pub const P2P_CHUNK_SIZE: usize = 1200 - 30 - 16 - 10;

fn file_chunk_size(transfer_id: &str) -> usize {
    P2P_CHUNK_SIZE - transfer_id.len().min(255)
}

struct VerifiedTransfer {
    peer: String,
    id: String,
    sha: String,
    at: Instant,
}

impl VerifiedTransfer {
    fn matches(&self, peer: &str, id: &str, sha: &str) -> bool {
        self.peer == peer
            && self.id == id
            && self.sha == sha
            && self.at.elapsed() < Duration::from_secs(30)
    }
}
/// 默认慢启动阈值 / 标称窗口块数（动态 cwnd 可扩至 1024 块）。
pub const P2P_WINDOW_CHUNKS: usize = 512;
const P2P_INITIAL_CWND: usize = 32;
const P2P_MIN_CWND: usize = 16;
const P2P_MAX_CWND: usize = 1024;
const P2P_MAX_BURST_PER_PUMP: usize = 64;
const P2P_READ_CACHE_BYTES: usize = 256 * 1024;
const P2P_WRITE_BUF_BYTES: usize = 256 * 1024;
const P2P_MAX_OOO_BYTES: usize = 2 * 1024 * 1024;
const P2P_ACK_COALESCE_CHUNKS: u16 = 16;
const P2P_ACK_COALESCE_MS: u64 = 12;
const P2P_MAX_SACK_RANGES: usize = 16;
const P2P_PROGRESS_STEP_BYTES: u64 = 128 * 1024;
const P2P_PROGRESS_INTERVAL_MS: u64 = 100;
const P2P_FAST_TICK_MS: u64 = 10;
pub const P2P_KEEPALIVE_SECS: u64 = 20;
pub const P2P_STUN_KEEPALIVE_SECS: u64 = 25;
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

/// 本地 NAT 行为分类（基于多 STUN 映射观测与 IPv6 可达性）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "k", rename_all = "snake_case")]
pub enum NatType {
    #[default]
    Unknown,
    Open,
    Cone,
    EasySymmetric {
        stride: i32,
    },
    HardSymmetric,
}

impl NatType {
    pub fn as_status_str(&self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Open => "open_ipv6",
            Self::Cone => "cone",
            Self::EasySymmetric { .. } => "easy_symmetric",
            Self::HardSymmetric => "hard_symmetric",
        }
    }

    pub fn is_symmetric(&self) -> bool {
        matches!(self, Self::EasySymmetric { .. } | Self::HardSymmetric)
    }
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
    #[serde(default)]
    pub nat_type: Option<NatType>,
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

/// 2048 包宽滑动窗口防重放器（供高吞吐大窗口会话使用，避免 1024 块在途时乱序被误杀）。
#[derive(Debug, Default)]
struct WideReplayWindow {
    initialized: bool,
    max_seq: u64,
    words: [u64; 32],
}

impl WideReplayWindow {
    const WINDOW_BITS: u64 = 2048;

    fn check_and_record(&mut self, seq: u64) -> bool {
        if seq == 0 {
            return false;
        }
        if !self.initialized {
            self.initialized = true;
            self.max_seq = seq;
            self.words = [0u64; 32];
            self.words[0] = 1;
            return true;
        }
        if seq > self.max_seq {
            let shift = seq - self.max_seq;
            if shift >= Self::WINDOW_BITS {
                self.words = [0u64; 32];
            } else {
                let word_shift = (shift / 64) as usize;
                let bit_shift = (shift % 64) as u32;
                let mut next = [0u64; 32];
                for i in (word_shift..32).rev() {
                    let mut v = self.words[i - word_shift] << bit_shift;
                    if bit_shift > 0 && i > word_shift {
                        v |= self.words[i - word_shift - 1] >> (64 - bit_shift);
                    }
                    next[i] = v;
                }
                self.words = next;
            }
            self.words[0] |= 1;
            self.max_seq = seq;
            true
        } else {
            let diff = self.max_seq - seq;
            if diff >= Self::WINDOW_BITS {
                return false;
            }
            let idx = (diff / 64) as usize;
            let mask = 1u64 << (diff % 64);
            if (self.words[idx] & mask) != 0 {
                return false;
            }
            self.words[idx] |= mask;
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

/// 解析 RFC 5389 STUN Binding Success Response 中的 IPv4/IPv6 映射地址（XOR-MAPPED-ADDRESS 优先）。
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
        } else if attr_type == 0x0020 && attr_len >= 20 && val[1] == 0x02 {
            // XOR-MAPPED-ADDRESS IPv6（16 字节地址与 Magic Cookie || tx_id 逐字节异或）
            let xport = u16::from_be_bytes([val[2], val[3]]) ^ 0x2112;
            let mut mask = [0u8; 16];
            mask[..4].copy_from_slice(&STUN_MAGIC_COOKIE);
            mask[4..16].copy_from_slice(expected_tx_id);
            let mut addr_bytes = [0u8; 16];
            for i in 0..16 {
                addr_bytes[i] = val[4 + i] ^ mask[i];
            }
            let ip = Ipv6Addr::from(addr_bytes);
            return Some(SocketAddr::new(IpAddr::V6(ip), xport));
        } else if attr_type == 0x0001 && attr_len >= 8 && val[1] == 0x01 {
            // MAPPED-ADDRESS IPv4
            let port = u16::from_be_bytes([val[2], val[3]]);
            let ip = Ipv4Addr::new(val[4], val[5], val[6], val[7]);
            mapped_fallback = Some(SocketAddr::new(IpAddr::V4(ip), port));
        } else if attr_type == 0x0001 && attr_len >= 20 && val[1] == 0x02 {
            // MAPPED-ADDRESS IPv6
            let port = u16::from_be_bytes([val[2], val[3]]);
            let mut addr_bytes = [0u8; 16];
            addr_bytes.copy_from_slice(&val[4..20]);
            let ip = Ipv6Addr::from(addr_bytes);
            mapped_fallback = Some(SocketAddr::new(IpAddr::V6(ip), port));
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

/// 向前兼容的 SACK 扩展帧：前缀与旧版 `FRAME_FILE_ACK` 完全一致，尾部可选追加最多 16 段相对字节区间。
fn encode_ack_frame_with_sack(
    transfer_id: &str,
    next_offset: u64,
    sack_ranges: &[(u32, u32)],
) -> Vec<u8> {
    let tid = transfer_id.as_bytes();
    let tlen = tid.len().min(255);
    let count = sack_ranges.len().min(P2P_MAX_SACK_RANGES);
    let extra = if count > 0 { 1 + count * 8 } else { 0 };
    let mut out = Vec::with_capacity(2 + tlen + 8 + extra);
    out.push(FRAME_FILE_ACK);
    out.push(tlen as u8);
    out.extend_from_slice(&tid[..tlen]);
    out.extend_from_slice(&next_offset.to_be_bytes());
    if count > 0 {
        out.push(count as u8);
        for &(rel_start, rel_len) in &sack_ranges[..count] {
            out.extend_from_slice(&rel_start.to_be_bytes());
            out.extend_from_slice(&rel_len.to_be_bytes());
        }
    }
    out
}

fn decode_ack_frame_with_sack(buf: &[u8]) -> Option<(String, u64, Vec<(u32, u32)>)> {
    if buf.len() < 10 || buf[0] != FRAME_FILE_ACK {
        return None;
    }
    let tlen = buf[1] as usize;
    let base_end = 2 + tlen + 8;
    if buf.len() < base_end {
        return None;
    }
    let tid = std::str::from_utf8(&buf[2..2 + tlen]).ok()?.to_string();
    let mut off_b = [0u8; 8];
    off_b.copy_from_slice(&buf[2 + tlen..base_end]);
    let cum_offset = u64::from_be_bytes(off_b);
    let mut ranges = Vec::new();
    if buf.len() > base_end {
        let count = (buf[base_end] as usize).min(P2P_MAX_SACK_RANGES);
        let mut pos = base_end + 1;
        for _ in 0..count {
            if pos + 8 > buf.len() {
                break;
            }
            let rel_start = u32::from_be_bytes([buf[pos], buf[pos + 1], buf[pos + 2], buf[pos + 3]]);
            let rel_len =
                u32::from_be_bytes([buf[pos + 4], buf[pos + 5], buf[pos + 6], buf[pos + 7]]);
            pos += 8;
            if rel_len > 0 {
                ranges.push((rel_start, rel_len));
            }
        }
    }
    Some((tid, cum_offset, ranges))
}

fn default_capabilities() -> Vec<String> {
    vec![
        "text".to_string(),
        "file_chunk_v1".to_string(),
        "resume".to_string(),
        "nat_v2".to_string(),
        "sack_v2".to_string(),
    ]
}

/// 过滤 Clash / VPN TUN 虚拟网段（198.18.0.0/15，Fake-IP 段）。
fn is_virtual_tun_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    octets[0] == 198 && (octets[1] == 18 || octets[1] == 19)
}

/// 探测本机多网卡真实局域网/公网出网 IPv4（UDP connect 仅查询路由表，不发送任何数据包）。
fn detect_local_ipv4s() -> Vec<Ipv4Addr> {
    let mut out = Vec::new();
    for target in [
        "192.168.0.1:80",
        "192.168.1.1:80",
        "10.0.0.1:80",
        "172.16.0.1:80",
        "223.5.5.5:53",
        "119.29.29.29:53",
        "1.1.1.1:53",
    ] {
        if let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0") {
            if sock.connect(target).is_ok() {
                if let Ok(SocketAddr::V4(v4)) = sock.local_addr() {
                    let ip = *v4.ip();
                    if !ip.is_unspecified()
                        && !ip.is_loopback()
                        && !ip.is_link_local()
                        && !is_virtual_tun_ipv4(ip)
                        && !out.contains(&ip)
                    {
                        out.push(ip);
                    }
                }
            }
        }
    }
    out
}

/// 仅接受全球单播 IPv6（2000::/3），自动排除环回、链路本地与 ULA 地址。
fn is_global_unicast_ipv6(ip: Ipv6Addr) -> bool {
    !ip.is_loopback()
        && !ip.is_unspecified()
        && !ip.is_multicast()
        && (ip.segments()[0] & 0xe000) == 0x2000
}

/// 探测本机全球单播 IPv6 出网地址（UDP connect 仅查询路由表，不发包）。
fn detect_local_ipv6s() -> Vec<Ipv6Addr> {
    let mut out = Vec::new();
    for target in [
        "[2400:3200::1]:53",
        "[2402:4e00::]:53",
        "[2606:4700:4700::1111]:53",
    ] {
        if let Ok(sock) = std::net::UdpSocket::bind("[::]:0") {
            if sock.connect(target).is_ok() {
                if let Ok(SocketAddr::V6(v6)) = sock.local_addr() {
                    let ip = *v6.ip();
                    if is_global_unicast_ipv6(ip) && !out.contains(&ip) {
                        out.push(ip);
                    }
                }
            }
        }
    }
    out
}

/// 根据多台不同 IPv4 STUN 服务器返回的映射地址分类本机 NAT 类型。
fn classify_nat_type(observations_v4: &HashMap<SocketAddr, SocketAddr>) -> NatType {
    if observations_v4.len() < 2 {
        return NatType::Unknown;
    }
    let mut iter = observations_v4.values();
    let first = *iter.next().unwrap();
    let mut distinct_ports = vec![first.port()];
    let mut same_ip = true;
    for mapped in iter {
        if mapped.ip() != first.ip() {
            same_ip = false;
        }
        if !distinct_ports.contains(&mapped.port()) {
            distinct_ports.push(mapped.port());
        }
    }
    if distinct_ports.len() == 1 && same_ip {
        NatType::Cone
    } else if !same_ip {
        NatType::HardSymmetric
    } else {
        distinct_ports.sort_unstable();
        let max_step = distinct_ports
            .windows(2)
            .map(|w| (w[1] as i32) - (w[0] as i32))
            .max()
            .unwrap_or(0);
        let delta = (distinct_ports[1] as i32) - (distinct_ports[0] as i32);
        if max_step <= 64 && delta.abs() <= 64 {
            NatType::EasySymmetric { stride: delta }
        } else {
            NatType::HardSymmetric
        }
    }
}

fn classify_path_kind(remote_addr: Option<SocketAddr>, has_aux_socket: bool) -> &'static str {
    match remote_addr {
        Some(SocketAddr::V6(_)) => "ipv6",
        Some(SocketAddr::V4(v4)) => {
            let ip = v4.ip();
            if ip.is_private() || ip.is_loopback() {
                "lan"
            } else if has_aux_socket {
                "punch"
            } else {
                "stun"
            }
        }
        None => {
            if has_aux_socket {
                "punch"
            } else {
                "stun"
            }
        }
    }
}

fn peer_public_ipv4(candidates: &[SocketAddr]) -> Option<SocketAddr> {
    candidates.iter().copied().find(|addr| match addr {
        SocketAddr::V4(v4) => {
            let ip = *v4.ip();
            !ip.is_private()
                && !ip.is_loopback()
                && !ip.is_link_local()
                && !ip.is_unspecified()
                && !is_virtual_tun_ipv4(ip)
        }
        SocketAddr::V6(_) => false,
    })
}

fn build_probe_packet(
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

fn verify_probe_packet(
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

async fn recv_optional_udp(
    sock: Option<&Arc<UdpSocket>>,
    buf: &mut [u8],
) -> std::io::Result<(usize, SocketAddr)> {
    match sock {
        Some(s) => s.recv_from(buf).await,
        None => std::future::pending().await,
    }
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
    peer_nat_type: Option<NatType>,
    candidates: Vec<SocketAddr>,
    remote_addr: Option<SocketAddr>,
    aux_socket: Option<Arc<UdpSocket>>,
    aux_cancel: Option<Arc<AtomicBool>>,
    punch_started: bool,
    punch_cancel: Option<Arc<AtomicBool>>,
    connected: bool,
    connect_timeout: Duration,
    tx_cipher: Option<XChaCha20Poly1305>,
    rx_cipher: Option<XChaCha20Poly1305>,
    tx_seq: u64,
    replay: WideReplayWindow,
    last_activity: Instant,
    last_keepalive_sent: Option<Instant>,
    last_seen_unix: i64,
    connect_waiters: Vec<oneshot::Sender<Result<(), P2pError>>>,
}

impl Drop for PeerSession {
    fn drop(&mut self) {
        self.cancel_punch();
        self.clear_aux_socket();
    }
}

impl PeerSession {
    fn session_id_hex(&self) -> String {
        hex::encode(self.session_id)
    }

    fn cancel_punch(&mut self) {
        if let Some(cancel) = self.punch_cancel.take() {
            cancel.store(true, Ordering::SeqCst);
        }
    }

    fn clear_aux_socket(&mut self) {
        if let Some(cancel) = self.aux_cancel.take() {
            cancel.store(true, Ordering::SeqCst);
        }
        self.aux_socket = None;
    }

    fn ensure_keys(&mut self, peer_eph: &str) -> Result<(), P2pError> {
        if self.tx_cipher.is_some() && self.peer_eph_hex.as_deref() == Some(peer_eph) {
            return Ok(());
        }
        let (tx, rx) = derive_directional_keys(&self.my_eph, peer_eph, &self.session_id, self.initiator)?;
        self.peer_eph_hex = Some(peer_eph.to_string());
        self.tx_cipher = Some(XChaCha20Poly1305::new((&tx).into()));
        self.rx_cipher = Some(XChaCha20Poly1305::new((&rx).into()));
        Ok(())
    }

    fn encrypt_data(&mut self, plaintext: &[u8]) -> Result<Vec<u8>, P2pError> {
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

    fn decrypt_data(&mut self, raw_pkt: &[u8]) -> Result<Vec<u8>, P2pError> {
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

    fn notify_connected(&mut self) {
        self.connected = true;
        self.last_activity = Instant::now();
        self.last_seen_unix = now_unix_secs();
        for w in self.connect_waiters.drain(..) {
            let _ = w.send(Ok(()));
        }
    }
}

struct InflightChunk {
    len: usize,
    sent_at: Instant,
    dup_sacks: u8,
    retransmits: u8,
}

struct OutgoingTransfer {
    offer: P2pFileOffer,
    peer_pubkey: String,
    file: File,
    read_buf: Vec<u8>,
    read_buf_start: u64,
    read_buf_len: usize,
    chunk_size: usize,
    accepted: bool,
    acked_offset: u64,
    frontier_offset: u64,
    inflight: BTreeMap<u64, InflightChunk>,
    retransmit_queue: VecDeque<(u64, usize)>,
    retransmit_set: HashSet<u64>,
    cwnd: usize,
    ssthresh: usize,
    cwnd_ack_acc: usize,
    last_congestion_reduce: Instant,
    srtt_ms: f64,
    rttvar_ms: f64,
    has_rtt: bool,
    last_progress_bytes: u64,
    last_progress_at: Instant,
    started_at: Instant,
    connect_timeout: Duration,
    last_tx: Instant,
    last_rx: Instant,
    done_retries: u8,
    done_sent: bool,
    done_tx: Option<oneshot::Sender<Result<(), P2pError>>>,
}

impl OutgoingTransfer {
    fn read_chunk(&mut self, offset: u64, len: usize) -> Option<&[u8]> {
        if len == 0 {
            return Some(&[]);
        }
        let cache_end = self.read_buf_start.saturating_add(self.read_buf_len as u64);
        let req_end = offset.saturating_add(len as u64);
        if offset < self.read_buf_start || req_end > cache_end {
            self.file.seek(SeekFrom::Start(offset)).ok()?;
            let mut filled = 0usize;
            while filled < self.read_buf.len() {
                match self.file.read(&mut self.read_buf[filled..]) {
                    Ok(0) => break,
                    Ok(n) => filled += n,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            self.read_buf_start = offset;
            self.read_buf_len = filled;
        }
        let rel = (offset - self.read_buf_start) as usize;
        if rel >= self.read_buf_len {
            return None;
        }
        let avail = (self.read_buf_len - rel).min(len);
        Some(&self.read_buf[rel..rel + avail])
    }

    fn record_rtt_sample(&mut self, sample_ms: f64) {
        let clamped = sample_ms.clamp(1.0, 2000.0);
        if !self.has_rtt {
            self.srtt_ms = clamped;
            self.rttvar_ms = clamped * 0.5;
            self.has_rtt = true;
        } else {
            let err = (self.srtt_ms - clamped).abs();
            self.rttvar_ms = 0.75 * self.rttvar_ms + 0.25 * err;
            self.srtt_ms = 0.875 * self.srtt_ms + 0.125 * clamped;
        }
    }

    fn rto(&self) -> Duration {
        if !self.has_rtt {
            Duration::from_millis(120)
        } else {
            let ms = (self.srtt_ms + 4.0 * self.rttvar_ms).clamp(40.0, 400.0) as u64;
            Duration::from_millis(ms)
        }
    }

    fn on_loss_event(&mut self, now: Instant) {
        let min_gap = Duration::from_millis(self.srtt_ms.max(30.0) as u64);
        if now.duration_since(self.last_congestion_reduce) >= min_gap {
            self.ssthresh = ((self.cwnd * 3) / 4).max(P2P_MIN_CWND);
            self.cwnd = self.ssthresh;
            self.cwnd_ack_acc = 0;
            self.last_congestion_reduce = now;
        }
    }
}

struct IncomingTransfer {
    peer_pubkey: String,
    offer: P2pFileOffer,
    part_path: PathBuf,
    writer: BufWriter<File>,
    hasher: Option<Sha256>,
    received_offset: u64,
    ooo_chunks: BTreeMap<u64, Vec<u8>>,
    ooo_bytes: usize,
    chunks_since_ack: u16,
    ack_dirty: bool,
    last_ack_sent: Instant,
    last_progress_bytes: u64,
    last_progress_at: Instant,
    last_activity: Instant,
}

impl IncomingTransfer {
    /// 写入顺序块或缓存乱序块，并立即冲刷所有新衔接的连续区间；返回 `(是否推进落盘, 是否存在乱序空洞)`。
    fn insert_and_drain(&mut self, offset: u64, data: &[u8]) -> (bool, bool) {
        let total = self.offer.descriptor.size;
        if data.is_empty() || offset >= total {
            return (false, !self.ooo_chunks.is_empty());
        }
        let end = offset.saturating_add(data.len() as u64).min(total);
        if end <= self.received_offset {
            return (false, !self.ooo_chunks.is_empty());
        }
        let chunk = &data[..(end - offset) as usize];
        if offset <= self.received_offset {
            let skip = (self.received_offset - offset) as usize;
            let tail = &chunk[skip..];
            if self.writer.write_all(tail).is_err() {
                return (false, !self.ooo_chunks.is_empty());
            }
            if let Some(ref mut h) = self.hasher {
                h.update(tail);
            }
            self.received_offset += tail.len() as u64;

            // 将已缓存的后续连续乱序块一次性落盘
            while let Some((&next_off, _)) = self.ooo_chunks.iter().next() {
                if next_off > self.received_offset {
                    break;
                }
                let Some(buf) = self.ooo_chunks.remove(&next_off) else {
                    break;
                };
                self.ooo_bytes = self.ooo_bytes.saturating_sub(buf.len());
                let next_end = next_off.saturating_add(buf.len() as u64);
                if next_end <= self.received_offset {
                    continue;
                }
                let trim = (self.received_offset - next_off) as usize;
                let slice = &buf[trim..];
                if self.writer.write_all(slice).is_err() {
                    break;
                }
                if let Some(ref mut h) = self.hasher {
                    h.update(slice);
                }
                self.received_offset += slice.len() as u64;
            }
            (true, !self.ooo_chunks.is_empty())
        } else {
            if !self.ooo_chunks.contains_key(&offset)
                && self.ooo_bytes.saturating_add(chunk.len()) <= P2P_MAX_OOO_BYTES
            {
                self.ooo_chunks.insert(offset, chunk.to_vec());
                self.ooo_bytes += chunk.len();
            }
            (false, true)
        }
    }

    /// 将乱序缓存合并为最多 16 段相对 `received_offset` 的连续 SACK 区间 `(rel_start, rel_len)`。
    fn build_sack_ranges(&self) -> Vec<(u32, u32)> {
        if self.ooo_chunks.is_empty() {
            return Vec::new();
        }
        let base = self.received_offset;
        let mut ranges: Vec<(u64, u64)> = Vec::with_capacity(P2P_MAX_SACK_RANGES);
        for (&off, buf) in &self.ooo_chunks {
            let start = off.max(base);
            let end = off.saturating_add(buf.len() as u64);
            if end <= start {
                continue;
            }
            if let Some(last) = ranges.last_mut() {
                if start <= last.1 {
                    last.1 = last.1.max(end);
                    continue;
                }
            }
            if ranges.len() >= P2P_MAX_SACK_RANGES {
                break;
            }
            ranges.push((start, end));
        }
        ranges
            .into_iter()
            .filter_map(|(s, e)| {
                let rel_start = u32::try_from(s.checked_sub(base)?).ok()?;
                let rel_len = u32::try_from(e.checked_sub(s)?).ok()?;
                (rel_len > 0).then_some((rel_start, rel_len))
            })
            .collect()
    }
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
    pending_text_acks: HashMap<(String, String), oneshot::Sender<Result<(), P2pError>>>,
    outbound_signal_tx: mpsc::UnboundedSender<OutboundSignal>,
    incoming_tx: mpsc::UnboundedSender<P2pIncomingEvent>,
    status_snapshot: Arc<Mutex<P2pStatus>>,
    on_status: Arc<dyn Fn(P2pStatus) + Send + Sync>,
    on_progress: Arc<dyn Fn(P2pTransferProgress) + Send + Sync>,
    shutdown_flag: Arc<AtomicBool>,
}

impl P2pActor {
    fn refresh_local_candidates(&mut self) {
        self.local_cands.clear();
        self.local_cands_v6.clear();

        if let Ok(local_addr) = self.socket.local_addr() {
            let local_port = local_addr.port();
            if local_addr.ip().is_loopback() {
                let cand = P2pCandidate {
                    kind: CandidateKind::Host,
                    addr: local_addr.to_string(),
                    priority: 200,
                };
                if local_addr.is_ipv6() {
                    self.local_cands_v6.push(cand);
                } else {
                    self.local_cands.push(cand);
                }
            } else if !local_addr.ip().is_unspecified() {
                let cand = P2pCandidate {
                    kind: CandidateKind::Host,
                    addr: local_addr.to_string(),
                    priority: 160,
                };
                if local_addr.is_ipv6() {
                    self.local_cands_v6.push(cand);
                } else {
                    self.local_cands.push(cand);
                }
            } else {
                for lan_ip in detect_local_ipv4s() {
                    let priority = if lan_ip.is_private() { 160 } else { 150 };
                    self.local_cands.push(P2pCandidate {
                        kind: CandidateKind::Host,
                        addr: SocketAddr::new(IpAddr::V4(lan_ip), local_port).to_string(),
                        priority,
                    });
                }
            }
        }

        if let Some(ref s6) = self.socket_v6 {
            if let Ok(v6_local) = s6.local_addr() {
                let v6_port = v6_local.port();
                for ip6 in detect_local_ipv6s() {
                    let addr_str = SocketAddr::new(IpAddr::V6(ip6), v6_port).to_string();
                    if !self.local_cands_v6.iter().any(|c| c.addr == addr_str) {
                        self.local_cands_v6.push(P2pCandidate {
                            kind: CandidateKind::Host,
                            addr: addr_str,
                            priority: 180,
                        });
                    }
                }
            }
        }
    }

    fn has_global_ipv6(&self) -> bool {
        !self.local_cands_v6.is_empty() || self.public_addr_v6.is_some()
    }

    fn status_nat_type(&self) -> NatType {
        if self.has_global_ipv6() {
            NatType::Open
        } else {
            self.nat_type_v4
        }
    }

    /// 供信令协商使用的 NAT 类型：优先报告 IPv4 NAT 分类以驱动 Cone↔Symmetric 打洞。
    fn signal_nat_type(&self) -> Option<NatType> {
        if self.nat_type_v4 != NatType::Unknown {
            Some(self.nat_type_v4)
        } else if self.has_global_ipv6() {
            Some(NatType::Open)
        } else {
            None
        }
    }

    fn all_candidates(&self) -> Vec<P2pCandidate> {
        let mut out = self.local_cands_v6.clone();
        if let Some(pub_v6) = self.public_addr_v6 {
            let s = pub_v6.to_string();
            if !out.iter().any(|c| c.addr == s) {
                out.push(P2pCandidate {
                    kind: CandidateKind::Srflx,
                    addr: s,
                    priority: 170,
                });
            }
        }
        for c in &self.local_cands {
            if !out.iter().any(|x| x.addr == c.addr) {
                out.push(c.clone());
            }
        }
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
                path_kind: classify_path_kind(s.remote_addr, s.aux_socket.is_some()).to_string(),
            })
            .collect();
        let mut ipv6_candidates: Vec<String> = self
            .local_cands_v6
            .iter()
            .map(|c| c.addr.clone())
            .collect();
        if let Some(pub_v6) = self.public_addr_v6 {
            let s = pub_v6.to_string();
            if !ipv6_candidates.contains(&s) {
                ipv6_candidates.push(s);
            }
        }
        let st = P2pStatus {
            enabled: self.config.enabled,
            blocked_by_proxy: false,
            block_reason: None,
            local_candidates: self.local_cands.iter().map(|c| c.addr.clone()).collect(),
            public_candidate: self.public_addr.map(|a| a.to_string()),
            ipv6_candidates,
            nat_type: self.status_nat_type().as_status_str().to_string(),
            strict_proxy_privacy: false,
            active_peers,
        };
        *self.status_snapshot.lock().unwrap() = st.clone();
        (self.on_status)(st);
    }

    /// 在后台并发解析 STUN 服务器（单台 2s 超时），绝不阻塞 Actor 主循环。
    fn trigger_stun_queries(&mut self) {
        self.last_stun_keepalive = Instant::now();
        if self.config.stun_servers.is_empty() {
            return;
        }
        let servers = self.config.stun_servers.clone();
        let cmd_tx = self.cmd_tx.clone();
        let has_v6 = self.socket_v6.is_some();
        tokio::spawn(async move {
            let mut futs = Vec::with_capacity(servers.len());
            for srv in servers {
                futs.push(async move {
                    let mut found = Vec::new();
                    if let Ok(Ok(addrs)) = tokio::time::timeout(
                        Duration::from_secs(2),
                        tokio::net::lookup_host(&srv),
                    )
                    .await
                    {
                        let mut v4_picked = false;
                        let mut v6_picked = false;
                        for addr in addrs {
                            if addr.is_ipv4() && !v4_picked {
                                found.push(addr);
                                v4_picked = true;
                            } else if has_v6 && addr.is_ipv6() && !v6_picked {
                                found.push(addr);
                                v6_picked = true;
                            }
                            if v4_picked && (!has_v6 || v6_picked) {
                                break;
                            }
                        }
                    }
                    found
                });
            }
            let batches = join_all(futs).await;
            let mut resolved = Vec::new();
            for batch in batches {
                for addr in batch {
                    if !resolved.contains(&addr) {
                        resolved.push(addr);
                    }
                }
            }
            let _ = cmd_tx.send(ActorCmd::StunResolved(resolved));
        });
    }

    async fn send_stun_requests_to_cached(&mut self) {
        self.last_stun_keepalive = Instant::now();
        let targets = self.resolved_stun_addrs.clone();
        for srv_addr in targets {
            let mut tx_id = [0u8; 12];
            OsRng.fill_bytes(&mut tx_id);
            let pkt = build_stun_binding_request(tx_id);
            let sent = if srv_addr.is_ipv6() {
                if let Some(ref s6) = self.socket_v6 {
                    s6.send_to(&pkt, srv_addr).await.is_ok()
                } else {
                    false
                }
            } else {
                self.socket.send_to(&pkt, srv_addr).await.is_ok()
            };
            if sent {
                self.pending_stun.insert(tx_id, (srv_addr, Instant::now()));
            }
        }
    }

    fn trickle_candidates_to_handshaking(&self) {
        let cands = self.all_candidates();
        let nat_type = self.signal_nat_type();
        for sess in self.sessions_by_peer.values().filter(|s| !s.connected) {
            let env = P2pSignalEnvelope {
                v: P2P_PROTOCOL_VERSION,
                session_id: sess.session_id_hex(),
                kind: SignalKind::Candidates,
                ephemeral_pubkey_hex: sess.my_eph.pubkey_hex(),
                candidates: cands.clone(),
                capabilities: default_capabilities(),
                ts: now_unix_secs(),
                error_code: None,
                nat_type,
            };
            let _ = self.outbound_signal_tx.send(OutboundSignal {
                peer_pubkey: sess.peer_pubkey.clone(),
                envelope: env,
            });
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

    /// EasyTier 风格 Cone ↔ Symmetric 非对称 NAT 打洞（端口预测喷射 + 生日悖论 64 套接字并发）。
    fn maybe_start_asymmetric_punch(&mut self, peer_pubkey: &str) {
        let local_nat = self.nat_type_v4;
        let Some(sess) = self.sessions_by_peer.get_mut(peer_pubkey) else {
            return;
        };
        if sess.connected || sess.punch_started {
            return;
        }
        let Some(peer_nat) = sess.peer_nat_type else {
            return;
        };
        let Some(peer_pub_v4) = peer_public_ipv4(&sess.candidates) else {
            return;
        };

        let is_cone_to_sym = local_nat == NatType::Cone && peer_nat.is_symmetric();
        let is_sym_to_cone = local_nat.is_symmetric() && peer_nat == NatType::Cone;
        if !is_cone_to_sym && !is_sym_to_cone {
            return;
        }

        let Some(probe_pkt) = build_probe_packet(
            &self.keys,
            &sess.session_id,
            &sess.my_eph.pubkey_hex(),
            &sess.peer_pubkey,
            sess.initiator,
            PKT_PROBE,
        ) else {
            return;
        };

        let cancel = Arc::new(AtomicBool::new(false));
        sess.punch_started = true;
        sess.punch_cancel = Some(cancel.clone());
        let shutdown = self.shutdown_flag.clone();

        if is_cone_to_sym {
            let sock = self.socket.clone();
            let peer_ip = peer_pub_v4.ip();
            match peer_nat {
                NatType::EasySymmetric { stride } => {
                    let base = peer_pub_v4.port() as i32;
                    let stride_eff = if stride == 0 { 1 } else { stride };
                    let mut ports = Vec::new();
                    for k in -8..=20 {
                        let p = base + stride_eff * k;
                        if (1024..=65535).contains(&p) {
                            let port = p as u16;
                            if !ports.contains(&port) {
                                ports.push(port);
                            }
                        }
                    }
                    for d in -6..=6 {
                        if d == 0 {
                            continue;
                        }
                        let p = base + d;
                        if (1024..=65535).contains(&p) {
                            let port = p as u16;
                            if !ports.contains(&port) {
                                ports.push(port);
                            }
                        }
                    }
                    tokio::spawn(async move {
                        let deadline = Instant::now() + Duration::from_millis(3500);
                        while Instant::now() < deadline
                            && !cancel.load(Ordering::SeqCst)
                            && !shutdown.load(Ordering::SeqCst)
                        {
                            for chunk in ports.chunks(16) {
                                if Instant::now() >= deadline
                                    || cancel.load(Ordering::SeqCst)
                                    || shutdown.load(Ordering::SeqCst)
                                {
                                    break;
                                }
                                for &port in chunk {
                                    let _ = sock
                                        .send_to(&probe_pkt, SocketAddr::new(peer_ip, port))
                                        .await;
                                }
                                tokio::time::sleep(Duration::from_millis(50)).await;
                            }
                            tokio::time::sleep(Duration::from_millis(120)).await;
                        }
                    });
                }
                NatType::HardSymmetric => {
                    let mut ports = Vec::with_capacity(384);
                    let mut seen = HashSet::with_capacity(384);
                    let mut rng_buf = [0u8; 2];
                    while ports.len() < 384 {
                        OsRng.fill_bytes(&mut rng_buf);
                        let raw = u16::from_be_bytes(rng_buf);
                        let port = 1024 + (raw % 64512);
                        if seen.insert(port) {
                            ports.push(port);
                        }
                    }
                    tokio::spawn(async move {
                        let deadline = Instant::now() + Duration::from_millis(3500);
                        while Instant::now() < deadline
                            && !cancel.load(Ordering::SeqCst)
                            && !shutdown.load(Ordering::SeqCst)
                        {
                            for chunk in ports.chunks(16) {
                                if Instant::now() >= deadline
                                    || cancel.load(Ordering::SeqCst)
                                    || shutdown.load(Ordering::SeqCst)
                                {
                                    break;
                                }
                                for &port in chunk {
                                    let _ = sock
                                        .send_to(&probe_pkt, SocketAddr::new(peer_ip, port))
                                        .await;
                                }
                                tokio::time::sleep(Duration::from_millis(50)).await;
                            }
                        }
                    });
                }
                _ => {}
            }
        } else if is_sym_to_cone {
            let sid = sess.session_id;
            let expected_peer = sess.peer_pubkey.clone();
            let my_pk = self.keys.pubkey_hex();
            let expected_role = if sess.initiator { 2 } else { 1 };
            let known_peer_eph = sess.peer_eph_hex.clone();
            let cmd_tx = self.cmd_tx.clone();

            tokio::spawn(async move {
                let mut sockets = Vec::with_capacity(64);
                for _ in 0..64 {
                    if cancel.load(Ordering::SeqCst) || shutdown.load(Ordering::SeqCst) {
                        return;
                    }
                    if let Ok(s) = UdpSocket::bind("0.0.0.0:0").await {
                        sockets.push(Arc::new(s));
                    }
                }
                if sockets.is_empty() {
                    return;
                }

                // 第 1 轮从全部临时套接字向对端 Cone 地址发射签名 Probe
                for s in &sockets {
                    let _ = s.send_to(&probe_pkt, peer_pub_v4).await;
                }

                let (win_tx, mut win_rx) =
                    mpsc::channel::<(Arc<UdpSocket>, SocketAddr, String)>(1);
                let mut handles = Vec::with_capacity(sockets.len());
                for s in &sockets {
                    let s_rx = s.clone();
                    let tx = win_tx.clone();
                    let peer_pk = expected_peer.clone();
                    let my_pk_c = my_pk.clone();
                    let known_eph = known_peer_eph.clone();
                    handles.push(tokio::spawn(async move {
                        let mut buf = [0u8; 2048];
                        loop {
                            match s_rx.recv_from(&mut buf).await {
                                Ok((n, src)) => {
                                    if let Some((_, probe)) = verify_probe_packet(
                                        &buf[..n],
                                        &sid,
                                        &peer_pk,
                                        &my_pk_c,
                                        expected_role,
                                        known_eph.as_deref(),
                                    ) {
                                        let _ = tx.try_send((
                                            s_rx.clone(),
                                            src,
                                            probe.sender_eph_pubkey,
                                        ));
                                        break;
                                    }
                                }
                                Err(_) => {
                                    tokio::time::sleep(Duration::from_millis(10)).await;
                                }
                            }
                        }
                    }));
                }
                drop(win_tx);

                // 第 2 轮短延迟补发（此时 64 个接收协程已就绪，不丢快速回包）
                let resend_sockets = sockets.clone();
                let resend_pkt = probe_pkt;
                let resend_cancel = cancel.clone();
                let resend_shutdown = shutdown.clone();
                let resend_handle = tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(80)).await;
                    if resend_cancel.load(Ordering::SeqCst)
                        || resend_shutdown.load(Ordering::SeqCst)
                    {
                        return;
                    }
                    for s in &resend_sockets {
                        let _ = s.send_to(&resend_pkt, peer_pub_v4).await;
                    }
                });

                let deadline = tokio::time::sleep(Duration::from_secs(5));
                tokio::pin!(deadline);
                let mut check = tokio::time::interval(Duration::from_millis(50));

                let winner = loop {
                    tokio::select! {
                        res = win_rx.recv() => {
                            break res;
                        }
                        _ = &mut deadline => {
                            break None;
                        }
                        _ = check.tick() => {
                            if cancel.load(Ordering::SeqCst) || shutdown.load(Ordering::SeqCst) {
                                break None;
                            }
                        }
                    }
                };

                resend_handle.abort();
                for h in handles {
                    h.abort();
                }
                drop(sockets);

                if let Some((winning_sock, remote_addr, peer_eph_hex)) = winner {
                    let _ = cmd_tx.send(ActorCmd::BirthdayWin {
                        peer_pubkey: expected_peer,
                        session_id: sid,
                        socket: winning_sock,
                        remote_addr,
                        peer_eph_hex,
                    });
                }
            });
        }
    }

    async fn on_birthday_win(
        &mut self,
        peer_pubkey: String,
        session_id: [u8; 16],
        socket: Arc<UdpSocket>,
        remote_addr: SocketAddr,
        peer_eph_hex: String,
    ) {
        let ack_pkt = {
            let Some(sess) = self.sessions_by_peer.get_mut(&peer_pubkey) else {
                return;
            };
            if sess.session_id != session_id || sess.connected {
                return;
            }
            if sess.ensure_keys(&peer_eph_hex).is_err() {
                return;
            }
            sess.cancel_punch();
            sess.clear_aux_socket();
            let aux_cancel = Arc::new(AtomicBool::new(false));
            sess.aux_socket = Some(socket.clone());
            sess.aux_cancel = Some(aux_cancel.clone());
            sess.remote_addr = Some(remote_addr);
            if !sess.candidates.contains(&remote_addr) {
                sess.candidates.push(remote_addr);
            }
            sess.notify_connected();

            // 为胜出套接字挂载轻量读循环，会话断开或节点退出时自动停止
            let reader_sock = socket.clone();
            let reader_cmd_tx = self.cmd_tx.clone();
            let reader_peer = peer_pubkey.clone();
            let reader_shutdown = self.shutdown_flag.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65535];
                let mut check = tokio::time::interval(Duration::from_millis(250));
                let mut consecutive_errs: u32 = 0;
                loop {
                    if aux_cancel.load(Ordering::SeqCst)
                        || reader_shutdown.load(Ordering::SeqCst)
                    {
                        break;
                    }
                    tokio::select! {
                        res = reader_sock.recv_from(&mut buf) => {
                            match res {
                                Ok((n, src)) => {
                                    consecutive_errs = 0;
                                    if reader_cmd_tx.send(ActorCmd::AuxPacket {
                                        peer_pubkey: reader_peer.clone(),
                                        session_id,
                                        data: buf[..n].to_vec(),
                                        src,
                                    }).is_err() {
                                        break;
                                    }
                                }
                                Err(_) => {
                                    consecutive_errs = consecutive_errs.saturating_add(1);
                                    if consecutive_errs >= 20 {
                                        break;
                                    }
                                    tokio::time::sleep(Duration::from_millis(10)).await;
                                }
                            }
                        }
                        _ = check.tick() => {
                            if aux_cancel.load(Ordering::SeqCst)
                                || reader_shutdown.load(Ordering::SeqCst)
                            {
                                break;
                            }
                        }
                    }
                }
            });

            build_probe_packet(
                &self.keys,
                &sess.session_id,
                &sess.my_eph.pubkey_hex(),
                &sess.peer_pubkey,
                sess.initiator,
                PKT_PROBE_ACK,
            )
        };

        if let Some(pkt) = ack_pkt {
            let _ = socket.send_to(&pkt, remote_addr).await;
        }
        self.publish_status();
        self.kick_outgoing_offers(&peer_pubkey).await;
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
                        self.on_udp_packet(&recv_buf_v4[..n], src, false).await;
                        // 批量排空就绪 UDP 包，消除逐包 select! 调度开销
                        for _ in 0..63 {
                            match socket_v4.try_recv_from(&mut recv_buf_v4) {
                                Ok((n2, src2)) => {
                                    self.on_udp_packet(&recv_buf_v4[..n2], src2, false).await;
                                }
                                Err(_) => break,
                            }
                        }
                    }
                }
                res = recv_optional_udp(socket_v6.as_ref(), &mut recv_buf_v6) => {
                    if let Ok((n, src)) = res {
                        self.on_udp_packet(&recv_buf_v6[..n], src, false).await;
                        if let Some(ref s6) = socket_v6 {
                            for _ in 0..63 {
                                match s6.try_recv_from(&mut recv_buf_v6) {
                                    Ok((n2, src2)) => {
                                        self.on_udp_packet(&recv_buf_v6[..n2], src2, false).await;
                                    }
                                    Err(_) => break,
                                }
                            }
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

    async fn send_probe_burst(&self, sess: &PeerSession, pkt_type: u8) {
        let Some(pkt) = build_probe_packet(
            &self.keys,
            &sess.session_id,
            &sess.my_eph.pubkey_hex(),
            &sess.peer_pubkey,
            sess.initiator,
            pkt_type,
        ) else {
            return;
        };
        if let Some(addr) = sess.remote_addr {
            let _ = self.send_raw_to(&pkt, addr, sess.aux_socket.as_ref()).await;
        }
        for &c in &sess.candidates {
            if Some(c) != sess.remote_addr {
                let _ = self.send_raw_to(&pkt, c, sess.aux_socket.as_ref()).await;
            }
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
            capabilities: default_capabilities(),
            ts: now_unix_secs(),
            error_code: None,
            nat_type: self.signal_nat_type(),
        };

        let mut sess = PeerSession {
            peer_pubkey: peer_pubkey.clone(),
            session_id,
            initiator: true,
            my_eph,
            peer_eph_hex: None,
            peer_nat_type: None,
            candidates: vec![],
            remote_addr: None,
            aux_socket: None,
            aux_cancel: None,
            punch_started: false,
            punch_cancel: None,
            connected: false,
            connect_timeout: timeout,
            tx_cipher: None,
            rx_cipher: None,
            tx_seq: 0,
            replay: WideReplayWindow::default(),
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
    }

    async fn on_signal(&mut self, from_pubkey: String, env: P2pSignalEnvelope) {
        if env.v != P2P_PROTOCOL_VERSION {
            return;
        }
        let Some(sid) = parse_session_id_hex(&env.session_id) else {
            return;
        };
        // 同时接收 IPv4 与 IPv6 候选地址（双栈优先直连）
        let parsed_cands: Vec<SocketAddr> = env
            .candidates
            .iter()
            .filter_map(|c| c.addr.parse::<SocketAddr>().ok())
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
                    capabilities: default_capabilities(),
                    ts: now_unix_secs(),
                    error_code: None,
                    nat_type: self.signal_nat_type(),
                };
                let default_timeout =
                    Duration::from_millis(self.config.timeout_ms.clamp(3000, 10_000));
                let mut sess = PeerSession {
                    peer_pubkey: from_pubkey.clone(),
                    session_id: sid,
                    initiator: false,
                    my_eph,
                    peer_eph_hex: None,
                    peer_nat_type: env.nat_type,
                    candidates: parsed_cands,
                    remote_addr: None,
                    aux_socket: None,
                    aux_cancel: None,
                    punch_started: false,
                    punch_cancel: None,
                    connected: false,
                    connect_timeout: default_timeout,
                    tx_cipher: None,
                    rx_cipher: None,
                    tx_seq: 0,
                    replay: WideReplayWindow::default(),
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
                self.maybe_start_asymmetric_punch(&from_pubkey);
            }
            SignalKind::Answer | SignalKind::Candidates => {
                let mut should_probe = false;
                let mut matched = false;
                if let Some(sess) = self.sessions_by_peer.get_mut(&from_pubkey) {
                    if sess.session_id == sid {
                        matched = true;
                        // 收到 Answer / Trickle Candidates 后重置握手计时，避免 Nostr 传输延迟吃掉 UDP 打洞窗口
                        sess.last_activity = Instant::now();
                        if env.nat_type.is_some() {
                            sess.peer_nat_type = env.nat_type;
                        }
                        let mut added_cand = false;
                        for a in parsed_cands {
                            if !sess.candidates.contains(&a) {
                                sess.candidates.push(a);
                                added_cand = true;
                            }
                        }
                        if env.kind == SignalKind::Answer
                            && sess.ensure_keys(&env.ephemeral_pubkey_hex).is_ok()
                        {
                            should_probe = true;
                        } else if env.kind == SignalKind::Candidates
                            && !sess.connected
                            && added_cand
                            && sess.tx_cipher.is_some()
                        {
                            should_probe = true;
                        }
                    }
                }
                if should_probe {
                    if let Some(s) = self.sessions_by_peer.get(&from_pubkey) {
                        self.send_probe_burst(s, PKT_PROBE).await;
                    }
                }
                if matched {
                    self.maybe_start_asymmetric_punch(&from_pubkey);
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

    async fn on_udp_packet(&mut self, buf: &[u8], src: SocketAddr, via_aux: bool) {
        // 1. 优先识别 STUN 响应包（IPv4 与 IPv6 均支持）
        if !via_aux && buf.len() >= 20 && buf[4..8] == STUN_MAGIC_COOKIE {
            let mut tx_id = [0u8; 12];
            tx_id.copy_from_slice(&buf[8..20]);
            if let Some((srv_addr, _sent_at)) = self.pending_stun.remove(&tx_id) {
                if let Some(mapped) = parse_stun_binding_response(buf, &tx_id) {
                    let mut changed = false;
                    match mapped {
                        SocketAddr::V4(_) => {
                            // 切网导致公网 IP 变更时清空旧网络的 STUN 观测，防止混入旧 IP 误判为 HardSymmetric
                            if self
                                .public_addr
                                .is_some_and(|prev| prev.ip() != mapped.ip())
                            {
                                self.stun_observations_v4.clear();
                            }
                            if self.public_addr != Some(mapped) {
                                self.public_addr = Some(mapped);
                                changed = true;
                            }
                            self.stun_observations_v4.insert(srv_addr, mapped);
                            let new_nat = classify_nat_type(&self.stun_observations_v4);
                            if new_nat != self.nat_type_v4 {
                                self.nat_type_v4 = new_nat;
                                changed = true;
                            }
                        }
                        SocketAddr::V6(v6) => {
                            if is_global_unicast_ipv6(*v6.ip())
                                && self.public_addr_v6 != Some(mapped)
                            {
                                self.public_addr_v6 = Some(mapped);
                                changed = true;
                            }
                        }
                    }
                    if changed {
                        self.publish_status();
                        self.trickle_candidates_to_handshaking();
                        let handshaking: Vec<String> = self
                            .sessions_by_peer
                            .values()
                            .filter(|s| !s.connected)
                            .map(|s| s.peer_pubkey.clone())
                            .collect();
                        for peer in handshaking {
                            self.maybe_start_asymmetric_punch(&peer);
                        }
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
                let my_pk = self.keys.pubkey_hex();
                let mut became_connected = false;
                let mut need_ack = false;
                if let Some(sess) = self.sessions_by_peer.get_mut(&peer_pubkey) {
                    let expected_role = if sess.initiator { 2 } else { 1 };
                    let Some((_, probe)) = verify_probe_packet(
                        buf,
                        &sid,
                        &peer_pubkey,
                        &my_pk,
                        expected_role,
                        sess.peer_eph_hex.as_deref(),
                    ) else {
                        return;
                    };
                    if sess.ensure_keys(&probe.sender_eph_pubkey).is_err() {
                        return;
                    }
                    // 已建立连接后不再信任可重放的握手 Probe 改写 remote_addr（NAT 漂移只由 AEAD PKT_DATA 刷新）
                    if !sess.connected {
                        sess.remote_addr = Some(src);
                        if !sess.candidates.contains(&src) {
                            sess.candidates.push(src);
                        }
                        sess.cancel_punch();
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
                let mut became_connected = false;
                let decrypted = {
                    let Some(sess) = self.sessions_by_peer.get_mut(&peer_pubkey) else {
                        return;
                    };
                    match sess.decrypt_data(buf) {
                        Ok(pt) => {
                            // NAT 地址变化自适应：验签解密成功后刷新 remote_addr，并自动提升尚未收到 PROBE_ACK 的会话
                            sess.remote_addr = Some(src);
                            if !via_aux && sess.aux_socket.is_some() {
                                sess.clear_aux_socket();
                            }
                            if !sess.connected {
                                sess.cancel_punch();
                                sess.notify_connected();
                                became_connected = true;
                            } else {
                                sess.last_activity = Instant::now();
                                sess.last_seen_unix = now_unix_secs();
                            }
                            pt
                        }
                        Err(_) => return,
                    }
                };
                if became_connected {
                    self.publish_status();
                    self.kick_outgoing_offers(&peer_pubkey).await;
                }
                self.on_app_frame(&peer_pubkey, &decrypted).await;
            }
            PKT_KEEPALIVE | PKT_CLOSE => {
                // 拒绝未认证明文 KEEPALIVE/CLOSE 包（保活与关闭改由 AEAD 加密控制帧承载，防止会话劫持与伪造断连）
            }
            _ => {}
        }
    }

    async fn send_encrypted_frame(&mut self, peer_pubkey: &str, payload: &[u8]) -> Result<(), P2pError> {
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
            (pkt, addr, sess.aux_socket.clone())
        };
        self.send_raw_to(&pkt, addr, aux_socket.as_ref()).await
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

        let file = match File::open(&file_path) {
            Ok(f) => f,
            Err(e) => {
                let _ = reply.send(Err(P2pError::Io(format!("打开待传文件失败: {e}"))));
                return;
            }
        };
        let chunk_size = file_chunk_size(&tid);
        let now = Instant::now();
        self.outgoing_transfers.insert(
            tid.clone(),
            OutgoingTransfer {
                offer: offer.clone(),
                peer_pubkey: peer_pubkey.clone(),
                file,
                read_buf: vec![0u8; P2P_READ_CACHE_BYTES],
                read_buf_start: 0,
                read_buf_len: 0,
                chunk_size,
                accepted: false,
                acked_offset: 0,
                frontier_offset: 0,
                inflight: BTreeMap::new(),
                retransmit_queue: VecDeque::new(),
                retransmit_set: HashSet::new(),
                cwnd: P2P_INITIAL_CWND,
                ssthresh: P2P_WINDOW_CHUNKS,
                cwnd_ack_acc: 0,
                last_congestion_reduce: now,
                srtt_ms: 40.0,
                rttvar_ms: 20.0,
                has_rtt: false,
                last_progress_bytes: 0,
                last_progress_at: now,
                started_at: now,
                connect_timeout: timeout,
                last_tx: now,
                last_rx: now,
                done_retries: 0,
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
                if let Some((tid, next_offset, sack_ranges)) = decode_ack_frame_with_sack(payload) {
                    self.on_file_ack(peer_pubkey, &tid, next_offset, &sack_ranges)
                        .await;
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
                let now = Instant::now();
                if let Some(t) = self.outgoing_transfers.get_mut(&transfer_id) {
                    if t.peer_pubkey == peer_pubkey && !t.accepted {
                        let start = resume_offset.min(t.offer.descriptor.size);
                        t.accepted = true;
                        t.acked_offset = start;
                        t.frontier_offset = start;
                        t.inflight.clear();
                        t.retransmit_queue.clear();
                        t.retransmit_set.clear();
                        t.done_retries = 0;
                        t.done_sent = false;
                        t.last_rx = now;
                        t.last_tx = now;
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
        let now = Instant::now();
        self.incoming_transfers.insert(
            tid.clone(),
            IncomingTransfer {
                peer_pubkey: peer_pubkey.to_string(),
                offer: offer.clone(),
                part_path,
                writer: BufWriter::with_capacity(P2P_WRITE_BUF_BYTES, file),
                hasher: (resume_offset == 0).then(Sha256::new),
                received_offset: resume_offset,
                ooo_chunks: BTreeMap::new(),
                ooo_bytes: 0,
                chunks_since_ack: 0,
                ack_dirty: false,
                last_ack_sent: now,
                last_progress_bytes: resume_offset,
                last_progress_at: now,
                last_activity: now,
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
        let mut ack_payload: Option<Vec<u8>> = None;
        let mut progress_ev = None;
        let now = Instant::now();
        if let Some(inc) = self.incoming_transfers.get_mut(transfer_id) {
            if inc.peer_pubkey != peer_pubkey {
                return;
            }
            inc.last_activity = now;
            let (wrote_any, has_gap) = inc.insert_and_drain(offset, data);
            inc.chunks_since_ack = inc.chunks_since_ack.saturating_add(1);
            inc.ack_dirty = true;

            let total = inc.offer.descriptor.size;
            if wrote_any
                && (inc.received_offset - inc.last_progress_bytes >= P2P_PROGRESS_STEP_BYTES
                    || now.duration_since(inc.last_progress_at)
                        >= Duration::from_millis(P2P_PROGRESS_INTERVAL_MS)
                    || inc.received_offset >= total)
            {
                inc.last_progress_bytes = inc.received_offset;
                inc.last_progress_at = now;
                progress_ev = Some(P2pTransferProgress {
                    transfer_id: transfer_id.to_string(),
                    conversation_id: inc.offer.conversation_id.clone(),
                    sha256: inc.offer.descriptor.sha256.clone(),
                    file_name: inc.offer.descriptor.file_name.clone(),
                    total_bytes: total,
                    transferred_bytes: inc.received_offset,
                    outgoing: false,
                    status: "in_progress".to_string(),
                    error: None,
                });
            }

            // 合并延迟 SACK：正常顺序每 16 块或 12ms 回一次（降 16× ACK 包），出现乱序空洞或完成时立即回 SACK
            let should_ack_now = has_gap
                || inc.received_offset >= total
                || inc.chunks_since_ack >= P2P_ACK_COALESCE_CHUNKS
                || now.duration_since(inc.last_ack_sent)
                    >= Duration::from_millis(P2P_ACK_COALESCE_MS);
            if should_ack_now {
                let sack = inc.build_sack_ranges();
                ack_payload = Some(encode_ack_frame_with_sack(
                    transfer_id,
                    inc.received_offset,
                    &sack,
                ));
                inc.chunks_since_ack = 0;
                inc.ack_dirty = false;
                inc.last_ack_sent = now;
            }
        }
        if let Some(ev) = progress_ev {
            (self.on_progress)(ev);
        }
        if let Some(ack) = ack_payload {
            let _ = self.send_encrypted_frame(peer_pubkey, &ack).await;
        }
    }

    async fn on_file_done(&mut self, peer_pubkey: &str, transfer_id: &str, expected_sha: &str) {
        // 最终确认可能丢包。只向原发送者重发确认，不重复入库或通知。
        if !self.incoming_transfers.contains_key(transfer_id)
            && self.verified_transfers.iter().any(|entry| {
                entry.matches(peer_pubkey, transfer_id, expected_sha)
            })
        {
            let _ = self.send_control_frame(peer_pubkey, &ControlFrame::FileVerified {
                transfer_id: transfer_id.to_owned(),
                ok: true,
                error: None,
            }).await;
            return;
        }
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
        let flushed = inc.writer.flush();
        let streamed_hash = if inc.received_offset == inc.offer.descriptor.size {
            inc.hasher.take().map(|h| hex::encode(h.finalize()))
        } else {
            None
        };
        drop(inc.writer);
        self.in_flight_hashes.remove(&inc.offer.descriptor.sha256);

        let verify_res = flushed.and_then(|_| match streamed_hash {
            Some(h) => Ok(h),
            None => compute_file_sha256(&inc.part_path),
        });
        match verify_res {
            Ok(actual) if actual == expected_sha && actual == inc.offer.descriptor.sha256 => {
                let stored_name = safe_media_filename(&actual, &inc.offer.descriptor.file_name);
                let final_path = self.media_dir.join(&stored_name);
                if fs::rename(&inc.part_path, &final_path).is_ok() {
                    if self.verified_transfers.len() >= 128 {
                        self.verified_transfers.pop_front();
                    }
                    self.verified_transfers.push_back(VerifiedTransfer {
                        peer: peer_pubkey.to_owned(),
                        id: transfer_id.to_owned(),
                        sha: actual.clone(),
                        at: Instant::now(),
                    });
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

    async fn on_file_ack(
        &mut self,
        peer_pubkey: &str,
        transfer_id: &str,
        cum_offset: u64,
        sack_ranges: &[(u32, u32)],
    ) {
        let mut progress_ev = None;
        let mut should_pump = false;
        let now = Instant::now();
        if let Some(t) = self.outgoing_transfers.get_mut(transfer_id) {
            if t.peer_pubkey != peer_pubkey {
                return;
            }
            t.last_rx = now;
            let total = t.offer.descriptor.size;
            let clamped_cum = cum_offset.min(total);

            let abs_sacks: Vec<(u64, u64)> = sack_ranges
                .iter()
                .map(|&(rs, rl)| {
                    let s = clamped_cum.saturating_add(rs as u64);
                    (s, s.saturating_add(rl as u64))
                })
                .collect();
            let max_sacked_end = abs_sacks.iter().map(|&(_, e)| e).max().unwrap_or(0);

            // 1. 移除累计确认与 SACK 区间已覆盖的在途块，同时按 Karn 算法更新 RTT
            let mut newly_acked: usize = 0;
            let mut rtt_sample_ms: Option<f64> = None;
            let mut to_remove: Vec<u64> = Vec::new();
            for (&off, chunk) in &t.inflight {
                let end = off.saturating_add(chunk.len as u64);
                let covered_by_cum = end <= clamped_cum;
                let covered_by_sack = !covered_by_cum
                    && abs_sacks.iter().any(|&(s, e)| off >= s && end <= e);
                if covered_by_cum || covered_by_sack {
                    newly_acked += 1;
                    if chunk.retransmits == 0 {
                        rtt_sample_ms = Some(now.duration_since(chunk.sent_at).as_secs_f64() * 1000.0);
                    }
                    to_remove.push(off);
                }
            }
            for off in to_remove {
                t.inflight.remove(&off);
                t.retransmit_set.remove(&off);
            }
            if let Some(sample) = rtt_sample_ms {
                t.record_rtt_sample(sample);
            }

            if clamped_cum > t.acked_offset {
                t.acked_offset = clamped_cum;
                if t.frontier_offset < t.acked_offset {
                    t.frontier_offset = t.acked_offset;
                }
                should_pump = true;
            }

            // 2. 慢启动 + AIMD 拥塞窗口增长（最高 1024 块 ≈ 1.37MB 在途）
            if newly_acked > 0 {
                should_pump = true;
                if t.cwnd < t.ssthresh {
                    t.cwnd = t.cwnd.saturating_add(newly_acked).min(t.ssthresh);
                } else {
                    t.cwnd_ack_acc = t.cwnd_ack_acc.saturating_add(newly_acked);
                    while t.cwnd_ack_acc >= t.cwnd {
                        t.cwnd_ack_acc -= t.cwnd;
                        t.cwnd = t.cwnd.saturating_add(1).min(P2P_MAX_CWND);
                    }
                }
            }

            // 3. 选择性快速重传：仅重传被后续 SACK 越过 >= 2 次的缺失块，彻底消除 Go-Back-N 风暴
            if max_sacked_end > clamped_cum {
                let mut loss_triggered = false;
                for (&off, chunk) in t.inflight.iter_mut() {
                    if off < max_sacked_end {
                        chunk.dup_sacks = chunk.dup_sacks.saturating_add(1);
                        if chunk.dup_sacks >= 2 && t.retransmit_set.insert(off) {
                            chunk.dup_sacks = 0;
                            t.retransmit_queue.push_back((off, chunk.len));
                            loss_triggered = true;
                            should_pump = true;
                        }
                    }
                }
                if loss_triggered {
                    t.on_loss_event(now);
                }
            } else if sack_ranges.is_empty()
                && clamped_cum == t.acked_offset
                && !t.inflight.is_empty()
            {
                // 兼容不带 SACK 的旧版对端：仅在首块收到 3 次重复累计 ACK 时快速重传首块
                if let Some((&first_off, first_chunk)) = t.inflight.iter_mut().next() {
                    first_chunk.dup_sacks = first_chunk.dup_sacks.saturating_add(1);
                    if first_chunk.dup_sacks >= 3 && t.retransmit_set.insert(first_off) {
                        first_chunk.dup_sacks = 0;
                        t.retransmit_queue.push_back((first_off, first_chunk.len));
                        t.on_loss_event(now);
                        should_pump = true;
                    }
                }
            }

            // 4. 发送进度节流（每 128KB 或 100ms 上报一次，防止刷爆 512 事件队列）
            if t.acked_offset > t.last_progress_bytes
                && (t.acked_offset - t.last_progress_bytes >= P2P_PROGRESS_STEP_BYTES
                    || now.duration_since(t.last_progress_at)
                        >= Duration::from_millis(P2P_PROGRESS_INTERVAL_MS)
                    || t.acked_offset >= total)
            {
                t.last_progress_bytes = t.acked_offset;
                t.last_progress_at = now;
                progress_ev = Some(P2pTransferProgress {
                    transfer_id: t.offer.transfer_id.clone(),
                    conversation_id: t.offer.conversation_id.clone(),
                    sha256: t.offer.descriptor.sha256.clone(),
                    file_name: t.offer.descriptor.file_name.clone(),
                    total_bytes: total,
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
        if should_pump {
            self.pump_outgoing_window(transfer_id).await;
        }
    }

    async fn pump_outgoing_window(&mut self, transfer_id: &str) {
        let now = Instant::now();
        let mut frames_to_send: Vec<Vec<u8>> = Vec::new();
        let mut send_done: Option<(String, String)> = None;
        let peer_pubkey: String;

        {
            let Some(t) = self.outgoing_transfers.get_mut(transfer_id) else {
                return;
            };
            if !t.accepted {
                return;
            }
            peer_pubkey = t.peer_pubkey.clone();
            let total = t.offer.descriptor.size;
            if t.acked_offset >= total {
                if !t.done_sent {
                    t.done_sent = true;
                    t.last_tx = now;
                    send_done = Some((peer_pubkey.clone(), t.offer.descriptor.sha256.clone()));
                }
            } else {
                // 1. 优先发送选择性重传队列中的缺失块
                while frames_to_send.len() < P2P_MAX_BURST_PER_PUMP {
                    let Some((off, len)) = t.retransmit_queue.pop_front() else {
                        break;
                    };
                    t.retransmit_set.remove(&off);
                    if off.saturating_add(len as u64) <= t.acked_offset
                        || !t.inflight.contains_key(&off)
                    {
                        continue;
                    }
                    let Some(bytes) = t.read_chunk(off, len) else {
                        continue;
                    };
                    let frame = encode_chunk_frame(transfer_id, off, bytes);
                    frames_to_send.push(frame);
                    if let Some(entry) = t.inflight.get_mut(&off) {
                        entry.sent_at = now;
                        entry.retransmits = entry.retransmits.saturating_add(1);
                    }
                }

                // 2. 按动态 cwnd 填充新块（单轮最多 64 块平滑节流，防止打爆内核 UDP 发送队列）
                let chunk_sz = t.chunk_size;
                while frames_to_send.len() < P2P_MAX_BURST_PER_PUMP
                    && t.inflight.len() < t.cwnd
                    && t.frontier_offset < total
                {
                    let off = t.frontier_offset;
                    let len = ((total - off) as usize).min(chunk_sz);
                    let Some(bytes) = t.read_chunk(off, len) else {
                        break;
                    };
                    let actual_len = bytes.len();
                    if actual_len == 0 {
                        break;
                    }
                    let frame = encode_chunk_frame(transfer_id, off, bytes);
                    frames_to_send.push(frame);
                    t.inflight.insert(
                        off,
                        InflightChunk {
                            len: actual_len,
                            sent_at: now,
                            dup_sacks: 0,
                            retransmits: 0,
                        },
                    );
                    t.frontier_offset = off.saturating_add(actual_len as u64);
                }

                if !frames_to_send.is_empty() {
                    t.last_tx = now;
                }
            }
        }

        if let Some((peer, sha)) = send_done {
            let _ = self
                .send_control_frame(
                    &peer,
                    &ControlFrame::FileDone {
                        transfer_id: transfer_id.to_string(),
                        sha256: sha,
                    },
                )
                .await;
            return;
        }
        if frames_to_send.is_empty() {
            return;
        }

        // 单次加锁批量加密本轮全部待发帧，减少重复会话查表开销
        let encrypted_batch = {
            let Some(sess) = self.sessions_by_peer.get_mut(&peer_pubkey) else {
                return;
            };
            if !sess.connected {
                return;
            }
            let Some(addr) = sess.remote_addr else {
                return;
            };
            let aux = sess.aux_socket.clone();
            let mut pkts = Vec::with_capacity(frames_to_send.len());
            for frame in &frames_to_send {
                match sess.encrypt_data(frame) {
                    Ok(pkt) => pkts.push(pkt),
                    Err(_) => break,
                }
            }
            (pkts, addr, aux)
        };

        let (pkts, addr, aux) = encrypted_batch;
        for pkt in pkts {
            if self.send_raw_to(&pkt, addr, aux.as_ref()).await.is_err() {
                break;
            }
        }
    }

    /// 活跃文件传输期间每 10ms 触发一次：冲刷合并延迟 SACK、执行 RTT 自适应选择性 RTO 重传与平滑窗口续发。
    async fn on_transfer_tick(&mut self) {
        let now = Instant::now();

        // 1. 冲刷延迟合并 SACK（保证尾部/小文件最多 12ms 内拿到确认）
        let mut acks_to_send: Vec<(String, Vec<u8>)> = Vec::new();
        for (tid, inc) in self.incoming_transfers.iter_mut() {
            if inc.ack_dirty
                && now.duration_since(inc.last_ack_sent)
                    >= Duration::from_millis(P2P_ACK_COALESCE_MS)
            {
                let sack = inc.build_sack_ranges();
                acks_to_send.push((
                    inc.peer_pubkey.clone(),
                    encode_ack_frame_with_sack(tid, inc.received_offset, &sack),
                ));
                inc.ack_dirty = false;
                inc.chunks_since_ack = 0;
                inc.last_ack_sent = now;
            }
        }
        for (peer, ack) in acks_to_send {
            let _ = self.send_encrypted_frame(&peer, &ack).await;
        }

        // 2. 出站选择性 RTO 检测 + 平滑窗口续发 + FileDone 重试
        let mut pump_ids: Vec<String> = Vec::new();
        let mut resend_done: Vec<(String, String, String)> = Vec::new();
        let mut failed_ids: Vec<String> = Vec::new();
        for (tid, t) in self.outgoing_transfers.iter_mut() {
            if !t.accepted {
                continue;
            }
            let total = t.offer.descriptor.size;
            let rto = t.rto();
            if now.duration_since(t.last_rx) >= Duration::from_secs(12) {
                failed_ids.push(tid.clone());
                continue;
            }
            if t.acked_offset >= total {
                if t.done_sent && now.duration_since(t.last_tx) >= rto.max(Duration::from_millis(200))
                {
                    t.done_retries = t.done_retries.saturating_add(1);
                    if t.done_retries > 12 {
                        failed_ids.push(tid.clone());
                    } else {
                        t.last_tx = now;
                        resend_done.push((
                            t.peer_pubkey.clone(),
                            tid.clone(),
                            t.offer.descriptor.sha256.clone(),
                        ));
                    }
                }
                continue;
            }

            // 仅将已超过自适应 RTO 的在途块加入选择性重传队列
            let mut timed_out_any = false;
            for (&off, chunk) in &t.inflight {
                if now.duration_since(chunk.sent_at) >= rto && t.retransmit_set.insert(off) {
                    t.retransmit_queue.push_back((off, chunk.len));
                    timed_out_any = true;
                }
            }
            if timed_out_any {
                t.on_loss_event(now);
            }
            if !t.retransmit_queue.is_empty()
                || (t.frontier_offset < total && t.inflight.len() < t.cwnd)
            {
                pump_ids.push(tid.clone());
            }
        }

        for (peer, tid, sha) in resend_done {
            let _ = self
                .send_control_frame(
                    &peer,
                    &ControlFrame::FileDone {
                        transfer_id: tid,
                        sha256: sha,
                    },
                )
                .await;
        }
        for tid in pump_ids {
            self.pump_outgoing_window(&tid).await;
        }
        let timeout_ms = self.config.timeout_ms.clamp(3000, 10_000);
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

    async fn on_tick(&mut self) {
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

        // 3. 未接受的 FileOffer 重试与建连超时检测（已接受传输由 10ms fast_tick 处理选择性 RTO 与续发）
        let mut resend_offers: Vec<(String, P2pFileOffer)> = Vec::new();
        let mut failed_ids: Vec<String> = Vec::new();
        for (tid, t) in self.outgoing_transfers.iter_mut() {
            if !t.accepted {
                if now.duration_since(t.started_at) >= t.connect_timeout {
                    failed_ids.push(tid.clone());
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
                nat_type: None,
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

    #[test]
    fn stun_binding_ipv6_xor_mapped_decode() {
        let tx = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB, 0xCC];
        let target_ip: Ipv6Addr = "2001:db8::1234:5678".parse().unwrap();
        let target_port: u16 = 44321;

        let mut mask = [0u8; 16];
        mask[..4].copy_from_slice(&STUN_MAGIC_COOKIE);
        mask[4..16].copy_from_slice(&tx);
        let mut xaddr = [0u8; 16];
        let raw_ip = target_ip.octets();
        for i in 0..16 {
            xaddr[i] = raw_ip[i] ^ mask[i];
        }
        let xport = target_port ^ 0x2112;

        let mut resp = Vec::new();
        resp.extend_from_slice(&[0x01, 0x01, 0x00, 0x18]); // Success, len = 24
        resp.extend_from_slice(&STUN_MAGIC_COOKIE);
        resp.extend_from_slice(&tx);
        resp.extend_from_slice(&[0x00, 0x20, 0x00, 0x14]); // XOR-MAPPED-ADDRESS, len = 20
        resp.extend_from_slice(&[0x00, 0x02]); // IPv6 family
        resp.extend_from_slice(&xport.to_be_bytes());
        resp.extend_from_slice(&xaddr);

        let parsed = parse_stun_binding_response(&resp, &tx).unwrap();
        assert_eq!(parsed, SocketAddr::new(IpAddr::V6(target_ip), target_port));

        // 同时验证 MAPPED-ADDRESS (0x0001) IPv6 回退解析
        let mut fallback_resp = Vec::new();
        fallback_resp.extend_from_slice(&[0x01, 0x01, 0x00, 0x18]);
        fallback_resp.extend_from_slice(&STUN_MAGIC_COOKIE);
        fallback_resp.extend_from_slice(&tx);
        fallback_resp.extend_from_slice(&[0x00, 0x01, 0x00, 0x14]); // MAPPED-ADDRESS
        fallback_resp.extend_from_slice(&[0x00, 0x02]); // IPv6
        fallback_resp.extend_from_slice(&target_port.to_be_bytes());
        fallback_resp.extend_from_slice(&raw_ip);

        let parsed_fb = parse_stun_binding_response(&fallback_resp, &tx).unwrap();
        assert_eq!(
            parsed_fb,
            SocketAddr::new(IpAddr::V6(target_ip), target_port)
        );
    }

    #[test]
    fn classify_nat_type_distinguishes_cone_and_symmetric() {
        let srv1: SocketAddr = "1.1.1.1:3478".parse().unwrap();
        let srv2: SocketAddr = "8.8.8.8:19302".parse().unwrap();

        // 单台观测不足以分类
        let mut obs = HashMap::new();
        obs.insert(srv1, "203.0.113.10:40000".parse().unwrap());
        assert_eq!(classify_nat_type(&obs), NatType::Unknown);
        assert_eq!(NatType::Unknown.as_status_str(), "unknown");
        assert_eq!(NatType::Open.as_status_str(), "open_ipv6");

        // 两台 STUN 映射同 IP 同端口 → Cone
        obs.insert(srv2, "203.0.113.10:40000".parse().unwrap());
        assert_eq!(classify_nat_type(&obs), NatType::Cone);
        assert_eq!(NatType::Cone.as_status_str(), "cone");

        // 同 IP 端口小步长递增 → EasySymmetric
        obs.insert(srv2, "203.0.113.10:40004".parse().unwrap());
        assert_eq!(
            classify_nat_type(&obs),
            NatType::EasySymmetric { stride: 4 }
        );
        assert_eq!(
            NatType::EasySymmetric { stride: 4 }.as_status_str(),
            "easy_symmetric"
        );

        // 同 IP 端口大跳变 → HardSymmetric
        obs.insert(srv2, "203.0.113.10:45000".parse().unwrap());
        assert_eq!(classify_nat_type(&obs), NatType::HardSymmetric);
        assert_eq!(NatType::HardSymmetric.as_status_str(), "hard_symmetric");
    }

    #[test]
    fn virtual_tun_ipv4_filter_excludes_fake_ip_range() {
        assert!(is_virtual_tun_ipv4(Ipv4Addr::new(198, 18, 0, 1)));
        assert!(is_virtual_tun_ipv4(Ipv4Addr::new(198, 18, 255, 255)));
        assert!(is_virtual_tun_ipv4(Ipv4Addr::new(198, 19, 12, 34)));
        assert!(!is_virtual_tun_ipv4(Ipv4Addr::new(192, 168, 1, 5)));
        assert!(!is_virtual_tun_ipv4(Ipv4Addr::new(198, 17, 0, 1)));
        assert!(!is_virtual_tun_ipv4(Ipv4Addr::new(198, 20, 0, 1)));
    }

    #[tokio::test]
    async fn pkt_data_auto_promotes_unconnected_session() {
        let alice_keys = EchoKeyPair::generate();
        let bob_keys = EchoKeyPair::generate();
        let dir_b = tmp_dir("autopromote_b");
        let (sig_b_tx, mut sig_b_rx) = mpsc::unbounded_channel::<OutboundSignal>();
        let (inc_b_tx, mut inc_b_rx) = mpsc::unbounded_channel::<P2pIncomingEvent>();

        let cfg = P2pConfig {
            enabled: true,
            stun_servers: vec![],
            timeout_ms: 4000,
        };
        let node_b = P2pNode::spawn(
            &Handle::current(),
            bob_keys.clone(),
            dir_b.clone(),
            cfg,
            false,
            None,
            Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)),
            sig_b_tx,
            inc_b_tx,
            Arc::new(|_| {}),
            Arc::new(|_| {}),
        );

        tokio::time::sleep(Duration::from_millis(80)).await;

        let a_pk = alice_keys.pubkey_hex();
        let sid = random_session_id();
        let alice_eph = EchoKeyPair::generate();

        // 发送空候选 Offer 给 Bob：Bob 派生会话密钥但无法收到 Probe，保持 !connected
        node_b.handle_signal(
            a_pk.clone(),
            P2pSignalEnvelope {
                v: P2P_PROTOCOL_VERSION,
                session_id: hex::encode(sid),
                kind: SignalKind::Offer,
                ephemeral_pubkey_hex: alice_eph.pubkey_hex(),
                candidates: vec![],
                capabilities: default_capabilities(),
                ts: now_unix_secs(),
                error_code: None,
                nat_type: None,
            },
        );

        let answer = tokio::time::timeout(Duration::from_secs(2), sig_b_rx.recv())
            .await
            .unwrap()
            .unwrap()
            .envelope;
        assert_eq!(answer.kind, SignalKind::Answer);
        let bob_addr: SocketAddr = answer.candidates[0].addr.parse().unwrap();
        assert!(!node_b.has_active_session(&a_pk));

        // 跳过 PKT_PROBE / PKT_PROBE_ACK，直接发送合法 AEAD 加密 PKT_DATA
        let mut fake_alice = PeerSession {
            peer_pubkey: bob_keys.pubkey_hex(),
            session_id: sid,
            initiator: true,
            my_eph: alice_eph,
            peer_eph_hex: None,
            peer_nat_type: None,
            candidates: vec![bob_addr],
            remote_addr: Some(bob_addr),
            aux_socket: None,
            aux_cancel: None,
            punch_started: false,
            punch_cancel: None,
            connected: true,
            connect_timeout: Duration::from_secs(3),
            tx_cipher: None,
            rx_cipher: None,
            tx_seq: 0,
            replay: WideReplayWindow::default(),
            last_activity: Instant::now(),
            last_keepalive_sent: None,
            last_seen_unix: now_unix_secs(),
            connect_waiters: vec![],
        };
        fake_alice
            .ensure_keys(&answer.ephemeral_pubkey_hex)
            .unwrap();

        let frame = ControlFrame::ChatText(P2pChatText {
            message_id: "msg:auto-promote".to_string(),
            conversation_id: format!("dm:{a_pk}"),
            group_id: None,
            group_title: None,
            body: "直接 PKT_DATA 自动建连".to_string(),
            created_at: now_unix_secs(),
        });
        let json_bytes = serde_json::to_vec(&frame).unwrap();
        let mut payload = Vec::with_capacity(1 + json_bytes.len());
        payload.push(FRAME_JSON);
        payload.extend_from_slice(&json_bytes);
        let pkt = fake_alice.encrypt_data(&payload).unwrap();

        let raw_sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        raw_sock.send_to(&pkt, bob_addr).await.unwrap();

        match tokio::time::timeout(Duration::from_secs(2), inc_b_rx.recv())
            .await
            .unwrap()
            .unwrap()
        {
            P2pIncomingEvent::TextMessage { peer_pubkey, msg } => {
                assert_eq!(peer_pubkey, a_pk);
                assert_eq!(msg.body, "直接 PKT_DATA 自动建连");
            }
            _ => panic!("expected TextMessage"),
        }
        assert!(node_b.has_active_session(&a_pk));
        assert_eq!(node_b.status().active_peers[0].path_kind, "lan");

        node_b.shutdown();
        let _ = fs::remove_dir_all(&dir_b);
    }

    #[test]
    fn wide_replay_window_supports_2048_packets_and_rejects_replays() {
        let mut w = WideReplayWindow::default();
        assert!(!w.check_and_record(0));
        assert!(w.check_and_record(1));
        assert!(!w.check_and_record(1));
        assert!(w.check_and_record(1500));
        // 大窗口内乱序到达的旧包应被放行，且二次重放被拒
        assert!(w.check_and_record(2));
        assert!(!w.check_and_record(2));
        assert!(w.check_and_record(1499));
        assert!(!w.check_and_record(1499));
        // 推进超过 2048 后边界外旧包被拒
        assert!(w.check_and_record(3000));
        assert!(!w.check_and_record(952)); // 3000 - 952 = 2048 >= 2048
        assert!(w.check_and_record(953)); // 3000 - 953 = 2047 < 2048
    }

    #[test]
    fn sack_ack_frame_roundtrip_and_legacy_compat() {
        // 无 SACK 时生成与旧版完全一致的紧凑帧
        let legacy = encode_ack_frame_with_sack("tx-1", 4096, &[]);
        assert_eq!(legacy.len(), 2 + 4 + 8);
        let (tid, off, ranges) = decode_ack_frame_with_sack(&legacy).unwrap();
        assert_eq!(tid, "tx-1");
        assert_eq!(off, 4096);
        assert!(ranges.is_empty());

        // 带多段 SACK 区间往返无损
        let sack = vec![(1340u32, 2680u32), (8040u32, 1340u32)];
        let encoded = encode_ack_frame_with_sack("tx-2", 10_000, &sack);
        let (tid2, off2, ranges2) = decode_ack_frame_with_sack(&encoded).unwrap();
        assert_eq!(tid2, "tx-2");
        assert_eq!(off2, 10_000);
        assert_eq!(ranges2, sack);
    }

    #[test]
    fn verified_retry_requires_same_peer_transfer_and_hash() {
        let entry = VerifiedTransfer {
            peer: "alice".into(),
            id: "tx".into(),
            sha: "hash".into(),
            at: Instant::now(),
        };
        assert!(entry.matches("alice", "tx", "hash"));
        assert!(!entry.matches("bob", "tx", "hash"));
        assert!(!entry.matches("alice", "other", "hash"));
        assert!(!entry.matches("alice", "tx", "other"));
    }

    #[test]
    fn file_chunks_fit_udp_budget_with_variable_transfer_ids() {
        for len in [1, 37, 255] {
            let id = "x".repeat(len);
            let data = vec![42; file_chunk_size(&id)];
            let frame = encode_chunk_frame(&id, 0, &data);
            assert!(frame.len() + 30 + 16 <= 1200);
            let (decoded, _, bytes) = decode_chunk_frame(&frame).unwrap();
            assert_eq!(decoded, id);
            assert_eq!(bytes, data.as_slice());
        }
    }

    #[test]
    fn sack_caps_ranges_and_preserves_large_offsets() {
        let ranges: Vec<_> = (1..=20u32).map(|i| (i * 8, 4)).collect();
        let frame = encode_ack_frame_with_sack("tx", 1u64 << 33, &ranges);
        let (_, offset, decoded) = decode_ack_frame_with_sack(&frame).unwrap();
        assert_eq!(offset, 1u64 << 33);
        assert_eq!(decoded, ranges[..P2P_MAX_SACK_RANGES]);
        for len in 0..12 {
            assert!(decode_ack_frame_with_sack(&frame[..len]).is_none());
        }
    }

    #[test]
    fn incoming_ooo_reassembly_and_sack_ranges() {
        let dir = tmp_dir("ooo_test");
        let part_path = dir.join("sample.part");
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(true)
            .open(&part_path)
            .unwrap();
        let data = b"AAAABBBBCCCCDDDD";
        let sha = sha256_hex(data);
        let now = Instant::now();
        let mut inc = IncomingTransfer {
            peer_pubkey: "aa".repeat(32),
            offer: P2pFileOffer {
                transfer_id: "tx-ooo".to_string(),
                message_id: "msg:ooo".to_string(),
                conversation_id: "dm:test".to_string(),
                group_id: None,
                group_title: None,
                body: String::new(),
                created_at: now_unix_secs(),
                descriptor: ContentDescriptor {
                    sha256: sha.clone(),
                    mime: "application/octet-stream".to_string(),
                    size: data.len() as u64,
                    file_name: "sample.bin".to_string(),
                },
            },
            part_path: part_path.clone(),
            writer: BufWriter::with_capacity(P2P_WRITE_BUF_BYTES, file),
            hasher: Some(Sha256::new()),
            received_offset: 0,
            ooo_chunks: BTreeMap::new(),
            ooo_bytes: 0,
            chunks_since_ack: 0,
            ack_dirty: false,
            last_ack_sent: now,
            last_progress_bytes: 0,
            last_progress_at: now,
            last_activity: now,
        };

        // 先乱序到达第 2、4、3 块
        assert_eq!(inc.insert_and_drain(4, b"BBBB"), (false, true));
        inc.insert_and_drain(4, b"BBBB");
        assert_eq!(inc.ooo_bytes, 4);
        assert_eq!(inc.insert_and_drain(12, b"DDDD"), (false, true));
        assert_eq!(inc.build_sack_ranges(), vec![(4, 4), (12, 4)]);
        assert_eq!(inc.insert_and_drain(8, b"CCCC"), (false, true));
        // 4..8, 8..12, 12..16 自动合并为单段 SACK (4, 12)
        assert_eq!(inc.build_sack_ranges(), vec![(4, 12)]);

        // 最后补齐第 1 块，一次性衔接全部 16 字节并完成流式 SHA-256
        assert_eq!(inc.insert_and_drain(0, b"AAAA"), (true, false));
        assert_eq!(inc.received_offset, 16);
        assert_eq!(inc.ooo_bytes, 0);
        assert!(inc.ooo_chunks.is_empty());
        inc.writer.flush().unwrap();
        let digest = hex::encode(inc.hasher.take().unwrap().finalize());
        assert_eq!(digest, sha);
        assert_eq!(fs::read(&part_path).unwrap(), data);
        drop(inc);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn multi_window_large_file_transfers_with_streaming_sha256() {
        let alice_keys = EchoKeyPair::generate();
        let bob_keys = EchoKeyPair::generate();
        let dir_a = tmp_dir("big_a");
        let dir_b = tmp_dir("big_b");
        let (sig_a_tx, mut sig_a_rx) = mpsc::unbounded_channel::<OutboundSignal>();
        let (sig_b_tx, mut sig_b_rx) = mpsc::unbounded_channel::<OutboundSignal>();
        let (inc_a_tx, _) = mpsc::unbounded_channel();
        let (inc_b_tx, mut inc_b_rx) = mpsc::unbounded_channel();
        let cfg = P2pConfig {
            enabled: true,
            stun_servers: vec![],
            timeout_ms: 4000,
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
        tokio::time::sleep(Duration::from_millis(60)).await;
        node_a
            .connect_peer(b_pk.clone(), Duration::from_secs(3))
            .await
            .unwrap();

        // 512 KB 跨多轮 256KB 读缓存与动态拥塞窗口验证
        let payload: Vec<u8> = (0..(512 * 1024)).map(|i| ((i * 31) % 251) as u8).collect();
        let sha = sha256_hex(&payload);
        let src_file = dir_a.join("photo_512k.bin");
        fs::write(&src_file, &payload).unwrap();
        let offer = P2pFileOffer {
            transfer_id: "tx-big-512k".to_string(),
            message_id: "msg:big-512k".to_string(),
            conversation_id: format!("dm:{b_pk}"),
            group_id: None,
            group_title: None,
            body: String::new(),
            created_at: now_unix_secs(),
            descriptor: ContentDescriptor {
                sha256: sha.clone(),
                mime: "application/octet-stream".to_string(),
                size: payload.len() as u64,
                file_name: "photo_512k.bin".to_string(),
            },
        };
        node_a
            .send_file(b_pk, offer, src_file, Duration::from_secs(5))
            .await
            .expect("512KB multi-window P2P transfer should succeed");

        match tokio::time::timeout(Duration::from_secs(3), inc_b_rx.recv())
            .await
            .unwrap()
            .unwrap()
        {
            P2pIncomingEvent::FileReceived { final_path, .. } => {
                assert_eq!(fs::read(&final_path).unwrap(), payload);
            }
            _ => panic!("expected FileReceived"),
        }

        node_a.shutdown();
        node_b.shutdown();
        t1.abort();
        t2.abort();
        let _ = fs::remove_dir_all(&dir_a);
        let _ = fs::remove_dir_all(&dir_b);
    }
}
