import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:qqectomy/api/echo_controller.dart';
import 'package:qqectomy/api/echo_models.dart';
import 'package:qqectomy/ffi/echo_core_client.dart';
import 'package:qqectomy/ui/pages/home_shell.dart';
import 'package:qqectomy/ui/pages/my_profile_page.dart';
import 'package:qqectomy/ui/theme/telegram_theme.dart';
import 'package:qqectomy/ui/widgets/media_viewers.dart';

void main() {
  test('classifyMediaKind 正确区分图片/视频/语音/通用附件', () {
    expect(classifyMediaKind('photo.webp'), MediaKind.image);
    expect(classifyMediaKind('clip.mkv'), MediaKind.video);
    expect(classifyMediaKind('voice_123.m4a'), MediaKind.audio);
    expect(classifyMediaKind('doc.pdf'), MediaKind.file);
  });

  testWidgets('HomeShell 展示 Telegram 4 槽悬浮胶囊、双通道状态与 Nostr/邮箱路由发送', (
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
        child: MaterialApp(
          theme: buildTelegramTheme(palette: TelegramPalette.dark),
          home: const HomeShell(),
        ),
      ),
    );
    await tester.pumpAndSettle();

    // 1. 顶栏与 4 槽悬浮玻璃底栏正常渲染
    expect(find.text('QQectomy'), findsOneWidget);
    expect(find.textContaining('Nostr 2/2'), findsOneWidget);
    expect(find.text('聊天'), findsOneWidget);
    expect(find.text('联系人'), findsOneWidget);
    expect(find.text('设置'), findsOneWidget);
    expect(find.text('我的'), findsOneWidget);

    // 2. 新建双绑定联系人（Nostr + QQ 邮箱）并展示在对话列表
    final conv = await ctrl.upsertDirectChat(
      name: 'Alice',
      npubOrHex: 'aa' * 32,
      email: 'alice@qq.com',
    );
    await tester.pumpAndSettle();
    expect(find.text('Alice'), findsOneWidget);

    // 3. 自动模式文本走 Nostr 主力，带附件自动走邮箱兜底
    final m1 = await ctrl.sendMessage(
      conversationId: conv.id,
      body: '你好，Nostr 主力通道',
    );
    expect(m1.transport, TransportKind.nostr);
    expect(m1.encrypted, isTrue);

    final m2 = await ctrl.sendMessage(
      conversationId: conv.id,
      body: '大文件通过 QQ 邮箱兜底',
      attachmentPath: '/tmp/report.pdf',
      attachmentName: 'report.pdf',
    );
    expect(m2.transport, TransportKind.email);
    expect(m2.attachmentName, 'report.pdf');

    // 4. 点开联系人进入 ChatPane，验证消息气泡渲染
    await tester.tap(find.text('Alice'));
    await tester.pumpAndSettle();
    expect(find.text('你好，Nostr 主力通道'), findsOneWidget);

    // 5. 切到「设置」与「我的」槽，验证各页无报错且包含 P2P 开关与 IP 隐私提示
    await tester.tap(find.text('设置'));
    await tester.pumpAndSettle();
    expect(find.text('外观与主题'), findsOneWidget);
    expect(find.text('启用 P2P 端到端直连'), findsOneWidget);

    // 6. 验证 P2P 开关与代理禁连策略
    await ctrl.setP2pEnabled(true);
    expect(ctrl.p2pStatus.enabled, isTrue);
    expect(ctrl.p2pStatus.blockedByProxy, isFalse);

    await ctrl.setNostrProxy('http://127.0.0.1:7890');
    expect(ctrl.p2pStatus.blockedByProxy, isTrue);

    expect(TransportKind.fromWire('p2p'), TransportKind.p2p);

    await tester.tap(find.text('我的'));
    await tester.pumpAndSettle();
    expect(find.text('我的 Nostr 名片（扫码加我）'), findsOneWidget);
    final profileScroll = find
        .descendant(
          of: find.byType(MyProfilePage),
          matching: find.byType(Scrollable),
        )
        .first;
    await tester.scrollUntilVisible(
      find.text('只导出账号密钥（nsec）'),
      240,
      scrollable: profileScroll,
    );
    expect(find.text('只导出账号密钥（nsec）'), findsOneWidget);
    await tester.scrollUntilVisible(
      find.text('导出完整加密备份（.qqebackup）'),
      240,
      scrollable: profileScroll,
    );
    expect(find.text('导出完整加密备份（.qqebackup）'), findsOneWidget);

    // 7. 验证显式导出私钥、多账号创建切换、应用锁 PIN 与备份预览
    await expectLater(
      ctrl.exportNsec(confirm: false),
      throwsA(isA<EchoCoreException>()),
    );
    final nsec = await ctrl.exportNsec(confirm: true);
    expect(nsec.startsWith('nsec1'), isTrue);

    final firstPk = ctrl.identity!.pubkeyHex;
    await ctrl.createAccount(displayName: '工作小号', localNote: '测试隔离');
    expect(ctrl.accounts.length, 2);
    expect(ctrl.identity!.displayName, '工作小号');
    await ctrl.switchAccount(firstPk);
    expect(ctrl.identity!.pubkeyHex, firstPk);

    await ctrl.setAppLockPin('135790');
    expect(ctrl.appLockEnabled, isTrue);
    expect(await ctrl.unlockAppWithPin('000000'), isFalse);
    expect(await ctrl.unlockAppWithPin('135790'), isTrue);
    await ctrl.clearAppLockPin('135790');
    expect(ctrl.appLockEnabled, isFalse);

    final bak = await ctrl.exportAccountBackup(passphrase: 'Strong#Pass1');
    expect(bak.version, 1);
  });
}
