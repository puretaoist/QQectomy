/// L3 纯 Dart 数据模型（与 Rust `rust/echo_core/src/models.dart` 一一对应）。
library;

import 'mention_document.dart';

String _s(Map<String, dynamic> j, String k, [String d = '']) =>
    (j[k] ?? d) as String;
int _i(Map<String, dynamic> j, String k, [int d = 0]) =>
    (j[k] as num?)?.toInt() ?? d;
bool _b(Map<String, dynamic> j, String k, [bool d = false]) =>
    (j[k] as bool?) ?? d;
List<String> _sl(Map<String, dynamic> j, String k) =>
    ((j[k] as List<dynamic>?) ?? const <dynamic>[])
        .map((e) => e.toString())
        .toList(growable: false);

bool isStickerFileName(String? name) {
  if (name == null || !name.startsWith('sticker_')) {
    return false;
  }
  final dot = name.indexOf('.', 8);
  if (dot != 72) return false;
  final sha = name.substring(8, 72);
  final ext = name.substring(dot + 1).toLowerCase();
  if (!const <String>{'png', 'jpg', 'jpeg', 'webp', 'gif', 'tgs'}
      .contains(ext)) {
    return false;
  }
  return RegExp(r'^[0-9a-fA-F]{64}$').hasMatch(sha);
}

String stickerFileExtension(String mime) => switch (mime.toLowerCase()) {
      'image/jpeg' || 'image/jpg' => 'jpg',
      'image/webp' => 'webp',
      'image/gif' => 'gif',
      'application/x-tgsticker' => 'tgs',
      _ => 'png',
    };

enum TransportKind {
  p2p,
  nostr,
  email;

  static TransportKind fromWire(String? s) => switch (s) {
        'p2p' => TransportKind.p2p,
        'email' => TransportKind.email,
        _ => TransportKind.nostr,
      };

  String get wire => switch (this) {
        TransportKind.p2p => 'p2p',
        TransportKind.nostr => 'nostr',
        TransportKind.email => 'email',
      };

  String get label => switch (this) {
        TransportKind.p2p => 'P2P 直连',
        TransportKind.nostr => 'Nostr 中继',
        TransportKind.email => '邮箱',
      };
}

enum RoutePreference {
  auto,
  forceNostr,
  forceEmail;

  static RoutePreference fromWire(String? s) => switch (s) {
        'force_nostr' => RoutePreference.forceNostr,
        'force_email' => RoutePreference.forceEmail,
        _ => RoutePreference.auto,
      };

  String get wire => switch (this) {
        RoutePreference.auto => 'auto',
        RoutePreference.forceNostr => 'force_nostr',
        RoutePreference.forceEmail => 'force_email',
      };

  String get label => switch (this) {
        RoutePreference.auto => '自动',
        RoutePreference.forceNostr => '仅 Nostr',
        RoutePreference.forceEmail => '仅邮箱',
      };
}

enum ConversationKind {
  direct,
  group;

  static ConversationKind fromWire(String? s) =>
      s == 'group' ? ConversationKind.group : ConversationKind.direct;
}

enum MessageStatus {
  sending,
  relayAccepted,
  delivered,
  read,
  unconfirmed,
  sent,
  failed;

  static MessageStatus fromWire(String? s) => switch (s) {
        'sending' => MessageStatus.sending,
        'relay_accepted' => MessageStatus.relayAccepted,
        'delivered' => MessageStatus.delivered,
        'read' => MessageStatus.read,
        'unconfirmed' => MessageStatus.unconfirmed,
        'failed' => MessageStatus.failed,
        _ => MessageStatus.sent,
      };
}

class EchoIdentity {
  final String pubkeyHex;
  final String npub;
  final String displayName;
  final String localNote;
  final String accountDir;
  final String vaultMode;
  final String vaultNotice;
  final bool appLockEnabled;
  final String? avatarSha256;
  final String? avatarPath;

  const EchoIdentity({
    required this.pubkeyHex,
    required this.npub,
    required this.displayName,
    this.localNote = '',
    this.accountDir = '',
    this.vaultMode = '',
    this.vaultNotice = '',
    this.appLockEnabled = false,
    this.avatarSha256,
    this.avatarPath,
  });

