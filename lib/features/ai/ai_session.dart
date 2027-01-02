import 'dart:async';
import 'dart:collection';
import 'dart:io';

import 'package:flutter/foundation.dart';

import '../../api/echo_models.dart';
import 'ai_client.dart';
import 'ai_context.dart';
import 'ai_models.dart';

abstract interface class BotManagerGateway {
  String get account;
  bool get active;
  bool get requiresProxy;
  Stream<EchoBotRequest> get requests;
  Future<List<HostedBot>> listBots();
  Future<HostedBot> createBot({
    required String name,
    String bio = '',
    String role = '',
    Map<String, dynamic> modelConfig = const <String, dynamic>{},
  });
  Future<HostedBot> saveBot(HostedBot bot);
  Future<void> deleteBot(String botPubkey);
  Future<HostedBot> setBotAvatar(
    String botPubkey,
    String dataB64, {
    String? filePath,
  });
  Future<HostedBot> clearBotAvatar(String botPubkey);
  Future<String> exportBotNsec(
    String botPubkey, {
    required bool confirm,
    String? pin,
  });
  Future<void> resetBots();
  Future<void> clearContext(String botPubkey);
  Future<BotInvocation> begin(EchoBotRequest req);
  Future<bool> reply(EchoBotRequest req, String requestId, String body);
}

class BotManager extends ChangeNotifier {
  final BotManagerGateway _gateway;
  String get account => _gateway.account;
  final AiRequest Function() createRequest;
  late final StreamSubscription<EchoBotRequest> _subscription;
  late final Future<void> loaded;

  List<HostedBot> bots = const <HostedBot>[];
  bool ready = false;
  bool saving = false;
  String? _changingBot;
  bool _resetting = false;
  bool _disposed = false;
  String? error;

  final Map<String, int> _epochs = <String, int>{};
  final Map<String, AiRequest> _activeRequests = <String, AiRequest>{};
  final Map<String, Queue<EchoBotRequest>> _queues =
      <String, Queue<EchoBotRequest>>{};
  final Set<String> _runningBots = <String>{};
  final Map<String, String?> _activities = <String, String?>{};
  final Map<String, String?> _botErrors = <String, String?>{};
  final Set<String> _seen = <String>{};

  BotManager(this._gateway, {this.createRequest = HttpAiRequest.new}) {
    loaded = _load();
    _subscription = _gateway.requests.listen(_onRequest);
  }

  bool get _active => !_disposed && _gateway.active;
  bool get anyRunning => _runningBots.isNotEmpty;
  bool isRunning(String botPubkey) => _runningBots.contains(botPubkey);
  String? activityOf(String botPubkey) => _activities[botPubkey];
  String? errorOf(String botPubkey) => _botErrors[botPubkey];

  HostedBot? botByPubkey(String pubkey) {
    for (final b in bots) {
      if (b.pubkeyHex == pubkey) return b;
    }
    return null;
  }

  Future<void> _load() async {
    try {
      final list = await _gateway.listBots();
      // 管理器在解锁或切换账号后重建，不继承上一会话的记忆。
      for (final bot in list.where((b) => b.contextEnabled)) {
        if (!_active) return;
        await _gateway.clearContext(bot.pubkeyHex);
      }
      if (!_active) return;
      bots = List<HostedBot>.unmodifiable(list);
      ready = true;
      error = null;
    } on Object {
      error = '无法打开本账号的独立 Bot 加密保险箱，已暂停全部 Bot';
    }
    if (_active) notifyListeners();
  }

  void _checkRoute(AiConfig next) {
    if (!next.local && next.proxy.isEmpty && _gateway.requiresProxy) {
      throw const AiFailure('当前使用隐私代理，请为 Bot 单独配置 HTTP 代理');
    }
  }

