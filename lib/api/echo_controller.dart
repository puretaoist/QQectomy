/// L3 应用状态控制器：单向驱动 Rust 核心、维护有界内存消息窗口与双通道实时状态。
library;

import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:file_selector/file_selector.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_riverpod/legacy.dart';
import 'package:path_provider/path_provider.dart';
import 'package:record/record.dart';

import '../ffi/cmd.dart';
import '../ffi/echo_core_client.dart';
import 'echo_models.dart';
import 'lottie_catalog.dart';

part 'controller_accounts.dart';
part 'controller_events.dart';
part 'controller_media.dart';

/// 内存中每个会话最多保留的消息条数，严格防止长时间聊天内存膨胀。
const int kMaxInMemoryMessagesPerChat = 200;

List<T> _decodeRows<T>(List<dynamic> rows, T Function(CoreArgs) decode) =>
    rows.map((row) => decode(row as CoreArgs)).toList(growable: false);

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
    final keepExisting = existing != null &&
        existing.editedAt == m.editedAt &&
        existing.recalled == m.recalled &&
        existing.reactions.length == m.reactions.length &&
        ((existing.status == MessageStatus.read &&
                m.status != MessageStatus.read) ||
            (existing.status == MessageStatus.delivered &&
                m.status != MessageStatus.delivered &&
                m.status != MessageStatus.read));
    byId[m.id] = keepExisting ? existing : m;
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
  if (parseBuiltinLottieBody(body) != null) {
    return '[动态表情]';
  }
  if (isStickerFileName(attachmentName)) {
    return (body != null && body.isNotEmpty) ? '[表情] $body' : '[表情]';
  }
  return (body != null && body.isNotEmpty)
      ? body
      : '[附件] ${attachmentName ?? ''}';
}

abstract class _EchoState extends ChangeNotifier {
  final EchoCoreClient client;
  final _incoming = StreamController<EchoMessage>.broadcast();
  Stream<EchoMessage> get incomingMessages => _incoming.stream;
  final _botRequests = StreamController<EchoBotRequest>.broadcast();
  final _voiceSignals = StreamController<CoreArgs>.broadcast();
  Stream<CoreArgs> get voiceSignals => _voiceSignals.stream;
  Stream<EchoBotRequest> get botRequests => _botRequests.stream;
  final _botReplyResults = StreamController<CoreArgs>.broadcast();
  Stream<CoreArgs> get botReplyResults => _botReplyResults.stream;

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
  final _groupBots = <String, EchoContact>{};

  void _replaceContacts(List<EchoContact> rows) {
    _groupBots.clear();
    contacts = [
      for (final c in rows)
        if (c.trustState != 'group_bot') c,
    ];
    for (final c in rows) {
      if (c.trustState == 'group_bot' && c.isBot && c.hasNostr) {
        _groupBots[c.pubkeyHex!] = c;
        if (!_nativeProfileSync && c.publicName.isEmpty) {
          _profileRefresh.add(c.pubkeyHex!);
        }
      }
    }
  }
  List<EchoStickerItem> stickers = const <EchoStickerItem>[];
  List<EchoRelayStatus> relays = const <EchoRelayStatus>[];
  String nostrProxy = '';
  String voiceTurnUrl = '';
  String voiceTurnUsername = '';
  String voiceTurnCredential = '';
  EchoP2pStatus p2pStatus = const EchoP2pStatus();
  final Map<String, EchoP2pTransferProgress> _transfers =
      <String, EchoP2pTransferProgress>{};
  EchoEmailConfig emailConfig = const EchoEmailConfig();
  bool emailConnected = false;
  String emailNote = '未启用';
  EchoStorageStats storageStats = const EchoStorageStats();
  bool readReceiptsEnabled = true;
  final Map<String, ({String peerPubkey, DateTime expiresAt})> _typingPeers =
      <String, ({String peerPubkey, DateTime expiresAt})>{};
  Timer? _typingExpiryTimer;