  factory EchoIdentity.fromJson(Map<String, dynamic> j) => EchoIdentity(
        pubkeyHex: _s(j, 'pubkey_hex'),
        npub: _s(j, 'npub'),
        displayName: _s(j, 'display_name', '我'),
        localNote: _s(j, 'local_note'),
        accountDir: _s(j, 'account_dir'),
        vaultMode: _s(j, 'vault_mode'),
        vaultNotice: _s(j, 'vault_notice'),
        appLockEnabled: _b(j, 'app_lock_enabled'),
        avatarSha256: j['avatar_sha256'] as String?,
        avatarPath: j['avatar_path'] as String?,
      );
}

class EchoAccountSummary {
  final String pubkeyHex;
  final String npub;
  final String displayName;
  final String localNote;
  final int createdAt;
  final int lastUsedAt;

  const EchoAccountSummary({
    required this.pubkeyHex,
    required this.npub,
    required this.displayName,
    this.localNote = '',
    this.createdAt = 0,
    this.lastUsedAt = 0,
  });

  factory EchoAccountSummary.fromJson(Map<String, dynamic> j) =>
      EchoAccountSummary(
        pubkeyHex: _s(j, 'pubkey_hex'),
        npub: _s(j, 'npub'),
        displayName: _s(j, 'display_name', '我'),
        localNote: _s(j, 'local_note'),
        createdAt: _i(j, 'created_at'),
        lastUsedAt: _i(j, 'last_used_at'),
      );
}

class EchoBackupPreview {
  final int version;
  final int createdAt;
  final String pubkeyHex;
  final String npub;
  final String displayName;
  final int messageCount;
  final int conversationCount;
  final int mediaBytes;
  final bool includesMedia;
  final bool conflictExists;
  final String filePath;

  const EchoBackupPreview({
    required this.version,
    required this.createdAt,
    required this.pubkeyHex,
    required this.npub,
    required this.displayName,
    required this.messageCount,
    required this.conversationCount,
    required this.mediaBytes,
    required this.includesMedia,
    required this.conflictExists,
    required this.filePath,
  });

  factory EchoBackupPreview.fromJson(Map<String, dynamic> j) =>
      EchoBackupPreview(
        version: _i(j, 'version', 1),
        createdAt: _i(j, 'created_at'),
        pubkeyHex: _s(j, 'pubkey_hex'),
        npub: _s(j, 'npub'),
        displayName: _s(j, 'display_name'),
        messageCount: _i(j, 'message_count'),
        conversationCount: _i(j, 'conversation_count'),
        mediaBytes: _i(j, 'media_bytes'),
        includesMedia: _b(j, 'includes_media'),
        conflictExists: _b(j, 'conflict_exists'),
        filePath: _s(j, 'file_path'),
      );
}

/// 加密小群上限（含自己，与 Rust `GROUP_MAX_MEMBERS` 保持完全一致）。
const int kGroupMaxMembers = 10;

class EchoContact {
  final String id;
  final String name;
  final String localAlias;
  final String publicName;
  final String? pubkeyHex;
  final String? npub;
  final String? email;
  final bool emailVerified;
  final String trustState;
  final bool favorite;
  final bool muted;
  final String? avatarSha256;
  final String? avatarPath;
  final bool isBot;

  const EchoContact({
    required this.id,
    required this.name,
    this.localAlias = '',
    this.publicName = '',
    this.pubkeyHex,
    this.npub,
    this.email,
    this.emailVerified = false,
    this.trustState = 'local',
    this.favorite = false,
    this.muted = false,
    this.avatarSha256,
    this.avatarPath,
    this.isBot = false,
  });

  bool get hasNostr => pubkeyHex != null && pubkeyHex!.isNotEmpty;
  bool get hasEmail => email != null && email!.isNotEmpty;
  bool get isBlocked => trustState == 'blocked';

  String get trustLabel => switch (trustState) {
        'mutual' => isBot ? '独立 Bot 账号' : '双向联系人',
        'invited' => '已发邀请',
        'request' => '消息请求',
        'blocked' => '已拉黑',
        _ => hasEmail && !emailVerified ? '未验证邮箱' : '本地备注',
      };

