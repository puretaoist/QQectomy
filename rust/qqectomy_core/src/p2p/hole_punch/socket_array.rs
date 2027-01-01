//! 持久化多套接字打洞池（对标 EasyTier `UdpSocketArray`）：
//! - 在对称 NAT 打洞期间跨多轮保活最多 84 只 UDP 套接字，避免每轮超时都销毁重来丢失已建立的 NAT 映射；
//! - 任意套接字收到通过 BIP-340 验签的 `PKT_PROBE` / `PKT_PROBE_ACK` 后，将其安全摘出并通知 Actor 升级；
//! - 若该套接字后续双向确认失败（单向假命中），支持 `return_socket` 归还池中继续参与后续轮次；
//! - 长时间无打洞活动（120s）后自动释放全部套接字，不常驻占用移动端 FD 与电量。

use super::super::session::verify_probe_packet;
use super::super::ActorCmd;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;

pub(in crate::p2p) const HARD_SYM_POOL_SIZE: usize = 84;
pub(in crate::p2p) const EASY_SYM_POOL_SIZE: usize = 25;
pub(in crate::p2p) const SOCKET_POOL_IDLE_TTL: Duration = Duration::from_secs(120);

/// 当前注册到持久化池中的打洞监听目标（支持多联系人复用同一组 NAT 端口映射）。
#[derive(Clone)]
pub(in crate::p2p) struct PunchInterest {
    pub(in crate::p2p) peer_pubkey: String,
    pub(in crate::p2p) session_id: [u8; 16],
    pub(in crate::p2p) my_pubkey: String,
    pub(in crate::p2p) expected_role: u8,
    pub(in crate::p2p) known_peer_eph: Option<String>,
}

struct PoolEntry {
    socket: Arc<UdpSocket>,
    stop: Arc<AtomicBool>,
}

/// 持久化 UDP 套接字池（挂在 `P2pActor` 内部，跨轮次保活复用）。
pub(in crate::p2p) struct PersistentUdpSocketPool {
    entries: Arc<Mutex<HashMap<SocketAddr, PoolEntry>>>,
    interests: Arc<Mutex<HashMap<[u8; 16], PunchInterest>>>,
    cmd_tx: mpsc::UnboundedSender<ActorCmd>,
    shutdown: Arc<AtomicBool>,
    last_used: Instant,
}

impl PersistentUdpSocketPool {
    pub(in crate::p2p) fn new(
        cmd_tx: mpsc::UnboundedSender<ActorCmd>,
        shutdown: Arc<AtomicBool>,
    ) -> Self {
        Self {
            entries: Arc::new(Mutex::new(HashMap::new())),
            interests: Arc::new(Mutex::new(HashMap::new())),
            cmd_tx,
            shutdown,
            last_used: Instant::now(),
        }
    }

    pub(in crate::p2p) fn register_interest(&mut self, interest: PunchInterest) {
        self.last_used = Instant::now();
        self.interests
            .lock()
            .unwrap()
            .insert(interest.session_id, interest);
    }

    pub(in crate::p2p) fn unregister_interest(&self, session_id: &[u8; 16]) {
        self.interests.lock().unwrap().remove(session_id);
    }

    /// 按需补足池容量到 `target_count`（仅补充空槽，保留已有套接字的 NAT 映射）。
    pub(in crate::p2p) async fn ensure_capacity(&mut self, target_count: usize) -> Vec<Arc<UdpSocket>> {
        self.last_used = Instant::now();
        let current = self.entries.lock().unwrap().len();
        if current < target_count {
            let need = target_count - current;
            for _ in 0..need {
                if self.shutdown.load(Ordering::SeqCst) {
                    break;
                }
                if let Ok(sock) = UdpSocket::bind("0.0.0.0:0").await {
                    self.insert_socket(Arc::new(sock));
                }
            }
        }
        self.snapshot_sockets(target_count)
    }

