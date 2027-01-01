use super::*;
use crate::crypto::sha256_hex;
use crate::models::ContentDescriptor;
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Write};

fn tmp_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let p = std::env::temp_dir().join(format!("qqectomy_p2p_{tag}_{nanos}"));
    fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn verification_preserves_remote_error_kind() {
    assert!(verification_result(true, None).is_ok());
    for msg in ["本地写入失败", "文件原子落盘失败"] {
        assert!(matches!(verification_result(false, Some(msg)), Err(P2pError::Io(e)) if e == msg));
    }
    assert!(matches!(verification_result(false, None),
        Err(P2pError::HashMismatch(e)) if e == "对端校验失败"));
    assert!(
        matches!(verification_result(false, Some("SHA-256 校验失败")),
        Err(P2pError::HashMismatch(e)) if e == "SHA-256 校验失败")
    );
}

#[test]
fn stun_binding_encode_and_xor_mapped_decode() {
    let tx = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
    let req = build_stun_binding_request(tx);
    assert_eq!(req.len(), 20);
    assert_eq!(&req[4..8], &STUN_MAGIC_COOKIE);

    // 构造模拟 XOR-MAPPED-ADDRESS = 203.0.113.42:54321
    let port: u16 = 54321 ^ 0x2112;
    let ip = [203u8 ^ 0x21, 0u8 ^ 0x12, 113u8 ^ 0xA4, 42u8 ^ 0x42];
    let mut resp = Vec::new();
    resp.extend_from_slice(&[0x01, 0x01, 0x00, 0x0C]); // Success, len=12
    resp.extend_from_slice(&STUN_MAGIC_COOKIE);
    resp.extend_from_slice(&tx);
    resp.extend_from_slice(&[0x00, 0x20, 0x00, 0x08]); // XOR-MAPPED-ADDRESS
    resp.extend_from_slice(&[0x00, 0x01]); // IPv4
    resp.extend_from_slice(&port.to_be_bytes());
    resp.extend_from_slice(&ip);

    let parsed = parse_stun_binding_response(&resp, &tx).unwrap();
    assert_eq!(parsed.to_string(), "203.0.113.42:54321");
}

#[test]
fn replay_window_blocks_duplicates_and_old_packets() {
    let mut w = ReplayWindow::default();
    assert!(!w.check_and_record(0));
    assert!(w.check_and_record(1));
    assert!(!w.check_and_record(1)); // 重放被拒
    assert!(w.check_and_record(5));
    assert!(w.check_and_record(3)); // 窗口内乱序允许
    assert!(!w.check_and_record(3)); // 二次重放被拒
    assert!(w.check_and_record(100));
    assert!(!w.check_and_record(36)); // 落后 >= 64 被拒
    assert!(w.check_and_record(37)); // 恰好在窗口内允许
}

struct LoopbackPair {
    node_a: Arc<P2pNode>,
    node_b: Arc<P2pNode>,
    a_pk: String,
    b_pk: String,
    dir_a: PathBuf,
    dir_b: PathBuf,
    inc_b_rx: mpsc::UnboundedReceiver<P2pIncomingEvent>,
    bridge_ab: tokio::task::JoinHandle<()>,
    bridge_ba: tokio::task::JoinHandle<()>,
}

impl LoopbackPair {
    async fn spawn(tag: &str, timeout_ms: u64) -> Self {
        let alice_keys = EchoKeyPair::generate();
        let bob_keys = EchoKeyPair::generate();
        let dir_a = tmp_dir(&format!("{tag}_a"));
        let dir_b = tmp_dir(&format!("{tag}_b"));

        let (sig_a_tx, mut sig_a_rx) = mpsc::unbounded_channel::<OutboundSignal>();
        let (sig_b_tx, mut sig_b_rx) = mpsc::unbounded_channel::<OutboundSignal>();
        let (inc_a_tx, _inc_a_rx) = mpsc::unbounded_channel::<P2pIncomingEvent>();
        let (inc_b_tx, inc_b_rx) = mpsc::unbounded_channel::<P2pIncomingEvent>();

        let cfg = P2pConfig {
            enabled: true,
            stun_servers: vec![], // 环回测试不连公网 STUN
            timeout_ms,
        };
        let rt = Handle::current();
        let noop_status = Arc::new(|_: P2pStatus| {});
        let noop_prog = Arc::new(|_: P2pTransferProgress| {});
        let local = Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0));

        let node_a = Arc::new(P2pNode::spawn(
            &rt,
            alice_keys.clone(),
            dir_a.clone(),
            cfg.clone(),
            false,
            None,
            local,
            sig_a_tx,
            inc_a_tx,
            noop_status.clone(),
            noop_prog.clone(),
        ));
        let node_b = Arc::new(P2pNode::spawn(
            &rt,
            bob_keys.clone(),
            dir_b.clone(),
            cfg,
            false,
            None,
            local,
            sig_b_tx,
            inc_b_tx,
            noop_status,
            noop_prog,
        ));

        // 模拟 Nostr Gift Wrap 双向信令桥
        let a_pk = alice_keys.pubkey_hex();
        let b_pk = bob_keys.pubkey_hex();
        let nb = node_b.clone();
        let a_pk_c = a_pk.clone();
        let bridge_ab = tokio::spawn(async move {
            while let Some(sig) = sig_a_rx.recv().await {
                nb.handle_signal(a_pk_c.clone(), sig.envelope);
            }
        });
        let na = node_a.clone();
        let b_pk_c = b_pk.clone();
        let bridge_ba = tokio::spawn(async move {
            while let Some(sig) = sig_b_rx.recv().await {
                na.handle_signal(b_pk_c.clone(), sig.envelope);
            }
        });

        tokio::time::sleep(Duration::from_millis(80)).await;
        Self {
            node_a,
            node_b,
            a_pk,
            b_pk,
            dir_a,
            dir_b,
            inc_b_rx,
            bridge_ab,
            bridge_ba,
        }
    }

    fn shutdown(self) {
        self.node_a.shutdown();
        self.node_b.shutdown();
        self.bridge_ab.abort();
        self.bridge_ba.abort();
        let _ = fs::remove_dir_all(&self.dir_a);
        let _ = fs::remove_dir_all(&self.dir_b);
    }
}

fn make_file_offer(
    transfer_id: &str,
    message_id: &str,
    conversation_id: String,
    body: &str,
    sha256: String,
    size: u64,
    file_name: &str,
) -> P2pFileOffer {
    P2pFileOffer {
        transfer_id: transfer_id.to_string(),
        message_id: message_id.to_string(),
        conversation_id,
        group_id: None,
        group_title: None,
        body: body.to_string(),
        created_at: now_unix_secs(),
        descriptor: ContentDescriptor {
            sha256,
            mime: "application/octet-stream".to_string(),
            size,
            file_name: file_name.to_string(),
        },
    }
}

