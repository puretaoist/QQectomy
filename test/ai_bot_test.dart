import 'dart:async';
import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:qqectomy/api/echo_controller.dart';
import 'package:qqectomy/api/echo_models.dart';
import 'package:qqectomy/features/ai/ai_binding.dart';
import 'package:qqectomy/features/ai/ai_client.dart';
import 'package:qqectomy/features/ai/ai_context.dart';
import 'package:qqectomy/features/ai/ai_models.dart';
import 'package:qqectomy/features/ai/ai_page.dart';
import 'package:qqectomy/features/ai/ai_provider.dart';
import 'package:qqectomy/features/ai/ai_session.dart';
import 'package:qqectomy/ffi/cmd.dart';
import 'package:qqectomy/ui/widgets/conversation_row.dart';
import 'package:qqectomy/ui/widgets/tg_chat_header.dart';

import 'chat_fixture.dart';

final _botA = HostedBot(
  pubkeyHex: 'aa' * 32,
  npub: 'npub1aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
  name: '小白',
  bio: '群聊翻译助手',
  role: '简短回答',
  enabled: true,
  accessMode: BotAccessMode.contacts,
  dailyLimit: 200,
  perMinuteLimit: 12,
  base: 'http://127.0.0.1:11434/v1',
  model: 'test',
);

final _botB = HostedBot(
  pubkeyHex: 'bb' * 32,
  npub: 'npub1bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb',
  name: '代码助手',
  enabled: true,
  accessMode: BotAccessMode.ownerOnly,
  base: 'http://127.0.0.1:11434/v1',
  model: 'coder',
);

EchoBotRequest _botRequest(
  String id, {
  String? botPubkey,
  String prompt = '你好',
}) => EchoBotRequest(
  botPubkey: botPubkey ?? _botA.pubkeyHex,
  conversationId: 'grp:test',
  groupId: 'test',
  groupTitle: '测试群',
  senderPubkey: 'cc' * 32,
  senderName: 'Alice',
  messageId: id,
  prompt: prompt,
  recipients: <String>['cc' * 32],
  createdAt: DateTime.now().millisecondsSinceEpoch ~/ 1000,
);

class _MemoryBotGateway implements BotManagerGateway {
  final controller = StreamController<EchoBotRequest>.broadcast();
  final List<HostedBot> stored;
  final List<(EchoBotRequest, String)> replies = <(EchoBotRequest, String)>[];
  bool failLoad = false;
  Completer<void>? saveBarrier;
  bool denyBegin = false;

  _MemoryBotGateway([List<HostedBot>? initial])
    : stored = List<HostedBot>.from(initial ?? <HostedBot>[_botA]);

  @override
  String get account => 'owner';
  @override
  bool active = true;
  @override
  bool requiresProxy = false;
  @override
  Stream<EchoBotRequest> get requests => controller.stream;

  @override
  Future<List<HostedBot>> listBots() async {
    if (failLoad) throw StateError('corrupt vault');
    return List<HostedBot>.unmodifiable(stored);
  }

  @override
  Future<HostedBot> createBot({
    required String name,
    String bio = '',
    String role = '',
    Map<String, dynamic> modelConfig = const <String, dynamic>{},
  }) async {
    final created = HostedBot(
      pubkeyHex: '${stored.length + 1}'.padLeft(64, '0'),
      npub: 'npub1created${stored.length + 1}',
      name: name,
      bio: bio,
      role: role,
      base: (modelConfig['base'] as String?) ?? 'https://api.openai.com/v1',
      model: (modelConfig['model'] as String?) ?? '',
    );
    stored.add(created);
    return created;
  }

  @override
  Future<HostedBot> saveBot(HostedBot bot) async {
    await saveBarrier?.future;
    final idx = stored.indexWhere((b) => b.pubkeyHex == bot.pubkeyHex);
    if (idx >= 0) {
      stored[idx] = bot;
    } else {
      stored.add(bot);
    }
    return bot;
  }

  @override
  Future<void> deleteBot(String botPubkey) async {
    stored.removeWhere((b) => b.pubkeyHex == botPubkey);
  }

  @override
  Future<HostedBot> setBotAvatar(
    String botPubkey,
    String dataB64, {
    String? filePath,
  }) async {
    final idx = stored.indexWhere((b) => b.pubkeyHex == botPubkey);
    final updated = stored[idx].copyWith(
      avatarSha256: '11' * 32,
      avatarPath: '/tmp/bot_avatar.png',
    );
    stored[idx] = updated;
    return updated;
  }

