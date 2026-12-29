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
  final _readIndex = <String, int>{};

  ChatFixture() {
    handlers.addAll({
      Cmd.getIdentity: (_) => identity,
      Cmd.listAccounts: (_) => {
            'accounts': [identity]
          },
      Cmd.listConversations: (_) => conversations,
      Cmd.listContacts: (_) => contacts,
      Cmd.listRelays: (_) => [
            for (final host in ['one', 'two'])
              {
                'url': 'wss://$host.example.org',
                'enabled': true,
                'connected': true
              },
          ],
      Cmd.getNostrProxy: (_) => <String, dynamic>{},
      Cmd.getP2pStatus: (_) => {'enabled': true},
      Cmd.getEmailConfig: (_) => <String, dynamic>{},
      Cmd.getStorageStats: (_) => <String, dynamic>{},
      Cmd.listMessages: (args) {
        final beforeTs = (args['before_ts'] as num?)?.toInt();
        final beforeId = args['before_id'] as String?;
        final filtered = messages.where((msg) {
          if (msg['conversation_id'] != args['conversation_id']) return false;
          if (beforeTs == null) return true;
          final ts = (msg['created_at'] as num?)?.toInt() ?? 0;
          final id = (msg['id'] ?? '').toString();
          if (beforeId != null) {
            return ts < beforeTs ||
                (ts == beforeTs && id.compareTo(beforeId) < 0);
          }
          return ts < beforeTs;
        }).toList()
          ..sort((a, b) {
            final ts =
                (a['created_at'] as num).compareTo(b['created_at'] as num);
            return ts != 0
                ? ts
                : (a['id'] as String).compareTo(b['id'] as String);
          });
        final limit = (args['limit'] as num?)?.toInt() ?? 50;
        return filtered.length <= limit
            ? filtered
            : filtered.sublist(filtered.length - limit);
      },
      Cmd.markRead: (args) {
        final cid = args['conversation_id'] as String;
        final upToId = args['up_to_id'] as String?;
        final ids = (args['rendered_ids'] as List?)?.toSet() ?? {upToId};
        for (var i = 0; i < conversations.length; i++) {
          if (conversations[i]['id'] == cid) {
            final index = messages.lastIndexWhere(
              (m) => m['conversation_id'] == cid && ids.contains(m['id']),
            );
            if (index < 0) return conversations[i];
            if (index > (_readIndex[cid] ?? -1)) _readIndex[cid] = index;
            final unread = messages.skip(_readIndex[cid]! + 1).where(
              (m) => m['conversation_id'] == cid && m['outgoing'] != true,
            ).length;
            conversations[i] = {...conversations[i], 'unread_count': unread};
            return conversations[i];
          }
        }
        return null;
      },
      Cmd.getDraft: (_) => {'text': ''},
      Cmd.setDraft: (_) => {'ok': true},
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
