import 'package:flutter_test/flutter_test.dart';
import 'package:qqectomy/api/echo_controller.dart';
import 'package:qqectomy/ffi/echo_core_client.dart';

class _AvatarClient extends InMemoryEchoCoreClient {
  final peer = 'ab' * 32;
  final requests = <Map<String, dynamic>>[];
  final events = <Map<String, dynamic>>[];
  String? hash;
  String? path;

  @override
  Future<dynamic> command(String cmd, [Map<String, dynamic>? args]) async {
    if (cmd == 'list_contacts') {
      return [
        {
          'id': 'dm:$peer',
          'pubkey_hex': peer,
          'trust_state': 'mutual',
          'avatar_sha256': hash,
          'avatar_path': path,
        },
      ];
    }
    if (cmd == 'request_avatar') {
      requests.add(args!);
      return {'requested': true};
    }
    return super.command(cmd, args);
  }

  @override
  Future<List<Map<String, dynamic>>> pollEvents() async {
    final pending = events.toList();
    events.clear();
    return pending;
  }
}

void main() {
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