  final Map<String, List<EchoMessage>> _messages =
      <String, List<EchoMessage>>{};
  final Set<String> _tailDropped = <String>{};
  final Map<String, List<String>> _markedThrough = {};
  final Map<String, List<String>> _renderedIds = {};
  Timer? _pollTimer;
  Timer? _avatarRetry;
  bool _nativeProfileSync = false;
  bool _disposed = false;
  bool _draining = false;
  bool _drainAgain = false;
  int _accountGeneration = 0;
  int _conversationRevision = 0;
  bool _conversationSyncPending = false;
  Future<void>? _resumeTask;
  DateTime? _lastKickNetworkAt;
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
  DateTime? recordingStartedAt;
  bool _startingVoiceRecording = false;

  int get accountGeneration => _accountGeneration;

  _EchoState(this.client);

  Future<void> _reloadCoreState();
  Future<void> _syncVisibleRead() async {}
  Future<void> refreshLatestMessages(String conversationId);

  Future<dynamic> _runAndReload(String cmd, [Map<String, dynamic>? args]) async {
    final res = await client.command(cmd, args);
    await _reloadCoreState();
    if (!_disposed) notifyListeners();
    return res;
  }

  int get connectedRelayCount =>
      relays.where((r) => r.enabled && r.connected).length;

  int get enabledRelayCount => relays.where((r) => r.enabled).length;

  List<EchoConversation> get acceptedConversations =>
      conversations.where((c) => !c.isPendingRequest).toList(growable: false);

  List<EchoConversation> get activeConversations => conversations
      .where((c) => !c.isPendingRequest && !c.archived)
      .toList(growable: false);

  List<EchoConversation> get archivedConversations => conversations
      .where((c) => !c.isPendingRequest && c.archived)
      .toList(growable: false);

  List<EchoConversation> get pendingRequests =>
      conversations.where((c) => c.isPendingRequest).toList(growable: false);

