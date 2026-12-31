//! P2P 加密信令协商（Offer/Answer/Trickle Candidates）、EasyTier 风格非对称 NAT 打洞与 UDP 分发。

use super::*;

/// 无放回全端口空间洗牌（1024..=65535），供多轮生日打洞按游标严格不重复扫描。
pub(super) fn build_shuffled_port_pool() -> Vec<u16> {
    let mut ports: Vec<u16> = (1024u16..=65535u16).collect();
    let mut rng_buf = [0u8; 4];
    for i in (1..ports.len()).rev() {
        OsRng.fill_bytes(&mut rng_buf);
        let j = (u32::from_le_bytes(rng_buf) as usize) % (i + 1);
        ports.swap(i, j);
    }
    ports
}

/// EasySymmetric 方向性 50 端口预扫列表：先按实测步长方向顺扫 50 个预测端口，再补小范围邻域（±6）。
pub(super) fn build_easy_symmetric_ports(base_port: u16, stride: i32) -> Vec<u16> {
    let base = base_port as i32;
    let stride_eff = if stride == 0 { 1 } else { stride };
    let mut ports = Vec::with_capacity(64);
    for k in 1..=50 {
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
    ports
}

/// 节流喷射多轮无放回端口（覆盖多公网 IPv4 出口池，每端口 1ms 节流防家用路由器丢包）。
#[allow(clippy::too_many_arguments)]
fn spawn_non_repeating_spray(
    sock: Arc<UdpSocket>,
    peer_ips: Vec<IpAddr>,
    prefix_ports: Vec<u16>,
    probe_pkt: Vec<u8>,
    sym_lock: Arc<tokio::sync::Mutex<()>>,
    cancel: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
) {
    tokio::spawn(async move {
        // try_cone_before_sym 抢跑窗口：先给主套接字 250ms 让 FullCone / UPnP / LAN / IPv6 1 RTT 直接成链
        tokio::time::sleep(Duration::from_millis(250)).await;
        if cancel.load(Ordering::SeqCst) || shutdown.load(Ordering::SeqCst) {
            return;
        }
        let _guard = sym_lock.lock_owned().await;
        if cancel.load(Ordering::SeqCst) || shutdown.load(Ordering::SeqCst) {
            return;
        }
        let deadline = Instant::now() + Duration::from_millis(5500);

        // 1. 若有 EasySymmetric 50 端口方向预测列表，先发 2 轮低流量预扫（仅为随机扫的 1/20）
        if !prefix_ports.is_empty() {
            for _round in 0..2 {
                if Instant::now() >= deadline
                    || cancel.load(Ordering::SeqCst)
                    || shutdown.load(Ordering::SeqCst)
                {
                    return;
                }
                for chunk in prefix_ports.chunks(16) {
                    if Instant::now() >= deadline
                        || cancel.load(Ordering::SeqCst)
                        || shutdown.load(Ordering::SeqCst)
                    {
                        return;
                    }
                    for &port in chunk {
                        for &ip in &peer_ips {
                            let _ = sock.send_to(&probe_pkt, SocketAddr::new(ip, port)).await;
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(16)).await;
                }
                tokio::time::sleep(Duration::from_millis(80)).await;
            }
        }

        // 2. 无放回洗牌全端口空间按游标分轮扫描（每轮 700 端口，3 轮覆盖 2100 个严格不同端口，配合对端 84 socket 达 ~93% 命中率）
        let pool = build_shuffled_port_pool();
        let mut cursor = 0usize;
        for round in 0..3 {
            let round_budget = if round < 2 { 700 } else { 500 };
            let end = (cursor + round_budget).min(pool.len());
            for &port in &pool[cursor..end] {
                if Instant::now() >= deadline
                    || cancel.load(Ordering::SeqCst)
                    || shutdown.load(Ordering::SeqCst)
                {
                    return;
                }
                for &ip in &peer_ips {
                    let _ = sock.send_to(&probe_pkt, SocketAddr::new(ip, port)).await;
                }
                // 1ms 节流避免突发千包触发路由/Wi-Fi anti-flood 丢包
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            cursor = end;
            if cursor >= pool.len() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    });
}

impl P2pActor {
    pub(super) fn build_signal(
        &self,
        session_id: String,
        kind: SignalKind,
        eph_hex: String,
    ) -> P2pSignalEnvelope {
        P2pSignalEnvelope {
            v: P2P_PROTOCOL_VERSION,
            session_id,
            kind,
            ephemeral_pubkey_hex: eph_hex,
            candidates: self.all_candidates(),
            capabilities: default_capabilities(),
            ts: now_unix_secs(),
            error_code: None,
            nat_type: self.signal_nat_type(),
        }
    }

    pub(super) fn trickle_candidates_to_handshaking(&mut self) {
        let now = Instant::now();
        // 200ms 防抖：多个 STUN 响应集中到达时合并为 1 条 Candidates，避免刷爆 Nostr 中继限流
        if self
            .last_trickle_at
            .is_some_and(|last| now.saturating_duration_since(last) < Duration::from_millis(200))
        {
            return;
        }
        self.last_trickle_at = Some(now);
        for sess in self.sessions_by_peer.values().filter(|s| !s.connected) {
            let env = self.build_signal(
                sess.session_id_hex(),
                SignalKind::Candidates,
                sess.my_eph.pubkey_hex(),
            );
            let _ = self.outbound_signal_tx.send(OutboundSignal {
                peer_pubkey: sess.peer_pubkey.clone(),
                envelope: env,
            });
        }
    }

    /// EasyTier 风格非对称 / 双 EasySymmetric NAT 打洞：
    /// - 250ms 抢跑窗口优先让 Cone/UPnP/LAN/IPv6 主通道直接成链；
    /// - 全局 `sym_punch_lock` 串行化对称打洞，防止多联系人并发上线打爆 NAT conntrack 表；
    /// - Cone → HardSym：3 轮无放回洗牌扫描 + 1ms 节流 + 多公网 IPv4 覆盖；
    /// - HardSym → Cone：84 套接字跨轮保活 + 跨 Nostr 延迟多次重探；
    /// - EasySym ↔ EasySym：双端 25 套接字互打预测偏移窗口（攻克双端 4G/5G 顺序 CGNAT）。
    pub(super) fn maybe_start_asymmetric_punch(&mut self, peer_pubkey: &str) {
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
        let Some(peer_pub_v4) = sess
            .peer_srflx_v4
            .or_else(|| peer_public_ipv4(&sess.candidates))
        else {
            return;
        };
        // 防 Windows Clash/VPN TUN 自环：若目标路由落入虚拟网卡则不发无效打洞包
        if route_uses_virtual_tun(peer_pub_v4) {
            return;
        }

        let is_cone_to_sym = local_nat == NatType::Cone && peer_nat.is_symmetric();
        let is_sym_to_cone = local_nat.is_symmetric() && peer_nat == NatType::Cone;
        let is_easy_sym_pair = matches!(local_nat, NatType::EasySymmetric { .. })
            && matches!(peer_nat, NatType::EasySymmetric { .. });
        if !is_cone_to_sym && !is_sym_to_cone && !is_easy_sym_pair {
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
        let sym_lock = self.sym_punch_lock.clone();

        if is_cone_to_sym {
            let sock = self.socket.clone();
            let mut peer_ips = vec![peer_pub_v4.ip()];
            for &ip in &sess.peer_public_ipv4s {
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
            spawn_non_repeating_spray(
                sock,
                peer_ips,
                prefix_ports,
                probe_pkt,
                sym_lock,
                cancel,
                shutdown,
            );
        } else if is_sym_to_cone || is_easy_sym_pair {
            let sid = sess.session_id;
            let expected_peer = sess.peer_pubkey.clone();
            let my_pk = self.keys.pubkey_hex();
            let expected_role = if sess.initiator { 2 } else { 1 };
            let known_peer_eph = sess.peer_eph_hex.clone();
            let cmd_tx = self.cmd_tx.clone();
            // HardSym → Cone 开 84 套接字保活（控制 conntrack 占用）；双 EasySym 各开 25 套接字互打预测偏移窗口
            let socket_count = if is_easy_sym_pair { 25usize } else { 84usize };
            let target_addrs: Vec<SocketAddr> = if is_easy_sym_pair {
                let stride = match peer_nat {
                    NatType::EasySymmetric { stride } if stride != 0 => stride,
                    _ => 1,
                };
                let mut addrs = Vec::with_capacity(4);
                // 聚焦对端新开 25 套接字后的核心端口窗口（base + stride*12 / *20 / *28）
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
                // try_cone_before_sym 抢跑等待：若主套接字 250ms 内已直连成功，零额外套接字开销
                tokio::time::sleep(Duration::from_millis(250)).await;
                if cancel.load(Ordering::SeqCst) || shutdown.load(Ordering::SeqCst) {
                    return;
                }
                let _guard = sym_lock.lock_owned().await;
                if cancel.load(Ordering::SeqCst) || shutdown.load(Ordering::SeqCst) {
                    return;
                }
                let mut sockets = Vec::with_capacity(socket_count);
                for _ in 0..socket_count {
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
                                Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {
                                    continue;
                                }
                                Err(_) => {
                                    tokio::time::sleep(Duration::from_millis(10)).await;
                                }
                            }
                        }
                    }));
                }
                drop(win_tx);

                // 84/25 套接字跨轮保活并跨越 Nostr 延迟窗口分批重探（0 / 350 / 900 / 1700 / 2600 / 3600ms）
                let resend_sockets = sockets.clone();
                let resend_pkt = probe_pkt;
                let resend_cancel = cancel.clone();
                let resend_shutdown = shutdown.clone();
                let resend_handle = tokio::spawn(async move {
                    for delay_ms in [0u64, 350, 550, 800, 900, 1000] {
                        if delay_ms > 0 {
                            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                        }
                        if resend_cancel.load(Ordering::SeqCst)
                            || resend_shutdown.load(Ordering::SeqCst)
                        {
                            return;
                        }
                        for chunk in resend_sockets.chunks(14) {
                            if resend_cancel.load(Ordering::SeqCst)
                                || resend_shutdown.load(Ordering::SeqCst)
                            {
                                return;
                            }
                            for s in chunk {
                                for &dst in &target_addrs {
                                    let _ = s.send_to(&resend_pkt, dst).await;
                                }
                            }
                            tokio::time::sleep(Duration::from_millis(15)).await;
                        }
                    }
                });

                let deadline = tokio::time::sleep(Duration::from_secs(6));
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

    pub(super) async fn on_birthday_win(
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
            configure_udp_socket(&socket);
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

            // 为胜出套接字挂载批量读循环，忽略 Windows WSAECONNRESET，致命退出时主动通知 Actor 清理会话
            let reader_sock = socket.clone();
            let reader_cmd_tx = self.cmd_tx.clone();
            let reader_peer = peer_pubkey.clone();
            let reader_shutdown = self.shutdown_flag.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65535];
                let mut check = tokio::time::interval(Duration::from_millis(250));
                let mut consecutive_errs: u32 = 0;
                let mut fatal_exit = false;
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
                                    let mut packets = Vec::with_capacity(8);
                                    packets.push((buf[..n].to_vec(), src));
                                    for _ in 0..63 {
                                        match reader_sock.try_recv_from(&mut buf) {
                                            Ok((m, s2)) => packets.push((buf[..m].to_vec(), s2)),
                                            Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => continue,
                                            Err(_) => break,
                                        }
                                    }
                                    if reader_cmd_tx.send(ActorCmd::AuxBatch {
                                        peer_pubkey: reader_peer.clone(),
                                        session_id,
                                        packets,
                                    }).is_err() {
                                        break;
                                    }
                                }
                                Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {
                                    continue;
                                }
                                Err(_) => {
                                    consecutive_errs = consecutive_errs.saturating_add(1);
                                    if consecutive_errs >= 20 {
                                        fatal_exit = true;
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
                if fatal_exit && !aux_cancel.load(Ordering::SeqCst) && !reader_shutdown.load(Ordering::SeqCst) {
                    let _ = reader_cmd_tx.send(ActorCmd::AuxClosed {
                        peer_pubkey: reader_peer,
                        session_id,
                    });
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
            // 额外补发 2 次 PROBE_ACK，防止单包丢失导致 Cone 端不知晓胜出端口而单边超时
            let sock2 = socket.clone();
            tokio::spawn(async move {
                for wait in [40u64, 50] {
                    tokio::time::sleep(Duration::from_millis(wait)).await;
                    let _ = sock2.send_to(&pkt, remote_addr).await;
                }
            });
        }
        self.publish_status();
        self.kick_outgoing_offers(&peer_pubkey).await;
    }

    pub(super) async fn send_probe_burst(&self, sess: &PeerSession, pkt_type: u8) {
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
            if !route_uses_virtual_tun(addr) {
                let _ = self.send_raw_to(&pkt, addr, sess.aux_socket.as_ref()).await;
            }
        }
        for &c in &sess.candidates {
            if Some(c) != sess.remote_addr && !route_uses_virtual_tun(c) {
                let _ = self.send_raw_to(&pkt, c, sess.aux_socket.as_ref()).await;
            }
        }
    }

    pub(super) async fn on_connect_peer(
        &mut self,
        peer_pubkey: String,
        timeout: Duration,
        reply: oneshot::Sender<Result<(), P2pError>>,
    ) {
        // 即使调用方（如小图 2s 降级）只等 2s，会话本体仍保留完整打洞窗口，方便后续消息秒走直连
        let min_session_timeout = Duration::from_millis(self.config.timeout_ms.clamp(4000, 10_000));
        let session_timeout = timeout.max(min_session_timeout);
        if let Some(sess) = self.sessions_by_peer.get_mut(&peer_pubkey) {
            if !sess.connected && sess.last_activity.elapsed() < sess.connect_timeout {
                sess.connect_timeout = sess.connect_timeout.max(session_timeout);
                sess.connect_waiters.retain(|w| !w.is_closed());
                sess.connect_waiters.push(reply);
                return;
            }
            if sess.connected && sess.last_activity.elapsed() < Duration::from_secs(P2P_IDLE_SECS) {
                let _ = reply.send(Ok(()));
                return;
            }
        }
        let session_id = random_session_id();
        let my_eph = EchoKeyPair::generate();
        let env = self.build_signal(hex::encode(session_id), SignalKind::Offer, my_eph.pubkey_hex());

        let mut sess = PeerSession::new(
            peer_pubkey.clone(),
            session_id,
            true,
            my_eph,
            session_timeout,
        );
        sess.connect_waiters.push(reply);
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

    pub(super) async fn on_signal(&mut self, from_pubkey: String, env: P2pSignalEnvelope) {
        let now = now_unix_secs();
        if env.v != P2P_PROTOCOL_VERSION || env.ts.abs_diff(now) > 90 {
            return;
        }
        let Some(sid) = parse_session_id_hex(&env.session_id) else {
            return;
        };
        // 同时接收 IPv4 与 IPv6 候选地址（双栈优先直连），并显式提取 STUN Srflx 公网 IPv4
        let parsed_cands: Vec<SocketAddr> = env
            .candidates
            .iter()
            .filter_map(|c| c.addr.parse::<SocketAddr>().ok())
            .collect();
        let srflx_v4s: Vec<SocketAddr> = env
            .candidates
            .iter()
            .filter(|c| c.kind == CandidateKind::Srflx)
            .filter_map(|c| c.addr.parse::<SocketAddr>().ok())
            .filter(|a| match a {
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
            .collect();
        let srflx_v4 = srflx_v4s.first().copied();
        let peer_pub_ips: Vec<IpAddr> = {
            let mut ips = Vec::new();
            for a in &srflx_v4s {
                if !ips.contains(&a.ip()) {
                    ips.push(a.ip());
                }
            }
            ips
        };

        match env.kind {
            SignalKind::Offer => {
                // 同一轮握手不重复生成密钥，历史信令不能覆盖更新的会话（同对端时钟比较）。
                self.recent_offers
                    .retain(|(_, _, ts)| ts.abs_diff(now) <= 90);
                if self
                    .recent_offers
                    .iter()
                    .any(|(peer, seen, ts)| peer == &from_pubkey && (*seen == sid || *ts > env.ts))
                {
                    return;
                }
                if self.recent_offers.len() >= 512 {
                    self.recent_offers.pop_front();
                }
                self.recent_offers
                    .push_back((from_pubkey.clone(), sid, env.ts));
                let has_active_transfer = self
                    .outgoing_transfers
                    .values()
                    .any(|t| t.peer_pubkey == from_pubkey && t.accepted)
                    || self
                        .incoming_transfers
                        .values()
                        .any(|t| t.peer_pubkey == from_pubkey);
                // 保护正在活跃通信/传输的已连会话不被迟到的重复 Offer 顶掉；同时放宽跨机时钟偏差（30s）
                let mut glare_resend: Option<(String, String)> = None;
                if let Some(existing) = self.sessions_by_peer.get_mut(&from_pubkey) {
                    if existing.session_id == sid {
                        return;
                    }
                    if existing.connected {
                        // 仅拒绝更早时间戳的迟到 Offer，以及正在传文件时的并发重复 Offer；
                        // 允许对端在同秒断线重连后携带新 session_id 立即重建会话。
                        let peer_older = existing
                            .peer_offer_ts
                            .is_some_and(|prev| env.ts < prev);
                        if peer_older
                            || env.ts < existing.last_seen_unix.saturating_sub(30)
                            || (has_active_transfer && env.ts <= existing.last_seen_unix + 5)
                        {
                            return;
                        }
                    }
                    if !existing.connected
                        && existing.initiator
                        && self.keys.pubkey_hex() > from_pubkey
                    {
                        // Glare 胜出方立即补发一次己方 Offer（500ms 节流），避免首条 Offer 丢包后双方僵死
                        let now_inst = Instant::now();
                        if now_inst.saturating_duration_since(existing.last_signal_sent)
                            >= Duration::from_millis(500)
                        {
                            existing.last_signal_sent = now_inst;
                            glare_resend =
                                Some((existing.session_id_hex(), existing.my_eph.pubkey_hex()));
                        }
                        if let Some((win_sid, win_eph)) = glare_resend {
                            let win_env = self.build_signal(win_sid, SignalKind::Offer, win_eph);
                            let _ = self.outbound_signal_tx.send(OutboundSignal {
                                peer_pubkey: from_pubkey,
                                envelope: win_env,
                            });
                        }
                        return;
                    }
                }
                let my_eph = EchoKeyPair::generate();
                let answer = self.build_signal(
                    env.session_id.clone(),
                    SignalKind::Answer,
                    my_eph.pubkey_hex(),
                );
                let default_timeout =
                    Duration::from_millis(self.config.timeout_ms.clamp(4000, 10_000));
                let mut sess =
                    PeerSession::new(from_pubkey.clone(), sid, false, my_eph, default_timeout);
                sess.peer_nat_type = env.nat_type;
                sess.peer_srflx_v4 = srflx_v4;
                sess.peer_public_ipv4s = peer_pub_ips;
                sess.peer_offer_ts = Some(env.ts);
                sess.candidates = parsed_cands;
                if sess.ensure_keys(&env.ephemeral_pubkey_hex).is_err() {
                    return;
                }
                if let Some(mut old) = self.sessions_by_peer.remove(&from_pubkey) {
                    self.peer_by_session.remove(&old.session_id);
                    sess.connect_waiters.append(&mut old.connect_waiters);
                }
                self.sessions_by_peer.insert(from_pubkey.clone(), sess);
                self.peer_by_session.insert(sid, from_pubkey.clone());
                self.publish_status();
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
                let mut connected_candidates_updated = false;
                if let Some(sess) = self.sessions_by_peer.get_mut(&from_pubkey) {
                    if sess.session_id == sid {
                        matched = true;
                        // 收到 Answer / Trickle Candidates 后重置握手计时，避免 Nostr 传输延迟吃掉 UDP 打洞窗口
                        if !sess.connected {
                            sess.last_activity = Instant::now();
                        }
                        if env.nat_type.is_some() {
                            sess.peer_nat_type = env.nat_type;
                        }
                        if srflx_v4.is_some() {
                            sess.peer_srflx_v4 = srflx_v4;
                        }
                        for ip in &peer_pub_ips {
                            if !sess.peer_public_ipv4s.contains(ip) {
                                sess.peer_public_ipv4s.push(*ip);
                            }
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
                        } else if env.kind == SignalKind::Candidates && added_cand && sess.tx_cipher.is_some() {
                            if !sess.connected {
                                should_probe = true;
                            } else {
                                connected_candidates_updated = true;
                            }
                        }
                    }
                }
                if should_probe {
                    if let Some(s) = self.sessions_by_peer.get(&from_pubkey) {
                        self.send_probe_burst(s, PKT_PROBE).await;
                    }
                } else if connected_candidates_updated {
                    // 对端切网/NAT 端口变更推来新候选地址时，向新候选主动发探针以反向开洞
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
                    let failed_ids: Vec<(String, String)> = self
                        .outgoing_transfers
                        .iter()
                        .filter(|(_, t)| t.peer_pubkey == from_pubkey)
                        .map(|(tid, _)| (tid.clone(), "对端已关闭 P2P 会话".to_string()))
                        .collect();
                    let timeout_ms = self.config.timeout_ms.clamp(3000, 10_000);
                    self.fail_outgoing_transfers(failed_ids, timeout_ms);
                }
            }
        }
    }

    pub(super) async fn on_udp_packet(&mut self, buf: &[u8], src: SocketAddr, via_aux: bool) {
        // 1. 优先识别 STUN 响应包（IPv4 与 IPv6 均支持）
        if !via_aux && buf.len() >= 20 && buf[4..8] == STUN_MAGIC_COOKIE {
            let mut tx_id = [0u8; 12];
            tx_id.copy_from_slice(&buf[8..20]);
            if let Some((srv_addr, _sent_at)) = self.pending_stun.remove(&tx_id) {
                if let Some(mapped) = parse_stun_binding_response(buf, &tx_id) {
                    // 缓存已实测连通的活跃 STUN 节点，后续稳态保活与跨 socket 步长探测直接复用
                    if !self.active_stun_addrs.contains(&srv_addr) {
                        self.active_stun_addrs.push(srv_addr);
                    }
                    let now = Instant::now();
                    let mut changed = false;
                    let mut pub_addr_changed = false;
                    let mut pub_ip_changed = false;
                    let mut probe_cross_socket: Option<(IpAddr, u16)> = None;
                    match mapped {
                        SocketAddr::V4(_) => {
                            // 切网导致公网 IP 变更时清空旧网络的 STUN 观测，并刷新本机网卡候选
                            if self
                                .public_addr
                                .is_some_and(|prev| prev.ip() != mapped.ip())
                            {
                                self.stun_observations_v4.clear();
                                self.cross_socket_probed = false;
                                pub_ip_changed = true;
                            }
                            if self.public_addr != Some(mapped) {
                                self.public_addr = Some(mapped);
                                changed = true;
                                pub_addr_changed = true;
                            }
                            self.stun_observations_v4.insert(srv_addr, (mapped, now));
                            // 仅使用 6s 内的同轮观测分类 NAT 类型，彻底消除跨轮次 NAT 换端口导致的 HardSymmetric 误判
                            let fresh: HashMap<SocketAddr, SocketAddr> = self
                                .stun_observations_v4
                                .iter()
                                .filter(|(_, (_, ts))| {
                                    now.saturating_duration_since(*ts) < Duration::from_secs(6)
                                })
                                .map(|(&srv, &(addr, _))| (srv, addr))
                                .collect();
                            if fresh.len() >= 2 {
                                let new_nat = classify_nat_type(&fresh);
                                if new_nat != self.nat_type_v4 {
                                    self.nat_type_v4 = new_nat;
                                    changed = true;
                                }
                                if matches!(self.nat_type_v4, NatType::EasySymmetric { .. })
                                    && !self.cross_socket_probed
                                {
                                    probe_cross_socket = Some((mapped.ip(), mapped.port()));
                                }
                            }
                        }
                        SocketAddr::V6(v6) => {
                            if is_global_unicast_ipv6(*v6.ip())
                                && self.public_addr_v6 != Some(mapped)
                            {
                                self.public_addr_v6 = Some(mapped);
                                changed = true;
                                pub_addr_changed = true;
                            }
                        }
                    }
                    if let Some((ip, port)) = probe_cross_socket {
                        self.trigger_cross_socket_stride_probe(ip, port);
                    }
                    if pub_ip_changed && !self.has_explicit_bind {
                        self.refresh_local_candidates();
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
                    // 公网 IP/端口发生漫游变化时，立刻向所有已连对端发送加密 Keepalive + 新候选，维持直连不断线
                    if pub_addr_changed {
                        let connected_peers: Vec<(String, String, String)> = self
                            .sessions_by_peer
                            .values()
                            .filter(|s| s.connected)
                            .map(|s| {
                                (
                                    s.peer_pubkey.clone(),
                                    s.session_id_hex(),
                                    s.my_eph.pubkey_hex(),
                                )
                            })
                            .collect();
                        for (peer, sid_hex, eph_hex) in connected_peers {
                            let _ = self
                                .send_control_frame(&peer, &ControlFrame::Keepalive)
                                .await;
                            let env =
                                self.build_signal(sid_hex, SignalKind::Candidates, eph_hex);
                            let _ = self.outbound_signal_tx.send(OutboundSignal {
                                peer_pubkey: peer,
                                envelope: env,
                            });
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
                        // 直接回包给已验签的 src（即使已 connected 也不丢弃来自新 NAT 端口的探针回执）
                        if let Some(ack_pkt) = build_probe_packet(
                            &self.keys,
                            &sess.session_id,
                            &sess.my_eph.pubkey_hex(),
                            &sess.peer_pubkey,
                            sess.initiator,
                            PKT_PROBE_ACK,
                        ) {
                            let _ = self.send_raw_to(&ack_pkt, src, sess.aux_socket.as_ref()).await;
                        }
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
                                sess.tx_since_rx = None;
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

    pub(super) async fn on_send_text(
        &mut self,
        peer_pubkey: String,
        msg: P2pChatText,
        reply: oneshot::Sender<Result<(), P2pError>>,
    ) {
        if reply.is_closed() {
            return;
        }
        if self.pending_text_acks.len() >= 512 {
            let _ = reply.send(Err(P2pError::Io("P2P 文字队列已满".to_owned())));
            return;
        }
        // 幂等回执/媒体补拉允许 1 次 UDP 重试，其余有副作用的社交控制包仍只发 1 次避免重复执行
        let retries = if msg.body.starts_with(crate::social::SOCIAL_CTRL_PREFIX) {
            if msg.body.contains("\"DeliveryReceipt\"") || msg.body.contains("\"MediaFetch\"") {
                TEXT_RETRY_MS.len().saturating_sub(1)
            } else {
                TEXT_RETRY_MS.len()
            }
        } else {
            0
        };
        let mid = msg.message_id.clone();
        let frame = ControlFrame::ChatText(msg.clone());
        match self.send_control_frame(&peer_pubkey, &frame).await {
            Ok(()) => {
                self.pending_text_acks.insert(
                    (peer_pubkey, mid),
                    PendingText {
                        msg,
                        reply,
                        started: Instant::now(),
                        retries,
                    },
                );
            }
            Err(e) => {
                let _ = reply.send(Err(e));
            }
        }
    }
}