    /// 将双向确认失败（假命中）的套接字归还池中，继续保留其 NAT 映射供下一轮使用。
    pub(in crate::p2p) fn return_socket(&mut self, socket: Arc<UdpSocket>) {
        if self.shutdown.load(Ordering::SeqCst) {
            return;
        }
        let current = self.entries.lock().unwrap().len();
        if current >= HARD_SYM_POOL_SIZE {
            return;
        }
        self.last_used = Instant::now();
        self.insert_socket(socket);
    }

    pub(in crate::p2p) fn snapshot_sockets(&self, limit: usize) -> Vec<Arc<UdpSocket>> {
        self.entries
            .lock()
            .unwrap()
            .values()
            .take(limit)
            .map(|e| e.socket.clone())
            .collect()
    }

    /// 长时间无活跃打洞目标时释放所有空闲套接字，节省 FD 与系统资源。
    pub(in crate::p2p) fn cleanup_if_idle(&mut self) {
        if !self.interests.lock().unwrap().is_empty() {
            self.last_used = Instant::now();
            return;
        }
        if self.last_used.elapsed() < SOCKET_POOL_IDLE_TTL {
            return;
        }
        self.clear_all();
    }

    pub(in crate::p2p) fn clear_all(&mut self) {
        let mut map = self.entries.lock().unwrap();
        for (_, entry) in map.drain() {
            entry.stop.store(true, Ordering::SeqCst);
        }
    }

    fn insert_socket(&self, socket: Arc<UdpSocket>) {
        let Ok(local_addr) = socket.local_addr() else {
            return;
        };
        let stop = Arc::new(AtomicBool::new(false));
        {
            let mut map = self.entries.lock().unwrap();
            if map.contains_key(&local_addr) {
                return;
            }
            map.insert(
                local_addr,
                PoolEntry {
                    socket: socket.clone(),
                    stop: stop.clone(),
                },
            );
        }

        let entries = self.entries.clone();
        let interests = self.interests.clone();
        let cmd_tx = self.cmd_tx.clone();
        let shutdown = self.shutdown.clone();
        tokio::spawn(async move {
            let mut buf = [0u8; 2048];
            let mut tick = tokio::time::interval(Duration::from_millis(250));
            loop {
                if stop.load(Ordering::SeqCst) || shutdown.load(Ordering::SeqCst) {
                    break;
                }
                tokio::select! {
                    res = socket.recv_from(&mut buf) => {
                        match res {
                            Ok((n, src)) => {
                                if n < 22 {
                                    continue;
                                }
                                let mut sid = [0u8; 16];
                                sid.copy_from_slice(&buf[6..22]);
                                let interest = interests.lock().unwrap().get(&sid).cloned();
                                let Some(interest) = interest else {
                                    continue;
                                };
                                let Some((pkt_type, probe)) = verify_probe_packet(
                                    &buf[..n],
                                    &interest.session_id,
                                    &interest.peer_pubkey,
                                    &interest.my_pubkey,
                                    interest.expected_role,
                                    interest.known_peer_eph.as_deref(),
                                ) else {
                                    continue;
                                };
                                // 命中后立即从池中摘出该套接字并停止本读循环，安全交接给 Actor
                                entries.lock().unwrap().remove(&local_addr);
                                let _ = cmd_tx.send(ActorCmd::BirthdayWin {
                                    peer_pubkey: interest.peer_pubkey,
                                    session_id: interest.session_id,
                                    socket,
                                    remote_addr: src,
                                    peer_eph_hex: probe.sender_eph_pubkey,
                                    pkt_type,
                                });
                                return;
                            }
                            Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {
                                continue;
                            }
                            Err(_) => {
                                break;
                            }
                        }
                    }
                    _ = tick.tick() => {
                        if stop.load(Ordering::SeqCst) || shutdown.load(Ordering::SeqCst) {
                            break;
                        }
                    }
                }
            }
            entries.lock().unwrap().remove(&local_addr);
        });
    }
}

impl Drop for PersistentUdpSocketPool {
    fn drop(&mut self) {
        self.clear_all();
    }
}
