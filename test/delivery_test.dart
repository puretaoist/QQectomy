import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:qqectomy/api/echo_controller.dart';
import 'package:qqectomy/ui/pages/home_shell.dart';
import 'package:qqectomy/ui/theme/telegram_theme.dart';
import 'package:qqectomy/ui/widgets/message_bubble.dart';
import 'package:qqectomy/ui/widgets/tg_chat_header.dart';

import 'chat_fixture.dart';

void main() {
  testWidgets('投递图标随同一消息更新，区分主动选路和直连降级', (tester) async {
    final client = ChatFixture();
    final controller = EchoController(client);
    await controller.bootstrap('/tmp/echo_delivery');
    final chat = await controller.upsertDirectChat(
      name: 'Alice',
      npubOrHex: 'ab' * 32,
      email: 'alice@example.com',
    );
    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          echoCoreClientProvider.overrideWithValue(client),
          echoControllerProvider.overrideWith((_) => controller),
        ],
        child: MaterialApp(
          theme: buildTelegramTheme(palette: TelegramPalette.dark),
          home: const HomeShell(),
        ),
      ),
    );
    await tester.pumpAndSettle();
    await tester.tap(find.text('Alice'));
    await tester.pumpAndSettle();
    expect(tester.widget<TgChatHeader>(find.byType(TgChatHeader)).subtitle, '');
    Future<void> setConnected(bool connected) async {
      client.events.add({
        'type': 'p2p_status_changed',
        'status': {
          'active_peers': [
            {'peer_pubkey': chat.peerPubkey, 'connected': connected},
          ],
        },
      });
      await tester.pump(const Duration(milliseconds: 500));
      await tester.pumpAndSettle();
    }

    await setConnected(true);
    expect(find.text('P2P 直连'), findsOneWidget);
    await setConnected(false);
    expect(find.text('P2P 直连'), findsNothing);
    final message = await controller.sendMessage(
      conversationId: chat.id,
      body: '投递测试',
    );
    await tester.pumpAndSettle();
    final bubble = find.byType(MessageBubble);
    Finder inside(Finder target) => find.descendant(of: bubble, matching: target);
    Color? colorOf(IconData icon) =>
        tester.widget<Icon>(inside(find.byIcon(icon))).color;
    Future<void> update(String transport, String status, [String? reason]) async {
      client.events.add({
        'type': 'message_updated',
        'message': {
          'id': message.id,
          'conversation_id': chat.id,
          'sender_id': message.senderId,
          'body': message.body,
          'created_at': message.createdAt,
          'encrypted': true,
          'outgoing': true,
          'transport': transport,
          'status': status,
          'fallback_reason': reason,
        },
      });
      await tester.pump(const Duration(milliseconds: 500));
      await tester.pump();
      expect(bubble, findsOneWidget);
    }

    await update('p2p', 'sending');
    final progress = inside(find.byType(CircularProgressIndicator));
    expect(tester.widget<CircularProgressIndicator>(progress).color, Colors.grey);
    expect(inside(find.byIcon(Icons.swap_horiz_rounded)), findsNothing);
    await update('p2p', 'sent');
    expect(colorOf(Icons.swap_horiz_rounded), TelegramColors.online);
    await update('p2p', 'failed');
    expect(colorOf(Icons.error_outline), TelegramColors.danger);
    expect(inside(find.byIcon(Icons.swap_horiz_rounded)), findsNothing);
    await update('nostr', 'sent');
    expect(colorOf(Icons.bolt), TelegramColors.bubbleOutTime);
    await update('nostr', 'sending');
    expect(inside(find.byIcon(Icons.schedule)), findsOneWidget);
    expect(tester.widget<Icon>(inside(find.byIcon(Icons.schedule))).semanticLabel,
        '等待中继确认');
    await update('nostr', 'relay_accepted', 'P2P 会话断开（超时），文字已自动降级');
    expect(inside(find.byIcon(Icons.schedule)), findsNothing);
    expect(tester.widget<Icon>(inside(find.byIcon(Icons.done))).semanticLabel,
        '中继已接受，未确认好友收到');
    expect(colorOf(Icons.bolt), Colors.orangeAccent);
    await update('email', 'sent', '用户手动强制邮箱通道');
    expect(colorOf(Icons.mail_outline), TelegramColors.bubbleOutTime);
    await update('nostr', 'sent', 'P2P 未启用或不可用，小内容已降级 Nostr 加密内嵌');
    expect(colorOf(Icons.bolt), TelegramColors.bubbleOutTime);
    await update('email', 'sent', 'P2P 直连失败（超时），已自动降级');
    expect(colorOf(Icons.mail_outline), Colors.orangeAccent);
    await update('nostr', 'relay_accepted', 'P2P 会话断开（超时），文字已自动降级');
    expect(colorOf(Icons.bolt), Colors.orangeAccent);
    await tester.longPress(inside(find.text(message.body)));
    await tester.pumpAndSettle();
    await tester.tap(find.text('投递详情'));
    await tester.pumpAndSettle();
    expect(find.textContaining('Nostr 中继（P2P 会话断开'), findsOneWidget);
    expect(find.text('中继已接受，未确认好友收到'), findsOneWidget);
    Navigator.of(tester.element(find.text('中继已接受，未确认好友收到'))).pop();
    await tester.pumpAndSettle();
    await update('nostr', 'unconfirmed');
    expect(inside(find.byIcon(Icons.help_outline)), findsOneWidget);
    await update('nostr', 'delivered');
    expect(tester.widget<Icon>(inside(find.byIcon(Icons.done_all))).semanticLabel,
        '已送达好友设备');
    await update('nostr', 'failed');
    expect(inside(find.byIcon(Icons.done_all)), findsOneWidget);
    expect(inside(find.byIcon(Icons.error_outline)), findsNothing);
    await tester.pumpWidget(const SizedBox.shrink());
  });
}