#[tokio::test]
async fn loopback_handshake_text_and_chunked_file_with_resume() {
    let mut pair = LoopbackPair::spawn("loopback", 3500).await;

    // 1. 认证打洞建立 E2EE 会话
    pair.node_a
        .connect_peer(pair.b_pk.clone(), Duration::from_secs(3))
        .await
        .expect("loopback P2P handshake should succeed");
    assert!(pair.node_a.has_active_session(&pair.b_pk));
    let sid = pair.node_a.status().active_peers[0].session_id.clone();
    pair.node_a.handle_signal(
        pair.b_pk.clone(),
        P2pSignalEnvelope {
            v: P2P_PROTOCOL_VERSION,
            session_id: hex::encode(random_session_id()),
            kind: SignalKind::Offer,
            ephemeral_pubkey_hex: EchoKeyPair::generate().pubkey_hex(),
            candidates: vec![],
            capabilities: default_capabilities(),
            ts: now_unix_secs() - 600,
            error_code: None,
            nat_type: None,
        },
    );

    // 2. 加密文字直发
    pair.node_a
        .send_text(
            pair.b_pk.clone(),
            P2pChatText {
                message_id: "msg:p2p-hello".to_string(),
                conversation_id: format!("dm:{}", pair.b_pk),
                group_id: None,
                group_title: None,
                body: "P2P 直连加密消息".to_string(),
                created_at: now_unix_secs(),
                reply_to_id: None,
                reply_to_sender: None,
                reply_to_snippet: None,
            },
        )
        .await
        .expect("P2P text should ack");
    assert_eq!(pair.node_a.status().active_peers[0].session_id, sid);

    match tokio::time::timeout(Duration::from_secs(2), pair.inc_b_rx.recv())
        .await
        .unwrap()
        .unwrap()
    {
        P2pIncomingEvent::TextMessage {
            account_pubkey,
            peer_pubkey,
            msg,
        } => {
            assert_eq!(account_pubkey, pair.b_pk);
            assert_eq!(peer_pubkey, pair.a_pk);
            assert_eq!(msg.body, "P2P 直连加密消息");
        }
        _ => panic!("expected TextMessage"),
    }

    // 3. 大文件分块传输 + 预先写入半截 .part 验证断点续传 + SHA-256 原子落盘
    let payload: Vec<u8> = (0..45_000).map(|i| (i % 251) as u8).collect();
    let sha = sha256_hex(&payload);
    let src_file = pair.dir_a.join("video_sample.bin");
    fs::write(&src_file, &payload).unwrap();
    // 预先在 Bob 目录放置前 11_000 字节的 .part 模拟断线续传
    fs::write(pair.dir_b.join(format!("{sha}.part")), &payload[..11_000]).unwrap();

    let offer = make_file_offer(
        "tx-resume-1",
        "msg:file-1",
        format!("dm:{}", pair.b_pk),
        "视频文件",
        sha.clone(),
        payload.len() as u64,
        "video_sample.bin",
    );
    pair.node_a
        .send_file(pair.b_pk.clone(), offer, src_file, Duration::from_secs(4))
        .await
        .expect("chunked P2P file with resume should verify SHA-256");

    match tokio::time::timeout(Duration::from_secs(2), pair.inc_b_rx.recv())
        .await
        .unwrap()
        .unwrap()
    {
        P2pIncomingEvent::FileReceived {
            final_path, offer, ..
        } => {
            assert_eq!(offer.descriptor.sha256, sha);
            assert_eq!(fs::read(&final_path).unwrap(), payload);
            assert!(!pair.dir_b.join(format!("{sha}.part")).exists());
        }
        _ => panic!("expected FileReceived"),
    }

    pair.shutdown();
}

#[tokio::test]
async fn sha256_mismatch_is_rejected_and_part_cleaned() {
    let pair = LoopbackPair::spawn("corrupt", 3500).await;
    pair.node_a
        .connect_peer(pair.b_pk.clone(), Duration::from_secs(3))
        .await
        .unwrap();

    let src_file = pair.dir_a.join("tampered.bin");
    fs::write(&src_file, b"real bytes that do not match claimed hash").unwrap();
    let fake_sha = "00".repeat(32);
    let offer = make_file_offer(
        "tx-bad",
        "msg:bad",
        format!("dm:{}", pair.b_pk),
        "",
        fake_sha.clone(),
        41,
        "tampered.bin",
    );
    let err = pair
        .node_a
        .send_file(pair.b_pk.clone(), offer, src_file, Duration::from_secs(3))
        .await
        .unwrap_err();
    assert!(matches!(err, P2pError::HashMismatch(_)));
    assert!(!pair.dir_b.join(format!("{fake_sha}.part")).exists());

    pair.shutdown();
}

