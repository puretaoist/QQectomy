import 'package:qqectomy/api/echo_controller.dart';
import 'package:qqectomy/api/echo_models.dart';
import 'package:qqectomy/ffi/echo_core_client.dart';
import 'package:qqectomy/ui/pages/home_page.dart';
import 'package:qqectomy/ui/theme/echo_theme.dart';
import 'package:qqectomy/ui/widgets/media_viewers.dart';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('classifyMediaKind 正确区分图片/视频/语音/通用附件', () {
    expect(classifyMediaKind('photo.webp'), MediaKind.image);
    expect(classifyMediaKind('clip.mkv'), MediaKind.video);
    expect(classifyMediaKind('voice_123.m4a'), MediaKind.audio);
    expect(classifyMediaKind('doc.pdf'), MediaKind.file);
  });

  testWidgets('HomePage 展示双通道状态，并支持新建会话与 Nostr/邮箱路由发送', (
    WidgetTester tester,
  ) async {
    final fakeClient = InMemoryEchoCoreClient();
    final ctrl = EchoController(fakeClient);
    await ctrl.bootstrap('/tmp/echo_test');

    await tester.pumpWidget(
      ProviderScope(
        overrides: <Override>[
          echoCoreClientProvider.overrideWithValue(fakeClient),
          echoControllerProvider.overrideWith((_) => ctrl),
        ],
        child: MaterialApp(theme: EchoTheme.light(), home: const HomePage()),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.text('QQectomy'), findsOneWidget);
    expect(find.textContaining('Nostr 2/2'), findsOneWidget);

    // 1. 新建双绑定联系人（Nostr + QQ 邮箱）
    final conv = await ctrl.upsertDirectChat(
      name: 'Alice',
      npubOrHex: 'aa' * 32,
      email: 'alice@qq.com',
    );
    await tester.pumpAndSettle();
    expect(find.text('Alice'), findsOneWidget);

    // 2. 自动模式文本走 Nostr 主力
    final m1 = await ctrl.sendMessage(
      conversationId: conv.id,
      body: '你好，Nostr 主力通道',
    );
    expect(m1.transport, TransportKind.nostr);
    expect(m1.encrypted, isTrue);

    // 3. 强制邮箱兜底或带附件自动切邮箱
    final m2 = await ctrl.sendMessage(
      conversationId: conv.id,
      body: '大文件通过 QQ 邮箱兜底',
      attachmentPath: '/tmp/report.pdf',
      attachmentName: 'report.pdf',
    );
    expect(m2.transport, TransportKind.email);
    expect(m2.attachmentName, 'report.pdf');
  });
}
