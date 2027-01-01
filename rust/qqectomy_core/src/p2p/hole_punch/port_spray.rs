//! 无放回洗牌端口表与跨轮断点续扫状态（对标 EasyTier `shuffled_port_vec` + `next_port_index`）。
//!
//! 每轮 Cone -> Sym 喷包从上轮保存的 `next_port_index` 接着往下扫 700 个不重复端口，
//! 配合对端持久化 84-socket 池实现跨轮累计命中率，避免每次重试都从头重复盲扫。

use rand::seq::SliceRandom;
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::UdpSocket;

/// 每轮随机续扫端口数（对标 EasyTier 600~800 端口/轮，兼顾命中率与家用路由 conntrack 安全）。
pub(in crate::p2p) const RANDOM_SPRAY_PORTS_PER_ROUND: usize = 700;
/// EasySymmetric 定向预测扫描端口数（对标 EasyTier `max_port_num = 50`）。
pub(in crate::p2p) const EASY_SYM_SCAN_COUNT: usize = 50;

/// 生成 `1024..=65535` 全量无重复 Fisher-Yates 洗牌端口表。
pub(in crate::p2p) fn build_shuffled_port_pool() -> Vec<u16> {
    let mut ports: Vec<u16> = (1024..=65535u16).collect();
    let mut rng = rand::thread_rng();
    ports.shuffle(&mut rng);
    ports
}

/// 针对 `EasySymmetric { stride }` 构造定向预测端口列表（主方向 50 个步进端口 + 基准 ±6 邻域）。
pub(in crate::p2p) fn build_easy_symmetric_ports(base_port: u16, stride: i32) -> Vec<u16> {
    let step = if stride == 0 { 1 } else { stride };
    let mut out = Vec::with_capacity(EASY_SYM_SCAN_COUNT + 12);
    for i in 1..=(EASY_SYM_SCAN_COUNT as i32) {
        let p = (base_port as i32) + step * i;
        if (1024..=65535).contains(&p) {
            let p16 = p as u16;
            if !out.contains(&p16) {
                out.push(p16);
            }
        }
    }
    for delta in -6..=6i32 {
        if delta == 0 {
            continue;
        }
        let p = (base_port as i32) + delta;
        if (1024..=65535).contains(&p) {
            let p16 = p as u16;
            if !out.contains(&p16) {
                out.push(p16);
            }
        }
    }
    out
}

/// 挂在 `P2pActor` 上的跨轮喷包状态：复用同一张洗牌端口表并为每个对端保存续扫游标。
pub(in crate::p2p) struct PortSprayState {
    shuffled_ports: Arc<Vec<u16>>,
    peer_cursors: HashMap<String, usize>,
}

impl PortSprayState {
    pub(in crate::p2p) fn new() -> Self {
        Self {
            shuffled_ports: Arc::new(build_shuffled_port_pool()),
            peer_cursors: HashMap::new(),
        }
    }

    pub(in crate::p2p) fn shuffled_ports(&self) -> Arc<Vec<u16>> {
        self.shuffled_ports.clone()
    }

    /// 取出对端下一批 `count` 个不重复端口的起始索引并推进游标（跨轮绝不重复扫描）。
    pub(in crate::p2p) fn take_round_slice(&mut self, peer_pubkey: &str, count: usize) -> usize {
        if self.peer_cursors.len() > 256 {
            self.peer_cursors.clear();
        }
        let total = self.shuffled_ports.len().max(1);
        let start = *self.peer_cursors.get(peer_pubkey).unwrap_or(&0) % total;
        let next = (start + count) % total;
        self.peer_cursors.insert(peer_pubkey.to_owned(), next);
        start
    }
}

/// Cone/Open -> Symmetric 单轮断点续扫喷包任务：
/// - 若存在 `prefix_ports`（EasySymmetric 预测端口），先按方向连发 2 轮（每端口 3 包）；
/// - 再从 `shuffled_ports[start_idx..]` 续扫 `random_budget` 个不重复端口（每端口 3 包，1ms 节流）；
/// - 全程由 `sym_lock` 串行化，保护家用路由器 NAT conntrack 表不被并发喷包打爆。
#[allow(clippy::too_many_arguments)]
pub(in crate::p2p) fn spawn_resumable_spray(
    sock: Arc<UdpSocket>,
    peer_ips: Vec<IpAddr>,
    prefix_ports: Vec<u16>,
    shuffled_ports: Arc<Vec<u16>>,
    start_idx: usize,
    random_budget: usize,
    probe_pkt: Vec<u8>,
    sym_lock: Arc<tokio::sync::Mutex<()>>,
    cancel: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
) {
    tokio::spawn(async move {
        // try_cone_before_sym 抢跑窗口：先让主通道 250ms 探测，直通时零喷包开销
        tokio::time::sleep(Duration::from_millis(250)).await;
        if cancel.load(Ordering::SeqCst) || shutdown.load(Ordering::SeqCst) {
            return;
        }
        let _guard = sym_lock.lock_owned().await;
        if cancel.load(Ordering::SeqCst) || shutdown.load(Ordering::SeqCst) {
            return;
        }

        // 1. 若为 EasySymmetric，优先连扫 2 轮预测步长端口
        for _ in 0..2 {
            for &port in &prefix_ports {
                if cancel.load(Ordering::SeqCst) || shutdown.load(Ordering::SeqCst) {
                    return;
                }
                for &ip in &peer_ips {
                    let dst = SocketAddr::new(ip, port);
                    for _ in 0..3 {
                        let _ = sock.send_to(&probe_pkt, dst).await;
                    }
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }

        // 2. 从断点 start_idx 无放回续扫 random_budget 个随机端口（连扫 2 遍防 UDP 单包丢失）
        let total = shuffled_ports.len();
        if total == 0 {
            return;
        }
        for _ in 0..2 {
            for offset in 0..random_budget {
                if cancel.load(Ordering::SeqCst) || shutdown.load(Ordering::SeqCst) {
                    return;
                }
                let port = shuffled_ports[(start_idx + offset) % total];
                for &ip in &peer_ips {
                    let dst = SocketAddr::new(ip, port);
                    for _ in 0..3 {
                        let _ = sock.send_to(&probe_pkt, dst).await;
                    }
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            if cancel.load(Ordering::SeqCst) || shutdown.load(Ordering::SeqCst) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
    });
}
