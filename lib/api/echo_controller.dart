/// L3 应用状态控制器：单向驱动 Rust 核心、维护有界内存消息窗口与双通道实时状态。
library;

import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:file_selector/file_selector.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:path_provider/path_provider.dart';
import 'package:record/record.dart';

import '../ffi/echo_core_client.dart';
import 'avatar_processor.dart';
import 'echo_models.dart';

/// 内存中每个会话最多保留的消息条数，严格防止长时间聊天内存膨胀。
const int kMaxInMemoryMessagesPerChat = 200;

final echoCoreClientProvider = Provider<EchoCoreClient>(
  (_) => NativeEchoCoreClient(),
);

final echoControllerProvider = ChangeNotifierProvider<EchoController>((ref) {
  final ctrl = EchoController(ref.watch(echoCoreClientProvider));
  ref.onDispose(ctrl.dispose);
  return ctrl;
});

class PickedFileInfo {
  final String path;
  final String name;
  final int size;
  const PickedFileInfo({
    required this.path,
    required this.name,
    required this.size,
  });
}

class EchoController extends ChangeNotifier {
  static const MethodChannel _fileChannel = MethodChannel(
    'com.qqectomy.app/file_picker',
  );

  final EchoCoreClient client;

  bool initialized = false;
  String? bootError;
  EchoIdentity? identity;
  List<EchoAccountSummary> accounts = const <EchoAccountSummary>[];
  String vaultMode = '';
  String vaultNotice = '';
  bool appLockEnabled = false;
  bool appLocked = false;
  void Function(String accountDir)? onAccountDirectoryChanged;
  List<EchoConversation> conversations = const <EchoConversation>[];
  List<EchoContact> contacts = const <EchoContact>[];
  List<EchoRelayStatus> relays = const <EchoRelayStatus>[];
  String nostrProxy = '';
  EchoP2pStatus p2pStatus = const EchoP2pStatus();
  final Map<String, EchoP2pTransferProgress> _transfers =
      <String, EchoP2pTransferProgress>{};
  EchoEmailConfig emailConfig = const EchoEmailConfig();
  bool emailConnected = false;
  String emailNote = '未启用';
  EchoStorageStats storageStats = const EchoStorageStats();

  final Map<String, List<EchoMessage>> _messages =
      <String, List<EchoMessage>>{};
  Timer? _pollTimer;
  Timer? _avatarRetry;
  bool _disposed = false;
  final _avatarAttempts = <String, ({int count, DateTime retryAt})>{};
  AudioRecorder? _recorder;
  String? _recordingPath;
  bool isRecordingVoice = false;

  EchoController(this.client);

  int get connectedRelayCount =>
      relays.where((r) => r.enabled && r.connected).length;

  int get enabledRelayCount => relays.where((r) => r.enabled).length;

  List<EchoConversation> get acceptedConversations => conversations
      .where((c) => !c.isPendingRequest)
      .toList(growable: false);

  List<EchoConversation> get pendingRequests => conversations
      .where((c) => c.isPendingRequest)
      .toList(growable: false);

  List<EchoMessage> messagesOf(String conversationId) =>
      _messages[conversationId] ?? const <EchoMessage>[];

  EchoContact? contactForPeer({String? pubkeyHex, String? email}) {
    final pk = (pubkeyHex ?? '').trim();
    final em = (email ?? '').trim().toLowerCase();
    for (final c in contacts) {
      if (pk.isNotEmpty && c.pubkeyHex == pk) return c;
      if (em.isNotEmpty && (c.email ?? '').trim().toLowerCase() == em) {
        return c;
      }
    }
    return null;
  }

  EchoContact? contactForSenderId(String senderId) {
    final raw = senderId.trim();
    if (raw.contains('@')) return contactForPeer(email: raw);
    return contactForPeer(pubkeyHex: raw);
  }

  String? avatarPathForSenderId(String senderId) =>
      contactForSenderId(senderId)?.avatarPath;

