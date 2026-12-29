/// L3 纯 Dart 数据模型（与 Rust `rust/echo_core/src/models.dart` 一一对应）。
library;

bool isStickerFileName(String? name) {
  if (name == null || !name.startsWith('sticker_') || !name.endsWith('.png')) {
    return false;
  }
  if (name.length != 76) return false;
  return RegExp(r'^[0-9a-fA-F]{64}$').hasMatch(name.substring(8, 72));
}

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
  unconfirmed,
  sent,
  failed;

  static MessageStatus fromWire(String? s) => switch (s) {
        'sending' => MessageStatus.sending,
        'relay_accepted' => MessageStatus.relayAccepted,
        'delivered' => MessageStatus.delivered,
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
        pubkeyHex: (j['pubkey_hex'] ?? '') as String,
        npub: (j['npub'] ?? '') as String,
        displayName: (j['display_name'] ?? '我') as String,
        localNote: (j['local_note'] ?? '') as String,
        accountDir: (j['account_dir'] ?? '') as String,
        vaultMode: (j['vault_mode'] ?? '') as String,
        vaultNotice: (j['vault_notice'] ?? '') as String,
        appLockEnabled: (j['app_lock_enabled'] as bool?) ?? false,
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
        pubkeyHex: (j['pubkey_hex'] ?? '') as String,
        npub: (j['npub'] ?? '') as String,
        displayName: (j['display_name'] ?? '我') as String,
        localNote: (j['local_note'] ?? '') as String,
        createdAt: (j['created_at'] as num?)?.toInt() ?? 0,
        lastUsedAt: (j['last_used_at'] as num?)?.toInt() ?? 0,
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
        version: (j['version'] as num?)?.toInt() ?? 1,
        createdAt: (j['created_at'] as num?)?.toInt() ?? 0,
        pubkeyHex: (j['pubkey_hex'] ?? '') as String,
        npub: (j['npub'] ?? '') as String,
        displayName: (j['display_name'] ?? '') as String,
        messageCount: (j['message_count'] as num?)?.toInt() ?? 0,
        conversationCount: (j['conversation_count'] as num?)?.toInt() ?? 0,
        mediaBytes: (j['media_bytes'] as num?)?.toInt() ?? 0,
        includesMedia: (j['includes_media'] as bool?) ?? false,
        conflictExists: (j['conflict_exists'] as bool?) ?? false,
        filePath: (j['file_path'] ?? '') as String,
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
  });

  bool get hasNostr => pubkeyHex != null && pubkeyHex!.isNotEmpty;
  bool get hasEmail => email != null && email!.isNotEmpty;
  bool get isBlocked => trustState == 'blocked';

  String get trustLabel => switch (trustState) {
        'mutual' => '双向联系人',
        'invited' => '已发邀请',
        'request' => '消息请求',
        'blocked' => '已拉黑',
        _ => hasEmail && !emailVerified ? '未验证邮箱' : '本地备注',
      };

  factory EchoContact.fromJson(Map<String, dynamic> j) => EchoContact(
        id: (j['id'] ?? '') as String,
        name: (j['name'] ?? '') as String,
        localAlias: (j['local_alias'] ?? '') as String,
        publicName: (j['public_name'] ?? '') as String,
        pubkeyHex: j['pubkey_hex'] as String?,
        npub: j['npub'] as String?,
        email: j['email'] as String?,
        emailVerified: (j['email_verified'] as bool?) ?? false,
        trustState: (j['trust_state'] ?? 'local') as String,
        favorite: (j['favorite'] as bool?) ?? false,
        muted: (j['muted'] as bool?) ?? false,
        avatarSha256: j['avatar_sha256'] as String?,
        avatarPath: j['avatar_path'] as String?,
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
  });

  bool get isPendingRequest => requestState == 'pending_in';
  bool get isSavedMessages => id.startsWith('self:');

  bool get hasNostr =>
      (peerPubkey != null && peerPubkey!.isNotEmpty) ||
      members.any((m) => !m.contains('@'));

  bool get hasEmail =>
      (peerEmail != null && peerEmail!.isNotEmpty) ||
      members.any((m) => m.contains('@'));

  factory EchoConversation.fromJson(Map<String, dynamic> j) => EchoConversation(
        id: (j['id'] ?? '') as String,
        kind: ConversationKind.fromWire(j['kind'] as String?),
        title: (j['title'] ?? '') as String,
        peerPubkey: j['peer_pubkey'] as String?,
        peerEmail: j['peer_email'] as String?,
        members: ((j['members'] as List<dynamic>?) ?? const <dynamic>[])
            .map((e) => e.toString())
            .toList(growable: false),
        lastMessage: (j['last_message'] ?? '') as String,
        lastTime: (j['last_time'] as num?)?.toInt() ?? 0,
        unreadCount: (j['unread_count'] as num?)?.toInt() ?? 0,
        preferredRoute:
            RoutePreference.fromWire(j['preferred_route'] as String?),
        requestState: (j['request_state'] ?? 'accepted') as String,
        groupOwner: j['group_owner'] as String?,
        groupVersion: (j['group_version'] as num?)?.toInt() ?? 1,
        leftOrRemoved: (j['left_or_removed'] as bool?) ?? false,
        muted: (j['muted'] as bool?) ?? false,
        avatarSha256: j['avatar_sha256'] as String?,
        avatarPath: j['avatar_path'] as String?,
      );

  EchoConversation copyWith({
    String? title,
    String? lastMessage,
    int? lastTime,
    int? unreadCount,
    RoutePreference? preferredRoute,
    String? requestState,
    bool? leftOrRemoved,
    bool? muted,
    String? avatarSha256,
    String? avatarPath,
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
        groupOwner: groupOwner,
        groupVersion: groupVersion,
        leftOrRemoved: leftOrRemoved ?? this.leftOrRemoved,
        muted: muted ?? this.muted,
        avatarSha256: avatarSha256 ?? this.avatarSha256,
        avatarPath: avatarPath ?? this.avatarPath,
      );
}

