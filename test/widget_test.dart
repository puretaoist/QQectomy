import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:qqectomy/api/echo_controller.dart';
import 'package:qqectomy/api/echo_models.dart';
import 'package:qqectomy/ffi/cmd.dart';
import 'package:qqectomy/ffi/echo_core_client.dart';
import 'package:qqectomy/ui/pages/appearance_settings_page.dart';
import 'package:qqectomy/ui/pages/chat_pane.dart';
import 'package:qqectomy/ui/pages/contacts_page.dart';
import 'package:qqectomy/ui/pages/home_shell.dart';
import 'package:qqectomy/ui/pages/my_profile_page.dart';
import 'package:qqectomy/ui/pages/settings_page.dart';
import 'package:qqectomy/ui/prefs/ui_prefs.dart';
import 'package:qqectomy/ui/theme/telegram_theme.dart';
import 'package:qqectomy/ui/widgets/chat_search_bar.dart';
import 'package:qqectomy/ui/widgets/conversation_row.dart';
import 'package:qqectomy/ui/widgets/glass_surface.dart';
import 'package:qqectomy/ui/widgets/main_tab_bar.dart';
import 'package:qqectomy/ui/widgets/media_viewers.dart';
import 'package:qqectomy/ui/widgets/message_requests_banner.dart';
import 'package:qqectomy/ui/widgets/telegram_list_item.dart';
import 'package:qqectomy/ui/widgets/tg_chat_header.dart';
import 'package:qqectomy/ui/widgets/tg_chat_input_bar.dart';

import 'chat_fixture.dart';

Future<EchoController> _mountHome(
    WidgetTester tester, ChatFixture client) async {
  final controller = EchoController(client);
  await controller.bootstrap('/tmp/home-sync');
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
  return controller;
}

