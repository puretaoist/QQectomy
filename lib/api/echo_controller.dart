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

import '../ffi/cmd.dart';
import '../ffi/echo_core_client.dart';
import 'avatar_processor.dart';
import 'echo_models.dart';

part 'controller_accounts.dart';
part 'controller_events.dart';
part 'controller_media.dart';

/// 内存中每个会话最多保留的消息条数，严格防止长时间聊天内存膨胀。
const int kMaxInMemoryMessagesPerChat = 200;

int compareMessages(EchoMessage a, EchoMessage b) {
  final ts = a.createdAt.compareTo(b.createdAt);
  return ts != 0 ? ts : a.id.compareTo(b.id);
}

List<EchoMessage> mergeMessages(
  List<EchoMessage> base,
  List<EchoMessage> overlay,
) {
  final byId = <String, EchoMessage>{};
  for (final m in base) {
    byId[m.id] = m;
  }
  for (final m in overlay) {
    final existing = byId[m.id];
    byId[m.id] = existing != null &&
            existing.status == MessageStatus.delivered &&
            m.status != MessageStatus.delivered
        ? existing
        : m;
  }
  final list = byId.values.toList(growable: false)..sort(compareMessages);
  return List<EchoMessage>.from(list);
}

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

String stickerPreviewText(String? body, String? attachmentName) {
  if (isStickerFileName(attachmentName)) {
    return (body != null && body.isNotEmpty) ? '[表情] $body' : '[表情]';
  }
  return (body != null && body.isNotEmpty)
      ? body
      : '[附件] ${attachmentName ?? ''}';
}

abstract class _EchoState extends ChangeNotifier {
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
  List<EchoStickerItem> stickers = const <EchoStickerItem>[];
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
  final Set<String> _tailDropped = <String>{};
  final Map<String, List<String>> _markedThrough = {};
  final Map<String, List<String>> _renderedIds = {};
  Timer? _pollTimer;
  Timer? _avatarRetry;
  bool _disposed = false;
  bool _draining = false;
  bool _drainAgain = false;
  int _accountGeneration = 0;
  int _conversationRevision = 0;
  bool _conversationSyncPending = false;
  Future<void>? _resumeTask;
  final Set<String> _recentMessageIds = <String>{};
  String? _visibleConversationId;
  String? _primaryConversationId;
  final Set<String> _mountedConversationIds = <String>{};
  bool _appInForeground = true;
  bool _listAtBottom = true;
  int _openGeneration = 0;
  final _avatarAttempts = <String, ({int count, DateTime retryAt})>{};
  final _profileRefresh = <String>{};
  AudioRecorder? _recorder;
  String? _recordingPath;
  bool isRecordingVoice = false;
  bool _startingVoiceRecording = false;

  int get accountGeneration => _accountGeneration;

  _EchoState(this.client);

  Future<void> _reloadCoreState();
  Future<void> _syncVisibleRead() async {}
  Future<void> refreshLatestMessages(String conversationId);

  int get connectedRelayCount =>
      relays.where((r) => r.enabled && r.connected).length;

  int get enabledRelayCount => relays.where((r) => r.enabled).length;

  List<EchoConversation> get acceptedConversations =>
      conversations.where((c) => !c.isPendingRequest).toList(growable: false);

  List<EchoConversation> get pendingRequests =>
      conversations.where((c) => c.isPendingRequest).toList(growable: false);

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
}