#[tokio::test]
async fn unreachable_peer_times_out_cleanly() {
    let keys = EchoKeyPair::generate();
    let dir = tmp_dir("timeout");
    let (sig_tx, mut sig_rx) = mpsc::unbounded_channel();
    let (inc_tx, _inc_rx) = mpsc::unbounded_channel();
    let node = P2pNode::spawn(
        &Handle::current(),
        keys,
        dir.clone(),
        P2pConfig {
            enabled: true,
            stun_servers: vec![],
            timeout_ms: 3000,
        },
        false,
        None,
        Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)),
        sig_tx,
        inc_tx,
        Arc::new(|_| {}),
        Arc::new(|_| {}),
    );
    let connect = || node.connect_peer("ff".repeat(32), Duration::from_millis(300));
    let (res, second) = tokio::join!(connect(), connect());
    assert!(matches!(res, Err(P2pError::Timeout(_))));
    assert!(matches!(second, Err(P2pError::Timeout(_))));
    assert_eq!(sig_rx.try_recv().unwrap().envelope.kind, SignalKind::Offer);
    assert!(sig_rx.try_recv().is_err());
    node.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn proxy_policy_forbids_direct_p2p() {
    let keys = EchoKeyPair::generate();
    let dir = tmp_dir("proxy_block");
    let (sig_tx, _) = mpsc::unbounded_channel();
    let (inc_tx, _) = mpsc::unbounded_channel();
    let node = P2pNode::spawn(
        &Handle::current(),
        keys,
        dir.clone(),
        P2pConfig {
            enabled: true,
            stun_servers: vec![],
            timeout_ms: 3500,
        },
        true,
        Some("已配置 HTTP/SOCKS5 代理且不支持 UDP 转发".to_string()),
        None,
        sig_tx,
        inc_tx,
        Arc::new(|_| {}),
        Arc::new(|_| {}),
    );
    let st = node.status();
    assert!(st.blocked_by_proxy);
    let err = node
        .connect_peer("aa".repeat(32), Duration::from_secs(1))
        .await
        .unwrap_err();
    assert!(matches!(err, P2pError::BlockedByProxy(_)));
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn peer_close_and_reconnect_reestablishes_session() {
    let mut pair = LoopbackPair::spawn("reconn", 3500).await;
    pair.node_a
        .connect_peer(pair.b_pk.clone(), Duration::from_secs(3))
        .await
        .unwrap();
    assert!(pair.node_a.has_active_session(&pair.b_pk));

    // 模拟远端断线（发送 Close 信令）
    let sid = pair.node_a.status().active_peers[0].session_id.clone();
    pair.node_a.handle_signal(
        pair.b_pk.clone(),
        P2pSignalEnvelope {
            v: P2P_PROTOCOL_VERSION,
            session_id: sid,
            kind: SignalKind::Close,
            ephemeral_pubkey_hex: String::new(),
            candidates: vec![],
            capabilities: vec![],
            ts: now_unix_secs(),
            error_code: None,
            nat_type: None,
        },
    );
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(!pair.node_a.has_active_session(&pair.b_pk));

    // 断线后重新打洞建连并正常收发消息
    pair.node_a
        .connect_peer(pair.b_pk.clone(), Duration::from_secs(3))
        .await
        .unwrap();
    assert!(pair.node_a.has_active_session(&pair.b_pk));

    pair.node_a
        .send_text(
            pair.b_pk.clone(),
            P2pChatText {
                message_id: "msg:after-reconnect".to_string(),
                conversation_id: format!("dm:{}", pair.b_pk),
                group_id: None,
                group_title: None,
                body: "断线重连后消息".to_string(),
                created_at: now_unix_secs(),
                reply_to_id: None,
                reply_to_sender: None,
                reply_to_snippet: None,
            },
        )
        .await
        .unwrap();

    match tokio::time::timeout(Duration::from_secs(2), pair.inc_b_rx.recv())
        .await
        .unwrap()
        .unwrap()
    {
        P2pIncomingEvent::TextMessage { msg, .. } => {
            assert_eq!(msg.body, "断线重连后消息");
        }
        _ => panic!("expected TextMessage after reconnect"),
    }

    pair.shutdown();
}

#[test]
fn stun_binding_ipv6_xor_mapped_decode() {
    let tx = [
        0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB, 0xCC,
    ];
    let target_ip: Ipv6Addr = "2001:db8::1234:5678".parse().unwrap();
    let target_port: u16 = 44321;

    let mut mask = [0u8; 16];
    mask[..4].copy_from_slice(&STUN_MAGIC_COOKIE);
    mask[4..16].copy_from_slice(&tx);
    let mut xaddr = [0u8; 16];
    let raw_ip = target_ip.octets();
    for i in 0..16 {
        xaddr[i] = raw_ip[i] ^ mask[i];
    }
    let xport = target_port ^ 0x2112;

    let mut resp = Vec::new();
    resp.extend_from_slice(&[0x01, 0x01, 0x00, 0x18]); // Success, len = 24
    resp.extend_from_slice(&STUN_MAGIC_COOKIE);
    resp.extend_from_slice(&tx);
    resp.extend_from_slice(&[0x00, 0x20, 0x00, 0x14]); // XOR-MAPPED-ADDRESS, len = 20
    resp.extend_from_slice(&[0x00, 0x02]); // IPv6 family
    resp.extend_from_slice(&xport.to_be_bytes());
    resp.extend_from_slice(&xaddr);

    let parsed = parse_stun_binding_response(&resp, &tx).unwrap();
    assert_eq!(parsed, SocketAddr::new(IpAddr::V6(target_ip), target_port));

    // 同时验证 MAPPED-ADDRESS (0x0001) IPv6 回退解析
    let mut fallback_resp = Vec::new();
    fallback_resp.extend_from_slice(&[0x01, 0x01, 0x00, 0x18]);
    fallback_resp.extend_from_slice(&STUN_MAGIC_COOKIE);
    fallback_resp.extend_from_slice(&tx);
    fallback_resp.extend_from_slice(&[0x00, 0x01, 0x00, 0x14]); // MAPPED-ADDRESS
    fallback_resp.extend_from_slice(&[0x00, 0x02]); // IPv6
    fallback_resp.extend_from_slice(&target_port.to_be_bytes());
    fallback_resp.extend_from_slice(&raw_ip);

    let parsed_fb = parse_stun_binding_response(&fallback_resp, &tx).unwrap();
    assert_eq!(
        parsed_fb,
        SocketAddr::new(IpAddr::V6(target_ip), target_port)
    );
}

#[test]
fn classify_nat_type_distinguishes_cone_and_symmetric() {
    let srv1: SocketAddr = "1.1.1.1:3478".parse().unwrap();
    let srv2: SocketAddr = "8.8.8.8:19302".parse().unwrap();

    // 单台观测不足以分类
    let mut obs = HashMap::new();
    obs.insert(srv1, "203.0.113.10:40000".parse().unwrap());
    assert_eq!(classify_nat_type(&obs), NatType::Unknown);
    assert_eq!(NatType::Unknown.as_status_str(), "unknown");
    assert_eq!(NatType::Open.as_status_str(), "open_ipv6");

    // 两台 STUN 映射同 IP 同端口 → Cone
    obs.insert(srv2, "203.0.113.10:40000".parse().unwrap());
    assert_eq!(classify_nat_type(&obs), NatType::Cone);
    assert_eq!(NatType::Cone.as_status_str(), "cone");

    // 同 IP 端口小步长递增 → EasySymmetric
    obs.insert(srv2, "203.0.113.10:40004".parse().unwrap());
    assert_eq!(
        classify_nat_type(&obs),
        NatType::EasySymmetric { stride: 4 }
    );
    assert_eq!(
        NatType::EasySymmetric { stride: 4 }.as_status_str(),
        "easy_symmetric"
    );

    // 同 IP 端口大跳变 → HardSymmetric
    obs.insert(srv2, "203.0.113.10:45000".parse().unwrap());
    assert_eq!(classify_nat_type(&obs), NatType::HardSymmetric);
    assert_eq!(NatType::HardSymmetric.as_status_str(), "hard_symmetric");
}

#[test]
fn virtual_tun_ipv4_filter_excludes_fake_ip_range() {
    assert!(is_virtual_tun_ipv4(Ipv4Addr::new(198, 18, 0, 1)));
    assert!(is_virtual_tun_ipv4(Ipv4Addr::new(198, 18, 255, 255)));
    assert!(is_virtual_tun_ipv4(Ipv4Addr::new(198, 19, 12, 34)));
    assert!(!is_virtual_tun_ipv4(Ipv4Addr::new(192, 168, 1, 5)));
    assert!(!is_virtual_tun_ipv4(Ipv4Addr::new(198, 17, 0, 1)));
    assert!(!is_virtual_tun_ipv4(Ipv4Addr::new(198, 20, 0, 1)));
}

#[tokio::test]
async fn pkt_data_auto_promotes_unconnected_session() {
    let alice_keys = EchoKeyPair::generate();
    let bob_keys = EchoKeyPair::generate();
    let dir_b = tmp_dir("autopromote_b");
    let (sig_b_tx, mut sig_b_rx) = mpsc::unbounded_channel::<OutboundSignal>();
    let (inc_b_tx, mut inc_b_rx) = mpsc::unbounded_channel::<P2pIncomingEvent>();

    let cfg = P2pConfig {
        enabled: true,
        stun_servers: vec![],
        timeout_ms: 4000,
    };
    let node_b = P2pNode::spawn(
        &Handle::current(),
        bob_keys.clone(),
        dir_b.clone(),
        cfg,
        false,
        None,
        Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)),
        sig_b_tx,
        inc_b_tx,
        Arc::new(|_| {}),
        Arc::new(|_| {}),
    );

    tokio::time::sleep(Duration::from_millis(80)).await;

    let a_pk = alice_keys.pubkey_hex();
    let sid = random_session_id();
    let alice_eph = EchoKeyPair::generate();

    // 发送空候选 Offer 给 Bob：Bob 派生会话密钥但无法收到 Probe，保持 !connected
    node_b.handle_signal(
        a_pk.clone(),
        P2pSignalEnvelope {
            v: P2P_PROTOCOL_VERSION,
            session_id: hex::encode(sid),
            kind: SignalKind::Offer,
            ephemeral_pubkey_hex: alice_eph.pubkey_hex(),
            candidates: vec![],
            capabilities: default_capabilities(),
            ts: now_unix_secs(),
            error_code: None,
            nat_type: None,
        },
    );

    let answer = tokio::time::timeout(Duration::from_secs(2), sig_b_rx.recv())
        .await
        .unwrap()
        .unwrap()
        .envelope;
    assert_eq!(answer.kind, SignalKind::Answer);
    let bob_addr: SocketAddr = answer.candidates[0].addr.parse().unwrap();
    assert!(!node_b.has_active_session(&a_pk));

    // 跳过 PKT_PROBE / PKT_PROBE_ACK，直接发送合法 AEAD 加密 PKT_DATA
    let mut fake_alice = PeerSession::new(
        bob_keys.pubkey_hex(),
        sid,
        true,
        alice_eph,
        Duration::from_secs(3),
    );
    fake_alice.candidates.push(bob_addr);
    fake_alice.remote_addr = Some(bob_addr);
    fake_alice.connected = true;
    fake_alice
        .ensure_keys(&answer.ephemeral_pubkey_hex)
        .unwrap();

    let frame = ControlFrame::ChatText(P2pChatText {
        message_id: "msg:auto-promote".to_string(),
        conversation_id: format!("dm:{a_pk}"),
        group_id: None,
        group_title: None,
        body: "直接 PKT_DATA 自动建连".to_string(),
        created_at: now_unix_secs(),
        reply_to_id: None,
        reply_to_sender: None,
        reply_to_snippet: None,
    });
    let json_bytes = serde_json::to_vec(&frame).unwrap();
    let mut payload = Vec::with_capacity(1 + json_bytes.len());
    payload.push(FRAME_JSON);
    payload.extend_from_slice(&json_bytes);
    let pkt = fake_alice.encrypt_data(&payload).unwrap();

    let raw_sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    raw_sock.send_to(&pkt, bob_addr).await.unwrap();

    match tokio::time::timeout(Duration::from_secs(2), inc_b_rx.recv())
        .await
        .unwrap()
        .unwrap()
    {
        P2pIncomingEvent::TextMessage {
            account_pubkey,
            peer_pubkey,
            msg,
        } => {
            assert_eq!(account_pubkey, bob_keys.pubkey_hex());
            assert_eq!(peer_pubkey, a_pk);
            assert_eq!(msg.body, "直接 PKT_DATA 自动建连");
        }
        _ => panic!("expected TextMessage"),
    }
    assert!(node_b.has_active_session(&a_pk));
    assert_eq!(node_b.status().active_peers[0].path_kind, "lan");

    // 对端保持静默，检查文字会重发且失效会话不会继续被选中。
    let msg = P2pChatText {
        message_id: "msg:lost-ack".into(),
        conversation_id: format!("dm:{a_pk}"),
        group_id: None,
        group_title: None,
        body: "?".into(),
        created_at: now_unix_secs(),
        reply_to_id: None,
        reply_to_sender: None,
        reply_to_snippet: None,
    };
    let failed = node_b.send_text(a_pk.clone(), msg).await;
    assert!(matches!(failed, Err(P2pError::Timeout(_))));
    assert!(!node_b.has_active_session(&a_pk));
    let mut copies = 0;
    let mut buf = [0u8; 4096];
    while let Ok(Ok((n, _))) =
        tokio::time::timeout(Duration::from_millis(100), raw_sock.recv_from(&mut buf)).await
    {
        let Ok(frame) = fake_alice.decrypt_data(&buf[..n]) else {
            continue;
        };
        if frame.first() == Some(&FRAME_JSON) {
            if let Ok(ControlFrame::ChatText(msg)) = serde_json::from_slice(&frame[1..]) {
                assert_eq!(msg.message_id, "msg:lost-ack");
                copies += 1;
            }
        }
    }
    assert_eq!(copies, 1 + TEXT_RETRY_MS.len());

    node_b.shutdown();
    let _ = fs::remove_dir_all(&dir_b);
}