  Future<HostedBot> createBot({
    required String name,
    String bio = '',
    String role = '',
    Map<String, dynamic> modelConfig = const <String, dynamic>{},
  }) async {
    if (!_active || saving || !ready) throw const AiFailure('账号不可用');
    final trimmedName = name.trim();
    if (!RegExp(r'^[a-zA-Z0-9_\u4e00-\u9fff-]{1,32}$').hasMatch(trimmedName)) {
      throw const AiFailure('名字用 1–32 个汉字、字母、数字、下划线或短横线');
    }
    saving = true;
    notifyListeners();
    try {
      final created = await _gateway.createBot(
        name: trimmedName,
        bio: bio.trim(),
        role: role.trim(),
        modelConfig: modelConfig,
      );
      if (_active) {
        bots = List<HostedBot>.unmodifiable(<HostedBot>[...bots, created]);
        error = null;
      }
      return created;
    } on AiFailure {
      rethrow;
    } on Object catch (e) {
      throw AiFailure('$e');
    } finally {
      saving = false;
      if (_active) notifyListeners();
    }
  }

  Future<HostedBot> saveBot(HostedBot next) async {
    next.validate(requireModel: next.enabled);
    if (next.enabled) {
      _checkRoute(next.toAiConfig());
    }
    if (!_active || saving || !ready) throw const AiFailure('账号不可用');
    saving = true;
    _changingBot = next.pubkeyHex;
    _stopGeneration(next.pubkeyHex, clearQueue: false);
    notifyListeners();
    try {
      final saved = await _gateway.saveBot(next);
      if (_active) {
        bots = List<HostedBot>.unmodifiable(<HostedBot>[
          for (final b in bots)
            if (b.pubkeyHex == saved.pubkeyHex) saved else b,
        ]);
        _botErrors.remove(saved.pubkeyHex);
        _activities.remove(saved.pubkeyHex);
      }
      return saved;
    } on AiFailure {
      rethrow;
    } on Object catch (e) {
      throw AiFailure('保存失败：$e');
    } finally {
      _resumeBot(next.pubkeyHex);
    }
  }

  Future<void> deleteBot(String botPubkey) async {
    if (!_active || saving || !ready) throw const AiFailure('账号不可用');
    saving = true;
    _changingBot = botPubkey;
    stopBot(botPubkey);
    notifyListeners();
    try {
      await _gateway.deleteBot(botPubkey);
      if (_active) {
        bots = List<HostedBot>.unmodifiable(
          bots.where((b) => b.pubkeyHex != botPubkey),
        );
        _botErrors.remove(botPubkey);
        _activities.remove(botPubkey);
        _queues.remove(botPubkey);
      }
    } on AiFailure {
      rethrow;
    } on Object catch (e) {
      throw AiFailure('删除失败：$e');
    } finally {
      _resumeBot(botPubkey);
    }
  }

  void _resumeBot(String pk) {
    saving = false;
    _changingBot = null;
    if (!_active) return;
    if (botByPubkey(pk)?.enabled == true) {
      unawaited(_drainBot(pk));
    } else {
      _queues.remove(pk);
    }
    notifyListeners();
  }

  Future<HostedBot> setBotAvatar(
    String botPubkey,
    String dataB64, {
    String? filePath,
  }) async {
    if (!_active || saving || !ready) throw const AiFailure('账号不可用');
    saving = true;
    notifyListeners();
    try {
      final updated = await _gateway.setBotAvatar(
        botPubkey,
        dataB64,
        filePath: filePath,
      );
      if (_active) {
        bots = List<HostedBot>.unmodifiable(<HostedBot>[
          for (final b in bots)
            if (b.pubkeyHex == updated.pubkeyHex) updated else b,
        ]);
      }
      return updated;
    } on AiFailure {
      rethrow;
    } on Object catch (e) {
      throw AiFailure('更新 Bot 头像失败：$e');
    } finally {
      saving = false;
      if (_active) notifyListeners();
    }
  }

  Future<HostedBot> clearBotAvatar(String botPubkey) async {
    if (!_active || saving || !ready) throw const AiFailure('账号不可用');
    saving = true;
    notifyListeners();
    try {
      final updated = await _gateway.clearBotAvatar(botPubkey);
      if (_active) {
        bots = List<HostedBot>.unmodifiable(<HostedBot>[
          for (final b in bots)
            if (b.pubkeyHex == updated.pubkeyHex) updated else b,
        ]);
      }
      return updated;
    } on AiFailure {
      rethrow;
    } on Object catch (e) {
      throw AiFailure('清除 Bot 头像失败：$e');
    } finally {
      saving = false;
      if (_active) notifyListeners();
    }
  }