  @override
  Future<HostedBot> clearBotAvatar(String botPubkey) async {
    final idx = stored.indexWhere((b) => b.pubkeyHex == botPubkey);
    final updated = stored[idx].copyWith(clearAvatar: true);
    stored[idx] = updated;
    return updated;
  }

  @override
  Future<String> exportBotNsec(
    String botPubkey, {
    required bool confirm,
    String? pin,
  }) async {
    if (!confirm) throw const AiFailure('需二次确认');
    return 'nsec1mocksecretforkey';
  }

  @override
  Future<void> resetBots() async {
    failLoad = false;
    stored.clear();
  }

  @override
  Future<void> clearContext(String botPubkey) async {
    cleared.add(botPubkey);
  }

  final cleared = <String>[];
  AiContext history = const AiContext();

  @override
  Future<BotInvocation> begin(EchoBotRequest req) async {
    if (denyBegin) throw const AiFailure('请求已撤权');
    return BotInvocation('request:${req.messageId}', history);
  }

  @override
  Future<bool> reply(EchoBotRequest req, String requestId, String body) async {
    replies.add((req, body));
    return true;
  }
}

class _FakeModel implements AiRequest {
  final contexts = <AiContext>[];
  final prompts = <String>[];
  final models = <String>[];
  final streamController = StreamController<String>();
  bool closed = false;