  factory EchoContact.fromJson(Map<String, dynamic> j) => EchoContact(
        id: _s(j, 'id'),
        name: _s(j, 'name'),
        localAlias: _s(j, 'local_alias'),
        publicName: _s(j, 'public_name'),
        pubkeyHex: j['pubkey_hex'] as String?,
        npub: j['npub'] as String?,
        email: j['email'] as String?,
        emailVerified: _b(j, 'email_verified'),
        trustState: _s(j, 'trust_state', 'local'),
        favorite: _b(j, 'favorite'),
        muted: _b(j, 'muted'),
        avatarSha256: j['avatar_sha256'] as String?,
        avatarPath: j['avatar_path'] as String?,
        isBot: _b(j, 'is_bot'),
      );
}

class EchoGroupPermissions {
  final bool sendMessages;
  final bool sendMedia;
  final bool mentionAll;
  final bool startVoice;
  final int slowModeSecs;
  final List<String> admins;
  final Map<String, int> mutedMembers;

  const EchoGroupPermissions({
    this.sendMessages = true,
    this.sendMedia = true,
    this.mentionAll = false,
    this.startVoice = true,
    this.slowModeSecs = 0,
    this.admins = const <String>[],
    this.mutedMembers = const <String, int>{},
  });

  bool get isDefault =>
      sendMessages &&
      sendMedia &&
      !mentionAll &&
      startVoice &&
      slowModeSecs == 0 &&
      admins.isEmpty &&
      mutedMembers.isEmpty;

  bool isAdmin(String? pubkeyHex) =>
      pubkeyHex != null && pubkeyHex.isNotEmpty && admins.contains(pubkeyHex);

  /// 若成员处于有效禁言中，返回 `0`（永久）或截止时间戳（秒）；否则返回 `null`。
  int? mutedUntil(String? pubkeyHex, [int? nowUnixSecs]) {
    if (pubkeyHex == null || pubkeyHex.isEmpty) return null;
    final until = mutedMembers[pubkeyHex];
    if (until == null) return null;
    final now = nowUnixSecs ?? DateTime.now().millisecondsSinceEpoch ~/ 1000;
    return (until == 0 || until > now) ? until : null;
  }

  factory EchoGroupPermissions.fromJson(Map<String, dynamic>? j) {
    if (j == null) return const EchoGroupPermissions();
    final mutedRaw = j['muted_members'];
    final muted = <String, int>{};
    if (mutedRaw is Map) {
      for (final entry in mutedRaw.entries) {
        final k = entry.key.toString();
        final v = entry.value;
        if (k.isNotEmpty && v is num) {
          muted[k] = v.toInt();
        }
      }
    }
    return EchoGroupPermissions(
      sendMessages: j['send_messages'] is bool ? j['send_messages'] as bool : true,
      sendMedia: j['send_media'] is bool ? j['send_media'] as bool : true,
      mentionAll: j['mention_all'] is bool ? j['mention_all'] as bool : false,
      startVoice: j['start_voice'] is bool ? j['start_voice'] as bool : true,
      slowModeSecs: _i(j, 'slow_mode_secs', 0),
      admins: _sl(j, 'admins'),
      mutedMembers: muted,
    );
  }

  Map<String, dynamic> toJson() => <String, dynamic>{
        'send_messages': sendMessages,
        'send_media': sendMedia,
        'mention_all': mentionAll,
        'start_voice': startVoice,
        'slow_mode_secs': slowModeSecs,
        'admins': admins,
        'muted_members': mutedMembers,
      };

  EchoGroupPermissions copyWith({
    bool? sendMessages,
    bool? sendMedia,
    bool? mentionAll,
    bool? startVoice,
    int? slowModeSecs,
    List<String>? admins,
    Map<String, int>? mutedMembers,
  }) =>
      EchoGroupPermissions(
        sendMessages: sendMessages ?? this.sendMessages,
        sendMedia: sendMedia ?? this.sendMedia,
        mentionAll: mentionAll ?? this.mentionAll,
        startVoice: startVoice ?? this.startVoice,
        slowModeSecs: slowModeSecs ?? this.slowModeSecs,
        admins: admins ?? this.admins,
        mutedMembers: mutedMembers ?? this.mutedMembers,
      );
}

class EchoConversation {
  final String id;
  final ConversationKind kind;
  final String title;
  final String? peerPubkey;
  final String? peerEmail;
  final List<String> members;
  final String lastMessage;
  final int lastTime;
  final int unreadCount;
  final RoutePreference preferredRoute;
  final String requestState;
  final String? groupOwner;
  final int groupVersion;
  final bool leftOrRemoved;
  final bool muted;
  final String? avatarSha256;
  final String? avatarPath;
  final bool pinned;
  final bool archived;
  final int unreadMentions;
  final EchoGroupPermissions groupPermissions;