#[test]
fn wide_replay_window_supports_2048_packets_and_rejects_replays() {
    let mut w = BitReplayWindow::<32>::default();
    assert!(!w.check_and_record(0));
    assert!(w.check_and_record(1));
    assert!(!w.check_and_record(1));
    assert!(w.check_and_record(1500));
    // 大窗口内乱序到达的旧包应被放行，且二次重放被拒
    assert!(w.check_and_record(2));
    assert!(!w.check_and_record(2));
    assert!(w.check_and_record(1499));
    assert!(!w.check_and_record(1499));
    // 推进超过 2048 后边界外旧包被拒
    assert!(w.check_and_record(3000));
    assert!(!w.check_and_record(952)); // 3000 - 952 = 2048 >= 2048
    assert!(w.check_and_record(953)); // 3000 - 953 = 2047 < 2048
}

#[test]
fn sack_ack_frame_roundtrip_and_legacy_compat() {
    // 无 SACK 时生成与旧版完全一致的紧凑帧
    let legacy = encode_ack_frame_with_sack("tx-1", 4096, &[]);
    assert_eq!(legacy.len(), 2 + 4 + 8);
    let (tid, off, ranges) = decode_ack_frame_with_sack(&legacy).unwrap();
    assert_eq!(tid, "tx-1");
    assert_eq!(off, 4096);
    assert!(ranges.is_empty());

    // 带多段 SACK 区间往返无损
    let sack = vec![(1340u32, 2680u32), (8040u32, 1340u32)];
    let encoded = encode_ack_frame_with_sack("tx-2", 10_000, &sack);
    let (tid2, off2, ranges2) = decode_ack_frame_with_sack(&encoded).unwrap();
    assert_eq!(tid2, "tx-2");
    assert_eq!(off2, 10_000);
    assert_eq!(ranges2, sack);
}