class EchoController extends _EchoState
    with _EchoMedia, _EchoAccounts, _EchoEvents {
  EchoController(super.client);

  Future<void> bootstrap(String dataDir) async {
    if (initialized) return;
    try {
      await client.init(dataDir);
      if (_disposed) return;
      await _reloadCoreState();
      if (_disposed) return;
      appLocked = appLockEnabled;
      initialized = true;
      bootError = null;
      _pollTimer?.cancel();
      _pollTimer = Timer.periodic(
        const Duration(milliseconds: 120),
        (_) => _drainEvents(),
      );
    } on Object catch (e) {
      bootError = e.toString();
    }
    if (!_disposed) notifyListeners();
  }

  Future<bool> _loadLatestWindow(String conversationId) async {
    final generation = ++_openGeneration;
    final account = _accountGeneration;
    final before = messagesOf(conversationId);
    final raw = (await client.command(Cmd.listMessages, <String, dynamic>{
      'conversation_id': conversationId,
      'limit': 50,
    })) as List<dynamic>;
    if (_disposed ||
        _accountGeneration != account ||
        generation != _openGeneration) {
      return false;
    }
    final loaded = raw
        .map((e) => EchoMessage.fromJson(e as Map<String, dynamic>))
        .toList(growable: false);
    // 仅合并查询期间的新消息和状态变化，避免把前一页历史带回最新窗口。
    final current = messagesOf(conversationId);
    final changes = <EchoMessage>[];
    if (!identical(current, before)) {
      final old = {for (final msg in before) msg.id: msg};
      final returned = {for (final msg in loaded) msg.id};
      for (final msg in current) {
        if (!old.containsKey(msg.id) ||
            (returned.contains(msg.id) && !identical(old[msg.id], msg))) {
          changes.add(msg);
        }
      }
    }
    _tailDropped.remove(conversationId);
    _renderedIds.remove(conversationId);
    _messages[conversationId] = _latestMessages(loaded, changes);
    notifyListeners();
    return true;
  }

  Future<void> openConversation(String conversationId) async {
    if (!await _loadLatestWindow(conversationId)) return;
    for (final contact in contacts) {
      if (contact.id != conversationId ||
          contact.trustState != 'mutual' ||
          !contact.hasNostr) {
        continue;
      }
      if (contact.avatarSha256 == null || contact.avatarPath != null) {
        _profileRefresh.add(contact.pubkeyHex!);
      }
      await _requestMissingAvatars();
      break;
    }
  }

  void setPrimaryConversation(String? conversationId) {
    if (_primaryConversationId != conversationId) _renderedIds.clear();
    _primaryConversationId = conversationId;
    _visibleConversationId = conversationId != null &&
            _mountedConversationIds.contains(conversationId)
        ? conversationId
        : null;
    unawaited(_syncVisibleRead());
  }

  void updateConversationVisibility({
    required String? conversationId,
    bool attached = true,
    required bool appInForeground,
    required bool atBottom,
    String? renderedMessageId,
    List<String>? renderedMessageIds,
  }) {
    if (conversationId == null) {
      if (!attached) {
        _mountedConversationIds.clear();
      }
    } else if (attached) {
      _mountedConversationIds.add(conversationId);
    } else {
      _mountedConversationIds.remove(conversationId);
    }
    if (!attached) _renderedIds.remove(conversationId);
    if (conversationId != null && conversationId != _primaryConversationId) {
      return;
    }
    _appInForeground = appInForeground;
    _listAtBottom = atBottom;
    _visibleConversationId = attached ? conversationId : null;
    if (conversationId != null) {
      if (!attached || !atBottom || !appInForeground) {
        _renderedIds.remove(conversationId);
      } else if (renderedMessageIds != null) {
        _renderedIds[conversationId] = List.unmodifiable(renderedMessageIds);
      } else if (renderedMessageId != null) {
        _renderedIds[conversationId] = [renderedMessageId];
      }
    }
    unawaited(_syncVisibleRead());
  }

  @override
  Future<void> _syncVisibleRead() async {
    final cid = _visibleConversationId;
    if (cid == null ||
        !_appInForeground ||
        !_listAtBottom ||
        appLocked ||
        _disposed) {
      return;
    }
    final ids = _renderedIds[cid];
    if (ids == null || ids.isEmpty || _tailDropped.contains(cid)) return;
    if (listEquals(ids, _markedThrough[cid])) return;
    final account = _accountGeneration;
    _markedThrough[cid] = ids;
    try {
      final raw = await client.command(Cmd.markRead, <String, dynamic>{
        'conversation_id': cid,
        'up_to_id': ids.last,
        'rendered_ids': ids,
      });
      if (_disposed ||
          _accountGeneration != account ||
          !identical(_markedThrough[cid], ids)) {
        return;
      }
      if (raw is Map<String, dynamic> && raw['id'] != null) {
        _upsertConversationInMemory(
          EchoConversation.fromJson(raw),
          notify: false,
        );
      } else {
        conversations = conversations
            .map((c) => c.id == cid ? c.copyWith(unreadCount: 0) : c)
            .toList(growable: false);
      }
      notifyListeners();
    } on Object {
      if (identical(_markedThrough[cid], ids)) _markedThrough.remove(cid);
    }
  }

  Future<bool> loadOlderMessages(String conversationId) async {
    final account = _accountGeneration;
    final generation = _openGeneration;
    final cur = List<EchoMessage>.from(
      _messages[conversationId] ?? const <EchoMessage>[],
    );
    if (cur.isEmpty) return false;
    final raw = (await client.command(Cmd.listMessages, <String, dynamic>{
      'conversation_id': conversationId,
      'before_ts': cur.first.createdAt,
      'before_id': cur.first.id,
      'limit': 40,
    })) as List<dynamic>;
    if (_disposed || _accountGeneration != account) return false;
    if (generation != _openGeneration) return true;
    final older = raw
        .map((e) => EchoMessage.fromJson(e as Map<String, dynamic>))
        .toList(growable: false);
    if (older.isEmpty) return false;
    final latest = _messages[conversationId] ?? const <EchoMessage>[];
    final merged = mergeMessages(older, latest);
    final capped = merged.length > kMaxInMemoryMessagesPerChat
        ? merged.sublist(0, kMaxInMemoryMessagesPerChat)
        : merged;
    if (merged.length > capped.length) {
      _tailDropped.add(conversationId);
    }
    _messages[conversationId] = capped;
    notifyListeners();
    return older.length == 40;
  }

  bool hasDroppedTail(String conversationId) =>
      _tailDropped.contains(conversationId);

  @override
  Future<void> refreshLatestMessages(String conversationId) async {
    await _loadLatestWindow(conversationId);
  }

  Future<EchoConversation> upsertDirectChat({
    required String name,
    String? npubOrHex,
    String? email,
  }) async {
    final raw = await client.command(Cmd.upsertDirectChat, <String, dynamic>{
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
    final raw = await client.command(Cmd.createGroupChat, <String, dynamic>{
      'title': title,
      'members': members,
    });
    final conv = EchoConversation.fromJson(raw as Map<String, dynamic>);
    await _reloadCoreState();
    notifyListeners();
    return conv;
  }

  Future<EchoConversation> openSavedMessages() async {
    final raw = await client.command(Cmd.openSavedMessages);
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
    await client.command(Cmd.updateContact, <String, dynamic>{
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
    await client.command(Cmd.deleteContact, <String, dynamic>{
      'id': id,
      'delete_messages': deleteMessages,
    });
    if (deleteMessages) {
      _messages.remove(id);
      _tailDropped.remove(id);
      _markedThrough.remove(id);
      _renderedIds.remove(id);
      if (_visibleConversationId == id) _visibleConversationId = null;
      if (_primaryConversationId == id) _primaryConversationId = null;
    }
    await _reloadCoreState();
    if (!_disposed) notifyListeners();
  }

  Future<void> respondMessageRequest({
    required String conversationId,
    required String action,
  }) async {
    await client.command(Cmd.respondMessageRequest, <String, dynamic>{
      'conversation_id': conversationId,
      'action': action,
    });
    await _reloadCoreState();
    notifyListeners();
  }

  Future<void> renameGroup(String conversationId, String title) async {
    await client.command(Cmd.renameGroup, <String, dynamic>{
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
    await client.command(Cmd.updateGroupMembers, <String, dynamic>{
      'conversation_id': conversationId,
      'members': members,
    });
    await _reloadCoreState();
    notifyListeners();
  }

  Future<void> leaveGroup(String conversationId) async {
    await client.command(Cmd.leaveGroup, <String, dynamic>{
      'conversation_id': conversationId,
    });
    await _reloadCoreState();
    notifyListeners();
  }

  Future<void> disbandGroup(String conversationId) async {
    await client.command(Cmd.disbandGroup, <String, dynamic>{
      'conversation_id': conversationId,
    });
    await _reloadCoreState();
    notifyListeners();
  }

  Future<void> setRoutePreference(
    String conversationId,
    RoutePreference route,
  ) async {
    await client.command(Cmd.setRoutePreference, <String, dynamic>{
      'conversation_id': conversationId,
      'route': route.wire,
    });
    conversations = conversations
        .map((c) =>
            c.id == conversationId ? c.copyWith(preferredRoute: route) : c)
        .toList(growable: false);
    notifyListeners();
  }

  @override
  Future<EchoMessage> sendMessage({
    required String conversationId,
    required String body,
    String? attachmentPath,
    String? attachmentName,
    RoutePreference? routeOverride,
  }) async {
    final generation = _accountGeneration;
    final raw = await client.command(Cmd.sendMessage, <String, dynamic>{
      'conversation_id': conversationId,
      'body': body,
      'attachment_path': attachmentPath,
      'attachment_name': attachmentName,
      'route_override': routeOverride?.wire,
    });
    final msg = EchoMessage.fromJson(raw as Map<String, dynamic>);
    if (_disposed || _accountGeneration != generation) return msg;
    _insertMessageInMemory(msg);
    _applyPreviews([msg]);
    notifyListeners();
    return msg;
  }

  Future<EchoMessage> retryMessage(String messageId) async {
    final generation = _accountGeneration;
    final raw = (await client.command(Cmd.retryMessage, <String, dynamic>{
      'message_id': messageId,
    })) as Map<String, dynamic>;
    final msg = EchoMessage.fromJson(raw);
    if (_disposed || _accountGeneration != generation) return msg;
    _upsertMessageInMemory(msg);
    notifyListeners();
    return msg;
  }

  Future<String> getDraft(String conversationId) async {
    final account = identity?.pubkeyHex;
    try {
      final raw = (await client.command(Cmd.getDraft, <String, dynamic>{
        'conversation_id': conversationId,
        'expected_account': account,
      })) as Map<String, dynamic>;
      if (identity?.pubkeyHex != account) return '';
      return (raw['text'] ?? '').toString();
    } on Object {
      return '';
    }
  }

  Future<void> setDraft(String conversationId, String text,
      {required String expectedAccount}) async {
    if (_disposed ||
        expectedAccount.isEmpty ||
        identity?.pubkeyHex != expectedAccount) {
      return;
    }
    try {
      await client.command(Cmd.setDraft, <String, dynamic>{
        'conversation_id': conversationId,
        'text': text,
        'expected_account': expectedAccount,
      });
    } on Object {
      // 账号切换后 Rust 端按 expected_account 拒绝写入，不会清空新账号草稿。
    }
  }

  Future<void> resumeSync() {
    if (_disposed || !initialized || appLocked) return Future.value();
    final generation = _accountGeneration;
    return _resumeTask ??= _resume(generation).whenComplete(() {
      if (generation == _accountGeneration) _resumeTask = null;
    });
  }

  Future<void> _resume(int generation) async {
    try {
      await _refreshConversations();
      if (_disposed || generation != _accountGeneration) return;
      notifyListeners();
      await _refreshVisibleWindow();
    } on Object {
      // 保留已有窗口，单次本地读取失败不阻塞网络补收。
      if (generation == _accountGeneration) _conversationSyncPending = true;
    }
    if (_disposed || generation != _accountGeneration) return;
    if (connectedRelayCount < enabledRelayCount) {
      try {
        await client.command(Cmd.reconnectRelays);
      } on Object {
        // 中继重连失败由现有状态事件反馈，不阻塞后续邮箱补收。
      }
    }
    if (_disposed || generation != _accountGeneration) return;
    if (emailConfig.enabled) {
      try {
        await client.command(Cmd.syncEmailNow);
      } on Object {
        // 邮箱未配置或临时不可用时保持本地历史可读。
      }
    }
  }

  Future<List<EchoMessage>> searchMessages(String query) async {
    final raw = (await client.command(Cmd.searchMessages, <String, dynamic>{
      'query': query,
      'limit': 40,
    })) as List<dynamic>;
    return raw
        .map((e) => EchoMessage.fromJson(e as Map<String, dynamic>))
        .toList(growable: false);
  }

  Future<void> setDisplayName(String name) async {
    await client.command(Cmd.setDisplayName, <String, dynamic>{'name': name});
    await _reloadCoreState();
    notifyListeners();
  }

  Future<void> addRelay(String url) async {
    await client.command(Cmd.addRelay, <String, dynamic>{'url': url});
    await _reloadCoreState();
    notifyListeners();
  }

  Future<void> removeRelay(String url) async {
    await client.command(Cmd.removeRelay, <String, dynamic>{'url': url});
    await _reloadCoreState();
    notifyListeners();
  }

  Future<void> toggleRelay(String url, bool enabled) async {
    await client.command(Cmd.toggleRelay, <String, dynamic>{
      'url': url,
      'enabled': enabled,
    });
    await _reloadCoreState();
    notifyListeners();
  }

  Future<void> setNostrProxy(String proxy) async {
    await client.command(Cmd.setNostrProxy, <String, dynamic>{
      'proxy': proxy.trim(),
    });
    nostrProxy = proxy.trim();
    await _reloadCoreState();
    notifyListeners();
  }

  Future<void> setP2pStrictPrivacy(bool enabled) async {
    final raw = await client.command(Cmd.setP2pStrictPrivacy, <String, dynamic>{
      'enabled': enabled,
    });
    if (raw is Map<String, dynamic>) {
      p2pStatus = EchoP2pStatus.fromJson(raw);
    }
    notifyListeners();
  }

  Future<void> connectP2pPeer(String pubkeyHex) async {
    await client.command(Cmd.connectP2pPeer, <String, dynamic>{
      'pubkey_hex': pubkeyHex,
    });
  }

  Future<void> cancelP2pTransfer(String transferId) async {
    await client.command(Cmd.cancelP2pTransfer, <String, dynamic>{
      'transfer_id': transferId,
    });
    _transfers.remove(transferId);
    notifyListeners();
  }

  Future<void> reconnectRelays() async {
    await client.command(Cmd.reconnectRelays);
    await _reloadCoreState();
    notifyListeners();
  }

  Future<void> resetDefaultRelays() async {
    await client.command(Cmd.resetDefaultRelays);
    await _reloadCoreState();
    notifyListeners();
  }

  Future<void> saveEmailConfig(EchoEmailConfig cfg) async {
    final raw = await client.command(Cmd.saveEmailConfig, <String, dynamic>{
      'config': cfg.toJson(),
    });
    final saved =
        raw is Map<String, dynamic> ? EchoEmailConfig.fromJson(raw) : cfg;
    emailConfig = saved;
    emailNote = saved.enabled ? '${saved.email} 已保存，准备同步' : '未启用';
    notifyListeners();
  }

  Future<void> syncEmailNow() async {
    await client.command(Cmd.syncEmailNow);
    emailNote = '正在同步邮箱…';
    notifyListeners();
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
