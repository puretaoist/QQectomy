import '../../api/echo_models.dart';

const aiPromptLimit = 2000;
const aiReplyLimit = 1600;

class AiFailure implements Exception {
  final String message;
  const AiFailure(this.message);
}

enum BotAccessMode {
  ownerOnly('owner_only', '仅自己', '好友和群成员 @ 也不会收到回复。需要对外开放时，请切换触发权限。'),
  allowlist('allowlist', '指定会话白名单', '创建者与勾选的会话可触发'),
  contacts('contacts', '双向好友与同群', '创建者、双向好友及 Bot 所在群成员可触发'),
  publicAccess('public', '所有人（受额度限制）', '任何添加该 Bot npub 的用户均可对话');

  const BotAccessMode(this.wire, this.label, this.description);
  final String wire;
  final String label;
  final String description;

  static BotAccessMode fromWire(String? raw) => values.firstWhere(
    (m) => m.wire == raw,
    orElse: () => BotAccessMode.ownerOnly,
  );
}

class AiConfig {
  final String name;
  final String role;
  final bool enabled;
  final Set<String> chats;
  final String base;
  final String model;
  final String key;
  final String proxy;
  final int seconds;

  const AiConfig({
    this.name = '',
    this.role = '',
    this.enabled = false,
    this.chats = const {},
    this.base = 'https://api.openai.com/v1',
    this.model = '',
    this.key = '',
    this.proxy = '',
    this.seconds = 90,
  });

  Uri get endpoint {
    final url = Uri.tryParse(base);
    if (url == null ||
        url.host.isEmpty ||
        url.userInfo.isNotEmpty ||
        url.hasQuery ||
        url.hasFragment ||
        base.contains(RegExp(r'[\s\\]')) ||
        (url.scheme != 'https' && !(url.scheme == 'http' && _local(url)))) {
      throw const AiFailure('请填写 HTTPS 接口根地址，仅本机允许 HTTP');
    }
    final path = url.path.replaceFirst(RegExp(r'/+$'), '');
    return url.replace(
      path: path.endsWith('/chat/completions') || path.endsWith('/responses')
          ? path
          : '$path/chat/completions',
    );
  }

  static bool _local(Uri uri) =>
      const ['127.0.0.1', '::1', 'localhost'].contains(uri.host);
  bool get local => _local(endpoint);
  bool get usesResponses => endpoint.path.endsWith('/responses');
  String get label => '@$name · ${local ? "本机模型" : endpoint.host} · $model';

  void validate() {
    if (!RegExp(r'^[a-zA-Z0-9_\u4e00-\u9fff-]{1,32}$').hasMatch(name)) {
      throw const AiFailure('名字用 1–32 个汉字、字母、数字、下划线或短横线');
    }
    if (role.length > 2000 || base.length > 512 || proxy.length > 255) {
      throw const AiFailure('角色设定或地址过长');
    }
    if (!local && key.isEmpty) throw const AiFailure('远程模型需要 API Key');
    if (model.isEmpty ||
        model.length > 100 ||
        model.contains(RegExp(r'[\x00-\x1f】]'))) {
      throw const AiFailure('请填写有效的模型名');
    }
    if (key.contains(RegExp(r'[^\x21-\x7e]')) || key.length > 4096) {
      throw const AiFailure('API Key 格式错误');
    }
    if (seconds < 10 || seconds > 300) {
      throw const AiFailure('超时范围为 10 到 300 秒');
    }
    if (proxy.isNotEmpty) {
      final m = RegExp(r'^[a-zA-Z0-9.-]+:(\d{1,5})$').firstMatch(proxy);
      if (m == null ||
          int.parse(m[1]!) < 1 ||
          int.parse(m[1]!) > 65535 ||
          local) {
        throw const AiFailure('仅远程可用 HTTP 代理，格式为 主机:端口');
      }
    }
  }