void main() {
  testWidgets('通用弹窗保留取消、禁用与危险操作确认', (tester) async {
    bool? result;
    var enabled = false;
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: Builder(
            builder: (context) => TextButton(
              onPressed: () async {
                result = await showDialog<bool>(
                  context: context,
                  builder: (dialog) => AlertDialog(
                    actions: tgDialogActions(
                      dialog,
                      '确认删除',
                      enabled: enabled,
                      danger: true,
                    ),
                  ),
                );
              },
              child: const Text('打开'),
            ),
          ),
        ),
      ),
    );
    Future<void> tap(String label) async {
      await tester.tap(find.text(label));
      await tester.pumpAndSettle();
    }

    await tap('打开');
    final confirm = tester.widget<FilledButton>(find.byType(FilledButton));
    expect(confirm.onPressed, isNull);
    await tap('取消');
    expect(result, isFalse);
    enabled = true;
    await tap('打开');
    await tap('确认删除');
    expect(result, isTrue);
  });

  testWidgets('首页先展示问号、排序和角标，迟到的旧快照和重复消息不回滚', (tester) async {
    final client = ChatFixture();
    final alice = <String, dynamic>{
      'id': 'dm:alice',
      'kind': 'direct',
      'title': 'Alice',
      'last_time': 1,
    };
    client.conversations.addAll([
      {'id': 'dm:bob', 'title': 'Bob', 'last_time': 2},
      alice,
    ]);
    final controller = await _mountHome(tester, client);
    final rows = find.byType(ConversationRow);
    void checkPreview() {
      expect(tester.widget<ConversationRow>(rows.first).conversation.id,
          'dm:alice');
      expect(find.descendant(of: rows.first, matching: find.text('?')),
          findsOneWidget);
      expect(find.descendant(of: rows.first, matching: find.text('1')),
          findsOneWidget);
      expect(tester.widget<MainTabBar>(find.byType(MainTabBar)).unreadTotal, 1);
    }

    final slow = Completer<List<Map<String, dynamic>>>();
    client.handlers[Cmd.listConversations] = (_) => slow.future;
    final message = <String, dynamic>{
      'id': 'q1',
      'conversation_id': 'dm:alice',
      'created_at': 10,
      'body': '?',
      'outgoing': false,
    };
    final event = {'type': 'new_message', 'message': message};
    client.messages.add(message);
    client.events.addAll([event, event]);
    await tester.pump(const Duration(milliseconds: 450));
    await tester.pump();
    checkPreview();
    client.conversations[1] = {
      ...alice,
      'last_time': 10,
      'last_message': '?',
      'unread_count': 1,
    };
    client.handlers[Cmd.listConversations] = (_) => client.conversations;
    slow.complete(client.conversations);
    await tester.pump();
    final stale = {'type': 'conversation_updated', 'conversation': alice};
    client.events.addAll([stale, event, stale]);
    await tester.pump(const Duration(milliseconds: 450));
    await tester.pump();
    checkPreview();
    expect(controller.messagesOf('dm:alice'), hasLength(1));
    final own = {...message, 'id': 'q2', 'outgoing': true, 'body': '收到'};
    client.messages.add(own);
    client.conversations[1] = {
      ...client.conversations[1],
      'last_message': '收到'
    };
    client.events.addAll([
      {'type': 'new_message', 'message': own},
      {'type': 'conversation_updated', 'conversation': client.conversations[1]},
    ]);
    await tester.pump(const Duration(milliseconds: 450));
    await tester.pump();
    expect(find.descendant(of: rows.first, matching: find.text('收到')),
        findsOneWidget);
    expect(tester.widget<MainTabBar>(find.byType(MainTabBar)).unreadTotal, 1);
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('首页恢复前台刷新列表，静音和消息请求不计入底栏', (tester) async {
    final client = ChatFixture();
    await _mountHome(tester, client);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
    client.conversations.addAll([
      {'id': 'dm:quiet', 'title': 'Quiet', 'muted': true, 'unread_count': 4},
      {
        'id': 'dm:pending',
        'title': 'Request',
        'request_state': 'pending_in',
        'unread_count': 3
      },
      {'id': 'dm:alice', 'title': 'Alice', 'unread_count': 2, 'last_time': 8},
    ]);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pump();
    await tester.pump();
    expect(find.byType(MessageRequestsBanner), findsOneWidget);
    expect(find.byType(ConversationRow), findsNWidgets(2));
    expect(tester.widget<MainTabBar>(find.byType(MainTabBar)).unreadTotal, 2);
    await tester.pumpWidget(const SizedBox.shrink());
  });

  test('classifyMediaKind 正确区分图片/视频/语音/通用附件', () {
    expect(classifyMediaKind('photo.webp'), MediaKind.image);
    expect(classifyMediaKind('clip.mkv'), MediaKind.video);
    expect(classifyMediaKind('voice_123.m4a'), MediaKind.audio);
    expect(classifyMediaKind('doc.pdf'), MediaKind.file);
  });

  testWidgets('HomeShell 展示 Telegram 4 槽悬浮胶囊、双通道状态与 Nostr/邮箱路由发送', (
    WidgetTester tester,
  ) async {
    final fakeClient = ChatFixture();
    final ctrl = EchoController(fakeClient);
    await ctrl.bootstrap('/tmp/echo_test');

    await tester.pumpWidget(
      ProviderScope(
        overrides: [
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

    fakeClient.handlers[Cmd.sendMessage] =
        (args) => fakeClient.sent(args, 'email');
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

    final composer = find.byType(TgChatInputBar);
    final field =
        find.descendant(of: composer, matching: find.byType(TextField));
    final lastMessage = find.descendant(
      of: find.byType(ChatPane),
      matching: find.text('大文件通过 QQ 邮箱兜底'),
    );
    final initialTop = tester.getTopLeft(composer).dy;
    final initialWidth = tester.getSize(field).width;
    await tester.enterText(field, '第一行\n第二行\n第三行\n第四行');
    await tester.pumpAndSettle();
    final expandedTop = tester.getTopLeft(composer).dy;
    expect(expandedTop, lessThan(initialTop));
    expect(tester.getBottomLeft(lastMessage).dy, lessThan(expandedTop));
    expect(tester.getSize(field).width, greaterThan(initialWidth));
    await tester.enterText(field, '');
    await tester.pumpAndSettle();
    expect(tester.getTopLeft(composer).dy, closeTo(initialTop, 1));

    // 5. 切到「设置」与「我的」槽，验证各页无报错且 P2P 不再提供 UI 开关
    await tester.tap(find.text('设置'));
    await tester.pumpAndSettle();
    expect(find.text('外观与主题'), findsOneWidget);
    expect(find.text('启用 P2P 端到端直连'), findsNothing);

    // 6. 验证 P2P 默认开启且代理策略仍自动禁连
    expect(ctrl.p2pStatus.enabled, isTrue);
    expect(ctrl.p2pStatus.blockedByProxy, isFalse);

    fakeClient.handlers[Cmd.setNostrProxy] = (args) {
      fakeClient.handlers[Cmd.getNostrProxy] = (_) => args;
      fakeClient.handlers[Cmd.getP2pStatus] =
          (_) => {'enabled': true, 'blocked_by_proxy': true};
    };
    await ctrl.setNostrProxy('http://127.0.0.1:7890');
    expect(ctrl.p2pStatus.blockedByProxy, isTrue);

    expect(TransportKind.fromWire('p2p'), TransportKind.p2p);

    await tester.tap(find.text('我的'));
    await tester.pumpAndSettle();
    expect(find.text('我的 Nostr 名片（扫码加我）'), findsOneWidget);
    expect(find.text('设置头像'), findsOneWidget);
    fakeClient.handlers[Cmd.setAvatar] =
        (_) => fakeClient.identity['avatar_sha256'] = 'ab' * 32;
    fakeClient.handlers[Cmd.clearAvatar] =
        (_) => fakeClient.identity.remove('avatar_sha256');
    await ctrl.setAvatarFromBytes(<int>[137, 80, 78, 71]);
    await tester.pumpAndSettle();
    expect(ctrl.identity!.avatarSha256, isNotNull);
    expect(find.text('更换头像'), findsOneWidget);
    await ctrl.clearAvatar();
    await tester.pumpAndSettle();
    expect(ctrl.identity!.avatarSha256, isNull);
    expect(find.text('设置头像'), findsOneWidget);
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
    fakeClient.handlers[Cmd.exportNsec] =
        (_) => throw const EchoCoreException('需要确认');
    await expectLater(
      ctrl.exportNsec(confirm: false),
      throwsA(isA<EchoCoreException>()),
    );
    expect(fakeClient.calls.last.args['confirm'], isFalse);
    fakeClient.handlers[Cmd.exportNsec] = (_) => {'nsec': 'nsec1test'};
    final nsec = await ctrl.exportNsec(confirm: true);
    expect(nsec.startsWith('nsec1'), isTrue);

    expect(fakeClient.calls.last.args['confirm'], isTrue);
    final firstPk = ctrl.identity!.pubkeyHex;
    final first = Map<String, dynamic>.of(fakeClient.identity);
    fakeClient.handlers[Cmd.createAccount] = (args) {
      fakeClient.identity.addAll({...args, 'pubkey_hex': '22' * 32});
      fakeClient.handlers[Cmd.listAccounts] = (_) => {
            'accounts': [first, fakeClient.identity]
          };
    };
    fakeClient.handlers[Cmd.switchAccount] =
        (args) => fakeClient.identity.addAll(first);
    await ctrl.createAccount(displayName: '工作小号', localNote: '测试隔离');
    expect(ctrl.accounts.length, 2);
    expect(ctrl.identity!.displayName, '工作小号');
    await ctrl.switchAccount(firstPk);
    expect(ctrl.identity!.pubkeyHex, firstPk);

    fakeClient.handlers[Cmd.setAppLockPin] =
        (_) => fakeClient.identity['app_lock_enabled'] = true;
    fakeClient.handlers[Cmd.clearAppLockPin] =
        (_) => fakeClient.identity['app_lock_enabled'] = false;
    fakeClient.handlers[Cmd.verifyAppLockPin] = (_) => {'verified': false};
    await ctrl.setAppLockPin('135790');
    expect(ctrl.appLockEnabled, isTrue);
    expect(await ctrl.unlockAppWithPin('000000'), isFalse);
    fakeClient.handlers[Cmd.verifyAppLockPin] = (_) => {'verified': true};
    expect(await ctrl.unlockAppWithPin('135790'), isTrue);
    await ctrl.clearAppLockPin('135790');
    expect(ctrl.appLockEnabled, isFalse);

    fakeClient.handlers[Cmd.exportAccountBackup] = (_) => {'version': 1};
    final bak = await ctrl.exportAccountBackup(passphrase: 'Strong#Pass1');
    expect(bak.version, 1);

    // 8. 验证文件传输助手、联系人本地备注更新、群成员含自己一致计数与退群
    fakeClient.handlers[Cmd.openSavedMessages] = (_) => {'id': 'self:$firstPk'};
    final saved = await ctrl.openSavedMessages();
    expect(saved.isSavedMessages, isTrue);

    fakeClient.handlers[Cmd.upsertDirectChat] =
        (_) => throw const EchoCoreException('不能添加自己');
    await expectLater(
      ctrl.upsertDirectChat(name: '自己', npubOrHex: ctrl.identity!.pubkeyHex),
      throwsA(isA<EchoCoreException>()),
    );

    final group = <String, dynamic>{'id': 'grp:test', 'kind': 'group'};
    fakeClient.handlers.addAll({
      Cmd.createGroupChat: (args) {
        group.addAll({
          'title': args['title'],
          'members': [firstPk, ...args['members'] as List<String>],
        });
        fakeClient.conversations.add(group);
        return group;
      },
      Cmd.renameGroup: (args) => group['title'] = args['title'],
      Cmd.setGroupAvatar: (_) => group['avatar_sha256'] = 'cd' * 32,
      Cmd.clearGroupAvatar: (_) => group.remove('avatar_sha256'),
      Cmd.leaveGroup: (_) => throw const EchoCoreException('群主不能退群'),
      Cmd.disbandGroup: (_) => group['left_or_removed'] = true,
      Cmd.updateContact: (args) => fakeClient.contacts.single.addAll({
            'name': args['local_alias'],
            'favorite': args['favorite'],
          }),
    });
    final grp = await ctrl.createGroupChat(
      title: '测试小群',
      members: <String>['aa' * 32, 'friend@qq.com'],
    );
    expect(grp.members.length, 3); // 含群主自己 + 2 成员
    await ctrl.renameGroup(grp.id, '改名后小群');
    await ctrl.setGroupAvatarFromBytes(grp.id, <int>[137, 80, 78, 71]);
    expect(
      ctrl.conversations.firstWhere((c) => c.id == grp.id).avatarSha256,
      isNotNull,
    );
    await ctrl.clearGroupAvatar(grp.id);
    expect(
      ctrl.conversations.firstWhere((c) => c.id == grp.id).avatarSha256,
      isNull,
    );
    await expectLater(
      ctrl.leaveGroup(grp.id),
      throwsA(isA<EchoCoreException>()),
    );
    await ctrl.disbandGroup(grp.id);
    expect(
      ctrl.conversations.firstWhere((c) => c.id == grp.id).leftOrRemoved,
      isTrue,
    );

    final alice = ctrl.contacts.firstWhere((c) => c.id == conv.id);
    await ctrl.updateContact(
        id: alice.id, localAlias: 'Alice 备注', favorite: true);
    final aliceAfter = ctrl.contacts.firstWhere((c) => c.id == conv.id);
    expect(aliceAfter.name, 'Alice 备注');
    expect(aliceAfter.favorite, isTrue);
  });

  testWidgets('聊天顶栏右上角三点菜单正常展开且不被压扁裁切', (WidgetTester tester) async {
    RoutePreference? picked;
    await tester.pumpWidget(
      MaterialApp(
        theme: buildTelegramTheme(palette: TelegramPalette.dark),
        home: Scaffold(
          body: Align(
            alignment: Alignment.topCenter,
            child: TgChatHeader(
              title: 'Alice',
              subtitle: 'P2P 直连 · 28ms',
              isGroup: false,
              avatarCorners: 18,
              currentRoute: RoutePreference.auto,
              onStartSearch: () {},
              onShowInfo: () {},
              onSelectRoute: (r) => picked = r,
            ),
          ),
        ),
      ),
    );

    await tester.tap(find.byIcon(Icons.more_vert_rounded));
    await tester.pumpAndSettle();

    expect(tester.takeException(), isNull);
    final infoItem = find.text('会话与加密信息');
    final routeItem = find.text('通道：${RoutePreference.forceNostr.label}');
    expect(infoItem, findsOneWidget);
    expect(routeItem, findsOneWidget);
    // 浮窗调用统一毛玻璃模糊且按自然宽度展开，不被 46×46 按钮锁死
    final menuGlass = find.ancestor(
      of: infoItem,
      matching: find.byType(GlassSurface),
    );
    expect(menuGlass, findsOneWidget);
    expect(
      find.descendant(of: menuGlass, matching: find.byType(BackdropFilter)),
      findsOneWidget,
    );
    expect(tester.getSize(menuGlass).width, greaterThan(160));

    await tester.tap(routeItem);
    await tester.pumpAndSettle();
    expect(picked, RoutePreference.forceNostr);
  });

  testWidgets('聊天内搜索按 Telegram 规范展开宽搜索框、保留上下文并支持上下跳转与列表视图',
      (WidgetTester tester) async {
    final spans = buildHighlightSpans(
      text: '明天下午 3 点在 Report.PDF 开会',
      query: '明天 pdf',
      baseStyle: const TextStyle(color: Colors.white),
      highlightBg: Colors.amber,
      highlightFg: Colors.black,
    );
    expect(spans.length, greaterThanOrEqualTo(4));

    final searchCtl = TextEditingController();
    final searchFocus = FocusNode();
    addTearDown(() {
      searchCtl.dispose();
      searchFocus.dispose();
    });

    await tester.pumpWidget(
      MaterialApp(
        theme: buildTelegramTheme(palette: TelegramPalette.dark),
        home: Scaffold(
          body: SizedBox(
            width: 400,
            child: Column(
              children: <Widget>[
                TgChatHeader(
                  title: 'Alice',
                  subtitle: '',
                  isGroup: false,
                  avatarCorners: 18,
                  currentRoute: RoutePreference.auto,
                  onBack: () {},
                  onStartSearch: () {},
                  onExitSearch: () {},
                  searching: true,
                  searchController: searchCtl,
                  searchFocus: searchFocus,
                ),
                TgChatSearchBottomBar(
                  query: '开会',
                  loading: false,
                  totalHits: 3,
                  currentIndex: 0,
                  listMode: false,
                  onPrevOlder: () {},
                  onNextNewer: null,
                  onToggleListMode: () {},
                ),
              ],
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    // 搜索态铺满右侧空间：400 - leftBound(58) - rightPad(6) = 336dp，输入框远超旧版被挤占后的宽度
    expect(tester.getSize(find.byType(TextField)).width, greaterThan(260));
    expect(find.text('1 / 3'), findsOneWidget);
    expect(find.text('列表视图'), findsOneWidget);
    expect(find.byIcon(Icons.keyboard_arrow_up_rounded), findsOneWidget);
    expect(find.byIcon(Icons.keyboard_arrow_down_rounded), findsOneWidget);
  });

  testWidgets('设置页目录式子页跳转与原地搜索过滤、联系人页分组与 P2P 在线态正常渲染',
      (WidgetTester tester) async {
    final fakeClient = ChatFixture();
    final alicePk = 'aa' * 32;
    fakeClient.contacts.add(<String, dynamic>{
      'id': 'dm:$alicePk',
      'name': 'Alice',
      'public_name': 'Alice',
      'local_alias': '',
      'pubkey_hex': alicePk,
      'trust_state': 'mutual',
      'favorite': true,
    });
    fakeClient.handlers[Cmd.getP2pStatus] = (_) => <String, dynamic>{
          'enabled': true,
          'nat_type': 'cone',
          'active_peers': <Map<String, dynamic>>[
            <String, dynamic>{
              'peer_pubkey': alicePk,
              'session_id': 'sid1',
              'remote_addr': '192.168.1.8:40000',
              'connected': true,
              'last_seen_at': 1700000000,
              'path_kind': 'lan',
              'rtt_ms': 24,
            },
          ],
        };
    final ctrl = EchoController(fakeClient);
    await ctrl.bootstrap('/tmp/tg_settings_contacts');

    // 1. 设置页：目录式呈现 + 搜索过滤 + 点击进入数据与存储子页
    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          echoCoreClientProvider.overrideWithValue(fakeClient),
          echoControllerProvider.overrideWith((_) => ctrl),
        ],
        child: MaterialApp(
          theme: buildTelegramTheme(palette: TelegramPalette.dark),
          home: const Scaffold(body: SettingsPage()),
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.text('Nostr 中继与代理'), findsOneWidget);
    expect(find.text('数据与存储'), findsOneWidget);
    await tester.tap(find.byTooltip('搜索设置'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField), '存储');
    await tester.pumpAndSettle();
    expect(find.text('数据与存储'), findsOneWidget);
    expect(find.text('聊天外观与壁纸'), findsNothing);

    await tester.tap(find.text('数据与存储'));
    await tester.pumpAndSettle();
    expect(find.text('媒体缓存占用'), findsOneWidget);

    // 2. 联系人页：分组卡片、原地搜索与无异常渲染
    String? openedId;
    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          echoCoreClientProvider.overrideWithValue(fakeClient),
          echoControllerProvider.overrideWith((_) => ctrl),
        ],
        child: MaterialApp(
          key: const ValueKey<String>('contacts-test-app'),
          theme: buildTelegramTheme(palette: TelegramPalette.dark),
          home: Scaffold(
            body: ContactsPage(
              onOpenConversation: (id) => openedId = id,
              onAddDirect: () {},
              onCreateGroup: () {},
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.text('新建加密小群'), findsOneWidget);
    expect(find.text('星标联系人'), findsOneWidget);
    expect(find.text('Alice'), findsOneWidget);
    expect(find.text('P2P 直连 · 24ms'), findsOneWidget);
    await tester.tap(find.text('Alice'));
    await tester.pumpAndSettle();
    expect(openedId, 'dm:$alicePk');
  });

  testWidgets('外观与主题页支持 8 套主题卡片切换、暗纹样式切换与旧配置兼容反序列化',
      (WidgetTester tester) async {
    // 1. 旧版 ui_prefs.json 向后兼容 + 新字段完整往返
    final legacy = UiPrefs.fromJson(<String, dynamic>{
      'dark': false,
      'accentId': 'violet',
      'wallpaperId': 'dusk',
    });
    expect(legacy.themeId, 'day_night');
    expect(legacy.bubbleGradient, isTrue);
    expect(legacy.wallpaperPattern, 'doodle');
    expect(legacy.dark, isFalse);

    final full = legacy.copyWith(
      themeId: 'amoled',
      wallpaperPattern: 'stars',
      wallpaperPatternOpacity: 0.7,
      wallpaperBlur: 6.0,
    );
    final roundtrip = UiPrefs.fromJson(full.toJson());
    expect(roundtrip.themeId, 'amoled');
    expect(roundtrip.wallpaperPattern, 'stars');
    expect(roundtrip.wallpaperPatternOpacity, 0.7);
    expect(roundtrip.wallpaperBlur, 6.0);

    // 2. 主题页实时预览、切换「极夜纯黑」与「星空」暗纹
    final container = ProviderContainer();
    addTearDown(() async {
      container.dispose();
      await tester.binding.setSurfaceSize(null);
    });
    await tester.binding.setSurfaceSize(const Size(800, 1400));

    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: MaterialApp(
          theme: buildTelegramTheme(palette: TelegramPalette.dark),
          home: const AppearanceSettingsPage(),
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.text('精选主题'), findsOneWidget);
    expect(find.text('极夜纯黑'), findsOneWidget);
    await tester.tap(find.text('极夜纯黑'));
    await tester.pumpAndSettle();
    expect(container.read(uiPrefsProvider).themeId, 'amoled');
    expect(container.read(uiPrefsProvider).wallpaperId, 'midnight');
    expect(TelegramColors.bgApp, const Color(0xFF000000));

    await tester.tap(find.text('星际'));
    await tester.pumpAndSettle();
    expect(container.read(uiPrefsProvider).wallpaperPattern, 'space');

    await tester.tap(find.text('森系'));
    await tester.pumpAndSettle();
    expect(container.read(uiPrefsProvider).wallpaperPattern, 'botanical');
  });
}