#[test]
fn verified_retry_requires_same_peer_transfer_and_hash() {
    let entry = VerifiedTransfer {
        peer: "alice".into(),
        id: "tx".into(),
        sha: "hash".into(),
        at: Instant::now(),
    };
    assert!(entry.matches("alice", "tx", "hash"));
    assert!(!entry.matches("bob", "tx", "hash"));
    assert!(!entry.matches("alice", "other", "hash"));
    assert!(!entry.matches("alice", "tx", "other"));
}

#[test]
fn file_chunks_fit_udp_budget_with_variable_transfer_ids() {
    for len in [1, 37, 255] {
        let id = "x".repeat(len);
        let data = vec![42; file_chunk_size(&id)];
        let frame = encode_chunk_frame(&id, 0, &data);
        assert!(frame.len() + 30 + 16 <= 1200);
        let (decoded, _, bytes) = decode_chunk_frame(&frame).unwrap();
        assert_eq!(decoded, id);
        assert_eq!(bytes, data.as_slice());
    }
}

#[test]
fn sack_caps_ranges_and_preserves_large_offsets() {
    let ranges: Vec<_> = (1..=20u32).map(|i| (i * 8, 4)).collect();
    let frame = encode_ack_frame_with_sack("tx", 1u64 << 33, &ranges);
    let (_, offset, decoded) = decode_ack_frame_with_sack(&frame).unwrap();
    assert_eq!(offset, 1u64 << 33);
    assert_eq!(decoded, ranges[..P2P_MAX_SACK_RANGES]);
    for len in 0..12 {
        assert!(decode_ack_frame_with_sack(&frame[..len]).is_none());
    }
}

#[test]
fn incoming_ooo_reassembly_and_sack_ranges() {
    let dir = tmp_dir("ooo_test");
    let part_path = dir.join("sample.part");
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(true)
        .open(&part_path)
        .unwrap();
    let data = b"AAAABBBBCCCCDDDD";
    let sha = sha256_hex(data);
    let now = Instant::now();
    let mut inc = IncomingTransfer {
        peer_pubkey: "aa".repeat(32),
        offer: make_file_offer(
            "tx-ooo",
            "msg:ooo",
            "dm:test".to_string(),
            "",
            sha.clone(),
            data.len() as u64,
            "sample.bin",
        ),
        part_path: part_path.clone(),
        writer: BufWriter::with_capacity(P2P_WRITE_BUF_BYTES, file),
        hasher: Some(Sha256::new()),
        received_offset: 0,
        ooo_chunks: BTreeMap::new(),
        ooo_bytes: 0,
        chunks_since_ack: 0,
        ack_dirty: false,
        last_ack_sent: now,
        last_progress_bytes: 0,
        last_progress_at: now,
        last_activity: now,
    };

    // 先乱序到达第 2、4、3 块
    assert_eq!(inc.insert_and_drain(4, b"BBBB").unwrap(), (false, true));
    let _ = inc.insert_and_drain(4, b"BBBB").unwrap();
    assert_eq!(inc.ooo_bytes, 4);
    assert_eq!(inc.insert_and_drain(12, b"DDDD").unwrap(), (false, true));
    assert_eq!(inc.build_sack_ranges(), vec![(4, 4), (12, 4)]);
    assert_eq!(inc.insert_and_drain(8, b"CCCC").unwrap(), (false, true));
    // 4..8, 8..12, 12..16 自动合并为单段 SACK (4, 12)
    assert_eq!(inc.build_sack_ranges(), vec![(4, 12)]);

    // 最后补齐第 1 块，一次性衔接全部 16 字节并完成流式 SHA-256
    assert_eq!(inc.insert_and_drain(0, b"AAAA").unwrap(), (true, false));
    assert_eq!(inc.received_offset, 16);
    assert_eq!(inc.ooo_bytes, 0);
    assert!(inc.ooo_chunks.is_empty());
    inc.writer.flush().unwrap();
    let digest = hex::encode(inc.hasher.take().unwrap().finalize());
    assert_eq!(digest, sha);
    assert_eq!(fs::read(&part_path).unwrap(), data);
    drop(inc);
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn multi_window_large_file_transfers_with_streaming_sha256() {
    let mut pair = LoopbackPair::spawn("big", 4000).await;
    pair.node_a
        .connect_peer(pair.b_pk.clone(), Duration::from_secs(3))
        .await
        .unwrap();

    // 512 KB 跨多轮 256KB 读缓存与动态拥塞窗口验证
    let payload: Vec<u8> = (0..(512 * 1024)).map(|i| ((i * 31) % 251) as u8).collect();
    let sha = sha256_hex(&payload);
    let src_file = pair.dir_a.join("photo_512k.bin");
    fs::write(&src_file, &payload).unwrap();
    let offer = make_file_offer(
        "tx-big-512k",
        "msg:big-512k",
        format!("dm:{}", pair.b_pk),
        "",
        sha,
        payload.len() as u64,
        "photo_512k.bin",
    );
    pair.node_a
        .send_file(pair.b_pk.clone(), offer, src_file, Duration::from_secs(5))
        .await
        .expect("512KB multi-window P2P transfer should succeed");

    match tokio::time::timeout(Duration::from_secs(3), pair.inc_b_rx.recv())
        .await
        .unwrap()
        .unwrap()
    {
        P2pIncomingEvent::FileReceived { final_path, .. } => {
            assert_eq!(fs::read(&final_path).unwrap(), payload);
        }
        _ => panic!("expected FileReceived"),
    }

    pair.shutdown();
}

#[test]
fn incoming_disk_write_error_is_propagated_not_swallowed() {
    let dir = tmp_dir("write_err");
    let ro_path = dir.join("readonly.part");
    fs::write(&ro_path, b"").unwrap();
    // 以只读模式打开文件句柄，强制触发底层 write_all 失败（跨平台稳定复现磁盘写错误）
    let file = File::open(&ro_path).unwrap();
    let data = b"hello world data";
    let sha = sha256_hex(data);
    let now = Instant::now();
    let mut inc = IncomingTransfer {
        peer_pubkey: "aa".repeat(32),
        offer: make_file_offer(
            "tx-ro",
            "msg:ro",
            "dm:test".to_string(),
            "",
            sha,
            data.len() as u64,
            "ro.bin",
        ),
        part_path: ro_path,
        // 容量 1 字节确保 write_all 立即穿透到底层只读文件返回 Err
        writer: BufWriter::with_capacity(1, file),
        hasher: Some(Sha256::new()),
        received_offset: 0,
        ooo_chunks: BTreeMap::new(),
        ooo_bytes: 0,
        chunks_since_ack: 0,
        ack_dirty: false,
        last_ack_sent: now,
        last_progress_bytes: 0,
        last_progress_at: now,
        last_activity: now,
    };
    assert!(inc.insert_and_drain(0, data).is_err());
    assert_eq!(inc.received_offset, 0);
    drop(inc);
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn receiver_dm_progress_uses_sender_conversation_id_and_cancel_returns_cancelled() {
    let alice_keys = EchoKeyPair::generate();
    let bob_keys = EchoKeyPair::generate();
    let dir_a = tmp_dir("prog_a");
    let dir_b = tmp_dir("prog_b");
    let (sig_a_tx, mut sig_a_rx) = mpsc::unbounded_channel::<OutboundSignal>();
    let (sig_b_tx, mut sig_b_rx) = mpsc::unbounded_channel::<OutboundSignal>();
    let (inc_a_tx, _inc_a_rx) = mpsc::unbounded_channel::<P2pIncomingEvent>();
    let (inc_b_tx, mut inc_b_rx) = mpsc::unbounded_channel::<P2pIncomingEvent>();

    let bob_progress = Arc::new(Mutex::new(Vec::<P2pTransferProgress>::new()));
    let bob_progress_cb = bob_progress.clone();
    let cfg = P2pConfig {
        enabled: true,
        stun_servers: vec![],
        timeout_ms: 3500,
    };
    let local = Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0));
    let rt = Handle::current();
    let node_a = Arc::new(P2pNode::spawn(
        &rt,
        alice_keys.clone(),
        dir_a.clone(),
        cfg.clone(),
        false,
        None,
        local,
        sig_a_tx,
        inc_a_tx,
        Arc::new(|_| {}),
        Arc::new(|_| {}),
    ));
    let node_b = Arc::new(P2pNode::spawn(
        &rt,
        bob_keys.clone(),
        dir_b.clone(),
        cfg,
        false,
        None,
        local,
        sig_b_tx,
        inc_b_tx,
        Arc::new(|_| {}),
        Arc::new(move |prog| bob_progress_cb.lock().unwrap().push(prog)),
    ));

    let a_pk = alice_keys.pubkey_hex();
    let b_pk = bob_keys.pubkey_hex();
    let nb = node_b.clone();
    let a_pk_c = a_pk.clone();
    let bridge_ab = tokio::spawn(async move {
        while let Some(sig) = sig_a_rx.recv().await {
            nb.handle_signal(a_pk_c.clone(), sig.envelope);
        }
    });
    let na = node_a.clone();
    let b_pk_c = b_pk.clone();
    let bridge_ba = tokio::spawn(async move {
        while let Some(sig) = sig_b_rx.recv().await {
            na.handle_signal(b_pk_c.clone(), sig.envelope);
        }
    });
    tokio::time::sleep(Duration::from_millis(80)).await;

    node_a
        .connect_peer(b_pk.clone(), Duration::from_secs(3))
        .await
        .unwrap();

    // 1. 验证接收方私聊进度事件的 conversation_id 归属为 dm:{alice_pk}（而非发送方视角的 dm:{bob_pk}）
    let payload: Vec<u8> = (0..64_000).map(|i| (i % 251) as u8).collect();
    let sha = sha256_hex(&payload);
    let src_file = dir_a.join("dm_progress.bin");
    fs::write(&src_file, &payload).unwrap();
    let offer = make_file_offer(
        "tx-prog-dm",
        "msg:prog-dm",
        format!("dm:{b_pk}"),
        "",
        sha,
        payload.len() as u64,
        "dm_progress.bin",
    );
    node_a
        .send_file(b_pk.clone(), offer, src_file, Duration::from_secs(4))
        .await
        .unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(2), inc_b_rx.recv())
        .await
        .unwrap()
        .unwrap();
    let events = bob_progress.lock().unwrap().clone();
    assert!(!events.is_empty());
    assert!(events
        .iter()
        .all(|p| !p.outgoing && p.conversation_id == format!("dm:{a_pk}")));

    // 2. 验证发送方主动取消返回结构化 P2pError::Cancelled（供上层阻止降级）
    let dummy = dir_a.join("cancel_me.bin");
    let dummy_bytes = vec![7u8; 32 * 1024];
    fs::write(&dummy, &dummy_bytes).unwrap();
    let cancel_offer = make_file_offer(
        "tx-cancel-local",
        "msg:cancel-local",
        format!("dm:{b_pk}"),
        "",
        sha256_hex(&dummy_bytes),
        dummy_bytes.len() as u64,
        "cancel_me.bin",
    );
    let na_cancel = node_a.clone();
    let b_pk_cancel = "cc".repeat(32); // 不可达对端，确保传输处于等待状态可稳定取消
    let send_task = tokio::spawn(async move {
        na_cancel
            .send_file(b_pk_cancel, cancel_offer, dummy, Duration::from_secs(5))
            .await
    });
    tokio::time::sleep(Duration::from_millis(60)).await;
    node_a.cancel_transfer("tx-cancel-local".to_string());
    let res = send_task.await.unwrap();
    assert!(matches!(res, Err(P2pError::Cancelled)));

    node_a.shutdown();
    node_b.shutdown();
    bridge_ab.abort();
    bridge_ba.abort();
    let _ = fs::remove_dir_all(&dir_a);
    let _ = fs::remove_dir_all(&dir_b);
}