  String? avatarPathForConversation(EchoConversation conv) {
    final ownPath = conv.avatarPath?.trim() ?? '';
    if (ownPath.isNotEmpty) return ownPath;
    return contactForPeer(
      pubkeyHex: conv.peerPubkey,
      email: conv.peerEmail,
    )?.avatarPath;
  }

  List<EchoP2pTransferProgress> activeTransfersOf(String conversationId) =>
      _transfers.values
          .where(
            (t) =>
                t.conversationId == conversationId && t.status == 'in_progress',
          )
          .toList(growable: false);

  Future<void> bootstrap(String dataDir) async {
    if (initialized) return;
    try {
      await client.init(dataDir);
      await _reloadCoreState();
      appLocked = appLockEnabled;
      initialized = true;
      bootError = null;
      _pollTimer?.cancel();
      _pollTimer = Timer.periodic(
        const Duration(milliseconds: 450),
        (_) => _drainEvents(),
      );
    } on Object catch (e) {
      bootError = e.toString();
    }
    notifyListeners();
  }

  Future<void> _reloadCoreState() async {
    final idRaw = await client.command('get_identity');
    identity = EchoIdentity.fromJson(idRaw as Map<String, dynamic>);
    vaultMode = identity!.vaultMode;
    vaultNotice = identity!.vaultNotice;
    appLockEnabled = identity!.appLockEnabled;
    if (identity!.accountDir.isNotEmpty) {
      onAccountDirectoryChanged?.call(identity!.accountDir);
    }

    final accRaw = (await client.command('list_accounts')) as Map<String, dynamic>;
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

    final convRaw = (await client.command('list_conversations')) as List<dynamic>;
    conversations = convRaw
        .map((e) => EchoConversation.fromJson(e as Map<String, dynamic>))
        .toList(growable: false);

    final contactRaw = (await client.command('list_contacts')) as List<dynamic>;
    contacts = contactRaw
        .map((e) => EchoContact.fromJson(e as Map<String, dynamic>))
        .toList(growable: false);

    final relayRaw = (await client.command('list_relays')) as List<dynamic>;
    relays = relayRaw
        .map((e) => EchoRelayStatus.fromJson(e as Map<String, dynamic>))
        .toList(growable: false);

    final proxyRaw = await client.command('get_nostr_proxy');
    nostrProxy = ((proxyRaw as Map<String, dynamic>)['proxy'] ?? '').toString();

    final p2pRaw = await client.command('get_p2p_status');
    p2pStatus = EchoP2pStatus.fromJson(p2pRaw as Map<String, dynamic>);

    final emailRaw = await client.command('get_email_config');
    emailConfig = EchoEmailConfig.fromJson(emailRaw as Map<String, dynamic>);
    emailNote = emailConfig.enabled ? '${emailConfig.email} 等待同步' : '未启用';

    final statsRaw = await client.command('get_storage_stats');
    storageStats = EchoStorageStats.fromJson(statsRaw as Map<String, dynamic>);
    await _requestMissingAvatars();
  }

