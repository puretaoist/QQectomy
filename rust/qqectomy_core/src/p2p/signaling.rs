//! P2P 加密信令协商（Offer/Answer/Trickle Candidates）、EasyTier 风格非对称 NAT 打洞与 UDP 分发。

use super::*;

fn spawn_port_spray(
    sock: Arc<UdpSocket>,
    peer_ip: IpAddr,
    ports: Vec<u16>,
    probe_pkt: Vec<u8>,
    round_pause_ms: u64,
    cancel: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
) {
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
            if round_pause_ms > 0 {
                tokio::time::sleep(Duration::from_millis(round_pause_ms)).await;
            }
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

    pub(super) fn trickle_candidates_to_handshaking(&self) {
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

    /// EasyTier 风格 Cone ↔ Symmetric 非对称 NAT 打洞（端口预测喷射 + 生日悖论 64 套接字并发）。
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
                    spawn_port_spray(sock, peer_ip, ports, probe_pkt, 120, cancel, shutdown);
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
                    spawn_port_spray(sock, peer_ip, ports, probe_pkt, 0, cancel, shutdown);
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
            let _ = self.send_raw_to(&pkt, addr, sess.aux_socket.as_ref()).await;
        }
        for &c in &sess.candidates {
            if Some(c) != sess.remote_addr {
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
        if let Some(sess) = self.sessions_by_peer.get_mut(&peer_pubkey) {
            if !sess.connected && sess.last_activity.elapsed() < sess.connect_timeout {
                sess.connect_timeout = sess.connect_timeout.max(timeout);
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

        let mut sess = PeerSession::new(peer_pubkey.clone(), session_id, true, my_eph, timeout);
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
        if env.v != P2P_PROTOCOL_VERSION || env.ts.abs_diff(now) > 60 {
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
                // 同一轮握手不重复生成密钥，历史信令不能覆盖更新的会话。
                self.recent_offers
                    .retain(|(_, _, ts)| ts.abs_diff(now) <= 60);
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
                // 若本地仅残留旧已连会话（对端已断线重连或切网），必须接受新 Offer 替换旧会话。
                if let Some(existing) = self.sessions_by_peer.get(&from_pubkey) {
                    if existing.session_id == sid
                        || (existing.connected
                            && env.ts < existing.last_seen_unix.saturating_sub(5))
                    {
                        return;
                    }
                    if !existing.connected
                        && existing.initiator
                        && self.keys.pubkey_hex() > from_pubkey
                    {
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
                    Duration::from_millis(self.config.timeout_ms.clamp(3000, 10_000));
                let mut sess =
                    PeerSession::new(from_pubkey.clone(), sid, false, my_eph, default_timeout);
                sess.peer_nat_type = env.nat_type;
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

    pub(super) async fn on_udp_packet(&mut self, buf: &[u8], src: SocketAddr, via_aux: bool) {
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
        // 社交控制包可能有副作用，仍由原控制通道负责降级。
        let retries = if msg.body.starts_with(crate::social::SOCIAL_CTRL_PREFIX) {
            TEXT_RETRY_MS.len()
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
