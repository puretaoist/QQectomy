import 'package:qqectomy/ffi/cmd.dart';
import 'package:qqectomy/ffi/echo_core_client.dart';

class ChatFixture extends InMemoryEchoCoreClient {
  final identity = <String, dynamic>{
    'pubkey_hex': '11' * 32,
    'npub': 'npub1test',
    'display_name': '我',
  };
  final conversations = <CoreArgs>[];
  final contacts = <CoreArgs>[];
  final messages = <CoreArgs>[];

  ChatFixture() {
    handlers.addAll({
      Cmd.getIdentity: (_) => identity,
      Cmd.listAccounts: (_) => {'accounts': [identity]},
      Cmd.listConversations: (_) => conversations,
      Cmd.listContacts: (_) => contacts,
      Cmd.listRelays: (_) => [
        for (final host in ['one', 'two'])
          {'url': 'wss://$host.example.org', 'enabled': true, 'connected': true},
      ],
      Cmd.getNostrProxy: (_) => <String, dynamic>{},
      Cmd.getP2pStatus: (_) => {'enabled': true},
      Cmd.getEmailConfig: (_) => <String, dynamic>{},
      Cmd.getStorageStats: (_) => <String, dynamic>{},
      Cmd.listMessages: (args) => messages
          .where((msg) => msg['conversation_id'] == args['conversation_id'])
          .toList(),
      Cmd.markRead: (_) => null,
      Cmd.upsertDirectChat: (args) {
        final chat = {
          'id': 'dm:${args['npub_or_hex']}',
          'title': args['name'],
          'peer_pubkey': args['npub_or_hex'],
          'peer_email': args['email'],
        };
        conversations.add(chat);
        contacts.add({'id': chat['id'], 'name': args['name']});
        return chat;
      },
      Cmd.sendMessage: (args) => sent(args, 'nostr'),
    });
  }

  CoreArgs sent(CoreArgs args, String transport) {
    final message = {
      ...args,
      'id': 'msg_${messages.length}',
      'created_at': messages.length + 1,
      'sender_id': 'me',
      'outgoing': true,
      'encrypted': true,
      'transport': transport,
      'status': 'sent',
    };
    messages.add(message);
    return message;
  }
}