  Future<void> _requestMissingAvatars() async {
    if (_disposed) return;
    final account = identity?.pubkeyHex;
    if (account == null) return;
    final pending = <String>{};
    final now = DateTime.now();
    final targets = [
      for (final contact in contacts)
        if (contact.trustState == 'mutual' && contact.avatarPath == null)
          (peer: contact.pubkeyHex, hash: contact.avatarSha256, group: null),
      for (final conv in conversations)
        if (conv.kind == ConversationKind.group &&
            !conv.leftOrRemoved &&
            conv.requestState == 'accepted' &&
            conv.id.startsWith('grp:') &&
            conv.avatarPath == null)
          (peer: conv.groupOwner, hash: conv.avatarSha256, group: conv.id.substring(4)),
    ];
    for (final target in targets) {
      final peer = target.peer;
      final hash = target.hash;
      if (peer == null || peer.isEmpty || peer == account ||
          hash == null || hash.isEmpty) {
        continue;
      }
      final key = '$account:$peer:${target.group ?? ''}:$hash';
      final direct = p2pStatus.isPeerConnected(peer);
      if (!direct && connectedRelayCount == 0) continue;
      pending.add(key);
      final previous = _avatarAttempts[key];
      if (previous != null && now.isBefore(previous.retryAt)) continue;
      final count = previous?.count ?? 0;
      final relayOnly = connectedRelayCount > 0 && (!direct || count.isOdd);
      final delay = switch (count) {
        0 => 15,
        1 => 45,
        2 => 120,
        _ => 600,
      };
      _avatarAttempts[key] = (
        count: count + 1,
        retryAt: now.add(Duration(seconds: delay)),
      );
      try {
        await client.command('request_avatar', <String, dynamic>{
          'peer_pubkey': peer,
          'group_id': target.group,
          'relay_only': relayOnly,
        });
      } on Object {
        if (_disposed || identity?.pubkeyHex != account) return;
        continue;
      }
      if (_disposed || identity?.pubkeyHex != account) return;
    }
    _avatarAttempts.removeWhere((key, _) => !pending.contains(key));
    _avatarRetry?.cancel();
    if (_avatarAttempts.isNotEmpty && !_disposed) {
      final next = _avatarAttempts.values
          .map((attempt) => attempt.retryAt)
          .reduce((first, second) => first.isBefore(second) ? first : second);
      _avatarRetry = Timer(next.difference(DateTime.now()), _requestMissingAvatars);
    }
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
          _messages.clear();
          _transfers.clear();
          await _reloadCoreState();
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

  Future<void> openConversation(String conversationId) async {
    final raw =
        (await client.command('list_messages', <String, dynamic>{
              'conversation_id': conversationId,
              'limit': 50,
            }))
            as List<dynamic>;
    _messages[conversationId] = raw
        .map((e) => EchoMessage.fromJson(e as Map<String, dynamic>))
        .toList(growable: false);
    await client.command('mark_read', <String, dynamic>{
      'conversation_id': conversationId,
    });
    conversations = conversations
        .map((c) => c.id == conversationId ? c.copyWith(unreadCount: 0) : c)
        .toList(growable: false);
    notifyListeners();
    for (final contact in contacts) {
      if (contact.id != conversationId || contact.trustState != 'mutual' ||
          contact.avatarSha256 != null || !contact.hasNostr) {
        continue;
      }
      try {
        await client.command('request_avatar', {'peer_pubkey': contact.pubkeyHex});
      } on Object {
        return;
      }
      break;
    }
  }

  Future<bool> loadOlderMessages(String conversationId) async {
    final cur = _messages[conversationId] ?? const <EchoMessage>[];
    if (cur.isEmpty) return false;
    final raw =
        (await client.command('list_messages', <String, dynamic>{
              'conversation_id': conversationId,
              'before_ts': cur.first.createdAt,
              'limit': 40,
            }))
            as List<dynamic>;
    final older = raw
        .map((e) => EchoMessage.fromJson(e as Map<String, dynamic>))
        .toList(growable: false);
    if (older.isEmpty) return false;
    final merged = <EchoMessage>[...older, ...cur];
    if (merged.length > kMaxInMemoryMessagesPerChat) {
      merged.removeRange(kMaxInMemoryMessagesPerChat, merged.length);
    }
    _messages[conversationId] = merged;
    notifyListeners();
    return true;
  }

  Future<EchoConversation> upsertDirectChat({
    required String name,
    String? npubOrHex,
    String? email,
  }) async {
    final raw = await client.command('upsert_direct_chat', <String, dynamic>{
      'name': name,
      'npub_or_hex': npubOrHex,
      'email': email,
    });
    final conv = EchoConversation.fromJson(raw as Map<String, dynamic>);
    await _reloadCoreState();
    notifyListeners();
    return conv;
  }

  Future<EchoConversation> createGroupChat({
    required String title,
    required List<String> members,
  }) async {
    final raw = await client.command('create_group_chat', <String, dynamic>{
      'title': title,
      'members': members,
    });
    final conv = EchoConversation.fromJson(raw as Map<String, dynamic>);
    await _reloadCoreState();
    notifyListeners();
    return conv;
  }

  Future<EchoConversation> openSavedMessages() async {
    final raw = await client.command('open_saved_messages');
    final conv = EchoConversation.fromJson(raw as Map<String, dynamic>);
    _upsertConversationInMemory(conv);
    notifyListeners();
    return conv;
  }

  Future<void> updateContact({
    required String id,
    String? localAlias,
    bool? favorite,
    bool? muted,
    String? trustState,
  }) async {
    await client.command('update_contact', <String, dynamic>{
      'id': id,
      if (localAlias != null) 'local_alias': localAlias,
      if (favorite != null) 'favorite': favorite,
      if (muted != null) 'muted': muted,
      if (trustState != null) 'trust_state': trustState,
    });
    await _reloadCoreState();
    notifyListeners();
  }

  Future<void> deleteContact(
    String id, {
    bool deleteMessages = false,
  }) async {
    await client.command('delete_contact', <String, dynamic>{
      'id': id,
      'delete_messages': deleteMessages,
    });
    if (deleteMessages) {
      _messages.remove(id);
    }
    await _reloadCoreState();
    notifyListeners();
  }

  Future<void> respondMessageRequest({
    required String conversationId,
    required String action,
  }) async {
    await client.command('respond_message_request', <String, dynamic>{
      'conversation_id': conversationId,
      'action': action,
    });
    await _reloadCoreState();
    notifyListeners();
  }

  Future<void> renameGroup(String conversationId, String title) async {
    await client.command('rename_group', <String, dynamic>{
      'conversation_id': conversationId,
      'title': title,
    });
    await _reloadCoreState();
    notifyListeners();
  }

  Future<void> updateGroupMembers(
    String conversationId,
    List<String> members,
  ) async {
    await client.command('update_group_members', <String, dynamic>{
      'conversation_id': conversationId,
      'members': members,
    });
    await _reloadCoreState();
    notifyListeners();
  }

  Future<void> leaveGroup(String conversationId) async {
    await client.command('leave_group', <String, dynamic>{
      'conversation_id': conversationId,
    });
    await _reloadCoreState();
    notifyListeners();
  }

  Future<void> disbandGroup(String conversationId) async {
    await client.command('disband_group', <String, dynamic>{
      'conversation_id': conversationId,
    });
    await _reloadCoreState();
    notifyListeners();
  }

  Future<void> setRoutePreference(
    String conversationId,
    RoutePreference route,
  ) async {
    await client.command('set_route_preference', <String, dynamic>{
      'conversation_id': conversationId,
      'route': route.wire,
    });
    conversations = conversations
        .map((c) => c.id == conversationId ? c.copyWith(preferredRoute: route) : c)
        .toList(growable: false);
    notifyListeners();
  }

  Future<EchoMessage> sendMessage({
    required String conversationId,
    required String body,
    String? attachmentPath,
    String? attachmentName,
    RoutePreference? routeOverride,
  }) async {
    final raw = await client.command('send_message', <String, dynamic>{
      'conversation_id': conversationId,
      'body': body,
      'attachment_path': attachmentPath,
      'attachment_name': attachmentName,
      'route_override': routeOverride?.wire,
    });
    final msg = EchoMessage.fromJson(raw as Map<String, dynamic>);
    _insertMessageInMemory(msg);
    final preview = msg.body.isNotEmpty
        ? msg.body
        : '[附件] ${msg.attachmentName ?? ''}';
    conversations = conversations
        .map(
          (c) => c.id == conversationId
              ? c.copyWith(lastMessage: preview, lastTime: msg.createdAt)
              : c,
        )
        .toList(growable: false);
    notifyListeners();
    return msg;
  }

  Future<List<EchoMessage>> searchMessages(String query) async {
    final raw =
        (await client.command('search_messages', <String, dynamic>{
              'query': query,
              'limit': 40,
            }))
            as List<dynamic>;
    return raw
        .map((e) => EchoMessage.fromJson(e as Map<String, dynamic>))
        .toList(growable: false);
  }

  Future<void> setDisplayName(String name) async {
    await client.command('set_display_name', <String, dynamic>{'name': name});
    await _reloadCoreState();
    notifyListeners();
  }

  Future<void> pickAndSetAvatar() async {
    final bytes = await _pickNormalizedAvatar();
    if (bytes == null) return;
    await setAvatarFromBytes(bytes);
  }

  Future<List<int>?> _pickNormalizedAvatar() async {
    final file = await openFile(
      acceptedTypeGroups: const <XTypeGroup>[
        XTypeGroup(
          label: '头像图片',
          extensions: <String>['png', 'jpg', 'jpeg', 'webp'],
        ),
      ],
    );
    if (file == null) return null;
    return normalizeAvatarFile(file.path);
  }

  Future<void> setAvatarFromBytes(List<int> bytes) async {
    await client.command('set_avatar', <String, dynamic>{
      'data_b64': base64Encode(bytes),
    });
    await _reloadCoreState();
    notifyListeners();
  }

  Future<void> clearAvatar() async {
    await client.command('clear_avatar');
    await _reloadCoreState();
    notifyListeners();
  }

  Future<void> pickAndSetGroupAvatar(String conversationId) async {
    final bytes = await _pickNormalizedAvatar();
    if (bytes == null) return;
    await setGroupAvatarFromBytes(conversationId, bytes);
  }

  Future<void> setGroupAvatarFromBytes(
    String conversationId,
    List<int> bytes,
  ) async {
    await client.command('set_group_avatar', <String, dynamic>{
      'conversation_id': conversationId,
      'data_b64': base64Encode(bytes),
    });
    await _reloadCoreState();
    notifyListeners();
  }

  Future<void> clearGroupAvatar(String conversationId) async {
    await client.command('clear_group_avatar', <String, dynamic>{
      'conversation_id': conversationId,
    });
    await _reloadCoreState();
    notifyListeners();
  }

  Future<void> importNsec(String nsec) async {
    await importAccount(nsec: nsec);
  }

  /// 显式二次确认导出私钥（普通 `get_identity` 永不返回 `nsec`）。
  Future<String> exportNsec({required bool confirm, String? pin}) async {
    final raw =
        (await client.command('export_nsec', <String, dynamic>{
              'confirm': confirm,
              if (pin != null) 'pin': pin,
            }))
            as Map<String, dynamic>;
    return (raw['nsec'] ?? '').toString();
  }

  Future<void> createAccount({
    required String displayName,
    String localNote = '',
  }) async {
    await client.command('create_account', <String, dynamic>{
      'display_name': displayName,
      'local_note': localNote,
    });
    _messages.clear();
    _transfers.clear();
    await _reloadCoreState();
    notifyListeners();
  }

  Future<void> importAccount({
    required String nsec,
    String? displayName,
    String? localNote,
    bool switchImmediately = true,
  }) async {
    await client.command('import_account', <String, dynamic>{
      'nsec': nsec.trim(),
      if (displayName != null && displayName.trim().isNotEmpty)
        'display_name': displayName.trim(),
      if (localNote != null && localNote.trim().isNotEmpty)
        'local_note': localNote.trim(),
      'switch_immediately': switchImmediately,
    });
    _messages.clear();
    _transfers.clear();
    await _reloadCoreState();
    notifyListeners();
  }

  Future<void> switchAccount(String pubkeyHex) async {
    await client.command('switch_account', <String, dynamic>{
      'pubkey_hex': pubkeyHex,
    });
    _messages.clear();
    _transfers.clear();
    await _reloadCoreState();
    notifyListeners();
  }

  Future<void> updateAccountNote(String pubkeyHex, String localNote) async {
    await client.command('update_account_note', <String, dynamic>{
      'pubkey_hex': pubkeyHex,
      'local_note': localNote,
    });
    await _reloadCoreState();
    notifyListeners();
  }

  Future<void> deleteAccount({
    required String pubkeyHex,
    required String confirmNpubPrefix,
  }) async {
    await client.command('delete_account', <String, dynamic>{
      'pubkey_hex': pubkeyHex,
      'confirm_npub_prefix': confirmNpubPrefix,
    });
    _messages.clear();
    _transfers.clear();
    await _reloadCoreState();
    notifyListeners();
  }

  Future<void> setAppLockPin(String pin) async {
    await client.command('set_app_lock_pin', <String, dynamic>{'pin': pin});
    appLockEnabled = true;
    appLocked = false;
    await _reloadCoreState();
    notifyListeners();
  }

  Future<void> clearAppLockPin(String currentPin) async {
    await client.command('clear_app_lock_pin', <String, dynamic>{
      'current_pin': currentPin,
    });
    appLockEnabled = false;
    appLocked = false;
    await _reloadCoreState();
    notifyListeners();
  }

  Future<bool> unlockAppWithPin(String pin) async {
    final raw =
        (await client.command('verify_app_lock_pin', <String, dynamic>{
              'pin': pin,
            }))
            as Map<String, dynamic>;
    final ok = (raw['verified'] as bool?) ?? false;
    if (ok) {
      appLocked = false;
      notifyListeners();
    }
    return ok;
  }

  Future<EchoBackupPreview> exportAccountBackup({
    required String passphrase,
    bool includeMedia = true,
    String? outPath,
  }) async {
    final raw =
        (await client.command('export_account_backup', <String, dynamic>{
              'passphrase': passphrase,
              'include_media': includeMedia,
              if (outPath != null && outPath.trim().isNotEmpty)
                'out_path': outPath.trim(),
            }))
            as Map<String, dynamic>;
    return EchoBackupPreview.fromJson(raw);
  }

  Future<EchoBackupPreview> previewAccountBackup(String filePath) async {
    final raw =
        (await client.command('preview_account_backup', <String, dynamic>{
              'file_path': filePath,
            }))
            as Map<String, dynamic>;
    return EchoBackupPreview.fromJson(raw);
  }

  Future<void> importAccountBackup({
    required String filePath,
    required String passphrase,
    bool overwriteExisting = false,
    bool switchImmediately = true,
  }) async {
    await client.command('import_account_backup', <String, dynamic>{
      'file_path': filePath,
      'passphrase': passphrase,
      'overwrite_existing': overwriteExisting,
      'switch_immediately': switchImmediately,
    });
    _messages.clear();
    _transfers.clear();
    await _reloadCoreState();
    notifyListeners();
  }

  Future<String?> pickBackupFilePath() async {
    final info = await pickAttachment();
    return info?.path;
  }

  Future<void> addRelay(String url) async {
    await client.command('add_relay', <String, dynamic>{'url': url});
    await _reloadCoreState();
    notifyListeners();
  }

  Future<void> removeRelay(String url) async {
    await client.command('remove_relay', <String, dynamic>{'url': url});
    await _reloadCoreState();
    notifyListeners();
  }

  Future<void> toggleRelay(String url, bool enabled) async {
    await client.command('toggle_relay', <String, dynamic>{
      'url': url,
      'enabled': enabled,
    });
    await _reloadCoreState();
    notifyListeners();
  }

  Future<void> setNostrProxy(String proxy) async {
    await client.command('set_nostr_proxy', <String, dynamic>{
      'proxy': proxy.trim(),
    });
    nostrProxy = proxy.trim();
    await _reloadCoreState();
    notifyListeners();
  }

  Future<void> connectP2pPeer(String pubkeyHex) async {
    await client.command('connect_p2p_peer', <String, dynamic>{
      'pubkey_hex': pubkeyHex,
    });
  }

  Future<void> cancelP2pTransfer(String transferId) async {
    await client.command('cancel_p2p_transfer', <String, dynamic>{
      'transfer_id': transferId,
    });
    _transfers.remove(transferId);
    notifyListeners();
  }

  Future<void> reconnectRelays() async {
    await client.command('reconnect_relays');
    await _reloadCoreState();
    notifyListeners();
  }

  Future<void> resetDefaultRelays() async {
    await client.command('reset_default_relays');
    await _reloadCoreState();
    notifyListeners();
  }

  Future<void> saveEmailConfig(EchoEmailConfig cfg) async {
    final raw = await client.command('save_email_config', <String, dynamic>{
      'config': cfg.toJson(),
    });
    final saved = raw is Map<String, dynamic>
        ? EchoEmailConfig.fromJson(raw)
        : cfg;
    emailConfig = saved;
    emailNote = saved.enabled ? '${saved.email} 已保存，准备同步' : '未启用';
    notifyListeners();
  }

  Future<void> syncEmailNow() async {
    await client.command('sync_email_now');
    emailNote = '正在同步邮箱…';
    notifyListeners();
  }

  Future<void> refreshStorageStats() async {
    final raw = await client.command('get_storage_stats');
    storageStats = EchoStorageStats.fromJson(raw as Map<String, dynamic>);
    notifyListeners();
  }

  Future<void> setMediaQuotaMb(int mb) async {
    await client.command('set_media_quota_mb', <String, dynamic>{
      'quota_mb': mb,
    });
    await _reloadCoreState();
    notifyListeners();
  }

  Future<void> clearMediaCache() async {
    await client.command('clear_media_cache');
    await _reloadCoreState();
    notifyListeners();
  }

  /// 全平台文件选择器（优先 `file_selector`，Android 不可用时兜底原生 MethodChannel）。
  Future<PickedFileInfo?> pickAttachment() async {
    try {
      final xf = await openFile();
      if (xf != null) {
        final len = await xf.length();
        return PickedFileInfo(path: xf.path, name: xf.name, size: len);
      }
      return null;
    } on MissingPluginException {
      // 回落到 Android 原生通道
    } on Object {
      // 若桌面/移动端取消或异常，尝试回落原生通道
    }
    try {
      final res = await _fileChannel.invokeMapMethod<String, dynamic>(
        'pickFile',
      );
      if (res == null) return null;
      return PickedFileInfo(
        path: (res['path'] ?? '').toString(),
        name: (res['name'] ?? 'attachment.bin').toString(),
        size: (res['size'] as num?)?.toInt() ?? 0,
      );
    } on MissingPluginException {
      return null;
    }
  }

  /// 全平台语音录制（`record` 插件，AAC-LC `.m4a` 32kbps，Android/Windows/macOS/iOS 通用）。
  Future<void> startVoiceRecording() async {
    if (isRecordingVoice) return;
    final rec = _recorder ??= AudioRecorder();
    if (!await rec.hasPermission()) {
      throw const EchoCoreException('缺少麦克风录音权限');
    }
    final tmp = await getTemporaryDirectory();
    final ts = DateTime.now().millisecondsSinceEpoch;
    final path = '${tmp.path}${Platform.pathSeparator}voice_$ts.m4a';
    await rec.start(
      const RecordConfig(
        encoder: AudioEncoder.aacLc,
        bitRate: 32000,
        sampleRate: 16000,
        numChannels: 1,
      ),
      path: path,
    );
    _recordingPath = path;
    isRecordingVoice = true;
    notifyListeners();
  }

  /// 停止录音并返回录音文件信息（可直接作为语音附件发送）。
  Future<PickedFileInfo?> stopVoiceRecording({bool cancel = false}) async {
    if (!isRecordingVoice) return null;
    final path = await _recorder?.stop() ?? _recordingPath;
    _recordingPath = null;
    isRecordingVoice = false;
    notifyListeners();
    if (path == null || path.isEmpty) return null;
    final f = File(path);
    if (cancel) {
      if (await f.exists()) await f.delete();
      return null;
    }
    if (!await f.exists()) return null;
    final size = await f.length();
    final name = path.split(Platform.pathSeparator).last;
    return PickedFileInfo(path: path, name: name, size: size);
  }

  @override
  void dispose() {
    _disposed = true;
    _avatarRetry?.cancel();
    _pollTimer?.cancel();
    _recorder?.dispose();
    client.shutdown();
    super.dispose();
  }
}
