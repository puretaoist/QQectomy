//! EasyTier 风格弱网链路健康控制器：
//! - 空闲保活指数退避（2s → 4s → 8s → 14s，低于国内 CGNAT 20s 老化阈值），异常或单向黑洞立即回落至 1s 快探；
//! - Piggybacked Liveness（任意合法解密 `PKT_DATA` 顺带证明链路存活，杜绝满载传输期间误杀连接）；
//! - 5 分钟滑动 `min_rtt_ms` 基线 + EWMA `srtt_ms` + 32 样本丢包率统计 + 动态文本 ACK 超时预算。

use super::{P2P_IDLE_SECS, TEXT_ACK_MAX_MS, TEXT_ACK_MS};
use std::time::{Duration, Instant};

/// 弱网快速探测最小间隔（出现丢包或 `tx && !rx` 单向无回包时立即启用）。
pub(super) const MIN_KEEPALIVE_MS: u64 = 1_000;
/// 空闲保活初始间隔。
pub(super) const IDLE_BASE_KEEPALIVE_MS: u64 = 2_000;
/// 空闲保活退避上限（严格控制在 20s CGNAT 老化与 24s 空闲超时以内）。
pub(super) const IDLE_MAX_KEEPALIVE_MS: u64 = 14_000;
/// 单个 Keepalive 探针未回包判丢超时。
pub(super) const PING_TIMEOUT_MS: u64 = 2_500;
/// 连续保活探针丢包上限，达到后立刻拆除死链以便降级或重打洞。
pub(super) const MAX_CONSECUTIVE_PING_LOSSES: u32 = 5;
/// 发出业务包后连续无任何回包的单向黑洞快拆阈值。
pub(super) const BLACKHOLE_TIMEOUT_SECS: u64 = 7;
/// `min_rtt_ms` 最小延迟基线的滑动窗口时长（5 分钟，对齐 EasyTier `QueueDelayEstimate`）。
pub(super) const MIN_RTT_WINDOW_SECS: u64 = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum KeepaliveAction {
    None,
    SendPing,
    ExpireDead,
}

#[derive(Debug, Clone)]
pub(super) struct PeerHealth {
    srtt_ms: f64,
    has_rtt: bool,
    min_rtt_ms: f64,
    window_min_rtt_ms: f64,
    window_started_at: Instant,
    pending_ping_sent_at: Option<Instant>,
    last_ping_sent_at: Option<Instant>,
    idle_interval_ms: u64,
    consecutive_losses: u32,
    loss_ring: u32,
    loss_samples: u8,
    last_published_rtt: Option<u32>,
    last_published_loss: Option<u8>,
}

impl PeerHealth {
    pub(super) fn new(now: Instant) -> Self {
        Self {
            srtt_ms: 0.0,
            has_rtt: false,
            min_rtt_ms: 0.0,
            window_min_rtt_ms: 0.0,
            window_started_at: now,
            pending_ping_sent_at: None,
            last_ping_sent_at: None,
            idle_interval_ms: IDLE_BASE_KEEPALIVE_MS,
            consecutive_losses: 0,
            loss_ring: 0,
            loss_samples: 0,
            last_published_rtt: None,
            last_published_loss: None,
        }
    }

    pub(super) fn reset_connected(&mut self, now: Instant) {
        self.pending_ping_sent_at = None;
        self.last_ping_sent_at = None;
        self.idle_interval_ms = IDLE_BASE_KEEPALIVE_MS;
        self.consecutive_losses = 0;
        self.window_started_at = now;
    }

    /// 前台恢复或网络切换时重置退避，促发下一次探针立即发送并快速检测死链。
    pub(super) fn prepare_fast_probe(&mut self) {
        self.idle_interval_ms = MIN_KEEPALIVE_MS;
        self.last_ping_sent_at = None;
    }

    pub(super) fn record_rtt(&mut self, now: Instant, sample_ms: f64) {
        let clamped = sample_ms.clamp(1.0, 5000.0);
        if !self.has_rtt {
            self.has_rtt = true;
            self.srtt_ms = clamped;
            self.min_rtt_ms = clamped;
            self.window_min_rtt_ms = clamped;
            self.window_started_at = now;
            return;
        }
        self.srtt_ms = 0.875 * self.srtt_ms + 0.125 * clamped;
        if clamped < self.min_rtt_ms {
            self.min_rtt_ms = clamped;
        }
        if clamped < self.window_min_rtt_ms {
            self.window_min_rtt_ms = clamped;
        }
        if now.saturating_duration_since(self.window_started_at)
            >= Duration::from_secs(MIN_RTT_WINDOW_SECS)
        {
            // 路由切到更长链路时以 1/8 步长缓慢上调基线，避免永久锁定过低的历史最小值
            if self.window_min_rtt_ms > self.min_rtt_ms {
                self.min_rtt_ms += (self.window_min_rtt_ms - self.min_rtt_ms) / 8.0;
            }
            self.window_min_rtt_ms = clamped;
            self.window_started_at = now;
        }
    }

    fn push_outcome(&mut self, lost: bool) {
        self.loss_ring = (self.loss_ring << 1) | u32::from(lost);
        self.loss_samples = self.loss_samples.saturating_add(1).min(32);
    }

    /// 收到任意合法 AEAD 数据包时调用（Piggybacked Liveness）：清零连续丢包计数。
    /// 注意不提前消费 `pending_ping_sent_at`，保留给紧随其后的 `KeepaliveAck` 计算精确 RTT。
    pub(super) fn on_any_valid_rx(&mut self) {
        self.consecutive_losses = 0;
    }

    pub(super) fn on_ping_sent(&mut self, now: Instant) {
        self.pending_ping_sent_at = Some(now);
        self.last_ping_sent_at = Some(now);
    }