  String? typingLabelFor(String conversationId) {
    final entry = _typingPeers[conversationId];
    if (entry == null) return null;
    if (DateTime.now().isAfter(entry.expiresAt)) {
      _typingPeers.remove(conversationId);
      return null;
    }
    if (conversationId.startsWith('grp:')) {
      final name = contactForPeer(pubkeyHex: entry.peerPubkey)?.name;
      return name != null && name.isNotEmpty ? '$name 正在输入…' : '有人正在输入…';
    }
    return '正在输入…';
  }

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
    return _groupBots[pk];
  }

  EchoContact? contactForSenderId(String senderId) {
    final raw = senderId.trim();
    if (raw.contains('@')) return contactForPeer(email: raw);
    return contactForPeer(pubkeyHex: raw);
  }

  String? avatarPathForSenderId(String senderId) =>
      contactForSenderId(senderId)?.avatarPath;

  bool isBotPubkey(String? pubkeyHex) =>
      pubkeyHex != null &&
      pubkeyHex.isNotEmpty &&
      contactForPeer(pubkeyHex: pubkeyHex)?.isBot == true;

  bool isBotConversation(EchoConversation conv) =>
      conv.kind == ConversationKind.direct && isBotPubkey(conv.peerPubkey);

  bool isBotSender(String senderId) =>
      contactForSenderId(senderId)?.isBot == true;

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
    final loaded = _decodeRows(raw, EchoMessage.fromJson);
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
    if (!await _loadLatestWindow(conversationId) || _nativeProfileSync) return;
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
    final cur = messagesOf(conversationId);
    if (cur.isEmpty) return false;
    final raw = (await client.command(Cmd.listMessages, <String, dynamic>{
      'conversation_id': conversationId,
      'before_ts': cur.first.createdAt,
      'before_id': cur.first.id,
      'limit': 40,
    })) as List<dynamic>;
    if (_disposed || _accountGeneration != account) return false;
    if (generation != _openGeneration) return true;
    final older = _decodeRows(raw, EchoMessage.fromJson);
    if (older.isEmpty) return false;
    final merged = mergeMessages(older, messagesOf(conversationId));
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
  }) async => EchoConversation.fromJson(
        await _runAndReload(Cmd.upsertDirectChat, <String, dynamic>{
          'name': name,
          'npub_or_hex': npubOrHex,
          'email': email,
        }) as Map<String, dynamic>,
      );

  Future<EchoConversation> createGroupChat({
    required String title,
    required List<String> members,
  }) async => EchoConversation.fromJson(
        await _runAndReload(Cmd.createGroupChat, <String, dynamic>{
          'title': title,
          'members': members,
        }) as Map<String, dynamic>,
      );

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
  }) => _runAndReload(Cmd.updateContact, <String, dynamic>{
        'id': id,
        'local_alias': ?localAlias,
        'favorite': ?favorite,
        'muted': ?muted,
        'trust_state': ?trustState,
      });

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
  }) => _runAndReload(Cmd.respondMessageRequest, <String, dynamic>{
        'conversation_id': conversationId,
        'action': action,
      });

  Future<void> renameGroup(String conversationId, String title) =>
      _runAndReload(Cmd.renameGroup, <String, dynamic>{
        'conversation_id': conversationId,
        'title': title,
      });

  Future<void> updateGroupMembers(String conversationId, List<String> members) =>
      _runAndReload(Cmd.updateGroupMembers, <String, dynamic>{
        'conversation_id': conversationId,
        'members': members,
      });

  Future<void> updateGroupPermissions(
    String conversationId,
    EchoGroupPermissions permissions,
  ) =>
      _runAndReload(Cmd.updateGroupPermissions, <String, dynamic>{
        'conversation_id': conversationId,
        'permissions': permissions.toJson(),
      });

  Future<void> transferGroupOwner(
    String conversationId,
    String newOwnerPubkey,
  ) =>
      _runAndReload(Cmd.transferGroupOwner, <String, dynamic>{
        'conversation_id': conversationId,
        'new_owner_pubkey': newOwnerPubkey,
      });

  Future<void> leaveGroup(String conversationId) =>
      _runAndReload(Cmd.leaveGroup, <String, dynamic>{
        'conversation_id': conversationId,
      });

  Future<void> disbandGroup(String conversationId) =>
      _runAndReload(Cmd.disbandGroup, <String, dynamic>{
        'conversation_id': conversationId,
      });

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
    bool sendOriginal = false,
    String? replyToId,
  }) async {
    final generation = _accountGeneration;
    final raw = await client.command(Cmd.sendMessage, <String, dynamic>{
      'conversation_id': conversationId,
      'body': body,
      'attachment_path': attachmentPath,
      'attachment_name': attachmentName,
      'route_override': routeOverride?.wire,
      if (sendOriginal) 'send_original': true,
      if (replyToId != null && replyToId.isNotEmpty) 'reply_to_id': replyToId,
    });
    return recordOutgoing(
      EchoMessage.fromJson(raw as CoreArgs),
      generation: generation,
    );
  }

  Future<EchoMessage> editMessage({
    required String messageId,
    required String newBody,
  }) async {
    final raw = await client.command(Cmd.editMessage, <String, dynamic>{
      'message_id': messageId,
      'new_body': newBody,
    });
    final msg = EchoMessage.fromJson(raw as CoreArgs);
    _upsertMessageInMemory(msg);
    notifyListeners();
    return msg;
  }

  Future<EchoMessage> recallMessage(String messageId) async {
    final raw = await client.command(Cmd.recallMessage, <String, dynamic>{
      'message_id': messageId,
    });
    final msg = EchoMessage.fromJson(raw as CoreArgs);
    _upsertMessageInMemory(msg);
    unawaited(_refreshConversations().then((_) {
      if (!_disposed) notifyListeners();
    }));
    notifyListeners();
    return msg;
  }

  Future<EchoMessage> reactMessage({
    required String messageId,
    required String emoji,
    bool remove = false,
  }) async {
    final raw = await client.command(Cmd.reactMessage, <String, dynamic>{
      'message_id': messageId,
      'emoji': emoji,
      'remove': remove,
    });
    final msg = EchoMessage.fromJson(raw as CoreArgs);
    _upsertMessageInMemory(msg);
    notifyListeners();
    return msg;
  }

  Future<EchoMessage> toggleReaction({
    required EchoMessage message,
    required String emoji,
  }) {
    final myPk = identity?.pubkeyHex ?? '';
    final reacted = message.reactions[emoji]?.contains(myPk) == true;
    return reactMessage(messageId: message.id, emoji: emoji, remove: reacted);
  }

  Future<List<String>> deleteMessages({
    required String conversationId,
    required List<String> messageIds,
  }) async {
    final raw = await client.command(Cmd.deleteMessages, <String, dynamic>{
      'conversation_id': conversationId,
      'message_ids': messageIds,
    }) as CoreArgs;
    final deleted = ((raw['deleted'] as List<dynamic>?) ?? const <dynamic>[])
        .map((e) => e.toString())
        .toList(growable: false);
    if (deleted.isNotEmpty) {
      final delSet = deleted.toSet();
      final list = _messages[conversationId];
      if (list != null) {
        _messages[conversationId] =
            list.where((m) => !delSet.contains(m.id)).toList(growable: false);
      }
      await _refreshConversations();
      if (!_disposed) notifyListeners();
    }
    return deleted;
  }

  Future<void> clearConversation(String conversationId) async {
    await client.command(Cmd.clearConversation, <String, dynamic>{
      'conversation_id': conversationId,
    });
    _messages[conversationId] = const <EchoMessage>[];
    _tailDropped.remove(conversationId);
    _markedThrough.remove(conversationId);
    _renderedIds.remove(conversationId);
    await _refreshConversations();
    if (!_disposed) notifyListeners();
  }

  Future<void> forwardMessages({
    required List<String> messageIds,
    required String targetConversationId,
  }) async {
    final raw = await client.command(Cmd.forwardMessages, <String, dynamic>{
      'message_ids': messageIds,
      'target_conversation_id': targetConversationId,
    }) as CoreArgs;
    final list = (raw['forwarded'] as List<dynamic>?) ?? const <dynamic>[];
    for (final item in list.whereType<Map<String, dynamic>>()) {
      final msg = EchoMessage.fromJson(item);
      _insertMessageInMemory(msg);
      _applyPreviews(<EchoMessage>[msg]);
    }
    if (!_disposed) notifyListeners();
  }

  Future<void> setConversationFlags({
    required String conversationId,
    bool? pinned,
    bool? archived,
  }) async {
    final raw = await client.command(Cmd.setConversationFlags, <String, dynamic>{
      'conversation_id': conversationId,
      'pinned': ?pinned,
      'archived': ?archived,
    });
    if (raw is Map<String, dynamic>) {
      _upsertConversationInMemory(EchoConversation.fromJson(raw));
    } else {
      await _refreshConversations();
      if (!_disposed) notifyListeners();
    }
  }

  Future<void> sendTyping(String conversationId) async {
    if (_disposed || !initialized) return;
    try {
      await client.command(Cmd.sendTyping, <String, dynamic>{
        'conversation_id': conversationId,
      });
    } on Object {
      // 正在输入为瞬时提示，静默忽略网络异常。
    }
  }

  Future<void> setReadReceiptsEnabled(bool enabled) async {
    readReceiptsEnabled = enabled;
    notifyListeners();
    await client.command(Cmd.setReadReceiptsEnabled, <String, dynamic>{
      'enabled': enabled,
    });
  }

  Future<List<EchoMessage>> listConversationMedia({
    required String conversationId,
    required String category,
    int limit = 100,
  }) async {
    final raw = (await client.command(Cmd.listConversationMedia, <String, dynamic>{
      'conversation_id': conversationId,
      'category': category,
      'limit': limit,
    })) as List<dynamic>;
    return _decodeRows(raw, EchoMessage.fromJson);
  }

  EchoMessage recordOutgoing(EchoMessage msg, {required int generation}) {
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
    } else {
      final now = DateTime.now();
      if (_lastKickNetworkAt == null ||
          now.difference(_lastKickNetworkAt!) >= const Duration(seconds: 3)) {
        _lastKickNetworkAt = now;
        try {
          await client.command(Cmd.kickNetwork);
        } on Object {
          // 轻量唤醒失败不阻断本地历史和后续邮箱同步。
        }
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

  /// 加载目标消息前后上下文窗口（供搜索命中跨历史定位），若已在当前内存窗口则直接复用。
  Future<bool> loadMessagesAround(
    String conversationId,
    String targetMessageId,
  ) async {
    final existing = messagesOf(conversationId);
    if (existing.any((m) => m.id == targetMessageId)) {
      return true;
    }
    final account = _accountGeneration;
    final raw = (await client.command(Cmd.listMessages, <String, dynamic>{
      'conversation_id': conversationId,
      'around_id': targetMessageId,
      'limit': 60,
    })) as List<dynamic>;
    if (_disposed || _accountGeneration != account) return false;
    final loaded = _decodeRows(raw, EchoMessage.fromJson);
    if (loaded.isEmpty) return false;
    final prevTailId = existing.isNotEmpty ? existing.last.id : null;
    if (prevTailId != null && loaded.last.id != prevTailId) {
      _tailDropped.add(conversationId);
    } else {
      _tailDropped.remove(conversationId);
    }
    _renderedIds.remove(conversationId);
    _messages[conversationId] = loaded;
    notifyListeners();
    return loaded.any((m) => m.id == targetMessageId);
  }

  Future<List<EchoMessage>> searchMessages(
    String query, {
    String? conversationId,
    int limit = 60,
  }) async {
    final raw = (await client.command(Cmd.searchMessages, <String, dynamic>{
      'query': query,
      'limit': limit,
      'conversation_id': ?conversationId,
    })) as List<dynamic>;
    return _decodeRows(raw, EchoMessage.fromJson);
  }

  Future<void> setDisplayName(String name) =>
      _runAndReload(Cmd.setDisplayName, <String, dynamic>{'name': name});

  Future<void> addRelay(String url) =>
      _runAndReload(Cmd.addRelay, <String, dynamic>{'url': url});

  Future<void> removeRelay(String url) =>
      _runAndReload(Cmd.removeRelay, <String, dynamic>{'url': url});

  Future<void> toggleRelay(String url, bool enabled) =>
      _runAndReload(Cmd.toggleRelay, <String, dynamic>{
        'url': url,
        'enabled': enabled,
      });

  Future<void> setNostrProxy(String proxy) async {
    nostrProxy = proxy.trim();
    await _runAndReload(Cmd.setNostrProxy, <String, dynamic>{
      'proxy': nostrProxy,
    });
  }

  Future<void> setVoiceTurnConfig({
    required String url,
    required String username,
    required String credential,
  }) async {
    final raw = await client.command(Cmd.setVoiceTurnConfig, <String, dynamic>{
      'url': url.trim(),
      'username': username.trim(),
      'credential': credential,
    });
    if (raw is Map<String, dynamic>) {
      voiceTurnUrl = (raw['url'] ?? '').toString();
      voiceTurnUsername = (raw['username'] ?? '').toString();
      voiceTurnCredential = (raw['credential'] ?? '').toString();
    }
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

  Future<void> reconnectRelays() => _runAndReload(Cmd.reconnectRelays);

  Future<void> resetDefaultRelays() => _runAndReload(Cmd.resetDefaultRelays);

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
    _stickerRefresh?.cancel();
    _avatarRetry?.cancel();
    _pollTimer?.cancel();
    _typingExpiryTimer?.cancel();
    _incoming.close();
    _botRequests.close();
    _voiceSignals.close();
    _botReplyResults.close();
    _recorder?.dispose();
    client.shutdown();
    super.dispose();
  }
}