#[test]
fn peer_public_ipv4_excludes_cgnat_and_tun_and_picks_real_public() {
    let cands: Vec<SocketAddr> = vec![
        "192.168.31.10:5000".parse().unwrap(),
        "198.18.0.1:5000".parse().unwrap(),
        "100.64.12.34:5000".parse().unwrap(),
        "100.127.255.1:5000".parse().unwrap(),
        "114.114.114.114:43210".parse().unwrap(),
    ];
    assert_eq!(
        peer_public_ipv4(&cands),
        Some("114.114.114.114:43210".parse().unwrap())
    );
    assert_eq!(
        classify_path_kind(Some("100.64.12.34:5000".parse().unwrap()), false),
        "lan"
    );
    assert_eq!(
        classify_path_kind(Some("114.114.114.114:43210".parse().unwrap()), false),
        "stun"
    );
}

#[test]
fn shuffled_port_pool_is_strictly_unique_and_easy_sym_ports_follow_direction() {
    let pool = build_shuffled_port_pool();
    assert_eq!(pool.len(), (65535 - 1024 + 1) as usize);
    let uniq: HashSet<u16> = pool.iter().copied().collect();
    assert_eq!(uniq.len(), pool.len());
    assert!(pool.iter().all(|&p| p >= 1024));

    let inc_ports = build_easy_symmetric_ports(40000, 2);
    assert_eq!(inc_ports[0], 40002);
    assert_eq!(inc_ports[49], 40100);
    assert!(inc_ports.contains(&39994));

    let dec_ports = build_easy_symmetric_ports(40000, -3);
    assert_eq!(dec_ports[0], 39997);
    assert_eq!(dec_ports[49], 39850);
}

