import 'package:flutter_test/flutter_test.dart';
import 'package:qqectomy/api/echo_controller.dart';
import 'package:qqectomy/ffi/cmd.dart';

import 'chat_fixture.dart';

class _AvatarClient extends ChatFixture {
  final peer = 'ab' * 32;
  final requests = <Map<String, dynamic>>[];
  String? hash;
  String? path;

  _AvatarClient() {
    handlers[Cmd.listContacts] = (_) => [
      {
        'id': 'dm:$peer',
        'pubkey_hex': peer,
        'trust_state': 'mutual',
        'avatar_sha256': hash,
        'avatar_path': path,
      },
    ];
    handlers[Cmd.requestAvatar] = (args) {
      requests.add(args);
      return {'requested': true};
    };
  }
}

void main() {
  testWidgets('离线打开私聊，Relay 重连后补取一次签名资料', (tester) async {
    final client = _AvatarClient();
    client.handlers[Cmd.listRelays] = (_) => <dynamic>[];
    final controller = EchoController(client);
    try {
      await controller.bootstrap('/tmp/echo_avatar_offline');
      await controller.openConversation('dm:${client.peer}');
      expect(client.requests, isEmpty);
      for (var index = 0; index < 2; index++) {
        client.events.add({
          'type': 'relay_status_changed',
          'relays': [
            {'url': 'wss://one.example.org', 'connected': true},
          ],
        });
      }
      await tester.pump(const Duration(milliseconds: 500));
      expect(client.requests.single['refresh_profile'], isTrue);
      expect(client.requests.single['relay_only'], isTrue);
    } finally {
      controller.dispose();
    }
  });

  testWidgets('已有旧图时打开私聊也检查签名资料，换图后按新哈希拉取', (tester) async {
    final client = _AvatarClient()
      ..hash = 'cd' * 32
      ..path = 'old.png';
    final controller = EchoController(client);
    try {
      await controller.bootstrap('/tmp/echo_avatar_cached');
      expect(client.requests, isEmpty);
      await controller.openConversation('dm:${client.peer}');
      expect(client.requests.single['refresh_profile'], isTrue);
      client.hash = 'ef' * 32;
      client.path = null;
      client.events.add({'type': 'contact_updated'});
      await tester.pump(const Duration(milliseconds: 500));
      expect(client.requests, hasLength(2));
      expect(client.requests.last.containsKey('refresh_profile'), isFalse);
      client.path = 'new.png';
      client.events.add({'type': 'contact_updated'});
      await tester.pump(const Duration(milliseconds: 500));
      expect(controller.avatarPathForSenderId(client.peer), 'new.png');
    } finally {
      controller.dispose();
    }
  });

  testWidgets('无直连时补取旧资料，按哈希去重并在接收后刷新头像', (tester) async {
    final client = _AvatarClient();
    final controller = EchoController(client);
    try {
      await controller.bootstrap('/tmp/echo_avatar_delivery');
      expect(client.requests, isEmpty);
      await controller.openConversation('dm:${client.peer}');
      expect(client.requests.single['peer_pubkey'], client.peer);
      client.hash = 'cd' * 32;
      client.events.addAll([
        {'type': 'contact_updated'},
        {'type': 'contact_updated'},
      ]);
      await tester.pump(const Duration(milliseconds: 500));
      expect(client.requests, hasLength(2));
      expect(client.requests.last['relay_only'], isTrue);
      client.path = 'avatar.png';
      client.events.add({'type': 'contact_updated'});
      await tester.pump(const Duration(milliseconds: 500));
      expect(controller.avatarPathForSenderId(client.peer), client.path);
      await tester.pump(const Duration(seconds: 16));
      expect(client.requests, hasLength(2));
    } finally {
      controller.dispose();
    }
  });
}
