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

    final accRaw = (await client.command(Cmd.listAccounts)) as Map<String, dynamic>;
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

    final convRaw = (await client.command(Cmd.listConversations)) as List<dynamic>;
    conversations = convRaw
        .map((e) => EchoConversation.fromJson(e as Map<String, dynamic>))
        .toList(growable: false);

    final contactRaw = (await client.command(Cmd.listContacts)) as List<dynamic>;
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
    await _requestMissingAvatars();
  }

  Future<void> _drainEvents() async {
    final events = await client.pollEvents();
    if (events.isEmpty) return;
    var dirty = false;
    for (final ev in events) {
      switch (ev['type']) {
        case 'new_message':
          final msg = EchoMessage.fromJson(
            ev['message'] as Map<String, dynamic>,
          );
          _insertMessageInMemory(msg);
          dirty = true;
        case 'message_updated':
          final msg = EchoMessage.fromJson(
            ev['message'] as Map<String, dynamic>,
          );
          _upsertMessageInMemory(msg);
          dirty = true;
        case 'conversation_updated':
          final conv = EchoConversation.fromJson(
            ev['conversation'] as Map<String, dynamic>,
          );
          _upsertConversationInMemory(conv);
          await _requestMissingAvatars();
          dirty = true;
        case 'contact_updated':
          await _reloadCoreState();
          dirty = true;
        case 'relay_status_changed':
          final raw = (ev['relays'] as List<dynamic>?) ?? const <dynamic>[];
          relays = raw
              .map((e) => EchoRelayStatus.fromJson(e as Map<String, dynamic>))
              .toList(growable: false);
          await _requestMissingAvatars();
          dirty = true;
        case 'email_status_changed':
          emailConnected = (ev['connected'] as bool?) ?? false;
          emailNote = (ev['note'] ?? '').toString();
          dirty = true;
        case 'p2p_status_changed':
          p2pStatus = EchoP2pStatus.fromJson(
            ev['status'] as Map<String, dynamic>,
          );
          await _requestMissingAvatars();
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
        case 'account_switched':
          await _reloadAccount(notify: false);
          dirty = true;
      }
    }
    if (dirty) notifyListeners();
  }

  void _insertMessageInMemory(EchoMessage msg) {
    final list = List<EchoMessage>.from(
      _messages[msg.conversationId] ?? const <EchoMessage>[],
    );
    if (list.any((m) => m.id == msg.id)) return;
    list.add(msg);
    list.sort((a, b) => a.createdAt.compareTo(b.createdAt));
    if (list.length > kMaxInMemoryMessagesPerChat) {
      list.removeRange(0, list.length - kMaxInMemoryMessagesPerChat);
    }
    _messages[msg.conversationId] = list;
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
    } else {
      list.add(msg);
    }
    _messages[msg.conversationId] = list;
  }

  void _upsertConversationInMemory(EchoConversation conv) {
    final next = conversations.where((c) => c.id != conv.id).toList();
    next.add(conv);
    next.sort((a, b) => b.lastTime.compareTo(a.lastTime));
    conversations = next;
  }
}