  const EchoConversation({
    required this.id,
    required this.kind,
    required this.title,
    this.peerPubkey,
    this.peerEmail,
    this.members = const <String>[],
    this.lastMessage = '',
    this.lastTime = 0,
    this.unreadCount = 0,
    this.preferredRoute = RoutePreference.auto,
    this.requestState = 'accepted',
    this.groupOwner,
    this.groupVersion = 1,
    this.leftOrRemoved = false,
    this.muted = false,
    this.avatarSha256,
    this.avatarPath,
    this.pinned = false,
    this.archived = false,
    this.unreadMentions = 0,
    this.groupPermissions = const EchoGroupPermissions(),
  });

  bool isGroupOwner(String? pk) =>
      kind == ConversationKind.group &&
      pk != null &&
      pk.isNotEmpty &&
      groupOwner == pk;

  bool isGroupAdmin(String? pk) =>
      kind == ConversationKind.group && groupPermissions.isAdmin(pk);

  bool isGroupPrivileged(String? pk) => isGroupOwner(pk) || isGroupAdmin(pk);

  bool canMentionAll(String? pk) =>
      kind == ConversationKind.group &&
      (isGroupPrivileged(pk) || groupPermissions.mentionAll);

  bool canSendMedia(String? pk) =>
      kind != ConversationKind.group ||
      isGroupPrivileged(pk) ||
      groupPermissions.sendMedia;

  bool canStartVoice(String? pk, [int? nowUnixSecs]) =>
      kind != ConversationKind.group ||
      isGroupPrivileged(pk) ||
      (groupPermissions.startVoice &&
          groupPermissions.mutedUntil(pk, nowUnixSecs) == null);

  int slowModeSecsFor(String? pk) =>
      kind == ConversationKind.group && !isGroupPrivileged(pk)
          ? groupPermissions.slowModeSecs
          : 0;

  /// 若当前成员被限制发言，返回友好的 Telegram 风格提示文案；允许发言则返回 `null`。
  String? sendRestrictionReason(String? pk, [int? nowUnixSecs]) {
    if (kind != ConversationKind.group || isGroupPrivileged(pk)) return null;
    final until = groupPermissions.mutedUntil(pk, nowUnixSecs);
    if (until != null) {
      if (until == 0) return '你已被群主永久禁言';
      final now = nowUnixSecs ?? DateTime.now().millisecondsSinceEpoch ~/ 1000;
      final rem = (until - now).clamp(1, 365 * 86400);
      if (rem >= 3600) return '你已被禁言 · 剩余约 ${(rem + 3599) ~/ 3600} 小时';
      if (rem >= 60) return '你已被禁言 · 剩余约 ${(rem + 59) ~/ 60} 分钟';
      return '你已被禁言 · 剩余 $rem 秒';
    }
    if (!groupPermissions.sendMessages) {
      return '全员禁言中 · 仅群主与管理员可发言';
    }
    return null;
  }

  bool get isPendingRequest => requestState == 'pending_in';
  bool get isSavedMessages => id.startsWith('self:');

  bool get hasNostr =>
      (peerPubkey != null && peerPubkey!.isNotEmpty) ||
      members.any((m) => !m.contains('@'));

  bool get hasEmail =>
      (peerEmail != null && peerEmail!.isNotEmpty) ||
      members.any((m) => m.contains('@'));

  factory EchoConversation.fromJson(Map<String, dynamic> j) => EchoConversation(
        id: _s(j, 'id'),
        kind: ConversationKind.fromWire(j['kind'] as String?),
        title: _s(j, 'title'),
        peerPubkey: j['peer_pubkey'] as String?,
        peerEmail: j['peer_email'] as String?,
        members: _sl(j, 'members'),
        lastMessage: _s(j, 'last_message'),
        lastTime: _i(j, 'last_time'),
        unreadCount: _i(j, 'unread_count'),
        preferredRoute:
            RoutePreference.fromWire(j['preferred_route'] as String?),
        requestState: _s(j, 'request_state', 'accepted'),
        groupOwner: j['group_owner'] as String?,
        groupVersion: _i(j, 'group_version', 1),
        leftOrRemoved: _b(j, 'left_or_removed'),
        muted: _b(j, 'muted'),
        avatarSha256: j['avatar_sha256'] as String?,
        avatarPath: j['avatar_path'] as String?,
        pinned: _b(j, 'pinned'),
        archived: _b(j, 'archived'),
        unreadMentions: _i(j, 'unread_mentions'),
        groupPermissions: EchoGroupPermissions.fromJson(
          j['group_permissions'] is Map<String, dynamic>
              ? j['group_permissions'] as Map<String, dynamic>
              : null,
        ),
      );

