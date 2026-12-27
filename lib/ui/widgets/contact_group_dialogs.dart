/// 统一的添加联系人（预览校验 + 重复合并提示）与选人建群组件（消除重复对话框代码）。
library;

import 'package:flutter/material.dart';

import '../../api/echo_controller.dart';
import '../../api/echo_models.dart';
import '../theme/telegram_theme.dart';
import 'telegram_avatar.dart';

final RegExp _hex64Re = RegExp(r'^[0-9a-fA-F]{64}$');

/// 预览式添加联系人对话框：实时校验 npub/hex/邮箱、拦截添加自己、提示重复合并。
Future<EchoConversation?> showAddContactDialog(
  BuildContext context,
  EchoController ctrl,
) async {
  final nameCtl = TextEditingController();
  final npubCtl = TextEditingController();
  final emailCtl = TextEditingController();

  final ok = await showDialog<bool>(
    context: context,
    builder: (dlgCtx) => StatefulBuilder(
      builder: (ctx, setState) {
        final rawNpub = npubCtl.text.trim();
        final rawEmail = emailCtl.text.trim().toLowerCase();
        final myPk = ctrl.identity?.pubkeyHex ?? '';
        final myNpub = ctrl.identity?.npub ?? '';
        final myMail = ctrl.emailConfig.email.trim().toLowerCase();

        String? warning;
        String? preview;
        final isSelf =
            (rawNpub.isNotEmpty && (rawNpub == myPk || rawNpub == myNpub)) ||
            (rawEmail.isNotEmpty && myMail.isNotEmpty && rawEmail == myMail);
        if (isSelf) {
          warning = '不能将自己添加为普通联系人，请使用「我的设备 / 文件传输助手」。';
        } else {
          final hasValidNpub =
              rawNpub.startsWith('npub1') && rawNpub.length >= 20 ||
              _hex64Re.hasMatch(rawNpub);
          final hasValidEmail =
              rawEmail.contains('@') && rawEmail.split('@').last.contains('.');
          if (rawNpub.isNotEmpty && !hasValidNpub) {
            warning = 'Nostr 公钥格式应为 npub1... 或 64 位十六进制 hex';
          } else if (rawEmail.isNotEmpty && !hasValidEmail) {
            warning = '邮箱格式不完整（示例：123456@qq.com）';
          } else if (hasValidNpub || hasValidEmail) {
            final dupMail = hasValidEmail
                ? ctrl.contacts.any(
                    (c) =>
                        c.email?.toLowerCase() == rawEmail &&
                        c.id.startsWith('mail:'),
                  )
                : false;
            final tags = <String>[
              if (hasValidNpub) '⚡ Nostr 主力（将发送加密邀请）',
              if (hasValidEmail) '✉️ 邮箱兜底（未验证状态）',
              if (hasValidNpub && dupMail) '🔀 将事务合并已有纯邮箱会话，不丢记录',
            ];
            preview = tags.join('\n');
          }
        }

        final canSubmit =
            warning == null && (rawNpub.isNotEmpty || rawEmail.isNotEmpty);

        return AlertDialog(
          title: const Text('添加联系人（预览与校验）'),
          content: SingleChildScrollView(
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                TextField(
                  controller: nameCtl,
                  onChanged: (_) => setState(() {}),
                  decoration: const InputDecoration(
                    labelText: '本地备注名（对方改名也不会覆盖）',
                  ),
                ),
                TextField(
                  controller: npubCtl,
                  onChanged: (_) => setState(() {}),
                  decoration: const InputDecoration(
                    labelText: 'Nostr 公钥（npub1... 或 64位 hex，主力）',
                  ),
                ),
                TextField(
                  controller: emailCtl,
                  keyboardType: TextInputType.emailAddress,
                  onChanged: (_) => setState(() {}),
                  decoration: const InputDecoration(
                    labelText: '邮箱地址（如 xxx@qq.com，兜底/附件，可选）',
                  ),
                ),
                if (warning != null) ...<Widget>[
                  const SizedBox(height: 10),
                  Text(
                    warning,
                    style: TextStyle(fontSize: 12.5, color: TelegramColors.danger),
                  ),
                ] else if (preview != null) ...<Widget>[
                  const SizedBox(height: 10),
                  Container(
                    width: double.infinity,
                    padding: const EdgeInsets.all(10),
                    decoration: BoxDecoration(
                      color: TelegramColors.accent.withValues(alpha: 0.10),
                      borderRadius: BorderRadius.circular(10),
                    ),
                    child: Text(
                      preview,
                      style: TextStyle(
                        fontSize: 12,
                        height: 1.4,
                        color: TelegramColors.textPrimary,
                      ),
                    ),
                  ),
                ],
              ],
            ),
          ),
          actions: <Widget>[
            TextButton(
              onPressed: () => Navigator.pop(dlgCtx, false),
              child: const Text('取消'),
            ),
            FilledButton(
              onPressed: canSubmit ? () => Navigator.pop(dlgCtx, true) : null,
              child: const Text('添加并开始'),
            ),
          ],
        );
      },
    ),
  );
  if (ok != true || !context.mounted) return null;
  final messenger = ScaffoldMessenger.of(context);
  try {
    return await ctrl.upsertDirectChat(
      name: nameCtl.text,
      npubOrHex: npubCtl.text,
      email: emailCtl.text,
    );
  } on Object catch (e) {
    messenger.showSnackBar(SnackBar(content: Text('$e')));
    return null;
  }
}

