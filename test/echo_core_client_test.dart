import 'package:flutter_test/flutter_test.dart';
import 'package:qqectomy/ffi/cmd.dart';
import 'package:qqectomy/ffi/echo_core_client.dart';

void main() {
  test('命令参数保留调用时的值，未预置的命令显式失败', () async {
    final client = InMemoryEchoCoreClient();
    final args = <String, dynamic>{'conversation_id': 'dm:alice'};
    client.handlers[Cmd.markRead] = (params) async => params['conversation_id'];
    expect(await client.command(Cmd.markRead, args), 'dm:alice');
    args.clear();
    expect(client.calls.single.cmd, Cmd.markRead);
    expect(client.calls.single.args['conversation_id'], 'dm:alice');
    await expectLater(
      client.command(Cmd.listMessages),
      throwsA(isA<EchoCoreException>()),
    );
    expect(client.calls.last.cmd, Cmd.listMessages);
  });

  test('预置事件只消费一次，客户端实例间隔离', () async {
    final client = InMemoryEchoCoreClient();
    final event = {'type': 'contact_updated'};
    client.events.add(event);
    expect(await InMemoryEchoCoreClient().pollEvents(), isEmpty);
    expect(await client.pollEvents(), [event]);
    expect(await client.pollEvents(), isEmpty);
  });
}