  EchoConversation copyWith({
    String? title,
    String? lastMessage,
    int? lastTime,
    int? unreadCount,
    RoutePreference? preferredRoute,
    String? requestState,
    String? groupOwner,
    int? groupVersion,
    bool? leftOrRemoved,
    bool? muted,
    String? avatarSha256,
    String? avatarPath,
    bool? pinned,
    bool? archived,
    int? unreadMentions,
    EchoGroupPermissions? groupPermissions,
  }) =>
      EchoConversation(
        id: id,
        kind: kind,
        title: title ?? this.title,
        peerPubkey: peerPubkey,
        peerEmail: peerEmail,
        members: members,
        lastMessage: lastMessage ?? this.lastMessage,
        lastTime: lastTime ?? this.lastTime,
        unreadCount: unreadCount ?? this.unreadCount,
        preferredRoute: preferredRoute ?? this.preferredRoute,
        requestState: requestState ?? this.requestState,
        groupOwner: groupOwner ?? this.groupOwner,
        groupVersion: groupVersion ?? this.groupVersion,
        leftOrRemoved: leftOrRemoved ?? this.leftOrRemoved,
        muted: muted ?? this.muted,
        avatarSha256: avatarSha256 ?? this.avatarSha256,
        avatarPath: avatarPath ?? this.avatarPath,
        pinned: pinned ?? this.pinned,
        archived: archived ?? this.archived,
        unreadMentions: unreadMentions ?? this.unreadMentions,
        groupPermissions: groupPermissions ?? this.groupPermissions,
      );
}

class EchoMessage {
  final String id;
  final String conversationId;
  final String senderId;
  final String senderName;
  final String body;
  final String? mentionSource;
  final TransportKind transport;
  final bool encrypted;
  final bool outgoing;
  final MessageStatus status;
  final int createdAt;
  final String? attachmentName;
  final String? attachmentPath;
  final int attachmentSize;
  final String? error;
  final String? fallbackReason;
  final String? replyToId;
  final String? replyToSender;
  final String? replyToSnippet;
  final int? editedAt;
  final bool recalled;
  final Map<String, List<String>> reactions;

  bool get hasReply => replyToId != null && replyToId!.isNotEmpty;
  bool get isEdited => !recalled && editedAt != null && editedAt! > 0;
  bool get hasReactions => !recalled && reactions.isNotEmpty;

  bool get isTryingP2p =>
      outgoing &&
      status == MessageStatus.sending &&
      transport == TransportKind.p2p;

  bool get deliveredAfterP2pFailure {
    if (!outgoing ||
        (status != MessageStatus.sent &&
            status != MessageStatus.relayAccepted &&
            status != MessageStatus.delivered &&
            status != MessageStatus.read) ||
        transport == TransportKind.p2p) {
      return false;
    }
    final reason = fallbackReason?.trimLeft() ?? '';
    return reason.startsWith('P2P 直连失败') || reason.startsWith('P2P 会话断开');
  }

  String get deliveryDescription {
    final reason = fallbackReason?.trim() ?? '';
    return reason.isEmpty ? transport.label : '${transport.label}（$reason）';
  }

  String get deliveryStatusLabel {
    if (!outgoing) return '已收到';
    if (conversationId.startsWith('self:')) return '已保存到本机';
    return switch ((status, transport)) {
      (MessageStatus.sending, TransportKind.nostr) => '等待中继确认',
      (MessageStatus.relayAccepted, _) => '中继已接受，未确认好友收到',
      (MessageStatus.delivered, _) => '已送达好友设备',
      (MessageStatus.read, _) => '对方已读',
      (MessageStatus.unconfirmed, _) => '投递待确认',
      (MessageStatus.failed, TransportKind.nostr) => '中继拒收或投递未确认',
      (MessageStatus.failed, _) => '发送失败',
      (MessageStatus.sending, _) => '发送中',
      (MessageStatus.sent, _) => '已发送',
    };
  }

