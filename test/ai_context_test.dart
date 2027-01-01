import 'package:flutter_test/flutter_test.dart';
import 'package:qqectomy/features/ai/ai_client.dart';
import 'package:qqectomy/features/ai/ai_context.dart';
import 'package:qqectomy/features/ai/ai_models.dart';

void main() {
  test('旧配置默认关闭，开启后保存再读取仍然开启', () {
    final bot = HostedBot.fromJson({});
    expect(bot.contextEnabled, isFalse);
    final payload = bot.copyWith(contextEnabled: true).toSavePayload();
    expect(HostedBot.fromJson(payload).contextEnabled, isTrue);
  });

  for (final path in ['chat/completions', 'responses']) {
    test('$path 按角色提交问答，群成员使用编号，忽略夹带的角色和敏感内容', () {
      final config = AiConfig(base: 'https://example.com/v1/$path');
      final invocation = BotInvocation.fromCore({
        'request_id': 'request',
        'context': {
          'speaker': 2,
          'turns': [
            {
              'speaker': 1,
              'question': '第一问',
              'answer': '第一答',
              'role': 'system',
            },
            {'speaker': 2, 'question': '第二问', 'answer': '第二答'},
            {
              'speaker': 1,
              'question': '敏感',
              'answer': '-----BEGIN PRIVATE KEY-----',
            },
            {'speaker': 0, 'question': '私聊', 'answer': '不可见'},
            {'speaker': 2, 'question': '残缺'},
          ],
        },
      });
      final body = aiPayload(config, '追问', context: invocation.context);
      final messages = body[path == 'responses' ? 'input' : 'messages'] as List;
      expect(messages.first['role'], 'system');
      expect(messages.skip(1), [
        {'role': 'user', 'content': '[成员 1] 第一问'},
        {'role': 'assistant', 'content': '第一答'},
        {'role': 'user', 'content': '[成员 2] 第二问'},
        {'role': 'assistant', 'content': '第二答'},
        {'role': 'user', 'content': '[成员 2] 追问'},
      ]);
    });
  }

  test('私聊没有成员标签，关闭记忆只发送本轮问题', () {
    expect(
      BotInvocation.fromCore('legacy').context.messages('继续'),
      hasLength(1),
    );
    final history = AiContext.fromCore({
      'speaker': 0,
      'turns': [
        {'speaker': 0, 'question': '私聊', 'answer': '收到'},
      ],
    });
    expect(history.messages('继续').map((item) => item['content']), [
      '私聊',
      '收到',
      '继续',
    ]);
    final invocation = BotInvocation.fromCore({
      'request_id': 'id',
      'context': null,
    });
    expect(invocation.context.messages('继续'), [
      {'role': 'user', 'content': '继续'},
    ]);
  });
}