    pub(super) fn on_keepalive_ack(&mut self, now: Instant) {
        if let Some(sent_at) = self.pending_ping_sent_at.take() {
            let rtt_ms = now.saturating_duration_since(sent_at).as_secs_f64() * 1000.0;
            self.record_rtt(now, rtt_ms);
            self.push_outcome(false);
        }
        self.consecutive_losses = 0;
        self.idle_interval_ms = self
            .idle_interval_ms
            .saturating_mul(2)
            .clamp(IDLE_BASE_KEEPALIVE_MS, IDLE_MAX_KEEPALIVE_MS);
    }

    pub(super) fn poll_tick(
        &mut self,
        now: Instant,
        last_activity: Instant,
        tx_since_rx: Option<Instant>,
    ) -> KeepaliveAction {
        // 1. 单向黑洞快拆：发出业务帧后 7s 零回包
        if tx_since_rx.is_some_and(|tx0| {
            now.saturating_duration_since(tx0) >= Duration::from_secs(BLACKHOLE_TIMEOUT_SECS)
        }) {
            return KeepaliveAction::ExpireDead;
        }

        // 2. 在途 Keepalive 探针结算：发包后若已收到任意业务包则视为顺带保活成功，否则超时计丢包
        if let Some(sent_at) = self.pending_ping_sent_at {
            if last_activity > sent_at {
                self.pending_ping_sent_at = None;
                self.consecutive_losses = 0;
                self.push_outcome(false);
            } else if now.saturating_duration_since(sent_at)
                >= Duration::from_millis(PING_TIMEOUT_MS)
            {
                self.pending_ping_sent_at = None;
                self.consecutive_losses = self.consecutive_losses.saturating_add(1);
                self.push_outcome(true);
                self.idle_interval_ms = MIN_KEEPALIVE_MS;
                if self.consecutive_losses >= MAX_CONSECUTIVE_PING_LOSSES {
                    return KeepaliveAction::ExpireDead;
                }
            }
        }

        // 3. 绝对静默超时兜底
        if now.saturating_duration_since(last_activity) > Duration::from_secs(P2P_IDLE_SECS) {
            return KeepaliveAction::ExpireDead;
        }

        // 4. 同一时刻只允许 1 个在途保活探针
        if self.pending_ping_sent_at.is_some() {
            return KeepaliveAction::None;
        }

        let fast_mode = self.consecutive_losses > 0
            || tx_since_rx
                .is_some_and(|tx0| now.saturating_duration_since(tx0) >= Duration::from_secs(1));
        if fast_mode {
            let due = self.last_ping_sent_at.is_none_or(|last| {
                now.saturating_duration_since(last) >= Duration::from_millis(MIN_KEEPALIVE_MS)
            });
            if due {
                return KeepaliveAction::SendPing;
            }
        } else {
            let idle_for = now.saturating_duration_since(last_activity);
            let since_last_ping = self
                .last_ping_sent_at
                .map(|last| now.saturating_duration_since(last))
                .unwrap_or(idle_for);
            if idle_for >= Duration::from_millis(self.idle_interval_ms)
                && since_last_ping >= Duration::from_millis(MIN_KEEPALIVE_MS)
            {
                return KeepaliveAction::SendPing;
            }
        }

        KeepaliveAction::None
    }

    /// 弱网自适应文本 ACK 超时：正常链路维持 900ms 快速降级，高延迟链路按 `3 * srtt` 动态拉长至最多 1800ms。
    pub(super) fn text_ack_ms(&self) -> u64 {
        if !self.has_rtt {
            TEXT_ACK_MS
        } else {
            (self.srtt_ms * 3.0).clamp(TEXT_ACK_MS as f64, TEXT_ACK_MAX_MS as f64) as u64
        }
    }

    pub(super) fn rtt_ms_rounded(&self) -> Option<u32> {
        self.has_rtt
            .then(|| self.srtt_ms.round().clamp(1.0, 9999.0) as u32)
    }

    pub(super) fn loss_rate_pct(&self) -> Option<u8> {
        if self.loss_samples == 0 {
            return None;
        }
        let samples = self.loss_samples as u32;
        let mask = if samples >= 32 {
            u32::MAX
        } else {
            (1u32 << samples) - 1
        };
        let lost = (self.loss_ring & mask).count_ones();
        Some((((lost * 100) + (samples / 2)) / samples).min(100) as u8)
    }

    /// 仅在 RTT 变化 >= 10ms 或丢包率变化 >= 2%（或首次获得观测）时触发状态广播，避免抖动刷屏。
    pub(super) fn should_publish_metrics(&mut self) -> bool {
        let cur_rtt = self.rtt_ms_rounded();
        let cur_loss = self.loss_rate_pct();
        let rtt_changed = match (self.last_published_rtt, cur_rtt) {
            (None, Some(_)) => true,
            (Some(a), Some(b)) => a.abs_diff(b) >= 10,
            _ => false,
        };
        let loss_changed = match (self.last_published_loss, cur_loss) {
            (None, Some(_)) => true,
            (Some(a), Some(b)) => a.abs_diff(b) >= 2,
            _ => false,
        };
        if rtt_changed || loss_changed {
            self.last_published_rtt = cur_rtt;
            self.last_published_loss = cur_loss;
            true
        } else {
            false
        }
    }

    #[cfg(test)]
    pub(super) fn idle_interval_ms(&self) -> u64 {
        self.idle_interval_ms
    }

    #[cfg(test)]
    pub(super) fn consecutive_losses(&self) -> u32 {
        self.consecutive_losses
    }

    #[cfg(test)]
    pub(super) fn min_rtt_ms(&self) -> f64 {
        self.min_rtt_ms
    }
}