  const EchoMessage({
    required this.id,
    required this.conversationId,
    required this.senderId,
    required this.senderName,
    required this.body,
    this.mentionSource,
    required this.transport,
    required this.encrypted,
    required this.outgoing,
    required this.status,
    required this.createdAt,
    this.attachmentName,
    this.attachmentPath,
    this.attachmentSize = 0,
    this.error,
    this.fallbackReason,
    this.replyToId,
    this.replyToSender,
    this.replyToSnippet,
    this.editedAt,
    this.recalled = false,
    this.reactions = const <String, List<String>>{},
  });

  static Map<String, List<String>> _parseReactions(dynamic raw) {
    if (raw is! Map) return const <String, List<String>>{};
    final out = <String, List<String>>{};
    for (final entry in raw.entries) {
      final k = entry.key.toString();
      if (k.isEmpty || entry.value is! List) continue;
      final users = (entry.value as List<dynamic>)
          .map((e) => e.toString())
          .where((e) => e.isNotEmpty)
          .toList(growable: false);
      if (users.isNotEmpty) out[k] = users;
    }
    return out;
  }

  factory EchoMessage.fromJson(Map<String, dynamic> j) => EchoMessage(
        id: _s(j, 'id'),
        conversationId: _s(j, 'conversation_id'),
        senderId: _s(j, 'sender_id'),
        senderName: _s(j, 'sender_name'),
        body: _s(j, 'conversation_id').startsWith('grp:')
            ? MentionDocument.display(_s(j, 'body')) : _s(j, 'body'),
        mentionSource: _s(j, 'conversation_id').startsWith('grp:') && _s(j, 'body').contains('@{')
            ? _s(j, 'body') : null,
        transport: TransportKind.fromWire(j['transport'] as String?),
        encrypted: _b(j, 'encrypted'),
        outgoing: _b(j, 'outgoing'),
        status: MessageStatus.fromWire(j['status'] as String?),
        createdAt: _i(j, 'created_at'),
        attachmentName: j['attachment_name'] as String?,
        attachmentPath: j['attachment_path'] as String?,
        attachmentSize: _i(j, 'attachment_size'),
        error: j['error'] as String?,
        fallbackReason: j['fallback_reason'] as String?,
        replyToId: j['reply_to_id'] as String?,
        replyToSender: j['reply_to_sender'] as String?,
        replyToSnippet: j['reply_to_snippet'] as String?,
        editedAt: (j['edited_at'] as num?)?.toInt(),
        recalled: _b(j, 'recalled'),
        reactions: _parseReactions(j['reactions']),
      );
}

class EchoEmailConfig {
  final bool enabled;
  final String email;
  final String authCode;
  final String imapHost;
  final int imapPort;
  final String smtpHost;
  final int smtpPort;
  final String chatFolder;
  final int lastUid;

  const EchoEmailConfig({
    this.enabled = false,
    this.email = '',
    this.authCode = '',
    this.imapHost = 'imap.qq.com',
    this.imapPort = 993,
    this.smtpHost = 'smtp.qq.com',
    this.smtpPort = 465,
    this.chatFolder = 'QQectomy',
    this.lastUid = 0,
  });

  factory EchoEmailConfig.fromJson(Map<String, dynamic> j) => EchoEmailConfig(
        enabled: _b(j, 'enabled'),
        email: _s(j, 'email'),
        authCode: _s(j, 'auth_code'),
        imapHost: _s(j, 'imap_host', 'imap.qq.com'),
        imapPort: _i(j, 'imap_port', 993),
        smtpHost: _s(j, 'smtp_host', 'smtp.qq.com'),
        smtpPort: _i(j, 'smtp_port', 465),
        chatFolder: _s(j, 'chat_folder', 'QQectomy'),
        lastUid: _i(j, 'last_uid'),
      );

  Map<String, dynamic> toJson() => <String, dynamic>{
        'enabled': enabled,
        'email': email,
        'auth_code': authCode,
        'imap_host': imapHost,
        'imap_port': imapPort,
        'smtp_host': smtpHost,
        'smtp_port': smtpPort,
        'chat_folder': chatFolder,
        'last_uid': lastUid,
      };
}