class EchoMessage {
  final String id;
  final String conversationId;
  final String senderId;
  final String senderName;
  final String body;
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

  bool get isTryingP2p =>
      outgoing &&
      status == MessageStatus.sending &&
      transport == TransportKind.p2p;

  bool get deliveredAfterP2pFailure {
    if (!outgoing ||
        (status != MessageStatus.sent &&
            status != MessageStatus.relayAccepted &&
            status != MessageStatus.delivered) ||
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
  });

  factory EchoMessage.fromJson(Map<String, dynamic> j) => EchoMessage(
        id: (j['id'] ?? '') as String,
        conversationId: (j['conversation_id'] ?? '') as String,
        senderId: (j['sender_id'] ?? '') as String,
        senderName: (j['sender_name'] ?? '') as String,
        body: (j['body'] ?? '') as String,
        transport: TransportKind.fromWire(j['transport'] as String?),
        encrypted: (j['encrypted'] as bool?) ?? false,
        outgoing: (j['outgoing'] as bool?) ?? false,
        status: MessageStatus.fromWire(j['status'] as String?),
        createdAt: (j['created_at'] as num?)?.toInt() ?? 0,
        attachmentName: j['attachment_name'] as String?,
        attachmentPath: j['attachment_path'] as String?,
        attachmentSize: (j['attachment_size'] as num?)?.toInt() ?? 0,
        error: j['error'] as String?,
        fallbackReason: j['fallback_reason'] as String?,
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
        enabled: (j['enabled'] as bool?) ?? false,
        email: (j['email'] ?? '') as String,
        authCode: (j['auth_code'] ?? '') as String,
        imapHost: (j['imap_host'] ?? 'imap.qq.com') as String,
        imapPort: (j['imap_port'] as num?)?.toInt() ?? 993,
        smtpHost: (j['smtp_host'] ?? 'smtp.qq.com') as String,
        smtpPort: (j['smtp_port'] as num?)?.toInt() ?? 465,
        chatFolder: (j['chat_folder'] ?? 'QQectomy') as String,
        lastUid: (j['last_uid'] as num?)?.toInt() ?? 0,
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
        url: (j['url'] ?? '') as String,
        enabled: (j['enabled'] as bool?) ?? true,
        connected: (j['connected'] as bool?) ?? false,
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
        dbBytes: (j['db_bytes'] as num?)?.toInt() ?? 0,
        mediaBytes: (j['media_bytes'] as num?)?.toInt() ?? 0,
        mediaQuotaBytes:
            (j['media_quota_bytes'] as num?)?.toInt() ?? 128 * 1024 * 1024,
        messageCount: (j['message_count'] as num?)?.toInt() ?? 0,
        conversationCount: (j['conversation_count'] as num?)?.toInt() ?? 0,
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
        sha256: (j['sha256'] ?? '') as String,
        mime: (j['mime'] ?? 'image/png') as String,
        path: j['path'] as String?,
        uses: (j['uses'] as num?)?.toInt() ?? 0,
        lastUsed: (j['last_used'] as num?)?.toInt() ?? 0,
      );
}

