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
  final _profileRefresh = <String>{};
  AudioRecorder? _recorder;
  String? _recordingPath;
  bool isRecordingVoice = false;

  _EchoState(this.client);

  Future<void> _reloadCoreState();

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
}

class EchoController extends _EchoState
    with _EchoMedia, _EchoAccounts, _EchoEvents {
  EchoController(super.client);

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

  Future<void> openConversation(String conversationId) async {
    final raw =
        (await client.command(Cmd.listMessages, <String, dynamic>{
              'conversation_id': conversationId,
              'limit': 50,
            }))
            as List<dynamic>;
    _messages[conversationId] = raw
        .map((e) => EchoMessage.fromJson(e as Map<String, dynamic>))
        .toList(growable: false);
    await client.command(Cmd.markRead, <String, dynamic>{
      'conversation_id': conversationId,
    });
    conversations = conversations
        .map((c) => c.id == conversationId ? c.copyWith(unreadCount: 0) : c)
        .toList(growable: false);
    notifyListeners();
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

  Future<bool> loadOlderMessages(String conversationId) async {
    final cur = _messages[conversationId] ?? const <EchoMessage>[];
    if (cur.isEmpty) return false;
    final raw =
        (await client.command(Cmd.listMessages, <String, dynamic>{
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
    }
    await _reloadCoreState();
    notifyListeners();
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
    final raw = await client.command(Cmd.sendMessage, <String, dynamic>{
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
        (await client.command(Cmd.searchMessages, <String, dynamic>{
              'query': query,
              'limit': 40,
            }))
            as List<dynamic>;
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
    final saved = raw is Map<String, dynamic>
        ? EchoEmailConfig.fromJson(raw)
        : cfg;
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