#[test]
fn nat_matrix_and_glare_arbitration_follow_easytier_rules() {
    let easy_inc = NatType::EasySymmetric { stride: 1 };
    let easy_dec = NatType::EasySymmetric { stride: -1 };
    assert_eq!(
        resolve_punch_method(NatType::HardSymmetric, NatType::Cone),
        PunchMethod::SymToCone
    );
    assert_eq!(
        resolve_punch_method(NatType::HardSymmetric, NatType::Unknown),
        PunchMethod::SymToCone
    );
    assert_eq!(
        resolve_punch_method(NatType::Cone, NatType::HardSymmetric),
        PunchMethod::ConeToSym
    );
    assert_eq!(
        resolve_punch_method(NatType::Open, easy_inc),
        PunchMethod::ConeToSym
    );
    assert_eq!(
        resolve_punch_method(easy_inc, easy_dec),
        PunchMethod::EasySymToEasySym
    );
    assert_eq!(
        resolve_punch_method(NatType::HardSymmetric, NatType::HardSymmetric),
        PunchMethod::Incompatible
    );
    assert_eq!(
        resolve_punch_method(NatType::Cone, NatType::Cone),
        PunchMethod::ConeToCone
    );

    // Glare 碰撞：对称 NAT 优先于 Cone 当主发起方；同级 NAT 按公钥字典序唯一裁决
    assert!(is_glare_winner(
        "0001",
        "ffff",
        NatType::HardSymmetric,
        Some(NatType::Cone)
    ));
    assert!(!is_glare_winner(
        "ffff",
        "0001",
        NatType::Cone,
        Some(NatType::HardSymmetric)
    ));
    assert!(is_glare_winner(
        "ffff",
        "0001",
        NatType::Cone,
        Some(NatType::Cone)
    ));
    assert!(!is_glare_winner(
        "0001",
        "ffff",
        NatType::Cone,
        Some(NatType::Cone)
    ));
}

#[test]
fn resumable_port_spray_advances_cursor_without_repeating_across_rounds() {
    let mut state = PortSprayState::new();
    let s1 = state.take_round_slice("peer-a", 700);
    let s2 = state.take_round_slice("peer-a", 700);
    let s3 = state.take_round_slice("peer-a", 700);
    assert_eq!(s1, 0);
    assert_eq!(s2, 700);
    assert_eq!(s3, 1400);
    // 不同对端游标相互独立
    assert_eq!(state.take_round_slice("peer-b", 700), 0);
}

#[tokio::test]
async fn unidirectional_probe_does_not_mark_connected_until_probe_ack_or_data() {
    let alice_keys = EchoKeyPair::generate();
    let bob_keys = EchoKeyPair::generate();
    let dir_b = tmp_dir("unidir_probe_b");
    let (sig_b_tx, mut sig_b_rx) = mpsc::unbounded_channel::<OutboundSignal>();
    let (inc_b_tx, _inc_b_rx) = mpsc::unbounded_channel::<P2pIncomingEvent>();

    let cfg = P2pConfig {
        enabled: true,
        stun_servers: vec![],
        timeout_ms: 4000,
    };
    let node_b = P2pNode::spawn(
        &Handle::current(),
        bob_keys.clone(),
        dir_b.clone(),
        cfg,
        false,
        None,
        Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)),
        sig_b_tx,
        inc_b_tx,
        Arc::new(|_| {}),
        Arc::new(|_| {}),
    );

    tokio::time::sleep(Duration::from_millis(80)).await;

    let a_pk = alice_keys.pubkey_hex();
    let b_pk = bob_keys.pubkey_hex();
    let sid = random_session_id();
    let alice_eph = EchoKeyPair::generate();

    // 1. Alice 发空候选 Offer（模拟真实发包端口与 STUN 端口不一致），Bob 返回 Answer
    node_b.handle_signal(
        a_pk.clone(),
        P2pSignalEnvelope {
            v: P2P_PROTOCOL_VERSION,
            session_id: hex::encode(sid),
            kind: SignalKind::Offer,
            ephemeral_pubkey_hex: alice_eph.pubkey_hex(),
            candidates: vec![],
            capabilities: default_capabilities(),
            ts: now_unix_secs(),
            error_code: None,
            nat_type: None,
        },
    );
    let answer = tokio::time::timeout(Duration::from_secs(2), sig_b_rx.recv())
        .await
        .unwrap()
        .unwrap()
        .envelope;
    assert_eq!(answer.kind, SignalKind::Answer);
    let bob_addr: SocketAddr = answer.candidates[0].addr.parse().unwrap();

    // 2. 仅发送单向 PKT_PROBE：Bob 必须通过 Source Observation 回发 PKT_PROBE_ACK，
    //    但绝不能单边标为已直连（has_active_session 必须保持 false）
    let raw_sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let probe = build_probe_packet(
        &alice_keys,
        &sid,
        &alice_eph.pubkey_hex(),
        &b_pk,
        true,
        PKT_PROBE,
    )
    .unwrap();
    raw_sock.send_to(&probe, bob_addr).await.unwrap();

    let mut saw_probe_ack = false;
    let mut buf = [0u8; 4096];
    let deadline = Instant::now() + Duration::from_millis(800);
    while Instant::now() < deadline {
        if let Ok(Ok((n, _))) =
            tokio::time::timeout(Duration::from_millis(200), raw_sock.recv_from(&mut buf)).await
        {
            if let Some((PKT_PROBE_ACK, _)) = verify_probe_packet(
                &buf[..n],
                &sid,
                &b_pk,
                &a_pk,
                2,
                Some(&answer.ephemeral_pubkey_hex),
            ) {
                saw_probe_ack = true;
                break;
            }
        }
    }
    assert!(saw_probe_ack, "Bob 必须向真实观测源端口回发 PKT_PROBE_ACK");
    assert!(
        !node_b.has_active_session(&a_pk),
        "仅收到单向 PKT_PROBE 绝不能提前显示 P2P 已直连"
    );

    // 3. Alice 回传 PKT_PROBE_ACK 确认双向穿透后，Bob 立刻标记直连并补发加密 Keepalive
    let probe_ack = build_probe_packet(
        &alice_keys,
        &sid,
        &alice_eph.pubkey_hex(),
        &b_pk,
        true,
        PKT_PROBE_ACK,
    )
    .unwrap();
    raw_sock.send_to(&probe_ack, bob_addr).await.unwrap();

    let mut fake_alice = PeerSession::new(
        b_pk.clone(),
        sid,
        true,
        alice_eph,
        Duration::from_secs(3),
    );
    fake_alice
        .ensure_keys(&answer.ephemeral_pubkey_hex)
        .unwrap();

    let mut saw_keepalive = false;
    let deadline2 = Instant::now() + Duration::from_millis(1000);
    while Instant::now() < deadline2 {
        if let Ok(Ok((n, _))) =
            tokio::time::timeout(Duration::from_millis(200), raw_sock.recv_from(&mut buf)).await
        {
            if buf.get(5) == Some(&PKT_DATA) {
                if let Ok(pt) = fake_alice.decrypt_data(&buf[..n]) {
                    if pt.first() == Some(&FRAME_JSON)
                        && matches!(
                            serde_json::from_slice::<ControlFrame>(&pt[1..]),
                            Ok(ControlFrame::Keepalive)
                        )
                    {
                        saw_keepalive = true;
                        break;
                    }
                }
            }
        }
    }
    assert!(
        node_b.has_active_session(&a_pk),
        "收到双向 PKT_PROBE_ACK 后必须标记已直连"
    );
    assert!(saw_keepalive, "双向确认后应立即补发加密 Keepalive 同步对端状态");

    node_b.shutdown();
    let _ = fs::remove_dir_all(&dir_b);
}