  @override
  Stream<String> stream(
    AiConfig config,
    String prompt, {
    AiContext context = const AiContext(),
  }) {
    contexts.add(context);
    prompts.add(prompt);
    models.add(config.model);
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

  test('提示词敏感信息过滤阻止向模型发送私钥与 API Key', () {
    expect(HostedBot.sanitizePrompt('请帮我总结一下'), '请帮我总结一下');
    expect(HostedBot.sanitizePrompt('   '), isNull);
    expect(HostedBot.sanitizePrompt('a' * (aiPromptLimit + 1)), isNull);
    expect(
      HostedBot.sanitizePrompt(
        '这是我的密钥 nsec1${'a' * 50}',
      ),
      isNull,
    );
    expect(
      HostedBot.sanitizePrompt('sk-1234567890abcdefghij'),
      isNull,
    );
    expect(
      HostedBot.sanitizePrompt('-----BEGIN RSA PRIVATE KEY-----'),
      isNull,
    );
  });

  test('仅回环地址可用 HTTP 或无 Key，禁止 URL 内嵌凭据', () {
    _botA.toAiConfig().validate();
    expect(_botA.toAiConfig().endpoint.path, '/v1/chat/completions');
    for (final base in [
      'https://example.org',
      'http://example.org',
      'http://localhost.example.org',
      'http://user@localhost',
      'http://localhost?key=x',
    ]) {
      final cfg = _botA.copyWith(base: base).toAiConfig();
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

  test('长回复达到展示上限仍需等待模型完成', () async {
    final gateway = _MemoryBotGateway();
    final model = _FakeModel();
    final manager = BotManager(gateway, createRequest: () => model);
    addTearDown(() async {
      manager.dispose();
      await gateway.controller.close();
    });
    await manager.loaded;
    final failure = expectLater(manager.test(_botA), throwsA(isA<AiFailure>()));
    model.streamController.add('文' * (aiReplyLimit + 1));
    model.streamController.addError(const AiFailure('断流'));
    await failure;
  });

  test('记忆按 Bot 开启，重建和手动清空仅影响对应 Bot', () async {
    final gateway = _MemoryBotGateway([
      _botA.copyWith(contextEnabled: true),
      _botB,
    ]);
    gateway.history = AiContext.fromCore({
      'speaker': 2,
      'turns': [
        {'speaker': 1, 'question': '问题', 'answer': '回复'},
      ],
    });
    final models = <String, _FakeModel>{};
    final manager = BotManager(
      gateway,
      createRequest: () {
        final model = _FakeModel();
        models[models.isEmpty ? 'a' : 'b'] = model;
        return model;
      },
    );
    addTearDown(() async {
      manager.dispose();
      await gateway.controller.close();
    });
    await manager.loaded;
    expect(gateway.cleared, [_botA.pubkeyHex]);
    gateway.controller.add(_botRequest('one'));
    await Future<void>.delayed(Duration.zero);
    gateway.controller.add(_botRequest('two', botPubkey: _botB.pubkeyHex));
    await Future<void>.delayed(Duration.zero);
    expect(models['a']!.contexts.single.messages('继续'), hasLength(3));
    expect(models['b']!.contexts.single.messages('继续'), hasLength(1));
    await manager.clearContext(_botA.pubkeyHex);
    expect(gateway.cleared, [_botA.pubkeyHex, _botA.pubkeyHex]);
    expect(models['a']!.closed, isTrue);
    expect(models['b']!.closed, isFalse);
    expect(gateway.replies, isEmpty);
  });

  test('保存中的 Bot 排队，另一个 Bot 继续运行，撤权后不再调用模型', () async {
    final gateway = _MemoryBotGateway([_botA, _botB]);
    final models = <_FakeModel>[];
    final manager = BotManager(
      gateway,
      createRequest: () {
        final model = _FakeModel();
        models.add(model);
        return model;
      },
    );
    addTearDown(() async {
      manager.dispose();
      await gateway.controller.close();
    });
    await manager.loaded;
    gateway.saveBarrier = Completer<void>();
    final saving = manager.saveBot(_botA);
    gateway.controller.add(_botRequest('a'));
    gateway.controller.add(_botRequest('b', botPubkey: _botB.pubkeyHex));
    await Future<void>.delayed(Duration.zero);
    expect(models.single.models, ['coder']);
    gateway.saveBarrier!.complete();
    await saving;
    await Future<void>.delayed(Duration.zero);
    expect(models, hasLength(2));
    expect(models.last.models, ['test']);
    for (final model in models) {
      model.streamController.add('ok');
      await model.streamController.close();
    }
    await Future<void>.delayed(Duration.zero);
    expect(gateway.replies, hasLength(2));
    gateway.denyBegin = true;
    gateway.controller.add(_botRequest('revoked'));
    await Future<void>.delayed(Duration.zero);
    expect(models, hasLength(2));
    expect(manager.errorOf(_botA.pubkeyHex), '请求已撤权');
  });

  test('多独立 Bot 按 botPubkey 精准路由、防重复且账号失效后丢弃迟到回复', () async {
    final gateway = _MemoryBotGateway(<HostedBot>[_botA, _botB]);
    final createdModels = <_FakeModel>[];
    final manager = BotManager(
      gateway,
      createRequest: () {
        final m = _FakeModel();
        createdModels.add(m);
        return m;
      },
    );
    addTearDown(() async {
      manager.dispose();
      await gateway.controller.close();
    });
    await manager.loaded;

    // 同一消息重复推送两次只触发一次，且精确命中 botB
    gateway.controller.add(
      _botRequest('m1', botPubkey: _botB.pubkeyHex, prompt: '写段代码'),
    );
    gateway.controller.add(
      _botRequest('m1', botPubkey: _botB.pubkeyHex, prompt: '写段代码'),
    );
    await Future<void>.delayed(Duration.zero);
    expect(createdModels, hasLength(1));
    expect(createdModels.single.models, <String>['coder']);
    expect(createdModels.single.prompts, <String>['写段代码']);

    createdModels.single.streamController.add('fn main() {}');
    await createdModels.single.streamController.close();
    await Future<void>.delayed(Duration.zero);
    expect(gateway.replies, hasLength(1));
    expect(gateway.replies.single.$1.botPubkey, _botB.pubkeyHex);
    expect(gateway.replies.single.$2, 'fn main() {}');
    expect(manager.botByPubkey(_botB.pubkeyHex)?.usedToday, 1);

    // 账号切换后丢弃迟到的模型输出
    gateway.controller.add(_botRequest('m2', botPubkey: _botA.pubkeyHex));
    await Future<void>.delayed(Duration.zero);
    expect(createdModels, hasLength(2));
    gateway.active = false;
    createdModels.last.streamController.add('不应发送');
    await createdModels.last.streamController.close();
    await Future<void>.delayed(Duration.zero);
    expect(gateway.replies, hasLength(1));
  });

  testWidgets('多 Bot 列表页与详情页：切换模型服务清空已存 Key 并校验远程凭据', (
    tester,
  ) async {
    final remoteBot = _botA.copyWith(
      base: 'https://api.openai.com/v1',
      model: 'old-model',
      key: 'fixture-credential',
    );
    final gateway = _MemoryBotGateway(<HostedBot>[remoteBot]);
    final manager = BotManager(gateway);
    addTearDown(() async {
      manager.dispose();
      await gateway.controller.close();
      await tester.binding.setSurfaceSize(null);
    });
    await tester.binding.setSurfaceSize(const Size(800, 1500));
    await manager.loaded;

    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          botManagerProvider.overrideWithValue(manager),
          botChatsProvider.overrideWithValue(const <EchoConversation>[]),
          botAppLockEnabledProvider.overrideWithValue(false),
        ],
        child: const MaterialApp(home: BotPage()),
      ),
    );

    // 列表页应展示 Bot 名称和 BOT 徽标
    expect(find.text('小白'), findsOneWidget);
    expect(find.text('BOT'), findsOneWidget);

    // 点进详情页
    await tester.tap(find.text('小白'));
    await tester.pumpAndSettle();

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

    // 折叠的高级网络设置可展开
    await tester.tap(find.text('高级网络设置'));
    await tester.pumpAndSettle();
    expect(find.text('HTTP 代理（选填）'), findsOneWidget);

    await tester.tap(find.byTooltip('保存 Bot'));
    await tester.pumpAndSettle();
    expect(find.text('远程模型需要 API Key'), findsOneWidget);
    expect(gateway.stored.single.model, 'old-model');
  });

  test('远端 Bot 回复等待对应请求的中继结果，不把入队当成功', () async {
    final client = ChatFixture();
    final ctrl = EchoController(client);
    try {
      await ctrl.bootstrap('/tmp/bot-receipts');
      final account = ctrl.identity!.pubkeyHex;
      final gateway = EchoBotManagerGateway(ctrl, account);
      final request = _botRequest('source');
      client.handlers[Cmd.botReply] = (args) => {
        'message_id': args['request_id'],
        'pending': true,
      };
      void receipt(String id, [String? error]) {
        client.events.add({
          'type': 'bot_reply_result',
          'account': account,
          'bot_pubkey': request.botPubkey,
          'request_id': id,
          'error': error,
        });
      }

      bool? accepted;
      final pending = gateway
          .reply(request, 'first', '答复')
          .then((v) => accepted = v);
      await Future<void>.delayed(Duration.zero);
      receipt('unrelated');
      await Future<void>.delayed(const Duration(milliseconds: 180));
      expect(accepted, isNull);
      receipt('first');
      expect(
        await pending.timeout(const Duration(seconds: 2)),
        isTrue,
      );
      final failure = expectLater(
        gateway.reply(request, 'second', '答复'),
        throwsA(isA<AiFailure>()),
      );
      await Future<void>.delayed(Duration.zero);
      receipt('second', '中继拒收');
      await failure.timeout(const Duration(seconds: 2));
    } finally {
      ctrl.dispose();
    }
  });

  testWidgets('EchoBotManagerGateway 端到端桥接创建、保存、回复、删除与保险箱损坏重置', (
    tester,
  ) async {
    final client = ChatFixture();
    final ctrl = EchoController(client);
    await ctrl.bootstrap('/tmp/bot-fixture');
    final account = ctrl.identity!.pubkeyHex;

    var corrupt = false;
    final stored = <Map<String, dynamic>>[];
    final replies = <Map<String, dynamic>>[];
    client.handlers[Cmd.listBots] = (_) {
      if (corrupt) throw StateError('corrupt');
      return stored;
    };
    client.handlers[Cmd.createBot] = (args) {
      final bot = <String, dynamic>{
        'pubkey_hex': 'aa' * 32,
        'npub': 'npub1testbot',
        'name': args['name'],
        'bio': args['bio'] ?? '',
        'role': args['role'] ?? '',
        'enabled': false,
        'access_mode': 'owner_only',
        'allowed_chats': const <String>[],
        'daily_limit': 200,
        'per_minute_limit': 12,
        'used_today': 0,
        'model_config': args['model_config'] ?? const <String, dynamic>{},
        'created_at': 1,
      };
      stored.add(bot);
      return bot;
    };
    client.handlers[Cmd.saveBot] = (args) {
      final cfg = args['config'] as Map<String, dynamic>;
      final idx = stored.indexWhere(
        (b) => b['pubkey_hex'] == args['bot_pubkey'],
      );
      stored[idx] = <String, dynamic>{...stored[idx], ...cfg};
      return stored[idx];
    };
    client.handlers[Cmd.beginBotRequest] = (_) => 'msg:bot:1';
    client.handlers[Cmd.botReply] = (args) {
      replies.add(args);
      return <String, dynamic>{'message_id': 'msg:bot:1', 'transport': 'nostr'};
    };
    client.handlers[Cmd.deleteBot] = (args) {
      stored.removeWhere((b) => b['pubkey_hex'] == args['bot_pubkey']);
      return null;
    };
    client.handlers[Cmd.setBotAvatar] = (args) {
      final idx = stored.indexWhere(
        (b) => b['pubkey_hex'] == args['bot_pubkey'],
      );
      stored[idx] = <String, dynamic>{
        ...stored[idx],
        'avatar_sha256': '11' * 32,
        'avatar_path': '/tmp/mock_bot.png',
      };
      return stored[idx];
    };
    client.handlers[Cmd.clearBotAvatar] = (args) {
      final idx = stored.indexWhere(
        (b) => b['pubkey_hex'] == args['bot_pubkey'],
      );
      stored[idx] = <String, dynamic>{
        ...stored[idx],
        'avatar_sha256': null,
        'avatar_path': null,
      };
      return stored[idx];
    };
    client.handlers[Cmd.resetBots] = (_) {
      corrupt = false;
      stored.clear();
      return null;
    };

    final model = _FakeModel();
    final manager = BotManager(
      EchoBotManagerGateway(ctrl, account),
      createRequest: () => model,
    );
    await manager.loaded;

    final created = await manager.createBot(
      name: '小助手',
      modelConfig: const <String, dynamic>{
        'base': 'http://127.0.0.1:11434/v1',
        'model': 'qwen',
      },
    );
    await manager.saveBot(created.copyWith(enabled: true));

    client.events.add(<String, dynamic>{
      'type': 'bot_request',
      'bot_pubkey': created.pubkeyHex,
      'conversation_id': 'dm:${created.pubkeyHex}',
      'sender_pubkey': account,
      'sender_name': '我',
      'message_id': 'msg:trigger1',
      'prompt': '你好',
      'recipients': <String>[account],
      'created_at': DateTime.now().millisecondsSinceEpoch ~/ 1000,
    });
    await tester.pump(const Duration(milliseconds: 150));
    expect(model.prompts, <String>['你好']);
    model.streamController.add('你好呀！');
    await model.streamController.close();
    await tester.pump();

    expect(replies, hasLength(1));
    expect(replies.single['bot_pubkey'], created.pubkeyHex);
    expect(replies.single['reply'], '你好呀！');
    expect(replies.single['request_id'], 'msg:bot:1');
    expect(replies.single.containsKey('recipients'), isFalse);

    final withAvatar = await manager.setBotAvatar(created.pubkeyHex, 'ZmFrZQ==');
    expect(withAvatar.avatarSha256, '11' * 32);
    expect(manager.botByPubkey(created.pubkeyHex)?.avatarPath, '/tmp/mock_bot.png');
    final clearedAvatar = await manager.clearBotAvatar(created.pubkeyHex);
    expect(clearedAvatar.avatarSha256, isNull);
    expect(manager.botByPubkey(created.pubkeyHex)?.avatarPath, isNull);

    await manager.deleteBot(created.pubkeyHex);
    expect(manager.bots, isEmpty);

    // 保险箱损坏恢复测试
    manager.dispose();
    corrupt = true;
    final brokenManager = BotManager(EchoBotManagerGateway(ctrl, account));
    await brokenManager.loaded;
    expect(brokenManager.ready, isFalse);
    expect(brokenManager.error, isNotNull);
    await brokenManager.resetBots();
    expect(brokenManager.ready, isTrue);
    expect(brokenManager.error, isNull);

    brokenManager.dispose();
    ctrl.dispose();
  });

  testWidgets('独立 Bot 标识徽标在会话行与聊天顶栏正常渲染', (tester) async {
    const conv = EchoConversation(
      id: 'dm:bot1',
      kind: ConversationKind.direct,
      title: '翻译机器人',
      peerPubkey: 'aa',
      lastMessage: '你好',
    );
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: Column(
            children: <Widget>[
              TgChatHeader(
                title: '翻译机器人',
                subtitle: '机器人',
                isGroup: false,
                isBot: true,
                avatarCorners: 30,
                currentRoute: RoutePreference.auto,
              ),
              ConversationRow(
                conversation: conv,
                selected: false,
                avatarPath: null,
                avatarCorners: 30,
                isBot: true,
                onTap: () {},
              ),
            ],
          ),
        ),
      ),
    );
    expect(find.text('BOT'), findsNWidgets(2));
  });
}
