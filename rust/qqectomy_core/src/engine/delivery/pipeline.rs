//! 消息投递状态机与多通道执行管道（P2P 直连 -> Nostr 加密中继 -> 邮箱兜底 / 混合群发）。

use super::{
    calc_rumor_overhead_bytes, connections, encode_small_media_payloads_with_overhead, enqueue,
    failed, publish_with_progress, split_completion, Completion, Delivery, EchoEngine, EngineLock,
};
use crate::email::{send_email, OutgoingEmail};
use crate::models::{ConversationKind, CoreEvent, Message, MessageStatus, TransportKind};
use crate::nostr::{now_unix_secs, NostrEvent, PublishError};
use crate::p2p::{
    NostrFileManifest, NostrMediaRef, P2pChatText, P2pError, P2pFileOffer, P2pNode,
    NOSTR_FILE_MANIFEST_PREFIX, NOSTR_MEDIA_REF_PREFIX,
};
use serde_json::Value;
use std::sync::Arc;
use std::time::{Duration, Instant};

impl Delivery {
    pub(super) fn start(
        self,
        runtime: &tokio::runtime::Handle,
        display_name: String,
        node: Option<Arc<P2pNode>>,
        mixed: bool,
        retry: bool,
    ) -> Result<Value, String> {
        let transport = self.plan.primary;
        let email = transport == TransportKind::Email;
        let mut message = Message {
            id: self.message_id.clone(),
            conversation_id: self.conversation.id.clone(),
            sender_id: if email {
                self.email_cfg
                    .as_ref()
                    .ok_or("邮箱通道不可用")?
                    .email
                    .clone()
            } else {
                self.keys.pubkey_hex()
            },
            sender_name: display_name,
            body: self.body.clone(),
            transport,
            encrypted: !email
                || (self.conversation.kind == ConversationKind::Direct
                    && self.conversation.peer_pubkey.is_some()),
            outgoing: true,
            status: MessageStatus::Sending,
            created_at: self.now,
            attachment_name: self
                .attachment
                .as_ref()
                .map(|(desc, _, _)| desc.file_name.clone()),
            attachment_path: self
                .attachment
                .as_ref()
                .map(|(_, _, path)| path.to_string_lossy().into_owned()),
            attachment_size: self
                .attachment
                .as_ref()
                .map_or(0, |(desc, _, _)| desc.size as i64),
            error: None,
            fallback_reason: self.plan.fallback_reason_hint.map(str::to_owned),
            reply_to_id: self.reply_to_id.clone(),
            reply_to_sender: self.reply_to_sender.clone(),
            reply_to_snippet: self.reply_to_snippet.clone(),
            ..Message::default()
        };
        if mixed {
            message.encrypted = false;
            message.fallback_reason = Some("混合群聊：分别投递公钥成员和邮箱成员".into());
            self.insert(&message, retry)?;
            runtime.spawn(self.send_mixed(node, message.fallback_reason.clone()));
            return Ok(serde_json::to_value(message).unwrap());
        }
        match transport {
            TransportKind::P2p => {
                let node = node.ok_or_else(|| "P2P 模块未就绪".to_string())?;
                message.fallback_reason = None;
                self.insert(&message, retry)?;
                runtime.spawn(self.send_direct(node));
            }
            TransportKind::Nostr => {
                self.insert(&message, retry)?;
                runtime.spawn(self.send_nostr(message.fallback_reason.clone()));
            }
            TransportKind::Email => {
                self.insert(&message, retry)?;
                let manifest = self.plan.send_nostr_manifest_on_email;
                runtime.spawn(self.send_email_fallback(
                    message.fallback_reason.clone(),
                    manifest,
                    None,
                ));
            }
        }
        Ok(serde_json::to_value(message).unwrap())
    }

    // 账号切换或消息已送达时，停止后续降级，避免跨账号写入和重复发送。
    fn update_status(
        &self,
        status: MessageStatus,
        transport: TransportKind,
        error: Option<&str>,
        reason: Option<&str>,
    ) -> bool {
        let store = self.storage.guard();
        if store.media_dir() != self.account_media.as_path() {
            return false;
        }
        let Ok(Some(message)) =
            store.update_message_status(&self.message_id, status, transport, error, reason)
        else {
            return false;
        };
        EchoEngine::push_event(&self.events, CoreEvent::MessageUpdated { message });
        true
    }

