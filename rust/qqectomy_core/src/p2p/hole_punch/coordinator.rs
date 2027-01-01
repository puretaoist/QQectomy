//! EasyTier 风格 UDP 打洞编排器：
//! - 整合 NAT 角色矩阵、持久化多套接字池与跨轮断点续扫喷包；
//! - `Sym -> Cone` / `EasySym <-> EasySym` 复用持久化套接字池跨越 Nostr 延迟窗口分批保活重探。

use super::super::protocol::NatType;
use super::super::session::build_probe_packet;
use super::super::stun::{peer_public_ipv4, route_uses_virtual_tun};
use super::super::{P2pActor, PKT_PROBE};
use super::nat_matrix::{resolve_punch_method, PunchMethod};
use super::port_spray::{
    build_easy_symmetric_ports, spawn_resumable_spray, RANDOM_SPRAY_PORTS_PER_ROUND,
};
use super::socket_array::{PunchInterest, EASY_SYM_POOL_SIZE, HARD_SYM_POOL_SIZE};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

impl P2pActor {
    /// 启动非对称 / 双 EasySymmetric NAT 打洞（跨轮复用持久化 Socket 池与断点续扫游标）。
    pub(in crate::p2p) async fn maybe_start_asymmetric_punch(&mut self, peer_pubkey: &str) {
        let local_nat = self.nat_type_v4;
        let (sid, my_eph_hex, initiator, peer_nat, peer_pub_v4, peer_pub_ips, known_peer_eph) = {
            let Some(sess) = self.sessions_by_peer.get(peer_pubkey) else {
                return;
            };
            if sess.connected || sess.punch_started {
                return;
            }
            let peer_nat = sess.peer_nat_type.unwrap_or(NatType::Unknown);
            let Some(peer_pub_v4) = sess
                .peer_srflx_v4
                .or_else(|| peer_public_ipv4(&sess.candidates))
            else {
                return;
            };
            if route_uses_virtual_tun(peer_pub_v4) {
                return;
            }
            (
                sess.session_id,
                sess.my_eph.pubkey_hex(),
                sess.initiator,
                peer_nat,
                peer_pub_v4,
                sess.peer_public_ipv4s.clone(),
                sess.peer_eph_hex.clone(),
            )
        };

        let method = resolve_punch_method(local_nat, peer_nat);
        if matches!(method, PunchMethod::ConeToCone | PunchMethod::Incompatible) {
            return;
        }

        let Some(probe_pkt) = build_probe_packet(
            &self.keys,
            &sid,
            &my_eph_hex,
            peer_pubkey,
            initiator,
            PKT_PROBE,
        ) else {
            return;
        };

        let cancel = Arc::new(AtomicBool::new(false));
        if let Some(sess) = self.sessions_by_peer.get_mut(peer_pubkey) {
            sess.punch_started = true;
            sess.punch_cancel = Some(cancel.clone());
        } else {
            return;
        }
        let shutdown = self.shutdown_flag.clone();
        let sym_lock = self.sym_punch_lock.clone();

        match method {
            PunchMethod::ConeToSym => {
                let mut peer_ips = vec![peer_pub_v4.ip()];
                for ip in peer_pub_ips {
                    if !peer_ips.contains(&ip) {
                        peer_ips.push(ip);
                    }
                }
                let prefix_ports = match peer_nat {
                    NatType::EasySymmetric { stride } => {
                        build_easy_symmetric_ports(peer_pub_v4.port(), stride)
                    }
                    _ => Vec::new(),
                };
                let start_idx = self
                    .port_spray
                    .take_round_slice(peer_pubkey, RANDOM_SPRAY_PORTS_PER_ROUND);
                let shuffled_ports = self.port_spray.shuffled_ports();
                spawn_resumable_spray(
                    self.socket.clone(),
                    peer_ips,
                    prefix_ports,
                    shuffled_ports,
                    start_idx,
                    RANDOM_SPRAY_PORTS_PER_ROUND,
                    probe_pkt,
                    sym_lock,
                    cancel,
                    shutdown,
                );
            }
            PunchMethod::SymToCone | PunchMethod::EasySymToEasySym => {
                let is_easy_pair = method == PunchMethod::EasySymToEasySym;
                let pool_count = if is_easy_pair {
                    EASY_SYM_POOL_SIZE
                } else {
                    HARD_SYM_POOL_SIZE
                };
                let expected_role = if initiator { 2 } else { 1 };
                self.socket_pool.register_interest(PunchInterest {
                    peer_pubkey: peer_pubkey.to_owned(),
                    session_id: sid,
                    my_pubkey: self.keys.pubkey_hex(),
                    expected_role,
                    known_peer_eph,
                });
                let sockets = self.socket_pool.ensure_capacity(pool_count).await;
                if sockets.is_empty() {
                    self.socket_pool.unregister_interest(&sid);
                    return;
                }

                let target_addrs: Vec<SocketAddr> = if is_easy_pair {
                    let stride = match peer_nat {
                        NatType::EasySymmetric { stride } if stride != 0 => stride,
                        _ => 1,
                    };
                    let mut addrs = Vec::with_capacity(4);
                    // 聚焦对端新开 25 套接字后的核心偏移窗口（base + stride*12 / *20 / *28）
                    for offset in [12i32, 20, 28] {
                        let p = (peer_pub_v4.port() as i32) + stride * offset;
                        if (1024..=65535).contains(&p) {
                            addrs.push(SocketAddr::new(peer_pub_v4.ip(), p as u16));
                        }
                    }
                    if addrs.is_empty() {
                        addrs.push(peer_pub_v4);
                    }
                    addrs
                } else {
                    vec![peer_pub_v4]
                };

                tokio::spawn(async move {
                    // try_cone_before_sym 抢跑等待：先让主套接字 250ms 直探，成功则零额外开销
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    if cancel.load(Ordering::SeqCst) || shutdown.load(Ordering::SeqCst) {
                        return;
                    }
                    let _guard = sym_lock.lock_owned().await;
                    if cancel.load(Ordering::SeqCst) || shutdown.load(Ordering::SeqCst) {
                        return;
                    }
                    // 持久化套接字池跨 Nostr 延迟窗口分批保活重探（覆盖 0~6s 窗口，每轮 14 只分批节流）
                    for delay_ms in [0u64, 350, 550, 800, 900, 1000, 1200] {
                        if delay_ms > 0 {
                            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                        }
                        if cancel.load(Ordering::SeqCst) || shutdown.load(Ordering::SeqCst) {
                            return;
                        }
                        for chunk in sockets.chunks(14) {
                            if cancel.load(Ordering::SeqCst) || shutdown.load(Ordering::SeqCst) {
                                return;
                            }
                            for s in chunk {
                                for &dst in &target_addrs {
                                    let _ = s.send_to(&probe_pkt, dst).await;
                                }
                            }
                            tokio::time::sleep(Duration::from_millis(15)).await;
                        }
                    }
                });
            }
            PunchMethod::ConeToCone | PunchMethod::Incompatible => {}
        }
    }
}