class EchoP2pPeerStatus {
  final String peerPubkey;
  final String sessionId;
  final String remoteAddr;
  final bool connected;
  final int lastSeenAt;
  final String pathKind;

  const EchoP2pPeerStatus({
    required this.peerPubkey,
    required this.sessionId,
    required this.remoteAddr,
    required this.connected,
    required this.lastSeenAt,
    this.pathKind = '',
  });

  String get pathLabel => switch (pathKind) {
        'ipv6' => 'IPv6 直连',
        'lan' => '局域网直连',
        'stun' => 'STUN 直连',
        'punch' || 'birthday' => '对称穿透',
        _ => 'UDP 直连',
      };

  factory EchoP2pPeerStatus.fromJson(Map<String, dynamic> j) =>
      EchoP2pPeerStatus(
        peerPubkey: (j['peer_pubkey'] ?? '') as String,
        sessionId: (j['session_id'] ?? '') as String,
        remoteAddr: (j['remote_addr'] ?? '') as String,
        connected: (j['connected'] as bool?) ?? false,
        lastSeenAt: (j['last_seen_at'] as num?)?.toInt() ?? 0,
        pathKind: (j['path_kind'] ?? '') as String,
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
        enabled: (j['enabled'] as bool?) ?? true,
        blockedByProxy: (j['blocked_by_proxy'] as bool?) ?? false,
        blockReason: j['block_reason'] as String?,
        localCandidates:
            ((j['local_candidates'] as List<dynamic>?) ?? const <dynamic>[])
                .map((e) => e.toString())
                .toList(growable: false),
        publicCandidate: j['public_candidate'] as String?,
        ipv6Candidates:
            ((j['ipv6_candidates'] as List<dynamic>?) ?? const <dynamic>[])
                .map((e) => e.toString())
                .toList(growable: false),
        natType: (j['nat_type'] ?? '') as String,
        strictProxyPrivacy: (j['strict_proxy_privacy'] as bool?) ?? false,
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
        transferId: (j['transfer_id'] ?? '') as String,
        conversationId: (j['conversation_id'] ?? '') as String,
        sha256: (j['sha256'] ?? '') as String,
        fileName: (j['file_name'] ?? '') as String,
        totalBytes: (j['total_bytes'] as num?)?.toInt() ?? 0,
        transferredBytes: (j['transferred_bytes'] as num?)?.toInt() ?? 0,
        outgoing: (j['outgoing'] as bool?) ?? false,
        status: (j['status'] ?? 'in_progress') as String,
        error: j['error'] as String?,
      );
}