    async fn send_nostr(self, reason: Option<String>) {
        if self.email_cfg.is_none()
            || (self.plan.primary != TransportKind::P2p
                && self.plan.fallback != Some(TransportKind::Email))
            || self.conversation.kind != ConversationKind::Direct
            || self.email_recipients.is_empty()
        {
            self.queue_nostr(self.completion(TransportKind::Nostr, reason.as_deref()))
                .await;
            return;
        }
        match self.publish_nostr_once().await {
            Ok(()) => self.finish(TransportKind::Nostr, Ok(()), reason.as_deref()),
            Err(error) => {
                // 连接池停止、超时、断线或限流都属于“可能已送达”，禁止自动补邮箱造成重复。
                // 仅发布前无可用中继或全部中继明确永久拒收时才允许自动降级邮箱。
                if !error.can_fallback_to_email() {
                    let status = if error.is_unconfirmed() {
                        MessageStatus::Unconfirmed
                    } else {
                        MessageStatus::Failed
                    };
                    self.update_status(
                        status,
                        TransportKind::Nostr,
                        Some(&error.to_string()),
                        reason.as_deref(),
                    );
                    return;
                }
                let reason = "Nostr 明确未投递，已自动降级邮箱";
                if self.update_status(
                    MessageStatus::Sending,
                    TransportKind::Email,
                    None,
                    Some(reason),
                ) {
                    let manifest = self.plan.send_nostr_manifest_on_email;
                    self.send_email_fallback(Some(reason.to_owned()), manifest, None)
                        .await;
                }
            }
        }
    }

