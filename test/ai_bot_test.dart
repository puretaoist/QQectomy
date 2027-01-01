import 'dart:async';
import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:qqectomy/api/echo_controller.dart';
import 'package:qqectomy/api/echo_models.dart';
import 'package:qqectomy/features/ai/ai_binding.dart';
import 'package:qqectomy/features/ai/ai_client.dart';
import 'package:qqectomy/features/ai/ai_models.dart';
import 'package:qqectomy/features/ai/ai_page.dart';
import 'package:qqectomy/features/ai/ai_provider.dart';
import 'package:qqectomy/features/ai/ai_session.dart';
import 'package:qqectomy/ffi/cmd.dart';

import 'chat_fixture.dart';

const _config = AiConfig(
  name: '小白',
  model: 'test',
  base: 'http://127.0.0.1:11434/v1',
  enabled: true,
  chats: {'grp:test', 'dm:alice'},
);

Map<String, dynamic> _event(String id) => {
  'id': id,
  'conversation_id': 'grp:test',
  'sender_id': 'alice',
  'created_at': DateTime.now().millisecondsSinceEpoch ~/ 1000,
  'encrypted': true,
  'transport': 'nostr',
  'body': '@小白 你好',
};

class _MemoryGateway implements BotGateway {
  final events = StreamController<EchoMessage>();
  final replies = <String>[];
  @override
  String get account => 'owner';
  @override
  bool active = true;
  @override
  bool requiresProxy = false;
  @override
  Stream<EchoMessage> get incoming => events.stream;
  AiConfig? saved = _config;
  @override
  Future<AiConfig?> load() async => saved;
  @override
  Future<void> save(AiConfig? config) async {
    saved = config;
  }

  @override
  Future<bool> authorize(EchoMessage source) async => active;
  @override
  Future<void> reply(EchoMessage source, String body) async {
    replies.add(body);
  }
}

class _FakeModel implements AiRequest {
  final prompts = <String>[];
  final streamController = StreamController<String>();
  bool closed = false;
  @override
  Stream<String> stream(AiConfig config, String prompt) {
    prompts.add(prompt);
    return streamController.stream;
  }

  @override
  void close() {
    closed = true;
    streamController.close();
  }
}

