//! P2P 加密信令协商（Offer/Answer/Trickle Candidates/Close）、UDP 包分发与 EasyTier 风格三段式双向握手：
//! - 阶段 1（无状态打洞 + Source Observation）：收到 `PKT_PROBE` 锁定真实源地址并回发 `PKT_PROBE_ACK` + 反向 `PKT_PROBE`，
//!   绝不提前标记 `connected = true` 或掐断打洞；
//! - 阶段 2（严格双向确认）：仅收到 `PKT_PROBE_ACK` 或合法解密的 `PKT_DATA` 才确认双向打通并补发加密 `Keepalive`；
//! - 非对称/双对称 NAT 端口喷包与持久化 84/25-Socket 池已解耦至 `p2p/hole_punch/` 子模块。

use super::*;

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

    pub(super) async fn on_birthday_win(
        &mut self,
        peer_pubkey: String,
        session_id: [u8; 16],
        socket: Arc<UdpSocket>,
        remote_addr: SocketAddr,
        peer_eph_hex: String,
        pkt_type: u8,
    ) {
        let bidirectional_confirmed = pkt_type == PKT_PROBE_ACK;
        let (ack_pkt, probe_pkt, valid) = {
            let Some(sess) = self.sessions_by_peer.get_mut(&peer_pubkey) else {
                self.socket_pool.return_socket(socket);
                return;
            };
            if sess.session_id != session_id || sess.connected {
                self.socket_pool.return_socket(socket);
                return;
            }
            if sess.ensure_keys(&peer_eph_hex).is_err() {
                self.socket_pool.return_socket(socket);
                return;
            }
            configure_udp_socket(&socket);
            // 若命中包仅是单向 PROBE，暂不取消打洞也不标 connected；保留 1.5s 双向确认窗口，
            // 超时无 PROBE_ACK/PKT_DATA 回包时在 on_tick 将该 socket 归还持久化池继续打洞
            if let Some(prev_aux) = sess.take_aux_socket() {
                self.socket_pool.return_socket(prev_aux);
            }
            let aux_cancel = Arc::new(AtomicBool::new(false));
            sess.aux_socket = Some(socket.clone());
            sess.aux_cancel = Some(aux_cancel.clone());
            sess.remote_addr = Some(remote_addr);
            if !sess.candidates.contains(&remote_addr) {
                sess.candidates.push(remote_addr);
            }
            if bidirectional_confirmed {
                sess.cancel_punch();
                sess.notify_connected();
            } else {
                sess.aux_confirm_deadline = Some(Instant::now() + Duration::from_millis(1500));
            }

            // 为胜出套接字挂载批量读循环，并保存句柄以便归还持久化池时 0ms 立即中止，彻底消除双 recv_from 竞态
            let reader_sock = socket.clone();
            let reader_cmd_tx = self.cmd_tx.clone();
            let reader_peer = peer_pubkey.clone();
            let reader_shutdown = self.shutdown_flag.clone();
            let reader_handle = tokio::spawn(async move {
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
                if fatal_exit
                    && !aux_cancel.load(Ordering::SeqCst)
                    && !reader_shutdown.load(Ordering::SeqCst)
                {
                    let _ = reader_cmd_tx.send(ActorCmd::AuxClosed {
                        peer_pubkey: reader_peer,
                        session_id,
                    });
                }
            });
            sess.aux_reader = Some(reader_handle);

            let ack = build_probe_packet(
                &self.keys,
                &sess.session_id,
                &sess.my_eph.pubkey_hex(),
                &sess.peer_pubkey,
                sess.initiator,
                PKT_PROBE_ACK,
            );
            let probe = (!bidirectional_confirmed).then(|| {
                build_probe_packet(
                    &self.keys,
                    &sess.session_id,
                    &sess.my_eph.pubkey_hex(),
                    &sess.peer_pubkey,
                    sess.initiator,
                    PKT_PROBE,
                )
            });
            (ack, probe.flatten(), true)
        };

        if !valid {
            return;
        }
        if let Some(pkt) = ack_pkt {
            let _ = socket.send_to(&pkt, remote_addr).await;
            if let Some(ref p2) = probe_pkt {
                let _ = socket.send_to(p2, remote_addr).await;
            }
            // 额外补发 2 次 PROBE_ACK（与反向 PROBE），防止单包丢失导致对端不知晓胜出端口
            let sock2 = socket.clone();
            let probe2 = probe_pkt;
            tokio::spawn(async move {
                for wait in [40u64, 50] {
                    tokio::time::sleep(Duration::from_millis(wait)).await;
                    let _ = sock2.send_to(&pkt, remote_addr).await;
                    if let Some(ref p) = probe2 {
                        let _ = sock2.send_to(p, remote_addr).await;
                    }
                }
            });
        }
        if bidirectional_confirmed {
            self.socket_pool.unregister_interest(&session_id);
            self.publish_status();
            self.send_keepalive(&peer_pubkey).await;
            self.kick_outgoing_offers(&peer_pubkey).await;
        }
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
        // 双栈并进：优先对 IPv6 候选发包（同步为家用光猫 IPv6 状态防火墙开洞），再覆盖 IPv4 候选
        for &c in &sess.candidates {
            if c.is_ipv6() && Some(c) != sess.remote_addr {
                let _ = self.send_raw_to(&pkt, c, sess.aux_socket.as_ref()).await;
            }
        }
        for &c in &sess.candidates {
            if c.is_ipv4() && Some(c) != sess.remote_addr && !route_uses_virtual_tun(c) {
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
            self.socket_pool.unregister_interest(&old.session_id);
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
        // 同时接收 IPv4 与 IPv6 候选地址（双栈独立并行），并显式提取 STUN Srflx 公网 IPv4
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
                // 保护活跃已连会话不被迟到 Offer 顶掉；双边同时发起时按 EasyTier 角色矩阵做唯一仲裁
                let my_pk = self.keys.pubkey_hex();
                let my_v4 = self.nat_type_v4;
                if let Some(existing) = self.sessions_by_peer.get_mut(&from_pubkey) {
                    if existing.session_id == sid {
                        return;
                    }
                    if existing.connected {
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
                        && is_glare_winner(&my_pk, &from_pubkey, my_v4, env.nat_type)
                    {
                        // Glare 胜出方顺手吸收对方携带的候选与 NAT 类型，并立即补发己方 Offer（500ms 节流）
                        if env.nat_type.is_some() {
                            existing.peer_nat_type = env.nat_type;
                        }
                        if srflx_v4.is_some() {
                            existing.peer_srflx_v4 = srflx_v4;
                        }
                        for ip in &peer_pub_ips {
                            if !existing.peer_public_ipv4s.contains(ip) {
                                existing.peer_public_ipv4s.push(*ip);
                            }
                        }
                        for a in &parsed_cands {
                            if !existing.candidates.contains(a) {
                                existing.candidates.push(*a);
                            }
                        }
                        let now_inst = Instant::now();
                        let glare_resend = if now_inst
                            .saturating_duration_since(existing.last_signal_sent)
                            >= Duration::from_millis(500)
                        {
                            existing.last_signal_sent = now_inst;
                            Some((existing.session_id_hex(), existing.my_eph.pubkey_hex()))
                        } else {
                            None
                        };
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
                    self.socket_pool.unregister_interest(&old.session_id);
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
                self.maybe_start_asymmetric_punch(&from_pubkey).await;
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
                        } else if env.kind == SignalKind::Candidates
                            && added_cand
                            && sess.tx_cipher.is_some()
                        {
                            if !sess.connected {
                                should_probe = true;
                            } else {
                                connected_candidates_updated = true;
                            }
                        }
                    }
                }
                if should_probe || connected_candidates_updated {
                    if let Some(s) = self.sessions_by_peer.get(&from_pubkey) {
                        self.send_probe_burst(s, PKT_PROBE).await;
                    }
                }
                if matched {
                    self.maybe_start_asymmetric_punch(&from_pubkey).await;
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
                        self.socket_pool.unregister_interest(&old.session_id);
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
        // 1. 优先识别 STUN 响应包（IPv4 与 IPv6 独立解析）
        if !via_aux && buf.len() >= 20 && buf[4..8] == STUN_MAGIC_COOKIE {
            let mut tx_id = [0u8; 12];
            tx_id.copy_from_slice(&buf[8..20]);
            if let Some((srv_addr, _sent_at)) = self.pending_stun.remove(&tx_id) {
                if let Some(mapped) = parse_stun_binding_response(buf, &tx_id) {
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
                                // 借鉴 EasyTier collector.rs：测出任意 Symmetric 时均补做一次同服务器另开端口步长测试
                                if self.nat_type_v4.is_symmetric() && !self.cross_socket_probed {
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
                            self.maybe_start_asymmetric_punch(&peer).await;
                        }
                    }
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
                            self.send_keepalive(&peer).await;
                            let env = self.build_signal(sid_hex, SignalKind::Candidates, eph_hex);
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
                let mut stale_aux_to_return: Option<Arc<UdpSocket>> = None;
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
                    // EasyTier 三段式双向确认 + Source Observation：
                    // - 仅收到 PKT_PROBE 只代表“对端 -> 本端”单向可达：锁定观测到的真实源地址 src 并加入优先候选，
                    //   立即向 src 回发 PKT_PROBE_ACK + 反向 PKT_PROBE，但绝不提前标为 connected 或掐断打洞；
                    // - 仅收到 PKT_PROBE_ACK 才证明对端已收到我方包并成功回传，正式置 connected 并补发加密 Keepalive。
                    if !sess.connected {
                        sess.remote_addr = Some(src);
                        if !sess.candidates.contains(&src) {
                            sess.candidates.push(src);
                        }
                        if pkt_type == PKT_PROBE_ACK {
                            // 主套接字胜出时必须撤掉未确认的旧 aux_socket 并归还池中，防止后续流量发错口
                            if !via_aux && sess.aux_socket.is_some() {
                                stale_aux_to_return = sess.take_aux_socket();
                            }
                            sess.cancel_punch();
                            became_connected = true;
                            sess.notify_connected();
                        }
                    }
                    if pkt_type == PKT_PROBE {
                        need_ack = true;
                    }
                }
                if let Some(sock) = stale_aux_to_return {
                    self.socket_pool.return_socket(sock);
                }
                if need_ack {
                    if let Some(sess) = self.sessions_by_peer.get(&peer_pubkey) {
                        // 哪个套接字收到探测就从哪个套接字原路回包，避免本地 NAT 端口错配
                        let reply_aux = if via_aux {
                            sess.aux_socket.as_ref()
                        } else {
                            None
                        };
                        if let Some(ack_pkt) = build_probe_packet(
                            &self.keys,
                            &sess.session_id,
                            &sess.my_eph.pubkey_hex(),
                            &sess.peer_pubkey,
                            sess.initiator,
                            PKT_PROBE_ACK,
                        ) {
                            let _ = self.send_raw_to(&ack_pkt, src, reply_aux).await;
                        }
                        if !sess.connected {
                            if let Some(probe_pkt) = build_probe_packet(
                                &self.keys,
                                &sess.session_id,
                                &sess.my_eph.pubkey_hex(),
                                &sess.peer_pubkey,
                                sess.initiator,
                                PKT_PROBE,
                            ) {
                                let _ = self.send_raw_to(&probe_pkt, src, reply_aux).await;
                            }
                        }
                        self.send_probe_burst(sess, PKT_PROBE_ACK).await;
                    }
                }
                if became_connected {
                    self.socket_pool.unregister_interest(&sid);
                    self.publish_status();
                    // 双向确认瞬间补发一条加密 Keepalive（PKT_DATA），让对端 1 RTT 内双边同时确认并首测 RTT
                    self.send_keepalive(&peer_pubkey).await;
                    self.kick_outgoing_offers(&peer_pubkey).await;
                }
            }
            PKT_DATA => {
                let mut became_connected = false;
                let mut stale_aux_to_return: Option<Arc<UdpSocket>> = None;
                let decrypted = {
                    let Some(sess) = self.sessions_by_peer.get_mut(&peer_pubkey) else {
                        return;
                    };
                    match sess.decrypt_data(buf) {
                        Ok(pt) => {
                            sess.remote_addr = Some(src);
                            if !via_aux && sess.aux_socket.is_some() {
                                stale_aux_to_return = sess.take_aux_socket();
                            }
                            if !sess.connected {
                                sess.cancel_punch();
                                sess.notify_connected();
                                became_connected = true;
                            } else {
                                sess.last_activity = Instant::now();
                                sess.tx_since_rx = None;
                                sess.health.on_any_valid_rx();
                                sess.last_seen_unix = now_unix_secs();
                            }
                            pt
                        }
                        Err(_) => return,
                    }
                };
                if let Some(sock) = stale_aux_to_return {
                    self.socket_pool.return_socket(sock);
                }
                if became_connected {
                    self.socket_pool.unregister_interest(&sid);
                    self.publish_status();
                    self.kick_outgoing_offers(&peer_pubkey).await;
                }
                self.on_app_frame(&peer_pubkey, &decrypted).await;
            }
            PKT_KEEPALIVE | PKT_CLOSE => {
                // 拒绝未认证明文 KEEPALIVE/CLOSE 包（保活与关闭改由 AEAD 加密控制帧承载）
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
        let retries = if msg.body.starts_with(crate::social::SOCIAL_CTRL_PREFIX) {
            if msg.body.contains("\"DeliveryReceipt\"") || msg.body.contains("\"MediaFetch\"") {
                TEXT_RETRY_MS.len().saturating_sub(1)
            } else {
                TEXT_RETRY_MS.len()
            }
        } else {
            0
        };
        let deadline_ms = self
            .sessions_by_peer
            .get(&peer_pubkey)
            .map(|s| s.health.text_ack_ms())
            .unwrap_or(TEXT_ACK_MS);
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
                        deadline_ms,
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
