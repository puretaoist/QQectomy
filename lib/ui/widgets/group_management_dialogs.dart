import 'package:flutter/material.dart';

import '../../api/echo_controller.dart';
import '../../api/echo_models.dart';
import '../theme/telegram_theme.dart';
import 'group_member_tile.dart';

Future<void> showRenameGroupDialog(
  BuildContext context,
  EchoController ctrl,
  EchoConversation conv,
) async {
  final ctl = TextEditingController(text: conv.title);
  try {
    final ok = await showDialog<bool>(
      context: context,
      builder: (dlgCtx) => AlertDialog(
        title: const Text('修改群名称（仅群主）'),
        content: TextField(
          controller: ctl,
          autofocus: true,
          decoration: const InputDecoration(labelText: '新群名称'),
        ),
        actions: <Widget>[
          TextButton(
            onPressed: () => Navigator.pop(dlgCtx, false),
            child: const Text('取消'),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(dlgCtx, true),
            child: const Text('保存并签名广播'),
          ),
        ],
      ),
    );
    if (ok != true || !context.mounted) return;
    final messenger = ScaffoldMessenger.of(context);
    try {
      await ctrl.renameGroup(conv.id, ctl.text);
    } on Object catch (e) {
      messenger.showSnackBar(SnackBar(content: Text('$e')));
    }
  } finally {
    ctl.dispose();
  }
}

Future<void> showManageGroupMembersDialog(
  BuildContext context,
  EchoController ctrl,
  EchoConversation conv,
) async {
  final myPk = ctrl.identity?.pubkeyHex ?? '';
  final contacts = ctrl.contacts
      .where((c) => !c.isBlocked)
      .toList(growable: false);
  final members = <String>{
    ...conv.members.where((m) => m.isNotEmpty && m != myPk),
  };
  bool isSelected(EchoContact c) =>
      members.contains(c.pubkeyHex) ||
      (c.email != null && members.contains(c.email));

  final result = await showDialog<List<String>>(
    context: context,
    builder: (dlgCtx) => StatefulBuilder(
      builder: (ctx, setState) {
        final unmatched = members
            .where(
              (m) => !contacts.any((c) => c.pubkeyHex == m || c.email == m),
            )
            .toList();
        final total = members.length + 1;
        final overLimit = total > kGroupMaxMembers;
        return AlertDialog(
          title: Text('管理群成员（$total/$kGroupMaxMembers 人，含自己）'),
          content: SizedBox(
            width: 360,
            child: SingleChildScrollView(
              child: Column(
                mainAxisSize: MainAxisSize.min,
                crossAxisAlignment: CrossAxisAlignment.start,
                children: <Widget>[
                  if (contacts.isEmpty)
                    const Text('还没有可添加的联系人，请先添加好友。')
                  else
                    for (final c in contacts)
                      GroupMemberTile(
                        contact: c,
                        checked: isSelected(c),
                        showTrust: true,
                        onChanged: (v) {
                          setState(() {
                            final pk = c.pubkeyHex;
                            final email = c.email;
                            if (v == true) {
                              if (pk != null && pk.isNotEmpty) {
                                members.add(pk);
                              } else if (email != null && email.isNotEmpty) {
                                members.add(email);
                              }
                            } else {
                              if (pk != null) members.remove(pk);
                              if (email != null) members.remove(email);
                            }
                          });
                        },
                      ),
                  if (unmatched.isNotEmpty) ...<Widget>[
                    const SizedBox(height: 8),
                    Text(
                      '其他成员',
                      style: TextStyle(
                        fontSize: 12.5,
                        color: TelegramColors.textSecondary,
                      ),
                    ),
                    for (final m in unmatched)
                      ListTile(
                        dense: true,
                        contentPadding: EdgeInsets.zero,
                        title: Text(
                          m.length > 18 ? '${m.substring(0, 16)}…' : m,
                          style: const TextStyle(fontSize: 13),
                        ),
                        trailing: IconButton(
                          tooltip: '移出群聊',
                          icon: Icon(
                            Icons.remove_circle_outline,
                            size: 18,
                            color: TelegramColors.danger,
                          ),
                          onPressed: () =>
                              setState(() => members.remove(m)),
                        ),
                      ),
                  ],
                  if (overLimit)
                    Padding(
                      padding: const EdgeInsets.only(top: 6),
                      child: Text(
                        '超出 $kGroupMaxMembers 人上限（含自己），请减少成员。',
                        style: TextStyle(
                          fontSize: 12,
                          color: TelegramColors.danger,
                        ),
                      ),
                    ),
                ],
              ),
            ),
          ),
          actions: <Widget>[
            TextButton(
              onPressed: () => Navigator.pop(dlgCtx, null),
              child: const Text('取消'),
            ),
            FilledButton(
              onPressed: total >= 2 && !overLimit
                  ? () => Navigator.pop(dlgCtx, members.toList())
                  : null,
              child: const Text('保存并广播'),
            ),
          ],
        );
      },
    ),
  );
  if (result == null || !context.mounted) return;
  final messenger = ScaffoldMessenger.of(context);
  try {
    await ctrl.updateGroupMembers(conv.id, result);
  } on Object catch (e) {
    messenger.showSnackBar(SnackBar(content: Text('$e')));
  }
}