class EchoRelayStatus {
  final String url;
  final bool enabled;
  final bool connected;
  final String? lastError;
  final int? rttMs;

  const EchoRelayStatus({
    required this.url,
    required this.enabled,
    required this.connected,
    this.lastError,
    this.rttMs,
  });

  factory EchoRelayStatus.fromJson(Map<String, dynamic> j) => EchoRelayStatus(
        url: _s(j, 'url'),
        enabled: _b(j, 'enabled', true),
        connected: _b(j, 'connected'),
        lastError: j['last_error'] as String?,
        rttMs: (j['rtt_ms'] as num?)?.toInt(),
      );
}

class EchoStorageStats {
  final int dbBytes;
  final int mediaBytes;
  final int mediaQuotaBytes;
  final int messageCount;
  final int conversationCount;

  const EchoStorageStats({
    this.dbBytes = 0,
    this.mediaBytes = 0,
    this.mediaQuotaBytes = 128 * 1024 * 1024,
    this.messageCount = 0,
    this.conversationCount = 0,
  });

  factory EchoStorageStats.fromJson(Map<String, dynamic> j) => EchoStorageStats(
        dbBytes: _i(j, 'db_bytes'),
        mediaBytes: _i(j, 'media_bytes'),
        mediaQuotaBytes: _i(j, 'media_quota_bytes', 128 * 1024 * 1024),
        messageCount: _i(j, 'message_count'),
        conversationCount: _i(j, 'conversation_count'),
      );
}

class EchoStickerItem {
  final String sha256;
  final String mime;
  final String? path;
  final int uses;
  final int lastUsed;

  const EchoStickerItem({
    required this.sha256,
    required this.mime,
    this.path,
    this.uses = 0,
    this.lastUsed = 0,
  });

  factory EchoStickerItem.fromJson(Map<String, dynamic> j) => EchoStickerItem(
        sha256: _s(j, 'sha256'),
        mime: _s(j, 'mime', 'image/png'),
        path: j['path'] as String?,
        uses: _i(j, 'uses'),
        lastUsed: _i(j, 'last_used'),
      );
}

class EchoP2pPeerStatus {
  final String peerPubkey;
  final String sessionId;
  final String remoteAddr;
  final bool connected;
  final int lastSeenAt;
  final String pathKind;
  final int? rttMs;
  final int? lossRatePct;

  const EchoP2pPeerStatus({
    required this.peerPubkey,
    required this.sessionId,
    required this.remoteAddr,
    required this.connected,
    required this.lastSeenAt,
    this.pathKind = '',
    this.rttMs,
    this.lossRatePct,
  });

  String get pathLabel => switch (pathKind) {
        'ipv6' => 'IPv6 直连',
        'lan' => '局域网直连',
        'stun' => 'STUN 直连',
        'punch' || 'birthday' => '对称穿透',
        _ => 'UDP 直连',
      };

  String get qualitySummary {
    final parts = <String>[];
    if (rttMs != null) parts.add('${rttMs}ms');
    if (lossRatePct != null && lossRatePct! > 0) {
      parts.add('丢包 $lossRatePct%');
    }
    return parts.join(' · ');
  }

  factory EchoP2pPeerStatus.fromJson(Map<String, dynamic> j) =>
      EchoP2pPeerStatus(
        peerPubkey: _s(j, 'peer_pubkey'),
        sessionId: _s(j, 'session_id'),
        remoteAddr: _s(j, 'remote_addr'),
        connected: _b(j, 'connected'),
        lastSeenAt: _i(j, 'last_seen_at'),
        pathKind: _s(j, 'path_kind'),
        rttMs: (j['rtt_ms'] as num?)?.toInt(),
        lossRatePct: (j['loss_rate_pct'] as num?)?.toInt(),
      );
}

class EchoP2pStatus {
  final bool enabled;
  final bool blockedByProxy;
  final String? blockReason;
  final List<String> localCandidates;
  final String? publicCandidate;
  final List<String> ipv6Candidates;
  final String natType;
  final bool strictProxyPrivacy;
  final List<EchoP2pPeerStatus> activePeers;

