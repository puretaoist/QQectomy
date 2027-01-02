part of 'echo_controller.dart';

mixin _EchoEvents on _EchoAccounts {
  int _compareConversations(EchoConversation a, EchoConversation b) {
    if (a.archived != b.archived) return a.archived ? 1 : -1;
    if (a.pinned != b.pinned) return a.pinned ? -1 : 1;
    final time = b.lastTime.compareTo(a.lastTime);
    return time != 0 ? time : a.id.compareTo(b.id);
  }

  Future<void> _refreshConversations() async {
    final generation = _accountGeneration;
    final revision = ++_conversationRevision;
    final raw = (await client.command(Cmd.listConversations)) as List<dynamic>;
    if (_disposed || generation != _accountGeneration) return;
    if (revision != _conversationRevision) {
      _conversationSyncPending = true;
      return;
    }
    conversations = _decodeRows(raw, EchoConversation.fromJson)
      ..sort(_compareConversations);
    _conversationSyncPending = false;
  }

  Future<void> _refreshVisibleWindow() async {
    final cid = _visibleConversationId;
    if (cid == null || !_appInForeground || appLocked) return;
    if (!_listAtBottom) {
      _tailDropped.add(cid);
      return;
    }
    await refreshLatestMessages(cid);
  }

  @override
  Future<void> _reloadCoreState() async {
    final generation = _accountGeneration;
    bool stale() => _disposed || generation != _accountGeneration;
    final idRaw = await client.command(Cmd.getIdentity);
    if (stale()) return;
    identity = EchoIdentity.fromJson(idRaw as Map<String, dynamic>);
    _nativeProfileSync = idRaw['native_profile_sync'] == true;
    vaultMode = identity!.vaultMode;
    vaultNotice = identity!.vaultNotice;
    appLockEnabled = identity!.appLockEnabled;
    if (identity!.accountDir.isNotEmpty) {
      onAccountDirectoryChanged?.call(identity!.accountDir);
    }

    final accRaw =
        (await client.command(Cmd.listAccounts)) as Map<String, dynamic>;
    if (stale()) return;
    final rawList = (accRaw['accounts'] as List<dynamic>?) ?? const <dynamic>[];
    accounts = rawList
        .whereType<Map<String, dynamic>>()
        .map(EchoAccountSummary.fromJson)
        .toList(growable: false);
    if (accRaw['vault_mode'] is String) {
      vaultMode = accRaw['vault_mode'] as String;
    }
    if (accRaw['vault_notice'] is String) {
      vaultNotice = accRaw['vault_notice'] as String;
    }
    if (accRaw['app_lock_enabled'] is bool) {
      appLockEnabled = accRaw['app_lock_enabled'] as bool;
    }

    await _refreshConversations();
    if (stale()) return;

    final contactRaw =
        (await client.command(Cmd.listContacts)) as List<dynamic>;
    if (stale()) return;
    _replaceContacts(_decodeRows(contactRaw, EchoContact.fromJson));

    final relayRaw = (await client.command(Cmd.listRelays)) as List<dynamic>;
    if (stale()) return;
    relays = _decodeRows(relayRaw, EchoRelayStatus.fromJson);

    final proxyRaw = await client.command(Cmd.getNostrProxy);
    if (stale()) return;
    nostrProxy = ((proxyRaw as Map<String, dynamic>)['proxy'] ?? '').toString();

    try {
      final turnRaw = await client.command(Cmd.getVoiceTurnConfig);
      if (!stale() && turnRaw is Map<String, dynamic>) {
        voiceTurnUrl = (turnRaw['url'] ?? '').toString();
        voiceTurnUsername = (turnRaw['username'] ?? '').toString();
        voiceTurnCredential = (turnRaw['credential'] ?? '').toString();
      }
    } on Object {
      // 兼容测试桩未实现该命令的场景。
    }

    final p2pRaw = await client.command(Cmd.getP2pStatus);
    if (stale()) return;
    p2pStatus = EchoP2pStatus.fromJson(p2pRaw as Map<String, dynamic>);

    final emailRaw = await client.command(Cmd.getEmailConfig);
    if (stale()) return;
    emailConfig = EchoEmailConfig.fromJson(emailRaw as Map<String, dynamic>);
    emailNote = emailConfig.enabled ? '${emailConfig.email} 等待同步' : '未启用';

    final statsRaw = await client.command(Cmd.getStorageStats);
    if (stale()) return;
    storageStats = EchoStorageStats.fromJson(statsRaw as Map<String, dynamic>);
    try {
      final rrRaw = await client.command(Cmd.getReadReceiptsEnabled);
      if (!stale() && rrRaw is Map<String, dynamic> && rrRaw['enabled'] is bool) {
        readReceiptsEnabled = rrRaw['enabled'] as bool;
      }
    } on Object {
      // 兼容测试桩未实现该命令的场景。
    }
    _scheduleStickerRefresh();
    unawaited(_requestMissingAvatars());
  }

  Future<void> _drainEvents() async {
    if (_disposed) return;
    if (_draining) {
      _drainAgain = true;
      return;
    }
    _draining = true;
    try {
      do {
        _drainAgain = false;
        final generation = _accountGeneration;
        final List<CoreArgs> events;
        try {
          events = await client.pollEvents();
        } on Object {
          _conversationSyncPending = true;
          return;
        }
        if (_disposed || _accountGeneration != generation) continue;
        final switched = events.lastIndexWhere(
          (ev) => ev['type'] == 'account_switched',
        );
        if (switched >= 0 &&
            events[switched]['pubkey_hex'] != identity?.pubkeyHex) {
          try {
            await _reloadAccount();
          } on Object {
            _conversationSyncPending = true;
            return;
          }
          _drainAgain = true;
          continue;
        }
        var dirty = false;
        var reloadAll = false;
        var contactsDirty = false;
        var avatarsDirty = false;
        var stickersDirty = false;
        var syncConversations = _conversationSyncPending || switched >= 0;
        final previews = <EchoMessage>[];
        for (final ev in events.skip(switched + 1)) {
          try {
            switch (ev['type']) {
              case 'new_message':
                final msg = EchoMessage.fromJson(
                  ev['message'] as Map<String, dynamic>,
                );
                if (msg.id.isEmpty || msg.conversationId.isEmpty) continue;
                if (_insertMessageInMemory(msg)) {
                  previews.add(msg);
                  if (!msg.outgoing && !appLocked) _incoming.add(msg);
                }
                if (!msg.outgoing &&
                    msg.attachmentPath != null &&
                    isStickerFileName(msg.attachmentName)) {
                  stickersDirty = true;
                }
                syncConversations = true;
                dirty = true;
              case 'message_updated':
                final msg = EchoMessage.fromJson(
                  ev['message'] as Map<String, dynamic>,
                );
                _upsertMessageInMemory(msg);
                if (!msg.outgoing &&
                    msg.attachmentPath != null &&
                    isStickerFileName(msg.attachmentName)) {
                  stickersDirty = true;
                }
                dirty = true;
              case 'conversation_updated':
                // 事件可能早于最近一次已读。只用它触发校准，避免旧角标闪回。
                syncConversations = true;
                avatarsDirty = true;
                dirty = true;
              case 'contact_updated':
                contactsDirty = true;
                dirty = true;
              case 'relay_status_changed':
                final raw =
                    (ev['relays'] as List<dynamic>?) ?? const <dynamic>[];
                relays = _decodeRows(raw, EchoRelayStatus.fromJson);
                avatarsDirty = true;
                dirty = true;
              case 'email_status_changed':
                emailConnected = (ev['connected'] as bool?) ?? false;
                emailNote = (ev['note'] ?? '').toString();
                dirty = true;
              case 'p2p_status_changed':
                p2pStatus = EchoP2pStatus.fromJson(
                  ev['status'] as Map<String, dynamic>,
                );
                avatarsDirty = true;
                dirty = true;
              case 'p2p_transfer_progress':
                final prog = EchoP2pTransferProgress.fromJson(
                  ev['progress'] as Map<String, dynamic>,
                );
                if (prog.status == 'in_progress') {
                  _transfers[prog.transferId] = prog;
                } else {
                  _transfers.remove(prog.transferId);
                }
                dirty = true;
              case 'voice_signal':
                if (!appLocked && ev['account'] == identity?.pubkeyHex) {
                  _voiceSignals.add(ev);
                }
              case 'bot_request':
                if (!appLocked) {
                  _botRequests.add(EchoBotRequest.fromJson(ev));
                }
              case 'bot_reply_result':
                if (ev['account'] == identity?.pubkeyHex) {
                  _botReplyResults.add(ev);
                }
              case 'peer_typing':
                final cid = (ev['conversation_id'] ?? '').toString();
                final pk = (ev['peer_pubkey'] ?? '').toString();
                if (cid.isNotEmpty && pk.isNotEmpty) {
                  _typingPeers[cid] = (
                    peerPubkey: pk,
                    expiresAt: DateTime.now().add(const Duration(seconds: 6)),
                  );
                  _scheduleTypingExpiry();
                  dirty = true;
                }
              case 'messages_deleted':
                final cid = (ev['conversation_id'] ?? '').toString();
                final ids = ((ev['message_ids'] as List<dynamic>?) ?? const <dynamic>[])
                    .map((e) => e.toString())
                    .toSet();
                final list = _messages[cid];
                if (list != null && ids.isNotEmpty) {
                  _messages[cid] = list
                      .where((m) => !ids.contains(m.id))
                      .toList(growable: false);
                  dirty = true;
                }
              case 'queue_overflow':
                reloadAll = true;
                dirty = true;
            }
          } on Object {
            continue;
          }
        }
        _applyPreviews(previews);
        if (stickersDirty) _scheduleStickerRefresh();
        if (dirty && !_disposed) notifyListeners();
        if (reloadAll) {
          try {
            await _reloadCoreState();
            if (_disposed || generation != _accountGeneration) continue;
            await _refreshVisibleWindow();
          } on Object {
            _conversationSyncPending = true;
          }
        } else {
          if (syncConversations) {
            try {
              await _refreshConversations();
              if (_disposed || generation != _accountGeneration) continue;
              dirty = true;
              await _syncVisibleRead();
            } on Object {
              _conversationSyncPending = true;
            }
          }
          if (contactsDirty) {
            try {
              final contactRaw =
                  (await client.command(Cmd.listContacts)) as List<dynamic>;
              if (!_disposed && _accountGeneration == generation) {
                _replaceContacts(_decodeRows(contactRaw, EchoContact.fromJson));
              }
            } on Object {
              // 下一轮事件或手动刷新可恢复联系人列表。
            }
          }
        }
        if (_disposed || generation != _accountGeneration) continue;
        if (avatarsDirty || contactsDirty) {
          unawaited(_requestMissingAvatars());
        }
        if (!_disposed && dirty) notifyListeners();
      } while (_drainAgain && !_disposed);
    } finally {
      _draining = false;
    }
  }

  void _applyPreviews(List<EchoMessage> messages) {
    if (messages.isEmpty) return;
    final byId = {for (final conv in conversations) conv.id: conv};
    for (final msg in messages) {
      final conv = byId[msg.conversationId];
      if (conv == null) continue;
      final window = messagesOf(msg.conversationId);
      final latest = msg.createdAt > conv.lastTime ||
          (msg.createdAt == conv.lastTime &&
              (window.isEmpty || compareMessages(msg, window.last) >= 0));
      final preview = stickerPreviewText(msg.body, msg.attachmentName);
      byId[conv.id] = conv.copyWith(
        lastMessage: latest ? preview : null,
        lastTime: latest ? msg.createdAt : null,
        unreadCount: conv.unreadCount + (msg.outgoing ? 0 : 1),
      );
    }
    conversations = byId.values.toList()..sort(_compareConversations);
    _conversationRevision++;
  }

  List<EchoMessage> _latestMessages(
      List<EchoMessage> base, List<EchoMessage> changes) {
    final list = mergeMessages(base, changes);
    return list.length > kMaxInMemoryMessagesPerChat
        ? list.sublist(list.length - kMaxInMemoryMessagesPerChat)
        : list;
  }

  bool _insertMessageInMemory(EchoMessage msg) {
    if (!_recentMessageIds.add(msg.id)) return false;
    if (_recentMessageIds.length > 512) {
      _recentMessageIds.remove(_recentMessageIds.first);
    }
    final existing = _messages[msg.conversationId] ?? const <EchoMessage>[];
    if (existing.any((m) => m.id == msg.id)) return false;
    if (_tailDropped.contains(msg.conversationId)) return true;
    _messages[msg.conversationId] = _latestMessages(existing, [msg]);
    return true;
  }

  void _scheduleTypingExpiry() {
    _typingExpiryTimer?.cancel();
    if (_typingPeers.isEmpty || _disposed) return;
    _typingExpiryTimer = Timer(const Duration(seconds: 2), () {
      if (_disposed) return;
      final now = DateTime.now();
      final before = _typingPeers.length;
      _typingPeers.removeWhere((_, v) => now.isAfter(v.expiresAt));
      if (_typingPeers.length != before) notifyListeners();
      if (_typingPeers.isNotEmpty) _scheduleTypingExpiry();
    });
  }

  void _upsertMessageInMemory(EchoMessage msg) {
    final list = List<EchoMessage>.from(
      _messages[msg.conversationId] ?? const <EchoMessage>[],
    );
    final idx = list.indexWhere((m) => m.id == msg.id);
    if (idx >= 0) {
      final cur = list[idx];
      final statusDowngrade = cur.editedAt == msg.editedAt &&
          cur.recalled == msg.recalled &&
          cur.reactions.length == msg.reactions.length &&
          ((cur.status == MessageStatus.read &&
                  msg.status != MessageStatus.read) ||
              (cur.status == MessageStatus.delivered &&
                  msg.status != MessageStatus.delivered &&
                  msg.status != MessageStatus.read));
      if (statusDowngrade) {
        return;
      }
      list[idx] = msg;
      list.sort(compareMessages);
      _messages[msg.conversationId] = list;
    }
  }

  void _upsertConversationInMemory(
    EchoConversation conv, {
    bool notify = true,
  }) {
    final next = conversations.where((c) => c.id != conv.id).toList();
    next.add(conv);
    next.sort(_compareConversations);
    _conversationRevision++;
    conversations = next;
    if (notify && !_disposed) notifyListeners();
  }
}
