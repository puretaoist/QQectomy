part of 'echo_controller.dart';

mixin _EchoEvents on _EchoAccounts {
  @override
  Future<void> _reloadCoreState() async {
    final idRaw = await client.command(Cmd.getIdentity);
    identity = EchoIdentity.fromJson(idRaw as Map<String, dynamic>);
    vaultMode = identity!.vaultMode;
    vaultNotice = identity!.vaultNotice;
    appLockEnabled = identity!.appLockEnabled;
    if (identity!.accountDir.isNotEmpty) {
      onAccountDirectoryChanged?.call(identity!.accountDir);
    }

    final accRaw =
        (await client.command(Cmd.listAccounts)) as Map<String, dynamic>;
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

    final convRaw =
        (await client.command(Cmd.listConversations)) as List<dynamic>;
    conversations = convRaw
        .map((e) => EchoConversation.fromJson(e as Map<String, dynamic>))
        .toList(growable: false);

    final contactRaw =
        (await client.command(Cmd.listContacts)) as List<dynamic>;
    contacts = contactRaw
        .map((e) => EchoContact.fromJson(e as Map<String, dynamic>))
        .toList(growable: false);

    final relayRaw = (await client.command(Cmd.listRelays)) as List<dynamic>;
    relays = relayRaw
        .map((e) => EchoRelayStatus.fromJson(e as Map<String, dynamic>))
        .toList(growable: false);

    final proxyRaw = await client.command(Cmd.getNostrProxy);
    nostrProxy = ((proxyRaw as Map<String, dynamic>)['proxy'] ?? '').toString();

    final p2pRaw = await client.command(Cmd.getP2pStatus);
    p2pStatus = EchoP2pStatus.fromJson(p2pRaw as Map<String, dynamic>);

    final emailRaw = await client.command(Cmd.getEmailConfig);
    emailConfig = EchoEmailConfig.fromJson(emailRaw as Map<String, dynamic>);
    emailNote = emailConfig.enabled ? '${emailConfig.email} 等待同步' : '未启用';

    final statsRaw = await client.command(Cmd.getStorageStats);
    storageStats = EchoStorageStats.fromJson(statsRaw as Map<String, dynamic>);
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
        final account = identity?.pubkeyHex;
        final events = await client.pollEvents();
        if (_disposed || identity?.pubkeyHex != account) continue;
        var dirty = false;
        var reloadAll = false;
        var contactsDirty = false;
        var avatarsDirty = false;
        final touched = <String>{};
        outerLoop:
        for (final ev in events) {
          try {
            switch (ev['type']) {
              case 'new_message':
                final msg = EchoMessage.fromJson(
                  ev['message'] as Map<String, dynamic>,
                );
                _insertMessageInMemory(msg);
                touched.add(msg.conversationId);
                _applyPreview(msg);
                dirty = true;
              case 'message_updated':
                final msg = EchoMessage.fromJson(
                  ev['message'] as Map<String, dynamic>,
                );
                _upsertMessageInMemory(msg);
                touched.add(msg.conversationId);
                dirty = true;
              case 'conversation_updated':
                final conv = EchoConversation.fromJson(
                  ev['conversation'] as Map<String, dynamic>,
                );
                _upsertConversationInMemory(conv, notify: false);
                touched.add(conv.id);
                avatarsDirty = true;
                dirty = true;
              case 'contact_updated':
                contactsDirty = true;
                dirty = true;
              case 'relay_status_changed':
                final raw =
                    (ev['relays'] as List<dynamic>?) ?? const <dynamic>[];
                relays = raw
                    .map(
                      (e) =>
                          EchoRelayStatus.fromJson(e as Map<String, dynamic>),
                    )
                    .toList(growable: false);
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
              case 'queue_overflow':
                reloadAll = true;
                dirty = true;
              case 'account_switched':
                await _reloadAccount(notify: false);
                _drainAgain = true;
                break outerLoop;
            }
          } on Object {
            continue;
          }
        }
        if (dirty && !_disposed) notifyListeners();
        if (reloadAll) {
          await _reloadCoreState();
          if (!_disposed && identity?.pubkeyHex == account) {
            for (final cid in _mountedConversationIds.toList()) {
              await refreshLatestMessages(cid);
            }
            if (_disposed || identity?.pubkeyHex != account) return;
            await _syncVisibleRead();
            notifyListeners();
          }
        } else {
          if (contactsDirty) {
            try {
              final contactRaw =
                  (await client.command(Cmd.listContacts)) as List<dynamic>;
              if (!_disposed && identity?.pubkeyHex == account) {
                contacts = contactRaw
                    .map((e) => EchoContact.fromJson(e as Map<String, dynamic>))
                    .toList(growable: false);
              }
            } on Object {
              // 下一轮事件或手动刷新可恢复联系人列表。
            }
          }
          if (touched.isNotEmpty) {
            try {
              final convRaw = (await client.command(Cmd.listConversations))
                  as List<dynamic>;
              if (!_disposed && identity?.pubkeyHex == account) {
                for (final item in convRaw) {
                  final conv = EchoConversation.fromJson(
                    item as Map<String, dynamic>,
                  );
                  if (touched.contains(conv.id)) {
                    _upsertConversationInMemory(conv, notify: false);
                  }
                }
                await _syncVisibleRead();
              }
            } on Object {
              // 会话快照失败时保留已应用的实时摘要。
            }
          }
        }
        if (avatarsDirty || contactsDirty) {
          unawaited(_requestMissingAvatars());
        }
        if (!_disposed && dirty) notifyListeners();
      } while (_drainAgain && !_disposed);
    } finally {
      _draining = false;
    }
  }

  void _applyPreview(EchoMessage msg) {
    final preview =
        msg.body.isNotEmpty ? msg.body : '[附件] ${msg.attachmentName ?? ''}';
    for (final conv in conversations) {
      if (conv.id == msg.conversationId && msg.createdAt >= conv.lastTime) {
        conversations = conversations
            .map(
              (c) => c.id == msg.conversationId
                  ? c.copyWith(
                      lastMessage: preview,
                      lastTime: msg.createdAt,
                    )
                  : c,
            )
            .toList(growable: false);
        break;
      }
    }
  }

  void _insertMessageInMemory(EchoMessage msg) {
    if (_tailDropped.contains(msg.conversationId)) {
      return;
    }
    final existing = _messages[msg.conversationId] ?? const <EchoMessage>[];
    final list = mergeMessages(existing, <EchoMessage>[msg]);
    _messages[msg.conversationId] = list.length > kMaxInMemoryMessagesPerChat
        ? list.sublist(list.length - kMaxInMemoryMessagesPerChat)
        : list;
  }

  void _upsertMessageInMemory(EchoMessage msg) {
    final list = List<EchoMessage>.from(
      _messages[msg.conversationId] ?? const <EchoMessage>[],
    );
    final idx = list.indexWhere((m) => m.id == msg.id);
    if (idx >= 0) {
      if (list[idx].status == MessageStatus.delivered &&
          msg.status != MessageStatus.delivered) {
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
    next.sort((a, b) => b.lastTime.compareTo(a.lastTime));
    conversations = next;
    if (notify && !_disposed) notifyListeners();
  }
}
