/// L3 纯 Dart 数据模型（与 Rust `rust/echo_core/src/models.dart` 一一对应）。
library;

enum TransportKind {
  nostr,
  email;

  static TransportKind fromWire(String? s) =>
      s == 'email' ? TransportKind.email : TransportKind.nostr;

  String get wire => this == TransportKind.email ? 'email' : 'nostr';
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
    RoutePreference.auto => '自动（Nostr主力/邮箱兜底）',
    RoutePreference.forceNostr => '仅 Nostr',
    RoutePreference.forceEmail => '强制邮箱兜底',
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
  sent,
  failed;

  static MessageStatus fromWire(String? s) => switch (s) {
    'sending' => MessageStatus.sending,
    'failed' => MessageStatus.failed,
    _ => MessageStatus.sent,
  };
}

class EchoIdentity {
  final String pubkeyHex;
  final String npub;
  final String nsec;
  final String displayName;

  const EchoIdentity({
    required this.pubkeyHex,
    required this.npub,
    required this.nsec,
    required this.displayName,
  });

  factory EchoIdentity.fromJson(Map<String, dynamic> j) => EchoIdentity(
    pubkeyHex: (j['pubkey_hex'] ?? '') as String,
    npub: (j['npub'] ?? '') as String,
    nsec: (j['nsec'] ?? '') as String,
    displayName: (j['display_name'] ?? '我') as String,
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
  });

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
    preferredRoute: RoutePreference.fromWire(j['preferred_route'] as String?),
  );

  EchoConversation copyWith({
    String? title,
    String? lastMessage,
    int? lastTime,
    int? unreadCount,
    RoutePreference? preferredRoute,
  }) => EchoConversation(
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

  const EchoRelayStatus({
    required this.url,
    required this.enabled,
    required this.connected,
    this.lastError,
  });

  factory EchoRelayStatus.fromJson(Map<String, dynamic> j) => EchoRelayStatus(
    url: (j['url'] ?? '') as String,
    enabled: (j['enabled'] as bool?) ?? true,
    connected: (j['connected'] as bool?) ?? false,
    lastError: j['last_error'] as String?,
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