  Map<String, dynamic> toJson() => {
    'name': name,
    'role': role,
    'enabled': enabled,
    'chats': chats.toList(),
    'base': base,
    'model': model,
    'key': key,
    'proxy': proxy,
    'seconds': seconds,
  };

  AiConfig.fromJson(Map<String, dynamic> data)
    : name = (data['name'] ?? '') as String,
      role = (data['role'] ?? '') as String,
      enabled = (data['enabled'] ?? false) as bool,
      chats = ((data['chats'] as List?) ?? const []).cast<String>().toSet(),
      base = (data['base'] ?? 'https://api.openai.com/v1') as String,
      model = (data['model'] ?? '') as String,
      key = (data['key'] ?? '') as String,
      proxy = (data['proxy'] ?? '') as String,
      seconds = (data['seconds'] as num?)?.toInt() ?? 90;
}

/// Telegram 式独立 Bot 账号（拥有独立 npub/nsec，私钥仅存于本机 Rust 加密保险箱）。
class HostedBot {
  final String pubkeyHex;
  final String npub;
  final String name;
  final String bio;
  final String role;
  final bool enabled;
  final bool contextEnabled;
  final BotAccessMode accessMode;
  final Set<String> allowedChats;
  final int dailyLimit;
  final int perMinuteLimit;
  final int usedToday;
  final String? avatarSha256;
  final String? avatarPath;
  final String base;
  final String model;
  final String key;
  final String proxy;
  final int seconds;
  final int createdAt;

  const HostedBot({
    required this.pubkeyHex,
    required this.npub,
    required this.name,
    this.bio = '',
    this.role = '',
    this.enabled = false,
    this.contextEnabled = false,
    this.accessMode = BotAccessMode.ownerOnly,
    this.allowedChats = const {},
    this.dailyLimit = 200,
    this.perMinuteLimit = 12,
    this.usedToday = 0,
    this.avatarSha256,
    this.avatarPath,
    this.base = 'https://api.openai.com/v1',
    this.model = '',
    this.key = '',
    this.proxy = '',
    this.seconds = 90,
    this.createdAt = 0,
  });

  String get dmConversationId => 'dm:$pubkeyHex';

  AiConfig toAiConfig() => AiConfig(
    name: name,
    role: role,
    enabled: enabled,
    chats: allowedChats,
    base: base,
    model: model,
    key: key,
    proxy: proxy,
    seconds: seconds,
  );

  bool get local {
    try {
      return toAiConfig().local;
    } on AiFailure {
      return false;
    }
  }

  static final RegExp _secretPattern = RegExp(
    r'nsec1[a-z0-9]{40,}|sk-[A-Za-z0-9_-]{16,}|-----BEGIN .*PRIVATE KEY',
    caseSensitive: false,
  );

  /// 过滤含私钥/API Key 特征或超长的内容，防止误把敏感凭据发给外部大模型。
  static String? sanitizePrompt(String raw) {
    final query = raw.trim();
    if (query.isEmpty ||
        query.length > aiPromptLimit ||
        _secretPattern.hasMatch(query)) {
      return null;
    }
    return query;
  }

  void validate({bool requireModel = true}) {
    if (!RegExp(r'^[a-zA-Z0-9_\u4e00-\u9fff-]{1,32}$').hasMatch(name)) {
      throw const AiFailure('名字用 1–32 个汉字、字母、数字、下划线或短横线');
    }
    if (bio.length > 160) {
      throw const AiFailure('Bot 简介不能超过 160 个字符');
    }
    if (role.length > 2000) {
      throw const AiFailure('角色设定不能超过 2000 个字符');
    }
    if (dailyLimit < 0 || dailyLimit > 5000) {
      throw const AiFailure('每日额度范围为 0 到 5000（0 表示不限）');
    }
    if (perMinuteLimit < 0 || perMinuteLimit > 60) {
      throw const AiFailure('每分钟限流范围为 0 到 60（0 表示不限）');
    }
    if (requireModel || enabled) {
      toAiConfig().validate();
    }
  }

