import 'dart:async';
import 'dart:collection';
import 'dart:io';

import 'package:flutter/foundation.dart';

import '../../api/echo_models.dart';
import 'ai_client.dart';
import 'ai_models.dart';

abstract interface class BotGateway {
  String get account;
  bool get active;
  bool get requiresProxy;
  Stream<EchoMessage> get incoming;
  Future<AiConfig?> load();
  Future<void> save(AiConfig? config);
  Future<bool> authorize(EchoMessage source);
  Future<void> reply(EchoMessage source, String body);
}

class BotSession extends ChangeNotifier {
  final BotGateway _gateway;
  String get account => _gateway.account;
  final AiRequest Function() createRequest;
  late final StreamSubscription<EchoMessage> _subscription;
  late final Future<void> loaded;
  AiConfig config = const AiConfig();
  bool ready = false;
  bool saving = false;
  bool _disposed = false;
  String? error;
  String? activity;
  int _epoch = 0;
  AiRequest? _request;
  bool _running = false;
  bool get running => _running;
  final _queue = Queue<EchoMessage>();
  final _seen = <String>{};
  final _recent = <({String peer, int time})>[];

  BotSession(this._gateway, {this.createRequest = HttpAiRequest.new}) {
    loaded = _load();
    _subscription = _gateway.incoming.listen(_onMessage);
  }

  bool get _active => !_disposed && _gateway.active;
  int get _now => DateTime.now().millisecondsSinceEpoch ~/ 1000;

  Future<void> _load() async {
    try {
      final saved = await _gateway.load();
      if (!_active) return;
      if (saved != null) {
        saved.validate();
        config = saved;
      }
      ready = true;
    } on Object {
      error = '无法打开本账号的 Bot 配置，已停止自动回复';
    }
    if (_active) notifyListeners();
  }

  void _checkRoute(AiConfig next) {
    if (!next.local && next.proxy.isEmpty && _gateway.requiresProxy) {
      throw const AiFailure('当前使用隐私代理，请为 Bot 单独配置 HTTP 代理');
    }
  }

  Future<void> save(AiConfig next) async {
    next.validate();
    if (next.enabled) {
      _checkRoute(next);
      if (next.chats.isEmpty) throw const AiFailure('请至少选择一个允许调用的会话');
    }
    await _persist(next);
  }

  Future<void> clear() => _persist(null);

  Future<void> _persist(AiConfig? next) async {
    if (!_active || saving || (!ready && (next != null || error == null))) {
      throw const AiFailure('账号不可用');
    }
    saving = true;
    stop();
    try {
      await _gateway.save(next);
      if (_active) {
        config = next ?? const AiConfig();
        ready = true;
        error = null;
        activity = null;
      }
    } on Object {
      throw const AiFailure('配置保存失败，原设置未变');
    } finally {
      saving = false;
      if (_active) notifyListeners();
    }
  }

  void stop() {
    ++_epoch;
    _request?.close();
    _request = null;
    _queue.clear();
    _running = false;
    activity = null;
    if (!_disposed) notifyListeners();
  }

  Future<void> _onMessage(EchoMessage msg) async {
    if (!ready) await loaded;
    if (!_active ||
        saving ||
        !ready ||
        _queue.length >= 3 ||
        config.question(msg, account, _now) == null ||
        !_seen.add(msg.id)) {
      return;
    }
    if (_seen.length > 256) _seen.remove(_seen.first);
    _recent.removeWhere((entry) => _now - entry.time >= 60);
    if (_recent.length >= 6 ||
        _recent.any(
          (entry) => entry.peer == msg.senderId && _now - entry.time < 10,
        )) {
      error = '触发频率过高，已忽略本次请求';
      notifyListeners();
      return;
    }
    _recent.add((peer: msg.senderId, time: _now));
    _queue.add(msg);
    await _drain();
  }

  Future<void> _drain() async {
    if (_running || !_active || _queue.isEmpty) return;
    final epoch = _epoch;
    _running = true;
    while (_active && epoch == _epoch && _queue.isNotEmpty) {
      final msg = _queue.removeFirst();
      final prompt = config.question(msg, account, _now);
      if (prompt == null) continue;
      error = null;
      activity = '正在生成回复';
      notifyListeners();
      try {
        final allowed = await _gateway.authorize(msg);
        if (!allowed || !_active || epoch != _epoch) continue;
        final answer = await _generate(config, prompt);
        if (!_active || epoch != _epoch) return;
        final body = '【AI 生成 · ${config.label}】\n$answer';
        await _gateway.reply(msg, body);
        if (_active && epoch == _epoch) activity = '已提交回复，可在原会话查看投递状态';
      } on Object catch (e) {
        if (epoch == _epoch) {
          error = e is AiFailure ? e.message : '会话权限已变化或回复未能发送';
          activity = null;
        }
      }
    }
    if (_active && epoch == _epoch) {
      _running = false;
      notifyListeners();
    }
  }

  Future<String> test(AiConfig next) async {
    if (!_active || saving || running) throw const AiFailure('Bot 正忙');
    next.validate();
    final epoch = _epoch;
    _running = true;
    notifyListeners();
    try {
      final result = await _generate(next, '你好，请简短回应。');
      if (!_active || epoch != _epoch) throw const AiFailure('已停止');
      return result;
    } finally {
      if (_active && epoch == _epoch) {
        _running = false;
        notifyListeners();
        unawaited(_drain());
      }
    }
  }

  Future<String> _generate(AiConfig next, String prompt) async {
    _checkRoute(next);
    final request = _request = createRequest();
    Future<String> collect() async {
      final out = StringBuffer();
      await for (final part in request.stream(next, prompt)) {
        // 达到显示上限后仍要等协议结束事件，避免把中断的生成当作成功。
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
      return await collect().timeout(Duration(seconds: next.seconds));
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
      if (identical(request, _request)) _request = null;
    }
  }

  @override
  void dispose() {
    _disposed = true;
    stop();
    _subscription.cancel();
    super.dispose();
  }
}
