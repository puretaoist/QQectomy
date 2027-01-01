//! P2P 协议常量、消息/信令类型定义、帧编解码与滑动窗口防重放器。

use crate::models::ContentDescriptor;
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use thiserror::Error;

pub const P2P_PROTOCOL_VERSION: u8 = 1;
pub const P2P_MAGIC: [u8; 4] = *b"QQP2";
/// 给移动网络和隧道预留封装空间，限制加密后 UDP 载荷为 1200 字节。
pub const P2P_CHUNK_SIZE: usize = 1200 - 30 - 16 - 10;

/// 默认慢启动阈值 / 标称窗口块数（动态 cwnd 可扩至 1024 块）。
pub const P2P_WINDOW_CHUNKS: usize = 512;
pub(super) const P2P_INITIAL_CWND: usize = 48;
pub(super) const P2P_MIN_CWND: usize = 4;
pub(super) const P2P_MAX_CWND: usize = 1024;
pub(super) const P2P_MAX_BURST_PER_PUMP: usize = 32;
pub(super) const P2P_READ_CACHE_BYTES: usize = 256 * 1024;
pub(super) const P2P_WRITE_BUF_BYTES: usize = 256 * 1024;
pub(super) const P2P_MAX_OOO_BYTES: usize = 2 * 1024 * 1024;
pub(super) const P2P_ACK_COALESCE_CHUNKS: u16 = 16;
pub(super) const P2P_ACK_COALESCE_MS: u64 = 12;
pub(super) const P2P_MAX_SACK_RANGES: usize = 16;
pub(super) const P2P_PROGRESS_STEP_BYTES: u64 = 128 * 1024;
pub(super) const P2P_PROGRESS_INTERVAL_MS: u64 = 100;
pub(super) const P2P_FAST_TICK_MS: u64 = 5;
pub(super) const P2P_TRANSFER_STALL_SECS: u64 = 10;
pub(super) const P2P_MAX_CHUNK_RETRANSMITS: u8 = 12;

/// 适配国内运营商 CGNAT 15~20s UDP 映射超时：每 10s 保活、24s 无响应快速收敛，告别 60s 假连接黑洞。
pub const P2P_KEEPALIVE_SECS: u64 = 10;
pub const P2P_STUN_KEEPALIVE_SECS: u64 = 12;
pub const P2P_IDLE_SECS: u64 = 24;
pub const P2P_SIGNAL_PREFIX: &str = "\x1eQQECTOMY_P2P_V1:";
pub const NOSTR_SMALL_MEDIA_PREFIX: &str = "\x1eQQECTOMY_MEDIA_V1:";
pub const NOSTR_SMALL_MEDIA_CHUNK_PREFIX: &str = "\x1eQQECTOMY_MEDIA_CHUNK_V1:";
pub const NOSTR_MEDIA_REF_PREFIX: &str = "\x1eQQECTOMY_MEDIA_REF_V1:";
pub const NOSTR_FILE_MANIFEST_PREFIX: &str = "\x1eQQECTOMY_MANIFEST_V1:";
/// Nostr NIP-44 内嵌小内容原始体积硬上限（128 KiB，推荐 ≤ 96 KiB；超过 3 KiB 自动动态分片，单事件稳控在 16 KiB 以内）。
pub const SMALL_MEDIA_NOSTR_LIMIT_BYTES: u64 = 128 * 1024;
/// Nostr 小内容单分片原始字节上限（3KB 原始 -> 双层 NIP-44 后 ~11KB，兼容含 16KB 限制的全部公共中继）。
pub const NOSTR_SMALL_MEDIA_CHUNK_BYTES: usize = 3072;

pub(super) const PKT_PROBE: u8 = 0x01;
pub(super) const PKT_PROBE_ACK: u8 = 0x02;
pub(super) const PKT_DATA: u8 = 0x03;
pub(super) const PKT_KEEPALIVE: u8 = 0x04;
pub(super) const PKT_CLOSE: u8 = 0x05;

pub(super) const FRAME_JSON: u8 = 0x01;
pub(super) const FRAME_FILE_CHUNK: u8 = 0x12;
pub(super) const FRAME_FILE_ACK: u8 = 0x13;

pub(super) fn file_chunk_size(transfer_id: &str) -> usize {
    P2P_CHUNK_SIZE - transfer_id.len().min(255)
}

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

/// 经 Nostr 发送的加密小内容（头像/贴纸/缩略图等 <= 3KB 单事件直发）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NostrInlineMedia {
    pub v: u8,
    pub message_id: String,
    pub body: String,
    pub descriptor: ContentDescriptor,
    pub data_b64: String,
}

/// 经 Nostr 分片发送的加密小内容（3KB～28KB 自动分片，避免双层 NIP-44 后超过中继 16KB/64KB 内容限制）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NostrInlineMediaChunk {
    pub v: u8,
    pub message_id: String,
    #[serde(default)]
    pub body: String,
    pub descriptor: ContentDescriptor,
    pub idx: u16,
    pub total: u16,
    pub data_b64: String,
}

