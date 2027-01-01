import '../../api/echo_models.dart';

const aiPromptLimit = 2000;
const aiReplyLimit = 1600;

class AiFailure implements Exception {
  final String message;
  const AiFailure(this.message);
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

  String? question(EchoMessage msg, String account, int now) {
    if (!enabled ||
        !chats.contains(msg.conversationId) ||
        msg.outgoing ||
        !msg.encrypted ||
        msg.senderId == account ||
        msg.attachmentName != null ||
        msg.transport == TransportKind.email ||
        msg.createdAt < now - 120 ||
        msg.createdAt > now + 30) {
      return null;
    }
    final text = msg.body.trim();
    final prefix = '@$name';
    if (!text.startsWith(prefix) ||
        text.length <= prefix.length ||
        text[prefix.length].trim().isNotEmpty) {
      return null;
    }
    final query = text.substring(prefix.length).trim();
    if (query.isEmpty ||
        query.length > aiPromptLimit ||
        RegExp(
          r'nsec1[a-z0-9]{40,}|sk-[A-Za-z0-9_-]{16,}|-----BEGIN .*PRIVATE KEY',
          caseSensitive: false,
        ).hasMatch(query)) {
      return null;
    }
    return query;
  }

  void validate() {
    if (!RegExp(r'^[a-zA-Z0-9_\u4e00-\u9fff-]{1,20}$').hasMatch(name)) {
      throw const AiFailure('名字用 1–20 个汉字、字母、数字、下划线或短横线');
    }
    if (role.length > 1500 || base.length > 512 || proxy.length > 255) {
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
    : name = data['name'] as String,
      role = data['role'] as String,
      enabled = data['enabled'] as bool,
      chats = (data['chats'] as List).cast<String>().toSet(),
      base = data['base'] as String,
      model = data['model'] as String,
      key = data['key'] as String,
      proxy = data['proxy'] as String,
      seconds = data['seconds'] as int;
}
