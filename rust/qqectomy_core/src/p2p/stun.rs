//! RFC 5389 双栈 STUN 地址发现、多网卡局域网/IPv6 探测、NAT 类型分类与状态快照发布。

use super::*;
use futures_util::future::join_all;

pub(super) const STUN_MAGIC_COOKIE: [u8; 4] = [0x21, 0x12, 0xA4, 0x42];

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

/// 过滤 Clash / VPN TUN 虚拟网段（198.18.0.0/15，Fake-IP 段）。
pub(super) fn is_virtual_tun_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    octets[0] == 198 && (octets[1] == 18 || octets[1] == 19)
}

/// 过滤 RFC 6598 运营商级 NAT / Tailscale 内网共享地址段（100.64.0.0/10），防止非对称打洞错打不可达地址。
pub(super) fn is_cgnat_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    octets[0] == 100 && (octets[1] & 0xC0) == 64
}

/// 检测发往目标 IPv4 的 OS 路由是否落入 Clash/VPN Fake-IP TUN 虚拟网卡（198.18.0.0/15），防止打洞自环。
pub(super) fn route_uses_virtual_tun(target: SocketAddr) -> bool {
    let SocketAddr::V4(_) = target else {
        return false;
    };
    let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0") else {
        return false;
    };
    if sock.connect(target).is_err() {
        return false;
    }
    match sock.local_addr() {
        Ok(SocketAddr::V4(v4)) => is_virtual_tun_ipv4(*v4.ip()),
        _ => false,
    }
}