  HostedBot copyWith({
    String? name,
    String? bio,
    String? role,
    bool? enabled,
    bool? contextEnabled,
    BotAccessMode? accessMode,
    Set<String>? allowedChats,
    int? dailyLimit,
    int? perMinuteLimit,
    int? usedToday,
    String? avatarSha256,
    String? avatarPath,
    bool clearAvatar = false,
    String? base,
    String? model,
    String? key,
    String? proxy,
    int? seconds,
  }) => HostedBot(
    pubkeyHex: pubkeyHex,
    npub: npub,
    name: name ?? this.name,
    bio: bio ?? this.bio,
    role: role ?? this.role,
    enabled: enabled ?? this.enabled,
    contextEnabled: contextEnabled ?? this.contextEnabled,
    accessMode: accessMode ?? this.accessMode,
    allowedChats: allowedChats ?? this.allowedChats,
    dailyLimit: dailyLimit ?? this.dailyLimit,
    perMinuteLimit: perMinuteLimit ?? this.perMinuteLimit,
    usedToday: usedToday ?? this.usedToday,
    avatarSha256: clearAvatar ? null : (avatarSha256 ?? this.avatarSha256),
    avatarPath: clearAvatar ? null : (avatarPath ?? this.avatarPath),
    base: base ?? this.base,
    model: model ?? this.model,
    key: key ?? this.key,
    proxy: proxy ?? this.proxy,
    seconds: seconds ?? this.seconds,
    createdAt: createdAt,
  );

  Map<String, dynamic> toSavePayload() => <String, dynamic>{
    'name': name,
    'bio': bio,
    'role': role,
    'enabled': enabled,
    'access_mode': accessMode.wire,
    'allowed_chats': allowedChats.toList(growable: false),
    'daily_limit': dailyLimit,
    'per_minute_limit': perMinuteLimit,
    'model_config': <String, dynamic>{
      'context_enabled': contextEnabled,
      'base': base,
      'model': model,
      'key': key,
      'proxy': proxy,
      'seconds': seconds,
    },
  };

  factory HostedBot.fromJson(Map<String, dynamic> j) {
    final mc =
        (j['model_config'] as Map<String, dynamic>?) ??
        const <String, dynamic>{};
    return HostedBot(
      pubkeyHex: (j['pubkey_hex'] ?? '') as String,
      npub: (j['npub'] ?? '') as String,
      name: (j['name'] ?? '') as String,
      bio: (j['bio'] ?? '') as String,
      role: (j['role'] ?? '') as String,
      enabled: (j['enabled'] as bool?) ?? false,
      contextEnabled: mc['context_enabled'] == true,
      accessMode: BotAccessMode.fromWire(j['access_mode'] as String?),
      allowedChats: ((j['allowed_chats'] as List?) ?? const [])
          .map((e) => e.toString())
          .toSet(),
      dailyLimit: (j['daily_limit'] as num?)?.toInt() ?? 200,
      perMinuteLimit: (j['per_minute_limit'] as num?)?.toInt() ?? 12,
      usedToday: (j['used_today'] as num?)?.toInt() ?? 0,
      avatarSha256: j['avatar_sha256'] as String?,
      avatarPath: j['avatar_path'] as String?,
      base: (mc['base'] as String?)?.isNotEmpty == true
          ? mc['base'] as String
          : 'https://api.openai.com/v1',
      model: (mc['model'] ?? '') as String,
      key: (mc['key'] ?? '') as String,
      proxy: (mc['proxy'] ?? '') as String,
      seconds: (mc['seconds'] as num?)?.toInt() ?? 90,
      createdAt: (j['created_at'] as num?)?.toInt() ?? 0,
    );
  }
}

/// 兼容测试与调用方的请求事件别名导出。
typedef BotTriggerEvent = EchoBotRequest;
