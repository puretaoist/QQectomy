import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:qqectomy/api/echo_controller.dart';
import 'package:qqectomy/api/echo_models.dart';
import 'package:qqectomy/ffi/cmd.dart';
import 'package:qqectomy/ui/pages/group_permissions_page.dart';

import 'chat_fixture.dart';

void main() {
  final ownerPk = '11' * 32;
  final adminPk = 'bb' * 32;
  final memberPk = 'cc' * 32;

  group('EchoGroupPermissions model & role rules', () {
    test('parses wire JSON and enforces owner/admin/member permissions', () {
      final conv = EchoConversation.fromJson(<String, dynamic>{
        'id': 'grp:demo',
        'kind': 'group',
        'title': '权限测试群',
        'members': <String>[ownerPk, adminPk, memberPk],
        'group_owner': ownerPk,
        'group_version': 3,
        'group_permissions': <String, dynamic>{
          'send_messages': false,
          'send_media': false,
          'mention_all': false,
          'start_voice': false,
          'slow_mode_secs': 30,
          'admins': <String>[adminPk],
          'muted_members': <String, int>{memberPk: 0},
        },
      });

      expect(conv.isGroupOwner(ownerPk), isTrue);
      expect(conv.isGroupAdmin(adminPk), isTrue);
      expect(conv.isGroupPrivileged(ownerPk), isTrue);
      expect(conv.isGroupPrivileged(adminPk), isTrue);
      expect(conv.isGroupPrivileged(memberPk), isFalse);

      expect(conv.sendRestrictionReason(ownerPk), isNull);
      expect(conv.sendRestrictionReason(adminPk), isNull);
      expect(conv.sendRestrictionReason(memberPk), contains('永久禁言'));

      expect(conv.canSendMedia(adminPk), isTrue);
      expect(conv.canSendMedia(memberPk), isFalse);
      expect(conv.canMentionAll(adminPk), isTrue);
      expect(conv.canMentionAll(memberPk), isFalse);
      expect(conv.canStartVoice(adminPk), isTrue);
      expect(conv.canStartVoice(memberPk), isFalse);
      expect(conv.slowModeSecsFor(adminPk), 0);
      expect(conv.slowModeSecsFor(memberPk), 30);
    });

    test('expired timed mute automatically lifts restriction', () {
      final conv = EchoConversation(
        id: 'grp:timed',
        kind: ConversationKind.group,
        title: '定时禁言测试',
        members: <String>[ownerPk, memberPk],
        groupOwner: ownerPk,
        groupPermissions: EchoGroupPermissions(
          mutedMembers: <String, int>{memberPk: 1700000100},
        ),
      );
      expect(conv.sendRestrictionReason(memberPk, 1700000040), contains('分钟'));
      expect(conv.sendRestrictionReason(memberPk, 1700000101), isNull);
    });
  });

  group('GroupPermissionsPage widget', () {
    testWidgets('owner can toggle group permissions and inspect member roles', (
      tester,
    ) async {
      final fixture = ChatFixture();
      fixture.conversations.add(<String, dynamic>{
        'id': 'grp:demo',
        'kind': 'group',
        'title': '核心小群',
        'members': <String>[ownerPk, adminPk, memberPk],
        'group_owner': ownerPk,
        'group_version': 2,
        'group_permissions': <String, dynamic>{
          'send_messages': true,
          'send_media': true,
          'mention_all': false,
          'start_voice': true,
          'slow_mode_secs': 0,
          'admins': <String>[adminPk],
          'muted_members': <String, int>{},
        },
      });
      fixture.contacts.addAll(<Map<String, dynamic>>[
        <String, dynamic>{
          'id': 'dm:$adminPk',
          'name': '副群主',
          'pubkey_hex': adminPk,
          'trust_state': 'mutual',
        },
        <String, dynamic>{
          'id': 'dm:$memberPk',
          'name': '普通群友',
          'pubkey_hex': memberPk,
          'trust_state': 'mutual',
        },
      ]);

      Map<String, dynamic>? lastSavedPerms;
      fixture.handlers[Cmd.updateGroupPermissions] = (args) {
        lastSavedPerms = Map<String, dynamic>.from(args['permissions'] as Map);
        fixture.conversations[0] = <String, dynamic>{
          ...fixture.conversations[0],
          'group_version': 3,
          'group_permissions': lastSavedPerms,
        };
        return fixture.conversations[0];
      };

      final ctrl = EchoController(fixture);
      await ctrl.bootstrap('/tmp/group_permissions_test');

      await tester.pumpWidget(
        ProviderScope(
          overrides: [
            echoControllerProvider.overrideWith((_) => ctrl),
          ],
          child: const MaterialApp(
            home: GroupPermissionsPage(conversationId: 'grp:demo'),
          ),
        ),
      );
      await tester.pumpAndSettle();

      expect(find.text('群组权限'), findsOneWidget);
      expect(find.text('发送消息'), findsOneWidget);
      expect(find.text('慢速模式'), findsOneWidget);
      expect(find.text('副群主'), findsOneWidget);
      expect(find.text('管理员'), findsOneWidget);
      expect(find.text('普通群友'), findsOneWidget);

      await tester.tap(find.text('发送消息'));
      await tester.pumpAndSettle();
      expect(lastSavedPerms?['send_messages'], isFalse);
    });
  });
}