    async fn publish_nostr_once(&self) -> Result<(), PublishError> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.queue_nostr(Box::new(move |result| {
            let _ = tx.send(result);
        }))
        .await;
        tokio::time::timeout(Duration::from_secs(95), rx)
            .await
            .map_err(|_| PublishError::Unconfirmed {
                message: "中继确认超时，消息可能已送达".to_owned(),
                details: Vec::new(),
            })?
            .map_err(|_| PublishError::Unconfirmed {
                message: "Nostr 发布任务中断".to_owned(),
                details: vec![],
            })?
    }

    fn insert(&self, message: &Message, retry: bool) -> Result<(), String> {
        let store = self.storage.guard();
        if store.media_dir() != self.account_media.as_path() {
            return Err("账号已切换，停止发送".into());
        }
        let ready = if retry {
            store
                .prepare_message_retry(&message.id, message.transport)
                .map_err(|e| e.to_string())?
                .is_some()
        } else if self.conversation.kind == ConversationKind::Group {
            store
                .insert_with_recipients(
                    message,
                    &self.nostr_recipients,
                    &self.email_recipients,
                    &self.options,
                )
                .map_err(|e| e.to_string())?
        } else if self.options != Default::default() {
            store
                .insert_with_recipients(message, &[], &[], &self.options)
                .map_err(|e| e.to_string())?
        } else {
            store.insert_message(message).map_err(|e| e.to_string())?
        };
        if !ready {
            return Err("原消息不存在或已在投递，停止重复发送".into());
        }
        Ok(())
    }

    fn group_id(&self) -> Option<&str> {
        self.conversation.id.strip_prefix("grp:")
    }

    fn group_title(&self) -> Option<&str> {
        (self.conversation.kind == ConversationKind::Group)
            .then_some(self.conversation.title.as_str())
    }

    fn wraps(&self, content: &str, include_self: bool) -> Result<Vec<NostrEvent>, String> {
        crate::nostr::build_nip17_gift_wraps_full(
            &self.keys,
            &self.nostr_recipients,
            content,
            self.group_id(),
            self.group_title(),
            Some(&self.message_id),
            include_self,
            self.now,
            false,
            crate::nostr::ReplyTags {
                id: self.reply_to_id.as_deref(),
                sender: self.reply_to_sender.as_deref(),
                snippet: self.reply_to_snippet.as_deref(),
            },
        )
        .map(|(_, wraps)| wraps)
        .map_err(|err| err.to_string())
    }

    fn rumor_overhead_bytes(&self) -> usize {
        calc_rumor_overhead_bytes(
            self.nostr_recipients.len(),
            self.group_id(),
            self.group_title(),
            &self.message_id,
        )
    }

    async fn message_wraps(&self) -> Result<Vec<NostrEvent>, String> {
        let Some((descriptor, bytes, _)) = &self.attachment else {
            return self.wraps(&self.body, true);
        };
        if !self.plan.inline_nostr_media {
            return Err("大附件禁止经 Nostr 传输".to_string());
        }
        // 统一媒体 SHA-256 乐观引用：私聊对端已知持有同哈希资源时，只发 1 条轻量引用消息（对端若清缓存/换机未命中将自动回发 MediaFetch 补发）
        if self.conversation.kind == ConversationKind::Direct && self.nostr_recipients.len() == 1 {
            let peer = &self.nostr_recipients[0];
            let peer_known = {
                let st = self.storage.guard();
                st.media_dir() == self.account_media.as_path()
                    && st.peer_has_media(peer, &descriptor.sha256)
            };
            if peer_known {
                let media_ref = NostrMediaRef {
                    v: 1,
                    message_id: self.message_id.clone(),
                    body: self.body.clone(),
                    descriptor: descriptor.clone(),
                };
                if let Ok(json) = serde_json::to_string(&media_ref) {
                    let payload = format!("{NOSTR_MEDIA_REF_PREFIX}{json}");
                    return self.wraps(&payload, true);
                }
            }
        }
        let payloads = encode_small_media_payloads_with_overhead(
            &self.message_id,
            &self.body,
            descriptor,
            bytes,
            self.rumor_overhead_bytes(),
        )?;
        // 多片小媒体不再给自己重复发 48 份本体副本（事件数、加密耗时与中继流量直接减半），
        // 且把密集 NIP-17 加密移入 spawn_blocking，避免阻塞 2 线程 Tokio 异步网络调度。
        let include_self = payloads.len() == 1;
        let keys = self.keys.clone();
        let recipients = self.nostr_recipients.clone();
        let group_id = self.group_id().map(str::to_owned);
        let group_title = self.group_title().map(str::to_owned);
        let message_id = self.message_id.clone();
        let created_at = self.now;
        let reply_id = self.reply_to_id.clone();
        let reply_sender = self.reply_to_sender.clone();
        let reply_snippet = self.reply_to_snippet.clone();
        tokio::task::spawn_blocking(move || {
            let mut all_wraps =
                Vec::with_capacity(payloads.len() * (recipients.len() + usize::from(include_self)));
            for payload in payloads {
                let (_, wraps) = crate::nostr::build_nip17_gift_wraps_full(
                    &keys,
                    &recipients,
                    &payload,
                    group_id.as_deref(),
                    group_title.as_deref(),
                    Some(&message_id),
                    include_self,
                    created_at,
                    false,
                    crate::nostr::ReplyTags {
                        id: reply_id.as_deref(),
                        sender: reply_sender.as_deref(),
                        snippet: reply_snippet.as_deref(),
                    },
                )
                .map_err(|err| err.to_string())?;
                all_wraps.extend(wraps);
            }
            Ok(all_wraps)
        })
        .await
        .map_err(|err| format!("加密任务中断: {err}"))?
    }

    fn completion(&self, transport: TransportKind, reason: Option<&str>) -> Completion {
        let storage = self.storage.clone();
        let events = self.events.clone();
        let message_id = self.message_id.clone();
        let account_media = self.account_media.clone();
        let reason = reason.map(str::to_owned);
        Box::new(move |result| {
            let status = match (&result, transport) {
                (Ok(()), TransportKind::Nostr) => MessageStatus::RelayAccepted,
                (Ok(()), _) => MessageStatus::Sent,
                (Err(error), _) if error.is_unconfirmed() => MessageStatus::Unconfirmed,
                (Err(_), _) => MessageStatus::Failed,
            };
            let store = storage.guard();
            if store.media_dir() != account_media.as_path() {
                return;
            }
            let updated = store.update_message_status(
                &message_id,
                status,
                transport,
                result.err().map(|e| e.to_string()).as_deref(),
                reason.as_deref(),
            );
            if let Ok(Some(message)) = updated {
                EchoEngine::push_event(&events, CoreEvent::MessageUpdated { message });
            }
        })
    }

    async fn queue_nostr(&self, completion: Completion) {
        let wraps = self.message_wraps().await;
        if self.storage.guard().media_dir() != self.account_media.as_path() {
            return;
        }
        let progress =
            (self.conversation.kind == ConversationKind::Group).then(|| self.recipient_progress());
        publish_with_progress(&self.nostr_pool, wraps, progress, completion);
    }

    fn finish(&self, transport: TransportKind, result: Result<(), String>, reason: Option<&str>) {
        self.completion(transport, reason)(result.map_err(failed));
    }

    fn recipient_progress(&self) -> crate::nostr::RecipientAccepted {
        let storage = self.storage.clone();
        let media = self.account_media.clone();
        let id = self.message_id.clone();
        Box::new(move |peer| {
            let store = storage.guard();
            if store.media_dir() != media.as_path() {
                return Err("账号已切换".into());
            }
            store.accept_recipient(&id, peer).map_err(|e| e.to_string())
        })
    }

    async fn send_mixed(mut self, node: Option<Arc<P2pNode>>, reason: Option<String>) {
        let (peers, mail) = split_completion(self.completion(self.plan.primary, reason.as_deref()));
        if self.plan.primary == TransportKind::P2p {
            let result = match node {
                Some(node) => self.send_to_peers(&node).await,
                None => Err(P2pError::Disabled),
            };
            if matches!(result, Err(P2pError::Cancelled)) {
                drop(peers);
                drop(mail);
                self.finish(
                    TransportKind::P2p,
                    Err(P2pError::Cancelled.to_string()),
                    Some("传输已取消"),
                );
                return;
            }
            if result.is_err() && self.plan.fallback == Some(TransportKind::Nostr) {
                self.queue_nostr(peers).await;
            } else {
                peers(result.map_err(|err| failed(err.to_string())));
            }
        } else {
            self.queue_nostr(peers).await;
        }
        self.send_email_fallback(reason, false, Some(mail)).await;
    }

    async fn send_to_peers(&mut self, node: &P2pNode) -> Result<(), P2pError> {
        // 群成员较多时使用最多 3 路有界并发，避免单个离线成员串行拖慢整个群发送
        let sem = Arc::new(tokio::sync::Semaphore::new(3));
        let this = &*self;
        let mut futs = Vec::with_capacity(this.nostr_recipients.len());
        for peer in &this.nostr_recipients {
            let sem = sem.clone();
            let peer = peer.clone();
            let had_session = node.has_active_session(&peer);
            futs.push(async move {
                let Ok(_permit) = sem.acquire_owned().await else {
                    return (peer, Err(P2pError::Cancelled));
                };
                let res = if let Some((descriptor, _, path)) = &this.attachment {
                    let offer = P2pFileOffer {
                        transfer_id: format!("{}:{}", this.message_id, &peer[..8.min(peer.len())]),
                        message_id: this.message_id.clone(),
                        conversation_id: this.conversation.id.clone(),
                        group_id: this.group_id().map(str::to_owned),
                        group_title: this.group_title().map(str::to_owned),
                        body: this.body.clone(),
                        created_at: this.now,
                        descriptor: descriptor.clone(),
                    };
                    // 仅限制握手和 FileAccept，已开始的数据传输仍按有效进度判断。
                    let p2p_timeout = if had_session && this.plan.fallback.is_some() {
                        Duration::from_millis(if this.plan.inline_nostr_media {
                            1500
                        } else {
                            3000
                        })
                    } else if had_session {
                        Duration::from_secs(10)
                    } else if this.plan.inline_nostr_media {
                        Duration::from_secs(2)
                    } else {
                        Duration::from_secs(8)
                    };
                    node.send_file(peer.clone(), offer, path.clone(), p2p_timeout)
                        .await
                } else {
                    let chat = P2pChatText {
                        message_id: this.message_id.clone(),
                        conversation_id: this.conversation.id.clone(),
                        group_id: this.group_id().map(str::to_owned),
                        group_title: this.group_title().map(str::to_owned),
                        body: this.body.clone(),
                        created_at: this.now,
                        reply_to_id: this.reply_to_id.clone(),
                        reply_to_sender: this.reply_to_sender.clone(),
                        reply_to_snippet: this.reply_to_snippet.clone(),
                    };
                    node.send_text(peer.clone(), chat).await
                };
                match &res {
                    Ok(()) => {
                        connections::clear_p2p_failure(&this.p2p_fail_cooldown, &peer);
                        if this.conversation.kind == ConversationKind::Group {
                            let st = this.storage.guard();
                            if st.media_dir() == this.account_media.as_path() {
                                let _ = st.accept_recipient(&this.message_id, &peer);
                            }
                        }
                        if let Some((desc, _, _)) = &this.attachment {
                            let st = this.storage.guard();
                            if st.media_dir() == this.account_media.as_path() {
                                let _ =
                                    st.mark_peer_has_media(&peer, &desc.sha256, now_unix_secs());
                            }
                        }
                    }
                    Err(P2pError::Timeout(_) | P2pError::NotConnected | P2pError::Io(_)) => {
                        connections::record_p2p_failure(&this.p2p_fail_cooldown, &peer);
                    }
                    Err(_) => {}
                }
                (peer, res)
            });
        }
        let results = futures_util::future::join_all(futs).await;
        let mut first_err: Option<P2pError> = None;
        let mut failed_peers = Vec::new();
        for (peer, res) in results {
            if let Err(err) = res {
                // 任意一路收到用户主动取消时优先保留 Cancelled，绝不触发自动降级
                if matches!(err, P2pError::Cancelled) {
                    return Err(P2pError::Cancelled);
                }
                if first_err.is_none() {
                    first_err = Some(err);
                }
                failed_peers.push(peer);
            }
        }
        if let Some(err) = first_err {
            // 群聊仅对 P2P 失败的成员降级 Nostr，不再对已直连送达的成员重复发中继
            if self.conversation.kind == ConversationKind::Group && !failed_peers.is_empty() {
                self.nostr_recipients = failed_peers;
            }
            return Err(err);
        }
        Ok(())
    }

    async fn send_direct(mut self, node: Arc<P2pNode>) {
        let Err(p2p_err) = self.send_to_peers(&node).await else {
            self.finish(TransportKind::P2p, Ok(()), None);
            return;
        };
        if matches!(p2p_err, P2pError::Cancelled) {
            self.finish(
                TransportKind::P2p,
                Err(p2p_err.to_string()),
                Some("传输已取消"),
            );
            return;
        }
        // 仅当对端不在失败冷却期时才后台继续尝试建连，避免小图刚超时又发一轮重复 Offer 轰炸中继
        if self.attachment.is_some()
            && self.plan.inline_nostr_media
            && self.conversation.kind == ConversationKind::Direct
        {
            if let Some(peer) = self.nostr_recipients.first().cloned() {
                if !node.has_active_session(&peer)
                    && !connections::is_p2p_in_cooldown(&self.p2p_fail_cooldown, &peer)
                {
                    let bg_node = node.clone();
                    tokio::spawn(async move {
                        let _ = bg_node.connect_peer(peer, Duration::from_secs(8)).await;
                    });
                }
            }
        }
        let error = p2p_err.to_string();
        let has_file = self.attachment.is_some();
        let reason = if has_file {
            format!("P2P 直连失败（{error}），已自动降级")
        } else {
            format!("P2P 会话断开（{error}），文字已自动降级")
        };
        match self.plan.fallback {
            Some(TransportKind::Nostr) | None if !has_file || self.plan.inline_nostr_media => {
                if self.update_status(
                    MessageStatus::Sending,
                    TransportKind::Nostr,
                    None,
                    Some(&reason),
                ) {
                    self.send_nostr(Some(reason)).await;
                }
            }
            Some(TransportKind::Email) if !self.email_recipients.is_empty() => {
                let manifest = has_file && self.plan.send_nostr_manifest_on_email;
                self.send_email_fallback(Some(reason), manifest, None).await;
            }
            _ => self.finish(
                TransportKind::P2p,
                Err(error),
                Some(if has_file {
                    "P2P 失败且无可用降级通道"
                } else {
                    &reason
                }),
            ),
        }
    }

    async fn send_email_fallback(
        mut self,
        reason: Option<String>,
        send_manifest: bool,
        completion: Option<Completion>,
    ) {
        let Some(cfg) = self.email_cfg.as_ref() else {
            let error = "邮箱通道不可用".to_owned();
            if let Some(done) = completion {
                done(Err(failed(error)));
            } else {
                self.finish(TransportKind::Email, Err(error), reason.as_deref());
            }
            return;
        };
        let conv = &self.conversation;
        let body = &self.body;
        let last_smtp = &self.last_smtp;
        let unified_mid = &self.message_id;
        let email_recipients = self.email_recipients.clone();
        let att = self
            .attachment
            .take()
            .map(|(descriptor, bytes, _)| (descriptor, bytes));
        let subject = if conv.kind == ConversationKind::Group {
            format!("[QQectomy 群] {}", conv.title)
        } else {
            format!("[QQectomy] {}", conv.title)
        };
        let manifest_desc = att.as_ref().map(|(d, _)| d.clone());
        let req = OutgoingEmail {
            recipients: email_recipients,
            subject,
            body: body.clone(),
            recipient_pubkey_hex: conv.peer_pubkey.clone(),
            group_id: conv.id.strip_prefix("grp:").map(|s| s.to_string()),
            group_title: if conv.kind == ConversationKind::Group {
                Some(conv.title.clone())
            } else {
                None
            },
            attachment: att.map(|(d, b)| (d.file_name, b)),
            echo_msg_id: Some(unified_mid.clone()),
        };

        // QQ 邮箱 SMTP 防反垃圾频控：两次发信至少间隔 1.5s
        let wait = {
            let guard = last_smtp.guard();
            guard.and_then(|t| {
                let elapsed = t.elapsed();
                if elapsed < Duration::from_millis(1500) {
                    Some(Duration::from_millis(1500) - elapsed)
                } else {
                    None
                }
            })
        };
        if let Some(d) = wait {
            tokio::time::sleep(d).await;
        }
        {
            let store = self.storage.guard();
            if store.media_dir() != self.account_media.as_path() {
                return;
            }
            if completion.is_none() && self.plan.primary != TransportKind::Email {
                // 经 Nostr 降级时消息已切到邮箱，直接从 P2P 降级时仍为 P2P。
                let expected = if self.plan.fallback == Some(TransportKind::Nostr)
                    || self.plan.primary == TransportKind::Nostr
                {
                    TransportKind::Email
                } else {
                    TransportKind::P2p
                };
                match store.awaiting_fallback(unified_mid, expected) {
                    Ok(true) => {}
                    Ok(false) => return,
                    Err(error) => {
                        drop(store);
                        self.finish(expected, Err(error.to_string()), reason.as_deref());
                        return;
                    }
                }
            }
        }
        let res = send_email(cfg, &self.keys, req).await;
        *last_smtp.guard() = Some(Instant::now());
        let result = match res {
            Ok(mid) => {
                if send_manifest && !self.nostr_recipients.is_empty() {
                    if let Some(desc) = manifest_desc {
                        let mf = NostrFileManifest {
                            v: 1,
                            message_id: unified_mid.clone(),
                            body: body.clone(),
                            descriptor: desc,
                            delivered_via: "email".to_string(),
                        };
                        if let Ok(js) = serde_json::to_string(&mf) {
                            let content = format!("{NOSTR_FILE_MANIFEST_PREFIX}{js}");
                            if let Ok(wraps) = self.wraps(&content, false) {
                                let _ = enqueue(&self.nostr_pool, &wraps, "Nostr 未就绪");
                            }
                        }
                    }
                }
                let store = self.storage.guard();
                if store.media_dir() == self.account_media.as_path() {
                    let _ = store.record_email_thread(&mid, &conv.id, self.now);
                    if conv.kind == ConversationKind::Group {
                        for peer in &self.email_recipients {
                            let _ = store.accept_recipient(unified_mid, peer);
                        }
                    }
                }
                Ok(())
            }
            Err(err) => Err(err.to_string()),
        };
        if let Some(completion) = completion {
            completion(result.map_err(failed));
        } else {
            self.finish(TransportKind::Email, result, reason.as_deref());
        }
    }
}
