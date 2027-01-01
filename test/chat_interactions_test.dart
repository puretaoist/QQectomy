import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:qqectomy/api/echo_controller.dart';
import 'package:qqectomy/api/echo_models.dart';
import 'package:qqectomy/api/mentions.dart';
import 'package:qqectomy/ffi/cmd.dart';
import 'package:qqectomy/ui/pages/chat_pane.dart';
import 'package:qqectomy/ui/pages/home_shell.dart';
import 'package:qqectomy/ui/pages/shared_media_page.dart';
import 'package:qqectomy/ui/theme/telegram_theme.dart';
import 'package:qqectomy/ui/widgets/glass_blur.dart';
import 'package:qqectomy/ui/widgets/glass_surface.dart';
import 'package:qqectomy/ui/widgets/message_bubble.dart';
import 'package:qqectomy/ui/widgets/rich_message_text.dart';
import 'package:qqectomy/ui/widgets/search_field_box.dart';
import 'package:qqectomy/ui/widgets/tg_action_bar.dart';
import 'package:qqectomy/ui/widgets/tg_animations.dart';
import 'package:qqectomy/ui/widgets/tg_chat_input_bar.dart';

import 'chat_fixture.dart';

void main() {
  test('群点名可按本地备注搜索，插入公开名，重名回退到公钥', () {
    final pk = 'ab' * 32;
    final bot = EchoContact.fromJson({
      'id': 'dm:$pk',
      'name': '私人备注',
      'local_alias': '私人备注',
      'public_name': 'Helper',
      'pubkey_hex': pk,
      'is_bot': true,
    });
    expect(mentionQuery('请@私', 3)?.query, '私');
    expect(mentionQuery('a@b', 3), isNull);
    expect(mentionQuery('/ask@He', 7)?.query, 'He');
    expect(mentionTargets({pk: bot}, '备注').single.address, 'Helper');
    expect(mentionTargets({pk: bot}, 'HEL').single.name, '私人备注');
    expect(mentionTargets({pk: bot, 'cd' * 32: bot}, '').first.address, pk);
    expect(mentionTargets({pk: null}, '').single.address, pk);
  });

  test('EchoMessage 与 EchoConversation 新交互字段解析与状态语义正确', () {
    final msg = EchoMessage.fromJson(<String, dynamic>{
      'id': 'm1',
      'conversation_id': 'dm:peer',
      'sender_id': 'me',
      'sender_name': '我',
      'body': '编辑后的正文',
      'transport': 'p2p',
      'encrypted': true,
      'outgoing': true,
      'status': 'read',
      'created_at': 1700000000,
      'reply_to_id': 'm0',
      'reply_to_sender': 'Alice',
      'reply_to_snippet': '原消息内容',
      'edited_at': 1700000010,
      'recalled': false,
      'reactions': <String, dynamic>{
        '👍': <String>['me', 'peer'],
        '🔥': <String>['peer'],
      },
    });
    expect(msg.status, MessageStatus.read);
    expect(msg.deliveryStatusLabel, '对方已读');
    expect(msg.hasReply, isTrue);
    expect(msg.isEdited, isTrue);
    expect(msg.hasReactions, isTrue);
    expect(msg.reactions['👍'], <String>['me', 'peer']);

    final conv = EchoConversation.fromJson(<String, dynamic>{
      'id': 'grp:1',
      'kind': 'group',
      'title': '研发群',
      'pinned': true,
      'archived': false,
      'unread_mentions': 2,
    });
    expect(conv.pinned, isTrue);
    expect(conv.archived, isFalse);
    expect(conv.unreadMentions, 2);
  });

  testWidgets('RichMessageText 正确渲染 Markdown、围栏代码块与一键复制按钮',
      (tester) async {
    expect(hasRichFormatting('纯文本'), isFalse);
    expect(hasRichFormatting('你好 **世界**'), isTrue);
    expect(hasRichFormatting('看看 @Alice'), isTrue);

    await tester.pumpWidget(
      MaterialApp(
        theme: buildTelegramTheme(palette: TelegramPalette.dark),
        home: const Scaffold(
          body: RichMessageText(
            text: '说明：**加粗** 与 `inline` 和 @Alice\n```dart\nprint("hi");\n```',
            style: TextStyle(fontSize: 15, color: Colors.white),
            linkColor: Colors.lightBlueAccent,
            outgoing: true,
          ),
        ),
      ),
    );

    expect(find.text('dart'), findsOneWidget);
    expect(find.text('复制'), findsOneWidget);
    expect(find.text('print("hi");'), findsOneWidget);
  });

  testWidgets('MessageBubble 渲染回复引用条、已编辑标记、已读双勾、撤回占位与表情回应',
      (tester) async {
    String? jumpedId;
    String? toggledEmoji;
    final msg = EchoMessage(
      id: 'm2',
      conversationId: 'dm:alice',
      senderId: 'me',
      senderName: '我',
      body: '收到啦',
      transport: TransportKind.p2p,
      encrypted: true,
      outgoing: true,
      status: MessageStatus.read,
      createdAt: 1700000100,
      replyToId: 'm1',
      replyToSender: 'Alice',
      replyToSnippet: '下午三点开会',
      editedAt: 1700000120,
      reactions: const <String, List<String>>{
        '👍': <String>['me', 'alice'],
      },
    );
    final recalled = EchoMessage(
      id: 'm3',
      conversationId: 'dm:alice',
      senderId: 'alice',
      senderName: 'Alice',
      body: '',
      transport: TransportKind.nostr,
      encrypted: true,
      outgoing: false,
      status: MessageStatus.sent,
      createdAt: 1700000200,
      recalled: true,
    );

    await tester.pumpWidget(
      MaterialApp(
        theme: buildTelegramTheme(palette: TelegramPalette.dark),
        home: Scaffold(
          body: Column(
            children: <Widget>[
              MessageBubble(
                message: msg,
                myPubkey: 'me',
                onTapReply: (id) => jumpedId = id,
                onToggleReaction: (e) => toggledEmoji = e,
              ),
              MessageBubble(message: recalled),
            ],
          ),
        ),
      ),
    );

    expect(find.text('Alice'), findsOneWidget);
    expect(find.text('下午三点开会'), findsOneWidget);
    expect(find.text('已编辑'), findsOneWidget);
    expect(find.text('此消息已撤回'), findsOneWidget);
    expect(find.byIcon(Icons.done_all), findsOneWidget);

    await tester.tap(find.text('下午三点开会'));
    expect(jumpedId, 'm1');
    await tester.tap(find.text('👍'));
    expect(toggledEmoji, '👍');
  });

  testWidgets('ChatPane 支持回复、编辑、群 @ 候选补全、正在输入提示与 SharedMediaPage',
      (tester) async {
    final client = ChatFixture();
    client.conversations.add(<String, dynamic>{
      'id': 'grp:dev',
      'kind': 'group',
      'title': '内核群',
      'members': <String>['11' * 32, 'aa' * 32],
      'last_message': '欢迎',
      'last_time': 10,
      'request_state': 'accepted',
    });
    client.contacts.add(<String, dynamic>{
      'id': 'dm:${'aa' * 32}',
      'name': 'AstraBot',
      'pubkey_hex': 'aa' * 32,
      'is_bot': true,
      'trust_state': 'mutual',
    });
    client.messages.add(<String, dynamic>{
      'id': 'msg_orig',
      'conversation_id': 'grp:dev',
      'sender_id': '11' * 32,
      'sender_name': '我',
      'body': '原始文本',
      'transport': 'nostr',
      'encrypted': true,
      'outgoing': true,
      'status': 'sent',
      'created_at': 10,
    });
    String? editedBody;
    client.handlers[Cmd.editMessage] = (args) {
      editedBody = args['new_body'] as String;
      return <String, dynamic>{
        ...client.messages.first,
        'body': editedBody,
        'edited_at': 20,
      };
    };
    client.handlers[Cmd.sendTyping] = (_) => <String, dynamic>{'sent': true};
    client.handlers[Cmd.listConversationMedia] = (args) {
      if (args['category'] == 'links') {
        return <Map<String, dynamic>>[
          <String, dynamic>{
            'id': 'm_link',
            'conversation_id': 'grp:dev',
            'sender_id': 'aa' * 32,
            'sender_name': 'AstraBot',
            'body': '文档 https://example.com/docs',
            'transport': 'nostr',
            'encrypted': true,
            'outgoing': false,
            'status': 'sent',
            'created_at': 12,
          },
        ];
      }
      return const <Map<String, dynamic>>[];
    };

    final ctrl = EchoController(client);
    await ctrl.bootstrap('/tmp/echo_interactions');

    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          echoCoreClientProvider.overrideWithValue(client),
          echoControllerProvider.overrideWith((_) => ctrl),
        ],
        child: MaterialApp(
          theme: buildTelegramTheme(palette: TelegramPalette.dark),
          home: const Scaffold(
            body: ChatPane(conversationId: 'grp:dev'),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    // 1. 收到 peer_typing 事件后顶栏展示正在输入
    client.events.add(<String, dynamic>{
      'type': 'peer_typing',
      'conversation_id': 'grp:dev',
      'peer_pubkey': 'aa' * 32,
      'ts': 15,
    });
    await tester.pump(const Duration(milliseconds: 200));
    expect(find.text('AstraBot 正在输入…'), findsOneWidget);

    // 2. 输入 @ 触发群成员与 Bot 候选浮层
    await tester.enterText(find.byType(TextField), '@Ast');
    await tester.pumpAndSettle();
    expect(find.text('AstraBot'), findsOneWidget);
    expect(find.text('BOT'), findsOneWidget);
    await tester.tap(find.text('AstraBot'));
    await tester.pumpAndSettle();
    expect(find.text('@AstraBot '), findsOneWidget);

    // 3. 点击气泡弹出快捷表情条与编辑菜单
    await tester.tap(find.text('原始文本'));
    await tester.pumpAndSettle();
    expect(find.text('👍'), findsOneWidget);
    expect(find.text('编辑'), findsOneWidget);
    await tester.tap(find.text('编辑'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField), '修改后的文本');
    await tester.pump();
    await tester.tap(find.byIcon(Icons.check_rounded));
    await tester.pumpAndSettle();
    expect(editedBody, '修改后的文本');

    // 4. SharedMediaPage 展示 5 个媒体分类 Tab 并加载链接
    await tester.pumpWidget(
      ProviderScope(
        key: UniqueKey(),
        child: MaterialApp(
          theme: buildTelegramTheme(palette: TelegramPalette.dark),
          home: SharedMediaPage(
            ctrl: ctrl,
            conversation: ctrl.conversations.first,
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text('图片'), findsOneWidget);
    expect(find.text('视频'), findsOneWidget);
    expect(find.text('语音'), findsOneWidget);
    expect(find.text('文件'), findsOneWidget);
    expect(find.text('链接'), findsOneWidget);
    await tester.tap(find.text('链接'));
    await tester.pumpAndSettle();
    expect(find.text('https://example.com/docs'), findsOneWidget);

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('ChatsTab 置顶排序与归档折叠行正常工作', (tester) async {
    final client = ChatFixture();
    client.conversations.addAll(<Map<String, dynamic>>[
      <String, dynamic>{
        'id': 'dm:normal',
        'title': '普通会话',
        'last_message': 'hi',
        'last_time': 200,
        'pinned': false,
        'archived': false,
      },
      <String, dynamic>{
        'id': 'dm:pinned',
        'title': '置顶会话',
        'last_message': 'top',
        'last_time': 100,
        'pinned': true,
        'archived': false,
      },
      <String, dynamic>{
        'id': 'dm:arch',
        'title': '归档会话',
        'last_message': 'old',
        'last_time': 50,
        'pinned': false,
        'archived': true,
      },
    ]);
    final ctrl = EchoController(client);
    await ctrl.bootstrap('/tmp/echo_pin_archive');

    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          echoCoreClientProvider.overrideWithValue(client),
          echoControllerProvider.overrideWith((_) => ctrl),
        ],
        child: MaterialApp(
          theme: buildTelegramTheme(palette: TelegramPalette.dark),
          home: const HomeShell(),
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.text('已归档对话 (1)'), findsOneWidget);
    expect(find.text('置顶会话'), findsOneWidget);
    expect(find.text('普通会话'), findsOneWidget);
    // 置顶会话虽然时间更早（100 < 200），仍排在普通会话上方
    final pinnedY = tester.getTopLeft(find.text('置顶会话')).dy;
    final normalY = tester.getTopLeft(find.text('普通会话')).dy;
    expect(pinnedY, lessThan(normalY));

    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('毛玻璃无描边、发送圆角箭头、顶栏随主题与气泡入场动效不被重建打断',
      (tester) async {
    // 1. 毛玻璃走统一 GlassBlurBackdrop 且无描边
    await tester.pumpWidget(
      MaterialApp(
        theme: buildTelegramTheme(palette: TelegramPalette.dark),
        home: const Scaffold(
          body: GlassSurface.capsule(child: Text('glass')),
        ),
      ),
    );
    expect(find.byType(GlassBlurBackdrop), findsOneWidget);
    expect(
      find.descendant(
        of: find.byType(GlassSurface),
        matching: find.byType(CustomPaint),
      ),
      findsNothing,
    );

    // 2. 发送按钮展示圆角箭头
    final ctl = TextEditingController(text: 'hello');
    await tester.pumpWidget(
      MaterialApp(
        theme: buildTelegramTheme(palette: TelegramPalette.dark),
        home: Scaffold(
          body: TgChatInputBar(
            controller: ctl,
            hasText: true,
            sending: false,
            recording: false,
            onSend: () {},
            onPickAttachment: () {},
            onToggleVoice: () {},
            onCancelVoice: () {},
            onClearPendingFile: () {},
            onToggleStickers: () {},
          ),
        ),
      ),
    );
    expect(find.byIcon(Icons.arrow_upward_rounded), findsOneWidget);
    ctl.dispose();

    // 3. 主题切换与强调色切换同步更新标题栏颜色
    final purpleLight = resolveThemePalette(
      themeId: 'tinted_purple',
      dark: false,
    );
    final greenAccent = resolveThemePalette(
      themeId: 'day_night',
      dark: true,
      accentOverride: const Color(0xFF34C759),
    );
    expect(purpleLight.bgHeader, isNot(const Color(0xFFFFFFFF)));
    expect(greenAccent.bgHeader, isNot(TelegramPalette.dark.bgHeader));

    await tester.pumpWidget(
      MaterialApp(
        theme: buildTelegramTheme(palette: purpleLight),
        home: const Scaffold(body: TgActionBar(title: '设置')),
      ),
    );
    await tester.pumpAndSettle();
    final container = tester.widget<AnimatedContainer>(
      find.byKey(const ValueKey<String>('tg-action-normal')),
    );
    expect((container.decoration as BoxDecoration?)?.color, purpleLight.bgHeader);

    // 4. BubbleEntrance 首帧启动后，次帧父组件传入 animate=false 不掐断正在进行的动效
    final flag = ValueNotifier<bool>(true);
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: ValueListenableBuilder<bool>(
            valueListenable: flag,
            builder: (_, animate, _) => BubbleEntrance(
              key: const ValueKey<String>('be-test'),
              animate: animate,
              child: const Text('新消息'),
            ),
          ),
        ),
      ),
    );
    await tester.pump(const Duration(milliseconds: 50));
    flag.value = false;
    await tester.pump(const Duration(milliseconds: 50));
    expect(
      find.descendant(
        of: find.byType(BubbleEntrance),
        matching: find.byType(SizeTransition),
      ),
      findsOneWidget,
    );
    expect(
      find.descendant(
        of: find.byType(BubbleEntrance),
        matching: find.byType(SlideTransition),
      ),
      findsOneWidget,
    );
    await tester.pumpAndSettle();
    flag.dispose();

    // 5. SearchFieldBox 聚焦时绝不继承主题彩色描边
    final sCtl = TextEditingController();
    final sFocus = FocusNode();
    await tester.pumpWidget(
      MaterialApp(
        theme: buildTelegramTheme(palette: TelegramPalette.dark),
        home: Scaffold(
          body: SearchFieldBox(controller: sCtl, focusNode: sFocus),
        ),
      ),
    );
    final dec = tester.widget<TextField>(find.byType(TextField)).decoration!;
    expect(dec.focusedBorder, InputBorder.none);
    expect(dec.enabledBorder, InputBorder.none);
    sCtl.dispose();
    sFocus.dispose();
  });
}