#[test]
fn peer_health_adaptive_backoff_piggyback_and_fast_teardown() {
    let t0 = Instant::now();
    let mut h = PeerHealth::new(t0);
    assert_eq!(h.text_ack_ms(), TEXT_ACK_MS);
    assert_eq!(h.idle_interval_ms(), IDLE_BASE_KEEPALIVE_MS);

    // 1. 正常空闲保活按 2s → 4s → 8s → 14s 指数退避，同时记录 RTT 与 0% 丢包
    let t1 = t0 + Duration::from_millis(2100);
    assert_eq!(h.poll_tick(t1, t0, None), KeepaliveAction::SendPing);
    h.on_ping_sent(t1);
    let t1_ack = t1 + Duration::from_millis(40);
    h.on_keepalive_ack(t1_ack);
    assert_eq!(h.rtt_ms_rounded(), Some(40));
    assert_eq!(h.loss_rate_pct(), Some(0));
    assert_eq!(h.idle_interval_ms(), 4_000);
    assert_eq!(h.text_ack_ms(), TEXT_ACK_MS);

    // 退避到 4s / 8s / 14s 上限
    for expected in [8_000, IDLE_MAX_KEEPALIVE_MS, IDLE_MAX_KEEPALIVE_MS] {
        let ping_at = t1_ack + Duration::from_secs(15);
        h.on_ping_sent(ping_at);
        h.on_keepalive_ack(ping_at + Duration::from_millis(40));
        assert_eq!(h.idle_interval_ms(), expected);
    }

    // 2. Piggybacked Liveness：在途 ping 期间只要收到其他业务包（last_activity > sent_at）就不判丢包
    let p_sent = t0 + Duration::from_secs(30);
    h.on_ping_sent(p_sent);
    let rx_after = p_sent + Duration::from_millis(100);
    h.on_any_valid_rx();
    assert_eq!(
        h.poll_tick(p_sent + Duration::from_secs(3), rx_after, None),
        KeepaliveAction::None
    );
    assert_eq!(h.consecutive_losses(), 0);
    assert_eq!(h.loss_rate_pct(), Some(0));

    // 3. 高延迟弱网：text_ack_ms 动态拉长并钳制在 900..=1800ms，5 分钟窗口平滑上调 min_rtt
    let mut h_slow = PeerHealth::new(t0);
    h_slow.record_rtt(t0, 450.0);
    assert_eq!(h_slow.text_ack_ms(), 1350);
    assert_eq!(h_slow.min_rtt_ms(), 450.0);
    // 第 1 个 5 分钟窗口结束时切入高延迟窗口，完整第 2 个窗口结束后按 1/8 步长平滑上调 min_rtt（450 → 500）
    let w2_start = t0 + Duration::from_secs(MIN_RTT_WINDOW_SECS + 1);
    h_slow.record_rtt(w2_start, 850.0);
    assert_eq!(h_slow.min_rtt_ms(), 450.0);
    let w3_start = w2_start + Duration::from_secs(MIN_RTT_WINDOW_SECS + 1);
    h_slow.record_rtt(w3_start, 850.0);
    assert!(h_slow.min_rtt_ms() > 450.0 && h_slow.min_rtt_ms() < 850.0);
    for _ in 0..20 {
        h_slow.record_rtt(w3_start + Duration::from_secs(1), 900.0);
    }
    assert_eq!(h_slow.text_ack_ms(), TEXT_ACK_MAX_MS);

    // 4. tx && !rx 单向无回包：1s 立即快探，7s 立即拆链
    let mut h_bh = PeerHealth::new(t0);
    assert_eq!(
        h_bh.poll_tick(
            t0 + Duration::from_millis(1100),
            t0,
            Some(t0 + Duration::from_millis(50))
        ),
        KeepaliveAction::SendPing
    );
    assert_eq!(
        h_bh.poll_tick(
            t0 + Duration::from_secs(8),
            t0,
            Some(t0 + Duration::from_millis(50))
        ),
        KeepaliveAction::ExpireDead
    );

    // 5. 连续 5 次保活探针超时直接 ExpireDead
    let mut h_loss = PeerHealth::new(t0);
    let mut now = t0;
    for i in 0..MAX_CONSECUTIVE_PING_LOSSES {
        h_loss.on_ping_sent(now);
        now += Duration::from_millis(PING_TIMEOUT_MS + 10);
        let act = h_loss.poll_tick(now, t0, None);
        if i + 1 < MAX_CONSECUTIVE_PING_LOSSES {
            assert_eq!(act, KeepaliveAction::SendPing);
            assert_eq!(h_loss.idle_interval_ms(), MIN_KEEPALIVE_MS);
        } else {
            assert_eq!(act, KeepaliveAction::ExpireDead);
        }
    }
    assert_eq!(h_loss.loss_rate_pct(), Some(100));
}

#[test]
fn outgoing_transfer_distinguishes_wireless_loss_from_queue_congestion() {
    let dir = tmp_dir("weak_net_cc");
    let path = dir.join("sample.bin");
    fs::write(&path, vec![0xAB; 1024]).unwrap();
    let file = File::open(&path).unwrap();

    let t0 = Instant::now();
    let mut out = OutgoingTransfer::new_for_test(file, 80, t0);
    out.record_rtt_sample(t0, 30.0);
    out.record_rtt_sample(t0 + Duration::from_millis(10), 32.0);

    // 1. 无线随机丢包（快速重传且 srtt ≈ min_rtt）：仅温和降窗至 7/8（80 → 70）
    let t1 = t0 + Duration::from_millis(200);
    out.on_loss_event(t1, false);
    assert_eq!(out.cwnd, 70);
    assert_eq!(out.ssthresh, 70);

    // 2. 路由器排队膨胀（srtt > min_rtt * 1.8 + 15ms）：判定真实拥塞并腰斩（70 → 35）
    let mut ts = t1 + Duration::from_millis(20);
    for _ in 0..24 {
        out.record_rtt_sample(ts, 160.0);
        ts += Duration::from_millis(10);
    }
    let t2 = ts + Duration::from_millis(300);
    out.on_loss_event(t2, false);
    assert_eq!(out.cwnd, 35);
    assert_eq!(out.ssthresh, 35);

    // 3. RTO 超时一律腰斩（35 → 17）
    let t3 = t2 + Duration::from_millis(300);
    out.on_loss_event(t3, true);
    assert_eq!(out.cwnd, 17);
    assert_eq!(out.ssthresh, 17);

    drop(out);
    let _ = fs::remove_dir_all(&dir);
}