  const EchoP2pStatus({
    this.enabled = true,
    this.blockedByProxy = false,
    this.blockReason,
    this.localCandidates = const <String>[],
    this.publicCandidate,
    this.ipv6Candidates = const <String>[],
    this.natType = '',
    this.strictProxyPrivacy = false,
    this.activePeers = const <EchoP2pPeerStatus>[],
  });

  String get natTypeLabel => switch (natType) {
        'open' => '公网 / 无 NAT',
        'cone' => '锥形 NAT（易穿透）',
        'easy_symmetric' => '可预测对称 NAT',
        'hard_symmetric' => '严格对称 NAT',
        'open_ipv6' || 'ipv6_only' => 'IPv6 直连',
        _ => '探测中',
      };

  EchoP2pPeerStatus? peerStatus(String? pubkeyHex) {
    if (pubkeyHex == null || pubkeyHex.isEmpty) return null;
    for (final p in activePeers) {
      if (p.peerPubkey == pubkeyHex) return p;
    }
    return null;
  }

  bool isPeerConnected(String? pubkeyHex) {
    final p = peerStatus(pubkeyHex);
    return p != null && p.connected;
  }

  factory EchoP2pStatus.fromJson(Map<String, dynamic> j) => EchoP2pStatus(
        enabled: _b(j, 'enabled', true),
        blockedByProxy: _b(j, 'blocked_by_proxy'),
        blockReason: j['block_reason'] as String?,
        localCandidates: _sl(j, 'local_candidates'),
        publicCandidate: j['public_candidate'] as String?,
        ipv6Candidates: _sl(j, 'ipv6_candidates'),
        natType: _s(j, 'nat_type'),
        strictProxyPrivacy: _b(j, 'strict_proxy_privacy'),
        activePeers:
            ((j['active_peers'] as List<dynamic>?) ?? const <dynamic>[])
                .whereType<Map<String, dynamic>>()
                .map(EchoP2pPeerStatus.fromJson)
                .toList(growable: false),
      );
}

class EchoP2pTransferProgress {
  final String transferId;
  final String conversationId;
  final String sha256;
  final String fileName;
  final int totalBytes;
  final int transferredBytes;
  final bool outgoing;
  final String status;
  final String? error;

  const EchoP2pTransferProgress({
    required this.transferId,
    required this.conversationId,
    required this.sha256,
    required this.fileName,
    required this.totalBytes,
    required this.transferredBytes,
    required this.outgoing,
    required this.status,
    this.error,
  });

  double get fraction =>
      totalBytes <= 0 ? 0 : (transferredBytes / totalBytes).clamp(0.0, 1.0);

  factory EchoP2pTransferProgress.fromJson(Map<String, dynamic> j) =>
      EchoP2pTransferProgress(
        transferId: _s(j, 'transfer_id'),
        conversationId: _s(j, 'conversation_id'),
        sha256: _s(j, 'sha256'),
        fileName: _s(j, 'file_name'),
        totalBytes: _i(j, 'total_bytes'),
        transferredBytes: _i(j, 'transferred_bytes'),
        outgoing: _b(j, 'outgoing'),
        status: _s(j, 'status', 'in_progress'),
        error: j['error'] as String?,
      );
}

/// Rust 核心向 Flutter 派发的独立 Bot AI 生成请求事件。
class EchoBotRequest {
  final String botPubkey;
  final String conversationId;
  final String? groupId;
  final String? groupTitle;
  final String senderPubkey;
  final String senderName;
  final String messageId;
  final String prompt;
  final List<String> recipients;
  final int createdAt;

  const EchoBotRequest({
    required this.botPubkey,
    required this.conversationId,
    this.groupId,
    this.groupTitle,
    required this.senderPubkey,
    required this.senderName,
    required this.messageId,
    required this.prompt,
    required this.recipients,
    required this.createdAt,
  });

  factory EchoBotRequest.fromJson(Map<String, dynamic> j) => EchoBotRequest(
        botPubkey: _s(j, 'bot_pubkey'),
        conversationId: _s(j, 'conversation_id'),
        groupId: j['group_id'] as String?,
        groupTitle: j['group_title'] as String?,
        senderPubkey: _s(j, 'sender_pubkey'),
        senderName: _s(j, 'sender_name'),
        messageId: _s(j, 'message_id'),
        prompt: _s(j, 'prompt'),
        recipients: _sl(j, 'recipients'),
        createdAt: _i(j, 'created_at'),
      );
}
