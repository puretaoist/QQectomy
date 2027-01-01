//! P2P 高吞吐文件传输引擎：SACK 乱序重组、AIMD 动态拥塞控制、RTT/RTO 指数退避重传、
//! 断点续传、流式 SHA-256 原子落盘与双向取消收敛。

use super::*;
use crate::crypto::compute_file_sha256;
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};

pub(super) struct VerifiedTransfer {
    pub(super) peer: String,
    pub(super) id: String,
    pub(super) sha: String,
    pub(super) at: Instant,
}

impl VerifiedTransfer {
    pub(super) fn matches(&self, peer: &str, id: &str, sha: &str) -> bool {
        self.peer == peer
            && self.id == id
            && self.sha == sha
            && self.at.elapsed() < Duration::from_secs(30)
    }
}

pub(super) struct InflightChunk {
    pub(super) len: usize,
    pub(super) sent_at: Instant,
    pub(super) dup_sacks: u8,
    pub(super) retransmits: u8,
}

pub(super) struct OutgoingTransfer {
    pub(super) offer: P2pFileOffer,
    pub(super) peer_pubkey: String,
    pub(super) file: File,
    pub(super) read_buf: Vec<u8>,
    pub(super) read_buf_start: u64,
    pub(super) read_buf_len: usize,
    pub(super) retransmit_buf: Vec<u8>,
    pub(super) chunk_size: usize,
    pub(super) accepted: bool,
    pub(super) acked_offset: u64,
    pub(super) frontier_offset: u64,
    pub(super) inflight: BTreeMap<u64, InflightChunk>,
    pub(super) retransmit_queue: VecDeque<(u64, usize)>,
    pub(super) retransmit_set: HashSet<u64>,
    pub(super) cwnd: usize,
    pub(super) ssthresh: usize,
    pub(super) cwnd_ack_acc: usize,
    pub(super) last_congestion_reduce: Instant,
    pub(super) srtt_ms: f64,
    pub(super) rttvar_ms: f64,
    pub(super) has_rtt: bool,
    pub(super) min_rtt_ms: f64,
    pub(super) min_rtt_window_ms: f64,
    pub(super) min_rtt_window_start: Instant,
    pub(super) last_progress_bytes: u64,
    pub(super) last_progress_at: Instant,
    pub(super) last_effective_progress_at: Instant,
    pub(super) started_at: Instant,
    pub(super) connect_timeout: Duration,
    pub(super) last_tx: Instant,
    pub(super) last_rx: Instant,
    pub(super) done_retries: u8,
    pub(super) done_sent: bool,
    done_tx: oneshot::Sender<Result<(), P2pError>>,
}