/// 经 Nostr 发送的统一媒体 SHA-256 乐观引用（命中接收方本地 CAS 缓存则秒出图，未命中则回发 MediaFetch 补发）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NostrMediaRef {
    pub v: u8,
    pub message_id: String,
    #[serde(default)]
    pub body: String,
    pub descriptor: ContentDescriptor,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to_sender: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to_snippet: Option<String>,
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
pub(super) enum ControlFrame {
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

/// P2P 收到的应用层事件（回调给 `EchoEngine` 入库与通知前端，绑定接收账号公钥防切号串库）。
#[derive(Debug, Clone)]
pub enum P2pIncomingEvent {
    TextMessage {
        account_pubkey: String,
        peer_pubkey: String,
        msg: P2pChatText,
    },
    FileReceived {
        account_pubkey: String,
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
pub(super) struct ProbePayload {
    pub(super) sender_pubkey: String,
    pub(super) sender_eph_pubkey: String,
    pub(super) role: u8,
    pub(super) sig_hex: String,
}

/// 通用位图滑动窗口防重放器（支持 `WORDS * 64` 包宽窗口）。
#[derive(Debug)]
pub(super) struct BitReplayWindow<const WORDS: usize> {
    initialized: bool,
    max_seq: u64,
    words: [u64; WORDS],
}

impl<const WORDS: usize> Default for BitReplayWindow<WORDS> {
    fn default() -> Self {
        Self {
            initialized: false,
            max_seq: 0,
            words: [0u64; WORDS],
        }
    }
}

impl<const WORDS: usize> BitReplayWindow<WORDS> {
    const WINDOW_BITS: u64 = (WORDS as u64) * 64;

    pub(super) fn check_and_record(&mut self, seq: u64) -> bool {
        if seq == 0 {
            return false;
        }
        if !self.initialized {
            self.initialized = true;
            self.max_seq = seq;
            self.words = [0u64; WORDS];
            self.words[0] = 1;
            return true;
        }
        if seq > self.max_seq {
            let shift = seq - self.max_seq;
            if shift >= Self::WINDOW_BITS {
                self.words = [0u64; WORDS];
            } else {
                let word_shift = (shift / 64) as usize;
                let bit_shift = (shift % 64) as u32;
                let mut next = [0u64; WORDS];
                for i in (word_shift..WORDS).rev() {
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

/// 64 包滑动窗口防重放器（拒绝重复包和落后超过 64 的旧包）。
#[derive(Debug, Default)]
pub struct ReplayWindow(BitReplayWindow<1>);

impl ReplayWindow {
    pub fn check_and_record(&mut self, seq: u64) -> bool {
        self.0.check_and_record(seq)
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
        "tgs" => "application/x-tgsticker",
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

pub(super) fn encode_packet(pkt_type: u8, session_id: &[u8; 16], body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(22 + body.len());
    out.extend_from_slice(&P2P_MAGIC);
    out.push(P2P_PROTOCOL_VERSION);
    out.push(pkt_type);
    out.extend_from_slice(session_id);
    out.extend_from_slice(body);
    out
}

pub(super) fn encode_chunk_frame(transfer_id: &str, offset: u64, data: &[u8]) -> Vec<u8> {
    let tid = transfer_id.as_bytes();
    let mut out = Vec::with_capacity(1 + 1 + tid.len() + 8 + data.len());
    out.push(FRAME_FILE_CHUNK);
    out.push(tid.len().min(255) as u8);
    out.extend_from_slice(&tid[..tid.len().min(255)]);
    out.extend_from_slice(&offset.to_be_bytes());
    out.extend_from_slice(data);
    out
}

pub(super) fn decode_chunk_frame(buf: &[u8]) -> Option<(String, u64, &[u8])> {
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
pub(super) fn encode_ack_frame_with_sack(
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

pub(super) fn decode_ack_frame_with_sack(buf: &[u8]) -> Option<(String, u64, Vec<(u32, u32)>)> {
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

pub(super) fn default_capabilities() -> Vec<String> {
    vec![
        "text".to_string(),
        "file_chunk_v1".to_string(),
        "resume".to_string(),
        "nat_v2".to_string(),
        "sack_v2".to_string(),
    ]
}

pub(super) fn parse_session_id_hex(hex_str: &str) -> Option<[u8; 16]> {
    let raw = hex::decode(hex_str).ok()?;
    if raw.len() != 16 {
        return None;
    }
    let mut out = [0u8; 16];
    out.copy_from_slice(&raw);
    Some(out)
}

pub(super) fn random_session_id() -> [u8; 16] {
    let mut id = [0u8; 16];
    OsRng.fill_bytes(&mut id);
    id
}