void main() {
  test('预设兼容旧配置，按服务商选择参数，自定义地址不继承专属选项', () {
    for (final p in AiProvider.values) {
      if (p == AiProvider.custom) continue;
      final cfg = AiConfig(
        name: '小白',
        base: p.base,
        model: p.model.isEmpty ? 'my-model' : p.model,
        key: 'fixture-credential',
      );
      cfg.validate();
      expect(AiProvider.match(AiConfig.fromJson(cfg.toJson()).base), p);
      expect(
        cfg.endpoint.toString(),
        p == AiProvider.grok ? p.base : '${p.base}/chat/completions',
      );
      final payload = aiPayload(cfg, '你好');
      expect(jsonEncode(payload), isNot(contains(cfg.key)));
      expect(payload['model'], cfg.model);
      expect(payload['stream'], true);
      if (p == AiProvider.grok) {
        expect(payload['store'], false);
        expect(payload['input'], isA<List>());
        expect(payload.containsKey('messages'), false);
      } else {
        expect(payload['messages'], isA<List>());
        expect(
          payload.containsKey('max_completion_tokens'),
          p == AiProvider.openai || p == AiProvider.minimax,
        );
        expect(payload.containsKey('enable_thinking'), p == AiProvider.qwen);
        expect(payload.containsKey('thinking'), p == AiProvider.deepseek);
      }
    }
    const custom = AiConfig(
      base: 'https://api.deepseek.com.example.org/v1/chat/completions/',
      model: 'deepseek-flash',
    );
    expect(AiProvider.match(custom.base), AiProvider.custom);
    expect(custom.endpoint.path, '/v1/chat/completions');
    expect(aiPayload(custom, '你好').containsKey('thinking'), false);
    const gpt = AiConfig(base: 'https://api.openai.com/v1/responses/');
    expect(gpt.endpoint.path, '/v1/responses');
    expect(aiPayload(gpt, '你好')['store'], false);
  });

  test('Responses 仅取助手正文，未完成或中断时拒绝残缺回复', () async {
    const delta =
        'data: {"type":"response.output_text.delta","delta":"你好"}\n\n';
    const done =
        'data: {"type":"response.completed","response":{"status":"completed"}}\n\n';
    Future<String> read(String data, {bool json = false}) => decodeAiReply(
      Stream.value(utf8.encode(data)),
      responses: true,
      json: json,
    ).join();
    expect(
      await read(
        'data: {"type":"response.reasoning_text.delta","delta":"隐藏"}\n\n$delta$done',
      ),
      '你好',
    );
    for (final end in [
      '',
      'data: [DONE]',
      'data: {"type":"response.incomplete"}',
      'data: {"type":"response.failed"}',
    ]) {
      await expectLater(read('$delta$end'), throwsA(isA<AiFailure>()));
    }
    expect(
      await read(
        '{"status":"completed","output":[{"type":"reasoning"},{"type":"message","role":"assistant","content":[{"type":"output_text","text":"正文"}]}]}',
        json: true,
      ),
      '正文',
    );
    final reason = utf8.encode(
      'data: {"choices":[{"delta":{"reasoning_content":"隐藏"}}]}\n\ndata: {"choices":[{"delta":{"content":"答案"},"finish_reason":"stop"}]}\n',
    );
    expect(await decodeAiReply(Stream.value(reason)).join(), '答案');
  });

  test('长回复达到展示上限仍需等待模型完成', () async {
    final gateway = _MemoryGateway();
    final model = _FakeModel();
    final bot = BotSession(gateway, createRequest: () => model);
    addTearDown(() async {
      bot.dispose();
      await gateway.events.close();
    });
    await bot.loaded;
    final failure = expectLater(bot.test(_config), throwsA(isA<AiFailure>()));
    model.streamController.add('文' * (aiReplyLimit + 1));
    model.streamController.addError(const AiFailure('断流'));
    await failure;
  });

  testWidgets('切换模型服务后清空输入的密钥，不复用已保存密钥', (tester) async {
    final gateway = _MemoryGateway()
      ..saved = const AiConfig(
        name: '小白',
        model: 'old',
        key: 'fixture-credential',
      );
    final bot = BotSession(gateway);
    addTearDown(() async {
      bot.dispose();
      await gateway.events.close();
      await tester.binding.setSurfaceSize(null);
    });
    await tester.binding.setSurfaceSize(const Size(800, 1500));
    await bot.loaded;
    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          botSessionProvider.overrideWithValue(bot),
          botChatsProvider.overrideWithValue(const []),
        ],
        child: const MaterialApp(home: BotPage()),
      ),
    );
    final secret = find.byWidgetPredicate(
      (w) => w is TextField && w.obscureText,
    );
    expect(find.byTooltip('不再使用已存 Key'), findsOneWidget);
    await tester.enterText(secret, 'new-test-input');
    await tester.tap(find.text('模型服务商'));
    await tester.pumpAndSettle();
    await tester.tap(find.text(AiProvider.deepseek.label).last);
    await tester.pumpAndSettle();
    expect(tester.widget<TextField>(secret).controller!.text, isEmpty);
    expect(find.byTooltip('不再使用已存 Key'), findsNothing);
    expect(find.text(AiProvider.deepseek.model), findsOneWidget);
    expect(find.text(AiProvider.deepseek.base), findsOneWidget);
    // 折叠的高级网络设置可展开显示 HTTP 代理与超时输入
    await tester.tap(find.text('高级网络设置'));
    await tester.pumpAndSettle();
    expect(find.text('HTTP 代理（选填）'), findsOneWidget);
    await tester.tap(find.byTooltip('保存 Bot'));
    await tester.pumpAndSettle();
    expect(find.text('远程模型需要 API Key'), findsOneWidget);
    expect(gateway.saved!.model, 'old');
  });

  test('Bot 会话可独立运行，账号失效后丢弃迟到的模型结果', () async {
    final gateway = _MemoryGateway();
    final model = _FakeModel();
    final bot = BotSession(gateway, createRequest: () => model);
    addTearDown(() async {
      bot.dispose();
      await gateway.events.close();
    });
    await bot.loaded;
    gateway.events.add(EchoMessage.fromJson(_event('isolated')));
    await Future<void>.delayed(Duration.zero);
    expect(model.prompts, ['你好']);
    gateway.active = false;
    model.streamController.add('不应发送');
    await model.streamController.close();
    await Future<void>.delayed(Duration.zero);
    expect(gateway.replies, isEmpty);
  });

  test('仅响应授权会话的近期点名，不给模型传递整段聊天或发件人', () {
    final msg = _event('a');
    String? question(Map<String, dynamic> patch) => _config.question(
      EchoMessage.fromJson({...msg, ...patch}),
      'me',
      msg['created_at'] as int,
    );
    expect(question({}), '你好');
    expect(question({'conversation_id': 'dm:alice'}), '你好');
    for (final change in <Map<String, dynamic>>[
      {'body': '请问 @小白 你好'},
      {'body': '@小白白 你好'},
      {'body': '@小白'},
      {'body': '【AI 生成 · @小白】\n@小白 你好'},
      {'outgoing': true},
      {'sender_id': 'me'},
      {'encrypted': false},
      {'conversation_id': 'dm:other'},
      {'created_at': 1},
      {'attachment_name': 'pic.png'},
      {'transport': 'email'},
    ]) {
      expect(question(change), isNull);
    }
  });

  test('仅回环地址可用 HTTP 或无 Key，禁止 URL 内嵌凭据', () {
    _config.validate();
    expect(_config.endpoint.path, '/v1/chat/completions');
    for (final base in [
      'https://example.org',
      'http://example.org',
      'http://localhost.example.org',
      'http://user@localhost',
      'http://localhost?key=x',
    ]) {
      final cfg = AiConfig.fromJson({..._config.toJson(), 'base': base});
      expect(cfg.validate, throwsA(isA<AiFailure>()));
    }
  });

  test('SSE 可跨 UTF-8 边界，断流不发残缺回答，支持普通 JSON', () async {
    const event = 'data: {"choices":[{"delta":{"content":"你好"}}]}\r\n\r\n';
    final bytes = utf8.encode('$event\ndata: [DONE]\n');
    final stream = Stream<List<int>>.fromIterable(bytes.map((b) => [b]));
    expect(await decodeAiReply(stream).join(), '你好');
    await expectLater(
      decodeAiReply(Stream.value(utf8.encode(event))).join(),
      throwsA(isA<AiFailure>()),
    );
    final json = utf8.encode('{"choices":[{"message":{"content":"好"}}]}');
    expect(await decodeAiReply(Stream.value(json), json: true).join(), '好');
  });

  testWidgets('按账号保存配置，清除后不再接收调用', (tester) async {
    final client = ChatFixture();
    final ctrl = EchoController(client);
    await ctrl.bootstrap('/tmp/bot-fixture');
    final account = ctrl.identity!.pubkeyHex;
    Map<String, dynamic>? saved;
    client.handlers[Cmd.loadAiState] = (_) => saved;
    client.handlers[Cmd.saveAiState] = (args) {
      saved = args['data'] as Map<String, dynamic>;
      return null;
    };
    final bot = BotSession(EchoBotGateway(ctrl, account));
    await bot.loaded;
    expect(bot.config.enabled, isFalse);
    await bot.save(_config);
    expect(saved?['name'], '小白');
    await bot.clear();
    expect(saved, isEmpty);
    expect(
      client.calls
          .where((call) => call.cmd == Cmd.saveAiState)
          .map((call) => call.args['account']),
      [account, account],
    );
    expect(bot.config.enabled, isFalse);
    bot.dispose();
    ctrl.dispose();
  });

  testWidgets('保险箱损坏时仍可重置，清空前禁止启用', (tester) async {
    final client = ChatFixture();
    final ctrl = EchoController(client);
    await ctrl.bootstrap('/tmp/bot-fixture');
    client.handlers[Cmd.loadAiState] = (_) => throw StateError('corrupt');
    client.handlers[Cmd.saveAiState] = (_) => null;
    final bot = BotSession(EchoBotGateway(ctrl, ctrl.identity!.pubkeyHex));
    await bot.loaded;
    expect(bot.ready, isFalse);
    expect(bot.error, isNotNull);
    await expectLater(bot.save(_config), throwsA(isA<AiFailure>()));
    await bot.clear();
    expect(bot.ready, isTrue);
    expect(bot.config.enabled, isFalse);
    expect(bot.error, isNull);
    expect(
      client.calls.where((c) => c.cmd == Cmd.saveAiState).single.args['data'],
      isEmpty,
    );
    bot.dispose();
    ctrl.dispose();
  });

  for (final action in ['reply', 'stop', 'switch', 'deny']) {
    testWidgets('Bot 处理重复新消息 · $action', (tester) async {
      final client = ChatFixture();
      client.conversations.add({
        'id': 'grp:test',
        'title': 'test',
        'kind': 'group',
      });
      final replies = <String>[];
      client.handlers[Cmd.loadAiState] = (_) => _config.toJson();
      client.handlers[Cmd.botMessage] = (args) {
        if (args['reply'] == null) return action != 'deny';
        replies.add(args['reply'] as String);
        return {..._event('reply'), 'outgoing': true, 'body': replies.last};
      };
      final ctrl = EchoController(client);
      await ctrl.bootstrap('/tmp/bot-fixture');
      final model = _FakeModel();
      final bot = BotSession(
        EchoBotGateway(ctrl, ctrl.identity!.pubkeyHex),
        createRequest: () => model,
      );
      await bot.loaded;
      for (var i = 0; i < 2; i++) {
        client.events.add({'type': 'new_message', 'message': _event('a')});
      }
      await tester.pump(const Duration(milliseconds: 150));
      final preflight = client.calls
          .where((c) => c.cmd == Cmd.botMessage)
          .single;
      expect(preflight.args, {
        'conversation_id': 'grp:test',
        'message_id': 'a',
        'account': bot.account,
      });
      expect(model.prompts, action == 'deny' ? isEmpty : equals(['你好']));
      if (action == 'switch') ctrl.identity = null;
      if (action == 'stop') bot.stop();
      if (!model.closed) {
        model.streamController.add('回答');
        unawaited(model.streamController.close());
      }
      await tester.pump();
      final calls = client.calls.where((c) => c.cmd == Cmd.botMessage);
      expect(calls, hasLength(action == 'reply' ? 2 : 1));
      if (action == 'reply') {
        expect(calls.last.args, {...preflight.args, 'reply': replies.single});
        expect(replies.single, startsWith('【AI 生成 · @小白'));
        expect(replies.single, endsWith('回答'));
        expect(
          ctrl.messagesOf('grp:test').where((m) => m.outgoing),
          hasLength(1),
        );
      } else {
        expect(replies, isEmpty);
      }
      bot.dispose();
      ctrl.dispose();
    });
  }
}