/// 选人建群对话框：优先从已有联系人搜索多选 + 可选手动粘贴，统一含自己最多 10 人上限。
Future<EchoConversation?> showCreateGroupDialog(
  BuildContext context,
  EchoController ctrl,
) async {
  final titleCtl = TextEditingController();
  final filterCtl = TextEditingController();
  final manualCtl = TextEditingController();
  final selectedIds = <String>{};
  var showManual = ctrl.contacts.isEmpty;

  final ok = await showDialog<bool>(
    context: context,
    builder: (dlgCtx) => StatefulBuilder(
      builder: (ctx, setState) {
        final q = filterCtl.text.trim().toLowerCase();
        final available = ctrl.contacts
            .where((c) => !c.isBlocked)
            .where(
              (c) =>
                  q.isEmpty ||
                  c.name.toLowerCase().contains(q) ||
                  (c.email?.toLowerCase().contains(q) ?? false),
            )
            .toList();
        final manualTokens = manualCtl.text
            .split(RegExp(r'[\n,;]+'))
            .map((s) => s.trim())
            .where((s) => s.isNotEmpty)
            .toList();
        final totalWithSelf = 1 + selectedIds.length + manualTokens.length;
        final overLimit = totalWithSelf > kGroupMaxMembers;

        return AlertDialog(
          title: Text('新建加密小群（$totalWithSelf/$kGroupMaxMembers 人，含自己）'),
          content: SizedBox(
            width: 360,
            child: SingleChildScrollView(
              child: Column(
                mainAxisSize: MainAxisSize.min,
                crossAxisAlignment: CrossAxisAlignment.start,
                children: <Widget>[
                  TextField(
                    controller: titleCtl,
                    onChanged: (_) => setState(() {}),
                    decoration: const InputDecoration(labelText: '群名称'),
                  ),
                  const SizedBox(height: 8),
                  if (ctrl.contacts.isNotEmpty) ...<Widget>[
                    TextField(
                      controller: filterCtl,
                      onChanged: (_) => setState(() {}),
                      decoration: const InputDecoration(
                        labelText: '从已有联系人中搜索多选',
                        prefixIcon: Icon(Icons.search, size: 18),
                        isDense: true,
                      ),
                    ),
                    const SizedBox(height: 6),
                    ConstrainedBox(
                      constraints: const BoxConstraints(maxHeight: 190),
                      child: ListView.builder(
                        shrinkWrap: true,
                        itemCount: available.length,
                        itemBuilder: (_, i) {
                          final c = available[i];
                          final picked = selectedIds.contains(c.id);
                          return CheckboxListTile(
                            dense: true,
                            contentPadding: EdgeInsets.zero,
                            value: picked,
                            secondary: TelegramAvatar(
                              name: c.name,
                              size: 32,
                              imagePath: c.avatarPath,
                            ),
                            title: Text(c.name, maxLines: 1),
                            subtitle: Text(
                              [
                                if (c.hasNostr) '⚡Nostr',
                                if (c.hasEmail) '✉️${c.email}',
                              ].join(' · '),
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                              style: const TextStyle(fontSize: 11.5),
                            ),
                            onChanged: (v) {
                              setState(() {
                                if (v == true) {
                                  selectedIds.add(c.id);
                                } else {
                                  selectedIds.remove(c.id);
                                }
                              });
                            },
                          );
                        },
                      ),
                    ),
                  ],
                  TextButton.icon(
                    onPressed: () => setState(() => showManual = !showManual),
                    icon: Icon(
                      showManual ? Icons.expand_less : Icons.add,
                      size: 16,
                    ),
                    label: Text(showManual ? '收起手动粘贴' : '高级：手动粘贴 npub / 邮箱'),
                  ),
                  if (showManual)
                    TextField(
                      controller: manualCtl,
                      maxLines: 3,
                      onChanged: (_) => setState(() {}),
                      decoration: const InputDecoration(
                        labelText: '每行一个 npub / hex / 邮箱',
                        isDense: true,
                      ),
                    ),
                  if (overLimit)
                    Padding(
                      padding: const EdgeInsets.only(top: 6),
                      child: Text(
                        '超出 $kGroupMaxMembers 人上限（含自己），请取消部分成员。',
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
              onPressed: () => Navigator.pop(dlgCtx, false),
              child: const Text('取消'),
            ),
            FilledButton(
              onPressed:
                  titleCtl.text.trim().isNotEmpty &&
                      totalWithSelf >= 2 &&
                      !overLimit
                  ? () => Navigator.pop(dlgCtx, true)
                  : null,
              child: const Text('创建并发送群邀请'),
            ),
          ],
        );
      },
    ),
  );
  if (ok != true || !context.mounted) return null;

  final members = <String>[];
  for (final c in ctrl.contacts) {
    if (!selectedIds.contains(c.id)) continue;
    if (c.pubkeyHex != null && c.pubkeyHex!.isNotEmpty) {
      members.add(c.pubkeyHex!);
    } else if (c.email != null && c.email!.isNotEmpty) {
      members.add(c.email!);
    }
  }
  members.addAll(
    manualCtl.text
        .split(RegExp(r'[\n,;]+'))
        .map((s) => s.trim())
        .where((s) => s.isNotEmpty),
  );

  final messenger = ScaffoldMessenger.of(context);
  try {
    return await ctrl.createGroupChat(title: titleCtl.text, members: members);
  } on Object catch (e) {
    messenger.showSnackBar(SnackBar(content: Text('$e')));
    return null;
  }
}