/// 探测本机多网卡真实局域网/公网出网 IPv4（UDP connect 仅查询路由表，不发送任何数据包）。
pub(super) fn detect_local_ipv4s() -> Vec<Ipv4Addr> {
    let mut out = Vec::new();
    for target in [
        "192.168.0.1:80",
        "192.168.1.1:80",
        "192.168.2.1:80",
        "192.168.3.1:80",
        "192.168.31.1:80",
        "192.168.50.1:80",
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
pub(super) fn is_global_unicast_ipv6(ip: Ipv6Addr) -> bool {
    !ip.is_loopback()
        && !ip.is_unspecified()
        && !ip.is_multicast()
        && (ip.segments()[0] & 0xe000) == 0x2000
}

/// 探测本机全球单播 IPv6 出网地址（UDP connect 仅查询路由表，不发包）。
pub(super) fn detect_local_ipv6s() -> Vec<Ipv6Addr> {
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
pub(super) fn classify_nat_type(observations_v4: &HashMap<SocketAddr, SocketAddr>) -> NatType {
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

pub(super) fn classify_path_kind(
    remote_addr: Option<SocketAddr>,
    has_aux_socket: bool,
) -> &'static str {
    match remote_addr {
        Some(SocketAddr::V6(_)) => "ipv6",
        Some(SocketAddr::V4(v4)) => {
            let ip = v4.ip();
            if ip.is_private() || ip.is_loopback() || is_cgnat_ipv4(*ip) {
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

pub(super) fn peer_public_ipv4(candidates: &[SocketAddr]) -> Option<SocketAddr> {
    candidates.iter().copied().find(|addr| match addr {
        SocketAddr::V4(v4) => {
            let ip = *v4.ip();
            !ip.is_private()
                && !ip.is_loopback()
                && !ip.is_link_local()
                && !ip.is_unspecified()
                && !is_virtual_tun_ipv4(ip)
                && !is_cgnat_ipv4(ip)
        }
        SocketAddr::V6(_) => false,
    })
}

pub(super) async fn recv_optional_udp(
    sock: Option<&Arc<UdpSocket>>,
    buf: &mut [u8],
) -> std::io::Result<(usize, SocketAddr)> {
    match sock {
        Some(s) => s.recv_from(buf).await,
        None => std::future::pending().await,
    }
}

impl P2pActor {
    pub(super) fn refresh_local_candidates(&mut self) {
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

    pub(super) fn has_global_ipv6(&self) -> bool {
        !self.local_cands_v6.is_empty() || self.public_addr_v6.is_some()
    }

    pub(super) fn status_nat_type_str(&self) -> &'static str {
        if self.nat_type_v4 != NatType::Unknown {
            self.nat_type_v4.as_status_str()
        } else if self.has_global_ipv6() {
            "ipv6_only"
        } else {
            self.nat_type_v4.as_status_str()
        }
    }

    /// 供信令协商使用的 NAT 类型：只报告真实 IPv4 NAT 分类，
    /// 绝不因本机存在公网 IPv6 就把 IPv4 错报成 Open，避免阻断 IPv4 对称打洞。
    pub(super) fn signal_nat_type(&self) -> Option<NatType> {
        (self.nat_type_v4 != NatType::Unknown).then_some(self.nat_type_v4)
    }

    pub(super) fn all_candidates(&self) -> Vec<P2pCandidate> {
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
        // 多出口 IPv4 CGNAT 场景下补充观测到的其余公网 Srflx 候选，供对端非对称打洞覆盖全部出口 IP
        for &(mapped, _) in self.stun_observations_v4.values() {
            let s = mapped.to_string();
            if !out.iter().any(|c| c.addr == s) {
                out.push(P2pCandidate {
                    kind: CandidateKind::Srflx,
                    addr: s,
                    priority: 95,
                });
            }
        }
        out
    }

    pub(super) fn publish_status(&self) {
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
                rtt_ms: s.health.rtt_ms_rounded(),
                loss_rate_pct: s.health.loss_rate_pct(),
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
            nat_type: self.status_nat_type_str().to_string(),
            strict_proxy_privacy: false,
            active_peers,
        };
        *self.status_snapshot.lock().unwrap() = st.clone();
        (self.on_status)(st);
    }

    /// 在后台并发解析 STUN 服务器（单台 2s 超时），绝不阻塞 Actor 主循环。
    pub(super) fn trigger_stun_queries(&mut self) {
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
                        let mut v4_picked = 0usize;
                        let mut v6_picked = false;
                        for addr in addrs {
                            if addr.is_ipv4() && v4_picked < 2 {
                                found.push(addr);
                                v4_picked += 1;
                            } else if has_v6 && addr.is_ipv6() && !v6_picked {
                                found.push(addr);
                                v6_picked = true;
                            }
                            if v4_picked >= 2 && (!has_v6 || v6_picked) {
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

    pub(super) async fn send_stun_requests_to_cached(&mut self) {
        let now = Instant::now();
        self.last_stun_keepalive = now;
        // 清理超过 6s 的旧轮次 STUN 观测，防止 NAT 端口自然轮换后混入旧端口把 Cone 误判为 HardSymmetric
        self.stun_observations_v4
            .retain(|_, (_, ts)| now.saturating_duration_since(*ts) < Duration::from_secs(6));
        let discovering = self.public_addr.is_none() || self.nat_type_v4 == NatType::Unknown;
        // 稳态保活优先只打已测通的活跃 STUN 节点（最多 4 台），冷启动/未知 NAT 阶段双发防移动网单包丢失
        let targets: Vec<SocketAddr> = if !discovering && !self.active_stun_addrs.is_empty() {
            self.active_stun_addrs.iter().take(4).copied().collect()
        } else {
            self.resolved_stun_addrs.clone()
        };
        let repeat = if discovering { 2 } else { 1 };
        for srv_addr in targets {
            for _ in 0..repeat {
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
                    self.pending_stun.insert(tx_id, (srv_addr, now));
                }
            }
        }
    }

    /// 跨 Socket 端口步长探测：初判 EasySymmetric 时临时另开 1 个 UDP socket 查活跃 STUN，
    /// 测出真实的新开 socket 端口增减方向（EasyInc / EasyDec），大幅提高 50 端口预扫与双 EasySym 打洞命中率。
    pub(super) fn trigger_cross_socket_stride_probe(&mut self, base_ip: IpAddr, base_port: u16) {
        if self.cross_socket_probed {
            return;
        }
        let Some(srv_addr) = self
            .active_stun_addrs
            .iter()
            .chain(self.resolved_stun_addrs.iter())
            .copied()
            .find(|a| a.is_ipv4())
        else {
            return;
        };
        self.cross_socket_probed = true;
        let cmd_tx = self.cmd_tx.clone();
        tokio::spawn(async move {
            let Ok(sock) = UdpSocket::bind("0.0.0.0:0").await else {
                return;
            };
            let mut tx_id = [0u8; 12];
            OsRng.fill_bytes(&mut tx_id);
            let pkt = build_stun_binding_request(tx_id);
            if sock.send_to(&pkt, srv_addr).await.is_err() {
                return;
            }
            let mut buf = [0u8; 512];
            if let Ok(Ok((n, _))) =
                tokio::time::timeout(Duration::from_secs(2), sock.recv_from(&mut buf)).await
            {
                if let Some(mapped) = parse_stun_binding_response(&buf[..n], &tx_id) {
                    if mapped.ip() == base_ip {
                        let delta = (mapped.port() as i32) - (base_port as i32);
                        if delta != 0 && delta.abs() < 100 {
                            let _ = cmd_tx.send(ActorCmd::CrossSocketStride(delta));
                        }
                    }
                }
            }
        });
    }
}