impl OutgoingTransfer {
    pub(super) fn read_chunk(&mut self, offset: u64, len: usize) -> Option<&[u8]> {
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

    /// 重传专用读接口：命中顺序缓存时零拷贝复用，未命中时仅读取单片到独立缓冲，绝不颠簸 256 KiB 顺序读缓存。
    pub(super) fn read_chunk_retransmit(&mut self, offset: u64, len: usize) -> Option<&[u8]> {
        if len == 0 {
            return Some(&[]);
        }
        let cache_end = self.read_buf_start.saturating_add(self.read_buf_len as u64);
        let req_end = offset.saturating_add(len as u64);
        if offset >= self.read_buf_start && req_end <= cache_end {
            let rel = (offset - self.read_buf_start) as usize;
            let avail = (self.read_buf_len - rel).min(len);
            return Some(&self.read_buf[rel..rel + avail]);
        }
        if self.retransmit_buf.len() < len {
            self.retransmit_buf.resize(len, 0);
        }
        self.file.seek(SeekFrom::Start(offset)).ok()?;
        let mut filled = 0usize;
        while filled < len {
            match self.file.read(&mut self.retransmit_buf[filled..len]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        if filled == 0 {
            return None;
        }
        Some(&self.retransmit_buf[..filled])
    }

    pub(super) fn record_rtt_sample(&mut self, now: Instant, sample_ms: f64) {
        let clamped = sample_ms.clamp(1.0, 2000.0);
        if !self.has_rtt {
            self.srtt_ms = clamped;
            self.rttvar_ms = clamped * 0.5;
            self.min_rtt_ms = clamped;
            self.min_rtt_window_ms = clamped;
            self.min_rtt_window_start = now;
            self.has_rtt = true;
        } else {
            let err = (self.srtt_ms - clamped).abs();
            self.rttvar_ms = 0.75 * self.rttvar_ms + 0.25 * err;
            self.srtt_ms = 0.875 * self.srtt_ms + 0.125 * clamped;
            if clamped < self.min_rtt_ms {
                self.min_rtt_ms = clamped;
            }
            if clamped < self.min_rtt_window_ms {
                self.min_rtt_window_ms = clamped;
            }
            if now.saturating_duration_since(self.min_rtt_window_start)
                >= Duration::from_secs(MIN_RTT_WINDOW_SECS)
            {
                if self.min_rtt_window_ms > self.min_rtt_ms {
                    self.min_rtt_ms += (self.min_rtt_window_ms - self.min_rtt_ms) / 8.0;
                }
                self.min_rtt_window_ms = clamped;
                self.min_rtt_window_start = now;
            }
        }
    }

    pub(super) fn rto(&self) -> Duration {
        if !self.has_rtt {
            // 初始 RTO 300ms，适配国内 4G/5G 与跨网链路，避免首轮突发尚未回 ACK 就触发虚假超时
            Duration::from_millis(300)
        } else {
            let ms = (self.srtt_ms + 4.0 * self.rttvar_ms).clamp(40.0, 1500.0) as u64;
            Duration::from_millis(ms)
        }
    }

    /// 弱网感知拥塞退避（借鉴 EasyTier 排队延迟基线区分无线随机丢包与真实拥塞）：
    /// - 仅在 RTO 超时或 `srtt > min_rtt * 1.8 + 15ms`（路由器排队膨胀）时腰斩 `cwnd`；
    /// - 无线随机丢包（快速重传且延迟贴近基线）仅温和降至 `7/8`，防止 4G/Wi-Fi 1~3% 丢包打崩吞吐。
    pub(super) fn on_loss_event(&mut self, now: Instant, is_rto: bool) {
        let min_gap = Duration::from_millis(self.srtt_ms.max(30.0) as u64);
        if now.duration_since(self.last_congestion_reduce) >= min_gap {
            let queue_bloated = self.has_rtt && self.srtt_ms > self.min_rtt_ms * 1.8 + 15.0;
            let next_cwnd = if !is_rto && !queue_bloated {
                ((self.cwnd * 7) / 8).max(P2P_MIN_CWND)
            } else {
                (self.cwnd / 2).max(P2P_MIN_CWND)
            };
            self.ssthresh = next_cwnd;
            self.cwnd = next_cwnd;
            self.cwnd_ack_acc = 0;
            self.last_congestion_reduce = now;
        }
    }

    #[cfg(test)]
    pub(super) fn new_for_test(file: File, cwnd: usize, now: Instant) -> Self {
        let (done_tx, _done_rx) = oneshot::channel();
        Self {
            offer: P2pFileOffer {
                transfer_id: "t-test".to_string(),
                message_id: "m-test".to_string(),
                conversation_id: "dm:peer".to_string(),
                group_id: None,
                group_title: None,
                body: String::new(),
                created_at: 0,
                descriptor: crate::models::ContentDescriptor {
                    sha256: "0".repeat(64),
                    mime: "application/octet-stream".to_string(),
                    size: 1024,
                    file_name: "test.bin".to_string(),
                },
            },
            peer_pubkey: "peer".to_string(),
            file,
            read_buf: Vec::new(),
            read_buf_start: 0,
            read_buf_len: 0,
            retransmit_buf: Vec::new(),
            chunk_size: P2P_CHUNK_SIZE,
            accepted: true,
            acked_offset: 0,
            frontier_offset: 0,
            inflight: BTreeMap::new(),
            retransmit_queue: VecDeque::new(),
            retransmit_set: HashSet::new(),
            cwnd,
            ssthresh: P2P_MAX_CWND,
            cwnd_ack_acc: 0,
            last_congestion_reduce: now,
            srtt_ms: 40.0,
            rttvar_ms: 20.0,
            has_rtt: false,
            min_rtt_ms: 40.0,
            min_rtt_window_ms: 40.0,
            min_rtt_window_start: now,
            last_progress_bytes: 0,
            last_progress_at: now,
            last_effective_progress_at: now,
            started_at: now,
            connect_timeout: Duration::from_secs(8),
            last_tx: now,
            last_rx: now,
            done_retries: 0,
            done_sent: false,
            done_tx,
        }
    }
}

pub(super) struct IncomingTransfer {
    pub(super) peer_pubkey: String,
    pub(super) offer: P2pFileOffer,
    pub(super) part_path: PathBuf,
    pub(super) writer: BufWriter<File>,
    pub(super) hasher: Option<Sha256>,
    pub(super) received_offset: u64,
    pub(super) ooo_chunks: BTreeMap<u64, Vec<u8>>,
    pub(super) ooo_bytes: usize,
    pub(super) chunks_since_ack: u16,
    pub(super) ack_dirty: bool,
    pub(super) last_ack_sent: Instant,
    pub(super) last_progress_bytes: u64,
    pub(super) last_progress_at: Instant,
    pub(super) last_activity: Instant,
}

impl IncomingTransfer {
    /// 写入顺序块或缓存乱序块，并立即冲刷所有新衔接的连续区间；返回 `Ok((是否推进落盘, 是否存在乱序空洞))`，
    /// 磁盘写入失败时立即返回 `Err` 终止传输，不再吞错继续回 ACK。
    pub(super) fn insert_and_drain(
        &mut self,
        offset: u64,
        data: &[u8],
    ) -> std::io::Result<(bool, bool)> {
        let total = self.offer.descriptor.size;
        if data.is_empty() || offset >= total {
            return Ok((false, !self.ooo_chunks.is_empty()));
        }
        let end = offset.saturating_add(data.len() as u64).min(total);
        if end <= self.received_offset {
            return Ok((false, !self.ooo_chunks.is_empty()));
        }
        let chunk = &data[..(end - offset) as usize];
        if offset <= self.received_offset {
            let skip = (self.received_offset - offset) as usize;
            let tail = &chunk[skip..];
            self.writer.write_all(tail)?;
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
                self.writer.write_all(slice)?;
                if let Some(ref mut h) = self.hasher {
                    h.update(slice);
                }
                self.received_offset += slice.len() as u64;
            }
            Ok((true, !self.ooo_chunks.is_empty()))
        } else {
            if !self.ooo_chunks.contains_key(&offset)
                && self.ooo_bytes.saturating_add(chunk.len()) <= P2P_MAX_OOO_BYTES
            {
                self.ooo_chunks.insert(offset, chunk.to_vec());
                self.ooo_bytes += chunk.len();
            }
            Ok((false, true))
        }
    }

    /// 将乱序缓存合并为最多 16 段相对 `received_offset` 的连续 SACK 区间 `(rel_start, rel_len)`。
    pub(super) fn build_sack_ranges(&self) -> Vec<(u32, u32)> {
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

pub(super) fn verification_result(ok: bool, error: Option<&str>) -> Result<(), P2pError> {
    if ok {
        return Ok(());
    }
    let msg = error.unwrap_or("对端校验失败");
    if msg.contains("写入") || msg.contains("落盘") {
        Err(P2pError::Io(msg.to_owned()))
    } else {
        Err(P2pError::HashMismatch(msg.to_owned()))
    }
}

impl P2pActor {
    pub(super) fn emit_progress(
        &self,
        offer: &P2pFileOffer,
        peer_pubkey: &str,
        transferred_bytes: u64,
        outgoing: bool,
        status: &str,
        error: Option<String>,
    ) {
        // 接收方私聊会话 ID 必须按接收方视角重建为 dm:{sender_pubkey}，避免沿用发送方会话 ID 导致进度条不可见
        let conversation_id = if outgoing {
            offer.conversation_id.clone()
        } else if let Some(ref gid) = offer.group_id {
            format!("grp:{gid}")
        } else {
            format!("dm:{peer_pubkey}")
        };
        (self.on_progress)(P2pTransferProgress {
            transfer_id: offer.transfer_id.clone(),
            conversation_id,
            sha256: offer.descriptor.sha256.clone(),
            file_name: offer.descriptor.file_name.clone(),
            total_bytes: offer.descriptor.size,
            transferred_bytes,
            outgoing,
            status: status.to_string(),
            error,
        });
    }

    pub(super) async fn send_file_verified(
        &mut self,
        peer_pubkey: &str,
        transfer_id: &str,
        ok: bool,
        error: Option<String>,
    ) {
        let _ = self
            .send_control_frame(
                peer_pubkey,
                &ControlFrame::FileVerified {
                    transfer_id: transfer_id.to_string(),
                    ok,
                    error,
                },
            )
            .await;
    }

    fn finish_outgoing(
        &self,
        out: OutgoingTransfer,
        result: Result<(), P2pError>,
        error: Option<String>,
    ) {
        let (bytes, status) = match &result {
            Ok(()) => (out.offer.descriptor.size, "completed"),
            Err(P2pError::Cancelled) => (out.acked_offset, "cancelled"),
            Err(_) => (out.acked_offset, "failed"),
        };
        self.emit_progress(&out.offer, &out.peer_pubkey, bytes, true, status, error);
        let _ = out.done_tx.send(result);
    }

    pub(super) fn fail_outgoing_transfers(
        &mut self,
        failed: Vec<(String, String)>,
        timeout_ms: u64,
    ) {
        for (tid, reason) in failed {
            if let Some(out) = self.outgoing_transfers.remove(&tid) {
                let timeout_ms = if out.accepted {
                    timeout_ms
                } else {
                    self.expire_silent_peer(&out.peer_pubkey, out.started_at);
                    out.connect_timeout.as_millis() as u64
                };
                self.finish_outgoing(out, Err(P2pError::Timeout(timeout_ms)), Some(reason));
            }
        }
    }

    pub(super) async fn on_send_file(
        &mut self,
        peer_pubkey: String,
        offer: P2pFileOffer,
        file_path: PathBuf,
        timeout: Duration,
        reply: oneshot::Sender<Result<(), P2pError>>,
    ) {
        let tid = offer.transfer_id.clone();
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
            tid,
            OutgoingTransfer {
                offer: offer.clone(),
                peer_pubkey: peer_pubkey.clone(),
                file,
                read_buf: vec![0u8; P2P_READ_CACHE_BYTES],
                read_buf_start: 0,
                read_buf_len: 0,
                retransmit_buf: vec![0u8; P2P_CHUNK_SIZE],
                chunk_size,
                accepted: false,
                acked_offset: 0,
                frontier_offset: 0,
                inflight: BTreeMap::new(),
                retransmit_queue: VecDeque::new(),
                retransmit_set: HashSet::new(),
                cwnd: P2P_INITIAL_CWND,
                ssthresh: P2P_MAX_CWND,
                cwnd_ack_acc: 0,
                last_congestion_reduce: now,
                srtt_ms: 40.0,
                rttvar_ms: 20.0,
                has_rtt: false,
                min_rtt_ms: 40.0,
                min_rtt_window_ms: 40.0,
                min_rtt_window_start: now,
                last_progress_bytes: 0,
                last_progress_at: now,
                last_effective_progress_at: now,
                started_at: now,
                connect_timeout: timeout,
                last_tx: now,
                last_rx: now,
                done_retries: 0,
                done_sent: false,
                done_tx: reply,
            },
        );
        self.emit_progress(&offer, &peer_pubkey, 0, true, "in_progress", None);

        if already_connected {
            let _ = self
                .send_control_frame(&peer_pubkey, &ControlFrame::FileOffer(offer))
                .await;
        } else {
            let (conn_tx, _conn_rx) = oneshot::channel();
            self.on_connect_peer(peer_pubkey, timeout, conn_tx).await;
        }
    }

    pub(super) async fn kick_outgoing_offers(&mut self, peer_pubkey: &str) {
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

    pub(super) async fn on_cancel_transfer(&mut self, transfer_id: &str) {
        self.cancel_transfer_inner(transfer_id, true).await;
    }

    pub(super) fn take_incoming(&mut self, id: &str) -> Option<IncomingTransfer> {
        let inc = self.incoming_transfers.remove(id)?;
        self.in_flight_hashes.remove(&inc.offer.descriptor.sha256);
        Some(inc)
    }

    async fn send_cancel(&mut self, peer: &str, id: &str, reason: &str) {
        let frame = ControlFrame::FileCancel {
            transfer_id: id.to_owned(),
            reason: reason.to_owned(),
        };
        let _ = self.send_control_frame(peer, &frame).await;
    }

    pub(super) async fn cancel_transfer_inner(&mut self, transfer_id: &str, notify_peer: bool) {
        if let Some(out) = self.outgoing_transfers.remove(transfer_id) {
            if notify_peer {
                self.send_cancel(&out.peer_pubkey, transfer_id, "发送方取消")
                    .await;
            }
            self.finish_outgoing(out, Err(P2pError::Cancelled), Some("已取消".to_string()));
        }
        if let Some(inc) = self.take_incoming(transfer_id) {
            if notify_peer {
                self.send_cancel(&inc.peer_pubkey, transfer_id, "接收方取消")
                    .await;
            }
            self.emit_progress(
                &inc.offer,
                &inc.peer_pubkey,
                inc.received_offset,
                false,
                "cancelled",
                Some("已取消".to_string()),
            );
        }
    }

    pub(super) async fn on_app_frame(&mut self, peer_pubkey: &str, payload: &[u8]) {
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

    pub(super) async fn on_control_frame(&mut self, peer_pubkey: &str, frame: ControlFrame) {
        match frame {
            ControlFrame::ChatText(msg) => {
                let mid = msg.message_id.clone();
                let _ = self.incoming_tx.send(P2pIncomingEvent::TextMessage {
                    account_pubkey: self.keys.pubkey_hex(),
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
                    if tx.retries == 0 {
                        let now = Instant::now();
                        let sample_ms = now.saturating_duration_since(tx.started).as_secs_f64() * 1000.0;
                        let should_publish = self
                            .sessions_by_peer
                            .get_mut(peer_pubkey)
                            .is_some_and(|s| {
                                s.health.record_rtt(now, sample_ms);
                                s.health.should_publish_metrics()
                            });
                        if should_publish {
                            self.publish_status();
                        }
                    }
                    let _ = tx.reply.send(Ok(()));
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
                        t.last_effective_progress_at = now;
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
                if let Some(out) = self.outgoing_transfers.remove(&transfer_id) {
                    let result = verification_result(ok, error.as_deref());
                    self.finish_outgoing(out, result, error);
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
                    self.cancel_transfer_inner(&transfer_id, false).await;
                }
            }
            ControlFrame::Keepalive => {
                let _ = self
                    .send_control_frame(peer_pubkey, &ControlFrame::KeepaliveAck)
                    .await;
            }
            ControlFrame::KeepaliveAck => {
                let should_publish = self.sessions_by_peer.get_mut(peer_pubkey).is_some_and(|s| {
                    s.health.on_keepalive_ack(Instant::now());
                    s.health.should_publish_metrics()
                });
                if should_publish {
                    self.publish_status();
                }
            }
            ControlFrame::Close => {
                if let Some(old) = self.sessions_by_peer.remove(peer_pubkey) {
                    self.peer_by_session.remove(&old.session_id);
                    self.publish_status();
                }
            }
        }
    }

    async fn send_file_accept(&mut self, peer: &str, transfer_id: String, resume_offset: u64) {
        let frame = ControlFrame::FileAccept {
            transfer_id,
            resume_offset,
        };
        let _ = self.send_control_frame(peer, &frame).await;
    }

    fn emit_received(&self, peer: &str, offer: P2pFileOffer, stored_file_name: String) {
        let _ = self.incoming_tx.send(P2pIncomingEvent::FileReceived {
            account_pubkey: self.keys.pubkey_hex(),
            peer_pubkey: peer.to_owned(),
            offer,
            final_path: self.media_dir.join(&stored_file_name),
            stored_file_name,
        });
    }

    pub(super) async fn on_file_offer(&mut self, peer_pubkey: &str, offer: P2pFileOffer) {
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
        if final_path.exists() && compute_file_sha256(&final_path).is_ok_and(|actual| actual == sha)
        {
            self.emit_received(peer_pubkey, offer, stored_name);
            self.send_file_verified(peer_pubkey, &tid, true, None).await;
            return;
        }

        // 2. 并发同哈希请求去重（同一 transfer_id 重发 Offer 允许重回 Accept）
        if let Some(existing) = self.incoming_transfers.get_mut(&tid) {
            if existing.peer_pubkey != peer_pubkey {
                return;
            }
            existing.last_activity = Instant::now();
            let off = existing.received_offset;
            self.send_file_accept(peer_pubkey, tid, off).await;
            return;
        }
        if self.in_flight_hashes.contains(&sha) || self.incoming_transfers.len() >= 8 {
            return;
        }

        let _ = fs::create_dir_all(&self.media_dir);
        let part_path = self.media_dir.join(format!("{sha}.part"));
        let mut resume_offset = fs::metadata(&part_path).map(|m| m.len()).unwrap_or(0);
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

        self.in_flight_hashes.insert(sha);
        let now = Instant::now();
        self.incoming_transfers.insert(
            tid.clone(),
            IncomingTransfer {
                peer_pubkey: peer_pubkey.to_string(),
                offer,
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
        self.send_file_accept(peer_pubkey, tid, resume_offset).await;
    }

    pub(super) async fn on_file_chunk(
        &mut self,
        peer_pubkey: &str,
        transfer_id: &str,
        offset: u64,
        data: &[u8],
    ) {
        let mut ack_payload: Option<Vec<u8>> = None;
        let mut progress_ev: Option<(P2pFileOffer, u64)> = None;
        let mut write_error: Option<String> = None;
        let now = Instant::now();
        if let Some(inc) = self.incoming_transfers.get_mut(transfer_id) {
            if inc.peer_pubkey != peer_pubkey {
                return;
            }
            inc.last_activity = now;
            let prev_gap = !inc.ooo_chunks.is_empty();
            match inc.insert_and_drain(offset, data) {
                Ok((wrote_any, has_gap)) => {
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
                        progress_ev = Some((inc.offer.clone(), inc.received_offset));
                    }

                    // 合并延迟 SACK：正常顺序每 16 块或 12ms 回一次；首次检测到空洞立即回 SACK，
                    // 持续空洞期间按每 4 块或 4ms 合并节流，防止逐包 SACK 引发单 RTT 重传风暴。
                    let gap_ack_due = has_gap
                        && (!prev_gap
                            || inc.chunks_since_ack >= 4
                            || now.duration_since(inc.last_ack_sent) >= Duration::from_millis(4));
                    let should_ack_now = gap_ack_due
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
                Err(err) => {
                    write_error = Some(err.to_string());
                }
            }
        }
        if let Some(err_msg) = write_error {
            if let Some(inc) = self.take_incoming(transfer_id) {
                drop(inc.writer);
                let _ = fs::remove_file(&inc.part_path);
                self.emit_progress(
                    &inc.offer,
                    peer_pubkey,
                    inc.received_offset,
                    false,
                    "failed",
                    Some(format!("本地写入失败: {err_msg}")),
                );
            }
            self.send_file_verified(
                peer_pubkey,
                transfer_id,
                false,
                Some(format!("对端本地写入失败: {err_msg}")),
            )
            .await;
            return;
        }
        if let Some((offer, bytes)) = progress_ev {
            self.emit_progress(&offer, peer_pubkey, bytes, false, "in_progress", None);
        }
        if let Some(ack) = ack_payload {
            let _ = self.send_encrypted_frame(peer_pubkey, &ack).await;
        }
    }

    pub(super) async fn on_file_done(
        &mut self,
        peer_pubkey: &str,
        transfer_id: &str,
        expected_sha: &str,
    ) {
        // 最终确认可能丢包。只向原发送者重发确认，不重复入库或通知。
        if !self.incoming_transfers.contains_key(transfer_id)
            && self
                .verified_transfers
                .iter()
                .any(|entry| entry.matches(peer_pubkey, transfer_id, expected_sha))
        {
            self.send_file_verified(peer_pubkey, transfer_id, true, None)
                .await;
            return;
        }
        if !self
            .incoming_transfers
            .get(transfer_id)
            .is_some_and(|inc| inc.peer_pubkey == peer_pubkey)
        {
            return;
        }
        let Some(mut inc) = self.take_incoming(transfer_id) else {
            return;
        };
        let flushed = inc.writer.flush();
        let streamed_hash = if inc.received_offset == inc.offer.descriptor.size {
            inc.hasher.take().map(|h| hex::encode(h.finalize()))
        } else {
            None
        };
        drop(inc.writer);

        let verify_res = flushed.and_then(|_| match streamed_hash {
            Some(h) => Ok(h),
            None => compute_file_sha256(&inc.part_path),
        });
        let (local_error, peer_error) = match verify_res {
            Ok(actual) if actual == expected_sha && actual == inc.offer.descriptor.sha256 => {
                let stored_name = safe_media_filename(&actual, &inc.offer.descriptor.file_name);
                let final_path = self.media_dir.join(&stored_name);
                // Windows 上目标文件已存在时 fs::rename 会失败：若已有同哈希文件直接复用并清 .part，否则删旧再重命名
                let moved = if fs::rename(&inc.part_path, &final_path).is_ok() {
                    true
                } else if final_path.exists()
                    && compute_file_sha256(&final_path).ok().as_deref() == Some(actual.as_str())
                {
                    let _ = fs::remove_file(&inc.part_path);
                    true
                } else {
                    let _ = fs::remove_file(&final_path);
                    fs::rename(&inc.part_path, &final_path).is_ok()
                };
                if moved {
                    if self.verified_transfers.len() >= 128 {
                        self.verified_transfers.pop_front();
                    }
                    self.verified_transfers.push_back(VerifiedTransfer {
                        peer: peer_pubkey.to_owned(),
                        id: transfer_id.to_owned(),
                        sha: actual,
                        at: Instant::now(),
                    });
                    self.emit_received(peer_pubkey, inc.offer.clone(), stored_name);
                    self.emit_progress(
                        &inc.offer,
                        peer_pubkey,
                        inc.offer.descriptor.size,
                        false,
                        "completed",
                        None,
                    );
                    self.send_file_verified(peer_pubkey, transfer_id, true, None)
                        .await;
                    return;
                }
                ("文件原子落盘失败", "文件原子落盘失败")
            }
            _ => ("SHA-256 校验失败，已清理损坏临时文件", "SHA-256 校验失败"),
        };
        let _ = fs::remove_file(&inc.part_path);
        self.emit_progress(
            &inc.offer,
            peer_pubkey,
            inc.received_offset,
            false,
            "failed",
            Some(local_error.to_owned()),
        );
        self.send_file_verified(peer_pubkey, transfer_id, false, Some(peer_error.to_owned()))
            .await;
    }

    pub(super) async fn on_file_ack(
        &mut self,
        peer_pubkey: &str,
        transfer_id: &str,
        cum_offset: u64,
        sack_ranges: &[(u32, u32)],
    ) {
        let mut progress_ev: Option<(P2pFileOffer, u64)> = None;
        let mut should_pump = false;
        let mut observed_rtt_ms: Option<f64> = None;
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
                let covered_by_sack =
                    !covered_by_cum && abs_sacks.iter().any(|&(s, e)| off >= s && end <= e);
                if covered_by_cum || covered_by_sack {
                    newly_acked += 1;
                    if chunk.retransmits == 0 {
                        rtt_sample_ms =
                            Some(now.duration_since(chunk.sent_at).as_secs_f64() * 1000.0);
                    }
                    to_remove.push(off);
                }
            }
            for off in to_remove {
                t.inflight.remove(&off);
                t.retransmit_set.remove(&off);
            }
            if let Some(sample) = rtt_sample_ms {
                t.record_rtt_sample(now, sample);
                observed_rtt_ms = Some(sample);
            }

            let cum_advanced = clamped_cum > t.acked_offset;
            let mut made_progress = newly_acked > 0;
            if cum_advanced {
                t.acked_offset = clamped_cum;
                if t.frontier_offset < t.acked_offset {
                    t.frontier_offset = t.acked_offset;
                }
                made_progress = true;
                should_pump = true;
            }
            if made_progress {
                t.last_effective_progress_at = now;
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

            // 3. RACK 风格选择性快速重传：要求 dup_sacks >= 3（抗正常 2 包乱序）且同块每 RTT 最多快重传 1 次，
            //    彻底根治单 RTT 内反复重传同一块导致耗尽重传上限和打崩 cwnd 的风暴。
            if max_sacked_end > clamped_cum {
                let mut loss_triggered = false;
                let srtt = t.srtt_ms;
                let initial_gap = Duration::from_millis((srtt * 0.25).clamp(10.0, 50.0) as u64);
                let repeat_gap = Duration::from_millis(srtt.max(25.0) as u64);
                for (&off, chunk) in t.inflight.iter_mut() {
                    if off < max_sacked_end {
                        chunk.dup_sacks = chunk.dup_sacks.saturating_add(1);
                        let min_gap = if chunk.retransmits == 0 {
                            initial_gap
                        } else {
                            repeat_gap
                        };
                        if chunk.dup_sacks >= 3
                            && now.saturating_duration_since(chunk.sent_at) >= min_gap
                            && t.retransmit_set.insert(off)
                        {
                            chunk.dup_sacks = 0;
                            t.retransmit_queue.push_back((off, chunk.len));
                            loss_triggered = true;
                            should_pump = true;
                        }
                    }
                }
                if loss_triggered {
                    t.on_loss_event(now, false);
                }
            } else if !cum_advanced
                && sack_ranges.is_empty()
                && clamped_cum == t.acked_offset
                && !t.inflight.is_empty()
            {
                // 兼容不带 SACK 的旧版对端：仅在首块收到 3 次重复累计 ACK 且满足单 RTT 冷却时快速重传
                let min_gap = Duration::from_millis(t.srtt_ms.max(25.0) as u64);
                if let Some((&first_off, first_chunk)) = t.inflight.iter_mut().next() {
                    first_chunk.dup_sacks = first_chunk.dup_sacks.saturating_add(1);
                    if first_chunk.dup_sacks >= 3
                        && now.saturating_duration_since(first_chunk.sent_at) >= min_gap
                        && t.retransmit_set.insert(first_off)
                    {
                        first_chunk.dup_sacks = 0;
                        t.retransmit_queue.push_back((first_off, first_chunk.len));
                        t.on_loss_event(now, false);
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
                progress_ev = Some((t.offer.clone(), t.acked_offset));
            }
        }
        if let Some(sample) = observed_rtt_ms {
            let should_publish = self.sessions_by_peer.get_mut(peer_pubkey).is_some_and(|s| {
                s.health.record_rtt(now, sample);
                s.health.should_publish_metrics()
            });
            if should_publish {
                self.publish_status();
            }
        }
        if let Some((offer, bytes)) = progress_ev {
            self.emit_progress(&offer, peer_pubkey, bytes, true, "in_progress", None);
        }
        if should_pump {
            self.pump_outgoing_window(transfer_id).await;
        }
    }

    pub(super) async fn pump_outgoing_window(&mut self, transfer_id: &str) {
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
                    let Some(bytes) = t.read_chunk_retransmit(off, len) else {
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
            if !pkts.is_empty() {
                sess.tx_since_rx.get_or_insert(now);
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
    pub(super) async fn on_transfer_tick(&mut self) {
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
        let mut failed_ids: Vec<(String, String)> = Vec::new();
        for (tid, t) in self.outgoing_transfers.iter_mut() {
            if !t.accepted {
                continue;
            }
            let total = t.offer.descriptor.size;
            let rto = t.rto();
            if now.duration_since(t.last_rx) >= Duration::from_secs(12) {
                failed_ids.push((tid.clone(), "P2P 文件传输超时".to_string()));
                continue;
            }
            if t.acked_offset < total
                && now.duration_since(t.last_effective_progress_at)
                    >= Duration::from_secs(P2P_TRANSFER_STALL_SECS)
            {
                failed_ids.push((tid.clone(), "P2P 传输无有效进度超时".to_string()));
                continue;
            }
            if t.acked_offset >= total {
                if t.done_sent && now.duration_since(t.last_tx) >= rto.max(Duration::from_millis(200))
                {
                    t.done_retries = t.done_retries.saturating_add(1);
                    if t.done_retries > 12 {
                        failed_ids.push((tid.clone(), "P2P 文件确认超时".to_string()));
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

            // 仅将已超过自适应 RTO（按单块重传次数指数退避，防止低延迟 Wi-Fi 短抖动半秒打满重传上限）的在途块加入选择性重传队列
            let mut timed_out_any = false;
            let mut exceeded_retransmits = false;
            for (&off, chunk) in &t.inflight {
                let chunk_rto = rto
                    .saturating_mul(1u32 << chunk.retransmits.min(4))
                    .min(Duration::from_millis(1600));
                if now.duration_since(chunk.sent_at) >= chunk_rto {
                    if chunk.retransmits >= P2P_MAX_CHUNK_RETRANSMITS {
                        exceeded_retransmits = true;
                        break;
                    }
                    if t.retransmit_set.insert(off) {
                        t.retransmit_queue.push_back((off, chunk.len));
                        timed_out_any = true;
                    }
                }
            }
            if exceeded_retransmits {
                failed_ids.push((tid.clone(), "P2P 分片重传次数超限".to_string()));
                continue;
            }
            if timed_out_any {
                t.on_loss_event(now, true);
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
        self.fail_outgoing_transfers(failed_ids, timeout_ms);
    }
}