  Future<String> exportBotNsec(
    String botPubkey, {
    required bool confirm,
    String? pin,
  }) async {
    if (!_active || !ready) throw const AiFailure('账号不可用');
    try {
      return await _gateway.exportBotNsec(
        botPubkey,
        confirm: confirm,
        pin: pin,
      );
    } on AiFailure {
      rethrow;
    } on Object catch (e) {
      throw AiFailure('$e');
    }
  }

  Future<void> resetBots() async {
    if (!_active || saving || (!ready && error == null)) {
      throw const AiFailure('账号不可用');
    }
    saving = true;
    _resetting = true;
    stopAll();
    notifyListeners();
    try {
      await _gateway.resetBots();
      if (_active) {
        bots = const <HostedBot>[];
        ready = true;
        error = null;
        _botErrors.clear();
        _activities.clear();
      }
    } on Object {
      throw const AiFailure('重置独立 Bot 保险箱失败');
    } finally {
      _resetting = false;
      saving = false;
      if (_active) notifyListeners();
    }
  }

  Future<void> clearContext(String botPubkey) async {
    if (!_active || saving || !ready) throw const AiFailure('账号不可用');
    saving = true;
    _changingBot = botPubkey;
    stopBot(botPubkey);
    try {
      await _gateway.clearContext(botPubkey);
    } on Object {
      throw const AiFailure('清空对话记忆失败');
    } finally {
      _resumeBot(botPubkey);
    }
  }

  void stopBot(String botPubkey) =>
      _stopGeneration(botPubkey, clearQueue: true);

  void _stopGeneration(String botPubkey, {required bool clearQueue}) {
    _epochs[botPubkey] = (_epochs[botPubkey] ?? 0) + 1;
    _activeRequests.remove(botPubkey)?.close();
    if (clearQueue) _queues[botPubkey]?.clear();
    _runningBots.remove(botPubkey);
    _activities.remove(botPubkey);
    if (!_disposed) notifyListeners();
  }

  void stopAll() {
    for (final pk in <String>{
      ..._epochs.keys,
      ..._activeRequests.keys,
      ..._runningBots,
    }) {
      _epochs[pk] = (_epochs[pk] ?? 0) + 1;
      _activeRequests.remove(pk)?.close();
      _queues[pk]?.clear();
    }
    _runningBots.clear();
    _activities.clear();
    if (!_disposed) notifyListeners();
  }

  Future<void> _onRequest(EchoBotRequest req) async {
    if (!ready) await loaded;
    if (!_active || _resetting || !ready) return;
    final bot = botByPubkey(req.botPubkey);
    if (_changingBot != req.botPubkey && (bot == null || !bot.enabled)) return;
    final dedupKey = '${req.botPubkey}:${req.messageId}';
    if (!_seen.add(dedupKey)) return;
    if (_seen.length > 512) _seen.remove(_seen.first);

    final sanitized = HostedBot.sanitizePrompt(req.prompt);
    if (sanitized == null) {
      _botErrors[req.botPubkey] = '消息过长或疑似含私钥/密钥，已阻止发往模型';
      notifyListeners();
      return;
    }

    final q = _queues.putIfAbsent(req.botPubkey, Queue<EchoBotRequest>.new);
    if (q.length >= 4) {
      _botErrors[req.botPubkey] = '等待队列已满，最新请求未处理';
      notifyListeners();
      return;
    }
    q.add(req);
    await _drainBot(req.botPubkey);
  }

