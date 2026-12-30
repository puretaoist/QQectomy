import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:qqectomy/api/echo_controller.dart';
import 'package:qqectomy/ffi/cmd.dart';
import 'chat_fixture.dart';

Map<String, dynamic> _msg(
  String id,
  String cid,
  int ts,
  String body, {
  bool outgoing = false,
  String status = 'sent',
}) =>
    {
      'id': id,
      'conversation_id': cid,
      'sender_id': outgoing ? 'me' : 'peer',
      'sender_name': outgoing ? '我' : '好友',
      'body': body,
      'transport': 'nostr',
      'encrypted': true,
      'outgoing': outgoing,
      'status': status,
      'created_at': ts,
    };

void main() {
  testWidgets('收贴纸不阻塞消息显示，面板打开才合并刷新收藏', (tester) async {
    final client = ChatFixture();
    const cid = 'dm:alice';
    client.conversations.add({'id': cid, 'title': 'Alice'});
    var calls = 0;
    client.handlers[Cmd.listStickers] = (_) {
      calls++;
      return <dynamic>[];
    };
    final controller = EchoController(client);
    await controller.bootstrap('/tmp/sticker-events');
    void incoming(String id) {
      client.events.add({
        'type': 'new_message',
        'message': {
          ..._msg(id, cid, 1, ''),
          'attachment_name': 'sticker_${'a' * 64}.webp',
          'attachment_path': 'fixture.webp',
        },
      });
    }

    incoming('a');
    await tester.pump(const Duration(milliseconds: 150));
    expect(controller.messagesOf(cid).single.id, 'a');
    expect(calls, 0);
    controller.attachStickerPanel();
    await tester.pump();
    expect(calls, 1);
    incoming('c');
    incoming('b');
    await tester.pump(const Duration(milliseconds: 180));
    expect(controller.messagesOf(cid).map((m) => m.id), ['a', 'b', 'c']);
    expect(calls, 1);
    await tester.pump(const Duration(milliseconds: 400));
    expect(calls, 2);
    controller.detachStickerPanel();
    controller.dispose();
  });

  testWidgets('导入非活动账号保留消息窗口，覆盖备份时清空窗口', (tester) async {
    const cid = 'dm:alice';
    final client = ChatFixture();
    client.conversations.add({'id': cid, 'title': 'Alice'});
    client.messages.add(_msg('one', cid, 1, '你好'));
    client.handlers[Cmd.importAccount] = (_) => {'ok': true};
    client.handlers[Cmd.importAccountBackup] = (_) => {'ok': true};
    final controller = EchoController(client);
    await controller.bootstrap('/tmp/import');
    await controller.openConversation(cid);
    await controller.importAccount(nsec: 'fixture', switchImmediately: false);
    expect(controller.messagesOf(cid).single.id, 'one');
    await controller.importAccountBackup(
      filePath: 'fixture',
      passphrase: 'fixture',
      switchImmediately: false,
      overwriteExisting: true,
    );
    expect(controller.messagesOf(cid), isEmpty);
    controller.dispose();
  });

  testWidgets('切换账号后忽略上一账号的在途列表查询', (tester) async {
    final client = ChatFixture();
    final controller = EchoController(client);
    await controller.bootstrap('/tmp/account-resume');
    final slow = Completer<List<Map<String, dynamic>>>();
    client.handlers[Cmd.listConversations] = (_) => slow.future;
    final sync = controller.resumeSync();
    await tester.pump();
    client.handlers[Cmd.switchAccount] = (args) {
      client.identity['pubkey_hex'] = args['pubkey_hex'];
      return client.identity;
    };
    client.handlers[Cmd.listConversations] = (_) => [
          {'id': 'dm:new', 'title': 'New'},
        ];
    await controller.switchAccount('22' * 32);
    slow.complete([
      {'id': 'dm:old', 'title': 'Old'}
    ]);
    await sync;
    expect(controller.conversations.single.id, 'dm:new');
    controller.dispose();
  });

  testWidgets('并发补收只做一次，旧查询返回时保留实时消息和新回执', (tester) async {
    final client = ChatFixture();
    const cid = 'dm:alice';
    client.conversations.add({'id': cid, 'title': 'Alice'});
    final initial = _msg('sent', cid, 1, '发送', outgoing: true);
    client.messages.add(initial);
    client.handlers[Cmd.listRelays] = (_) => [
          {'url': 'wss://one.example.org', 'enabled': true, 'connected': false},
        ];
    client.handlers[Cmd.getEmailConfig] = (_) => {'enabled': true};
    client.handlers[Cmd.reconnectRelays] = (_) => throw StateError('offline');
    client.handlers[Cmd.syncEmailNow] = (_) => {'ok': true};
    final controller = EchoController(client);
    await controller.bootstrap('/tmp/foreground');
    controller.setPrimaryConversation(cid);
    controller.updateConversationVisibility(
      conversationId: cid,
      appInForeground: true,
      atBottom: true,
    );
    await controller.openConversation(cid);
    final slow = Completer<List<Map<String, dynamic>>>();
    client.handlers[Cmd.listMessages] = (_) => slow.future;
    final first = controller.resumeSync();
    final second = controller.resumeSync();
    await tester.pump();
    client.events.addAll([
      {'type': 'new_message', 'message': _msg('new', cid, 2, '?')},
      {
        'type': 'message_updated',
        'message': {...initial, 'status': 'delivered'}
      },
    ]);
    await tester.pump(const Duration(milliseconds: 450));
    slow.complete([initial]);
    await tester.pump();
    await Future.wait([first, second]);
    final window = controller.messagesOf(cid);
    expect(window.map((m) => m.id), ['sent', 'new']);
    expect(window.first.status.name, 'delivered');
    expect(
        client.calls.where((c) => c.cmd == Cmd.reconnectRelays), hasLength(1));
    expect(client.calls.where((c) => c.cmd == Cmd.syncEmailNow), hasLength(1));
    controller.dispose();
  });

  testWidgets('迟到的会话快照不会恢复已读角标', (tester) async {
    final client = ChatFixture();
    const cid = 'dm:alice';
    final unread = <String, dynamic>{
      'id': cid,
      'title': 'Alice',
      'last_time': 10,
      'unread_count': 1,
    };
    client.conversations.add(unread);
    client.messages.add(_msg('m1', cid, 10, '?'));
    final controller = EchoController(client);
    await controller.bootstrap('/tmp/old-snapshot');
    controller.setPrimaryConversation(cid);
    await controller.openConversation(cid);
    final slow = Completer<List<Map<String, dynamic>>>();
    client.handlers[Cmd.listConversations] = (_) => slow.future;
    client.events.add({'type': 'conversation_updated', 'conversation': unread});
    await tester.pump(const Duration(milliseconds: 450));
    controller.updateConversationVisibility(
      conversationId: cid,
      appInForeground: true,
      atBottom: true,
      renderedMessageId: 'm1',
    );
    await tester.pump();
    expect(controller.conversations.single.unreadCount, 0);
    slow.complete([unread]);
    client.handlers[Cmd.listConversations] = (_) => client.conversations;
    await tester.pump();
    expect(controller.conversations.single.unreadCount, 0);
    controller.dispose();
  });

  testWidgets('同秒分页与并发新消息、回执合并', (tester) async {
    final client = ChatFixture();
    final cid = 'dm:alice';
    for (var i = 0; i < 121; i++) {
      client.messages.add(
        _msg('m${i.toString().padLeft(3, '0')}', cid, 100, 'b$i'),
      );
    }
    final controller = EchoController(client);
    await controller.bootstrap('/tmp/pagination');
    controller.updateConversationVisibility(
      conversationId: cid,
      appInForeground: true,
      atBottom: true,
    );
    await controller.openConversation(cid);
    var pages = 1;
    while (await controller.loadOlderMessages(cid)) {
      pages++;
    }
    final ids = controller.messagesOf(cid).map((m) => m.id).toList();
    expect(ids.length, 121);
    expect(
      ids.toSet(),
      {for (var i = 0; i < 121; i++) 'm${i.toString().padLeft(3, '0')}'},
    );
    expect(ids.toSet().length, ids.length);
    expect(pages, greaterThan(1));

    final before = controller.messagesOf(cid).first;
    final pendingLoad = controller.loadOlderMessages(cid);
    client.events.add({
      'type': 'new_message',
      'message': _msg('newer', cid, 200, '期间新消息'),
    });
    await pendingLoad;
    await tester.pump(const Duration(milliseconds: 500));
    final after = controller.messagesOf(cid);
    expect(after.any((m) => m.id == 'newer'), isTrue);
    expect(after.length, lessThanOrEqualTo(kMaxInMemoryMessagesPerChat));
    expect(before.id, isNotEmpty);
    controller.dispose();
  });

  testWidgets('超过 200 条消息窗口不抛异常且自动截断恢复', (tester) async {
    final client = ChatFixture();
    final cid = 'dm:bob';
    for (var i = 0; i < 240; i++) {
      client.messages.add(_msg('m$i', cid, i + 1, 'body $i'));
    }
    final controller = EchoController(client);
    await controller.bootstrap('/tmp/window');
    controller.setPrimaryConversation(cid);
    controller.updateConversationVisibility(
      conversationId: cid,
      appInForeground: true,
      atBottom: true,
    );
    await controller.openConversation(cid);
    for (var i = 240; i < 460; i++) {
      client.messages.add(_msg('m$i', cid, i + 1, 'body $i'));
      client.events.add({
        'type': 'new_message',
        'message': client.messages.last,
      });
    }
    await tester.pump(const Duration(milliseconds: 500));
    final window = controller.messagesOf(cid);
    expect(window.length, kMaxInMemoryMessagesPerChat);
    expect(window.last.id, 'm459');
    expect(controller.hasDroppedTail(cid), isFalse);
    for (var page = 0; page < 8; page++) {
      if (!await controller.loadOlderMessages(cid)) break;
    }
    expect(controller.messagesOf(cid).first.id, 'm0');
    expect(controller.hasDroppedTail(cid), isTrue);
    client.messages.add(_msg('m460', cid, 461, '翻页期间到达'));
    client.events.add({'type': 'new_message', 'message': client.messages.last});
    await tester.pump(const Duration(milliseconds: 500));
    expect(controller.messagesOf(cid).first.id, 'm0');
    await controller.refreshLatestMessages(cid);
    expect(controller.messagesOf(cid).last.id, 'm460');
    expect(controller.hasDroppedTail(cid), isFalse);
    expect(await controller.loadOlderMessages(cid), isTrue);
    expect(controller.messagesOf(cid).first.id, 'm371');
    controller.dispose();
  });

  testWidgets('列表实时刷新、坏事件不吞消息、未读快照校准', (tester) async {
    final client = ChatFixture();
    client.conversations.add({
      'id': 'dm:alice',
      'kind': 'direct',
      'title': 'Alice',
      'peer_pubkey': 'aa',
      'last_message': '',
      'last_time': 0,
      'unread_count': 0,
    });
    final controller = EchoController(client);
    await controller.bootstrap('/tmp/sync');
    client.conversations[0] = {
      ...client.conversations[0],
      'last_message': '?',
      'last_time': 50,
      'unread_count': 1,
    };
    client.messages.add(_msg('m1', 'dm:alice', 50, '?'));
    client.events.addAll([
      <String, dynamic>{'type': 'new_message', 'message': null},
      {'type': 'new_message', 'message': client.messages.single},
    ]);
    await tester.pump(const Duration(milliseconds: 500));
    expect(controller.conversations.first.lastMessage, '?');
    expect(controller.conversations.first.unreadCount, 1);

    controller.setPrimaryConversation('dm:alice');
    await controller.openConversation('dm:alice');
    await tester.pump();
    expect(controller.conversations.first.unreadCount, 1);

    controller.updateConversationVisibility(
      conversationId: 'dm:alice',
      appInForeground: true,
      atBottom: true,
      renderedMessageId: 'm1',
    );
    await tester.pump();
    expect(controller.conversations.first.unreadCount, 0);
    client.messages.add(_msg('late', 'dm:alice', 40, '迟到'));
    client.conversations[0] = {...client.conversations[0], 'unread_count': 1};
    client.events.add({'type': 'new_message', 'message': client.messages.last});
    await tester.pump(const Duration(milliseconds: 500));
    expect(controller.conversations.first.unreadCount, 1);
    controller.updateConversationVisibility(
      conversationId: 'dm:alice',
      appInForeground: true,
      atBottom: true,
      renderedMessageIds: const ['late', 'm1'],
    );
    await tester.pump();
    expect(controller.conversations.first.unreadCount, 0);
    controller.setPrimaryConversation(null);
    controller.updateConversationVisibility(
      conversationId: 'dm:alice',
      appInForeground: true,
      atBottom: true,
      renderedMessageId: 'm2',
    );
    await tester.pump();
    expect(client.calls.where((c) => c.cmd == Cmd.markRead), hasLength(2));
    controller.dispose();
  });

  testWidgets('队列溢出触发整表刷新', (tester) async {
    final client = ChatFixture();
    final controller = EchoController(client);
    await controller.bootstrap('/tmp/overflow');
    client.conversations.add({
      'id': 'dm:bob',
      'kind': 'direct',
      'title': 'Bob',
      'last_message': 'late',
      'last_time': 9,
    });
    controller.setPrimaryConversation('dm:bob');
    controller.updateConversationVisibility(
      conversationId: 'dm:bob',
      appInForeground: true,
      atBottom: true,
    );
    await controller.openConversation('dm:bob');
    client.messages.add(_msg('late1', 'dm:bob', 10, 'late body'));
    client.events.add({'type': 'queue_overflow'});
    await tester.pump(const Duration(milliseconds: 500));
    expect(controller.conversations.any((c) => c.id == 'dm:bob'), isTrue);
    expect(
      controller.messagesOf('dm:bob').any((m) => m.id == 'late1'),
      isTrue,
    );
    controller.dispose();
  });

  testWidgets('切号后到达的草稿写入不能污染同名会话', (tester) async {
    final client = ChatFixture();
    final controller = EchoController(client);
    await controller.bootstrap('/tmp/draft');
    final old = controller.identity!.pubkeyHex;
    client.handlers[Cmd.switchAccount] = (args) {
      client.identity['pubkey_hex'] = args['pubkey_hex'];
      return client.identity;
    };
    await controller.switchAccount('22' * 32);
    await controller.setDraft('dm:alice', '旧草稿', expectedAccount: old);
    expect(client.calls.where((c) => c.cmd == Cmd.setDraft), isEmpty);
    await controller.setDraft('dm:alice', '新草稿',
        expectedAccount: controller.identity!.pubkeyHex);
    expect(client.calls.last.args['text'], '新草稿');
    controller.dispose();
  });
}