  Future<void> _drainBot(String botPubkey) async {
    if (_changingBot == botPubkey ||
        _runningBots.contains(botPubkey) ||
        !_active) {
      return;
    }
    final q = _queues[botPubkey];
    if (q == null || q.isEmpty) return;

    final epoch = _epochs[botPubkey] ?? 0;
    _runningBots.add(botPubkey);
    while (_active && epoch == (_epochs[botPubkey] ?? 0) && q.isNotEmpty) {
      final req = q.removeFirst();
      final bot = botByPubkey(botPubkey);
      if (bot == null || !bot.enabled) break;
      final prompt = HostedBot.sanitizePrompt(req.prompt);
      if (prompt == null) continue;

      _botErrors.remove(botPubkey);
      _activities[botPubkey] = '正在为 ${req.senderName} 生成回复…';
      notifyListeners();

      try {
        final cfg = bot.toAiConfig();
        _checkRoute(cfg);
        final invocation = await _gateway.begin(req);
        if (!_active || epoch != (_epochs[botPubkey] ?? 0)) return;
        bots = List<HostedBot>.unmodifiable([
          for (final b in bots)
            if (b.pubkeyHex == botPubkey)
              b.copyWith(usedToday: b.usedToday + 1)
            else
              b,
        ]);
        final answer = await _generate(
          botPubkey,
          cfg,
          prompt,
          context: bot.contextEnabled ? invocation.context : const AiContext(),
        );
        if (!_active || epoch != (_epochs[botPubkey] ?? 0)) return;
        _activities[botPubkey] = '正在确认回复…';
        notifyListeners();
        final remote = await _gateway.reply(req, invocation.id, answer);
        if (_active && epoch == (_epochs[botPubkey] ?? 0)) {
          _activities[botPubkey] = remote ? '中继已接收回复' : '已在本机回复';
        }
      } on Object catch (e) {
        if (epoch == (_epochs[botPubkey] ?? 0)) {
          _botErrors[botPubkey] = e is AiFailure ? e.message : '回复发送失败：$e';
          _activities.remove(botPubkey);
        }
      }
    }
    if (_active && epoch == (_epochs[botPubkey] ?? 0)) {
      _runningBots.remove(botPubkey);
      notifyListeners();
    }
  }

  Future<String> test(HostedBot draft) async {
    if (!_active || saving || isRunning(draft.pubkeyHex)) {
      throw const AiFailure('该 Bot 正忙');
    }
    final cfg = draft.toAiConfig();
    cfg.validate();
    final pk = draft.pubkeyHex;
    final epoch = _epochs[pk] ?? 0;
    _runningBots.add(pk);
    notifyListeners();
    try {
      final result = await _generate(pk, cfg, '你好，请简短回应。');
      if (!_active || epoch != (_epochs[pk] ?? 0)) {
        throw const AiFailure('已停止');
      }
      return result;
    } finally {
      if (_active && epoch == (_epochs[pk] ?? 0)) {
        _runningBots.remove(pk);
        notifyListeners();
        unawaited(_drainBot(pk));
      }
    }
  }

  Future<String> _generate(
    String botPubkey,
    AiConfig cfg,
    String prompt, {
    AiContext context = const AiContext(),
  }) async {
    _checkRoute(cfg);
    final request = createRequest();
    _activeRequests[botPubkey] = request;
    Future<String> collect() async {
      final out = StringBuffer();
      await for (final part in request.stream(cfg, prompt, context: context)) {
        if (out.length <= aiReplyLimit * 2) out.write(part);
      }
      final result = out.toString().trim();
      if (result.isEmpty) throw const AiFailure('模型没有返回文字');
      if (result.runes.length > aiReplyLimit) {
        return '${String.fromCharCodes(result.runes.take(aiReplyLimit))}…';
      }
      return result;
    }

    try {
      return await collect().timeout(Duration(seconds: cfg.seconds));
    } on AiFailure {
      rethrow;
    } on TimeoutException {
      throw const AiFailure('模型请求超时');
    } on IOException {
      throw const AiFailure('无法连接模型，请检查网络、证书和代理');
    } on Object {
      throw const AiFailure('模型响应格式不匹配，请核对接口类型');
    } finally {
      request.close();
      if (identical(_activeRequests[botPubkey], request)) {
        _activeRequests.remove(botPubkey);
      }
    }
  }

  @override
  void dispose() {
    _disposed = true;
    stopAll();
    _subscription.cancel();
    super.dispose();
  }
}
