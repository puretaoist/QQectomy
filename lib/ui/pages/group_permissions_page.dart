/// Telegram 风格群组权限与成员角色管理页：
/// - 群友默认权限开关：允许发言（全员禁言）、允许发送媒体/文件、允许 `@所有人`、允许发起群语音
/// - 慢速模式冷却档位（关闭 / 10秒 / 30秒 / 1分钟 / 5分钟）
/// - 成员角色与单人管控：群主/管理员/已禁言徽章、设为管理员、定时/永久禁言与解禁、签名转让群主
library;

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../api/echo_controller.dart';
import '../../api/echo_models.dart';
import '../prefs/ui_prefs.dart';
import '../theme/telegram_theme.dart';
import '../widgets/glass_surface.dart';
import '../widgets/telegram_avatar.dart';
import '../widgets/telegram_list_item.dart';
import '../widgets/tg_action_bar.dart';

class GroupPermissionsPage extends ConsumerStatefulWidget {
  const GroupPermissionsPage({super.key, required this.conversationId});

  final String conversationId;

  @override
  ConsumerState<GroupPermissionsPage> createState() =>
      _GroupPermissionsPageState();
}

class _GroupPermissionsPageState extends ConsumerState<GroupPermissionsPage> {
  static const List<(int, String)> _slowModeOptions = <(int, String)>[
    (0, '关闭'),
    (10, '10秒'),
    (30, '30秒'),
    (60, '1分钟'),
    (300, '5分钟'),
  ];

  bool _saving = false;

  EchoConversation? _findConv(EchoController ctrl) {
    for (final c in ctrl.conversations) {
      if (c.id == widget.conversationId) return c;
    }
    return null;
  }

  Future<void> _savePermissions(
    EchoController ctrl,
    EchoGroupPermissions next, {
    String? successText,
  }) async {
    if (_saving) return;
    setState(() => _saving = true);
    try {
      await ctrl.updateGroupPermissions(widget.conversationId, next);
      if (mounted && successText != null) {
        ScaffoldMessenger.of(context).showSnackBar(
          SnackBar(content: Text(successText)),
        );
      }
    } on Object catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(
          SnackBar(content: Text('$e')),
        );
      }
    } finally {
      if (mounted) setState(() => _saving = false);
    }
  }

  Future<void> _showMemberActions(
    EchoController ctrl,
    EchoConversation conv,
    String memberPk,
    String displayName,
    bool isBot,
  ) async {
    final perms = conv.groupPermissions;
    final isAdmin = perms.isAdmin(memberPk);
    final mutedUntil = perms.mutedUntil(memberPk);
    final isMuted = mutedUntil != null;
    final isNostr = RegExp(r'^[0-9a-f]{64}$').hasMatch(memberPk);
    if (!isNostr) return;

    await showGlassSheet<void>(
      context: context,
      builder: (sheetCtx) => ListView(
        shrinkWrap: true,
        children: <Widget>[
          Padding(
            padding: const EdgeInsets.fromLTRB(18, 6, 18, 8),
            child: Row(
              children: <Widget>[
                Expanded(
                  child: Text(
                    displayName,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      fontSize: 16.5,
                      fontWeight: FontWeight.w700,
                      color: TelegramColors.textPrimary,
                    ),
                  ),
                ),
                if (isBot) const TgBotBadge(compact: true),
              ],
            ),
          ),
          const Divider(),
          if (!isBot)
            ListTile(
              leading: Icon(
                isAdmin ? Icons.remove_moderator_outlined : Icons.shield_outlined,
                color: TelegramColors.accent,
              ),
              title: Text(
                isAdmin ? '取消管理员' : '设为管理员',
                style: TextStyle(color: TelegramColors.textPrimary),
              ),
              subtitle: Text(
                '管理员豁免全员禁言、媒体限制与慢速模式，并可 @所有人',
                style: TextStyle(
                  fontSize: 12.5,
                  color: TelegramColors.textSecondary,
                ),
              ),
              onTap: () {
                Navigator.pop(sheetCtx);
                final admins = List<String>.from(perms.admins);
                final muted = Map<String, int>.from(perms.mutedMembers);
                if (isAdmin) {
                  admins.remove(memberPk);
                } else {
                  admins.add(memberPk);
                  muted.remove(memberPk);
                }
                _savePermissions(
                  ctrl,
                  perms.copyWith(admins: admins, mutedMembers: muted),
                  successText: isAdmin ? '已取消 $displayName 的管理员身份' : '已将 $displayName 设为管理员',
                );
              },
            ),
          if (isMuted)
            ListTile(
              leading: Icon(
                Icons.volume_up_outlined,
                color: TelegramColors.online,
              ),
              title: Text(
                '解除禁言',
                style: TextStyle(color: TelegramColors.online),
              ),
              onTap: () {
                Navigator.pop(sheetCtx);
                final muted = Map<String, int>.from(perms.mutedMembers)
                  ..remove(memberPk);
                _savePermissions(
                  ctrl,
                  perms.copyWith(mutedMembers: muted),
                  successText: '已解除 $displayName 的禁言',
                );
              },
            )
          else if (!isAdmin) ...<Widget>[
            for (final (int secs, String label) in const <(int, String)>[
              (600, '禁言 10 分钟'),
              (3600, '禁言 1 小时'),
              (86400, '禁言 24 小时'),
              (0, '永久禁言'),
            ])
              ListTile(
                leading: Icon(
                  Icons.volume_off_outlined,
                  color: secs == 0
                      ? TelegramColors.danger
                      : TelegramColors.textSecondary,
                ),
                title: Text(
                  label,
                  style: TextStyle(
                    color: secs == 0
                        ? TelegramColors.danger
                        : TelegramColors.textPrimary,
                  ),
                ),
                onTap: () {
                  Navigator.pop(sheetCtx);
                  final now = DateTime.now().millisecondsSinceEpoch ~/ 1000;
                  final muted = Map<String, int>.from(perms.mutedMembers)
                    ..[memberPk] = secs == 0 ? 0 : now + secs;
                  _savePermissions(
                    ctrl,
                    perms.copyWith(mutedMembers: muted),
                    successText: '已对 $displayName 设置$label',
                  );
                },
              ),
          ],
          if (!isBot)
            ListTile(
              leading: Icon(
                Icons.swap_horiz_rounded,
                color: TelegramColors.danger,
              ),
              title: Text(
                '转让群主给 TA',
                style: TextStyle(color: TelegramColors.danger),
              ),
              subtitle: Text(
                '转让后你将变为普通成员，不再拥有群权限修改与解散权',
                style: TextStyle(
                  fontSize: 12.5,
                  color: TelegramColors.textSecondary,
                ),
              ),
              onTap: () async {
                Navigator.pop(sheetCtx);
                final ok = await showTgConfirmDialog(
                  context,
                  title: '将群主转让给「$displayName」？',
                  content: '群主身份转让通过签名广播生效，确认后你将立即交出群管理权限。',
                  confirmLabel: '确认转让',
                  danger: true,
                );
                if (!ok || !mounted) return;
                setState(() => _saving = true);
                try {
                  await ctrl.transferGroupOwner(widget.conversationId, memberPk);
                  if (mounted) {
                    ScaffoldMessenger.of(context).showSnackBar(
                      SnackBar(content: Text('已将群主转让给 $displayName')),
                    );
                  }
                } on Object catch (e) {
                  if (mounted) {
                    ScaffoldMessenger.of(context).showSnackBar(
                      SnackBar(content: Text('$e')),
                    );
                  }
                } finally {
                  if (mounted) setState(() => _saving = false);
                }
              },
            ),
          const SizedBox(height: 8),
        ],
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    applyThemePalette(ref);
    final prefs = ref.watch(uiPrefsProvider);
    final ctrl = ref.watch(echoControllerProvider);
    final conv = _findConv(ctrl);
    final topInset = MediaQuery.viewPaddingOf(context).top;
    final bottomInset = MediaQuery.viewPaddingOf(context).bottom;
    final myPk = ctrl.identity?.pubkeyHex ?? '';

    if (conv == null || conv.kind != ConversationKind.group) {
      return Scaffold(
        backgroundColor: TelegramColors.bgApp,
        body: Column(
          children: <Widget>[
            TgActionBar(
              topInset: topInset,
              title: '群组权限',
              onBack: () => Navigator.of(context).pop(),
            ),
            const Divider(),
            const Expanded(child: Center(child: Text('群会话不存在'))),
          ],
        ),
      );
    }

    final isOwner = conv.isGroupOwner(myPk) && !conv.leftOrRemoved;
    final perms = conv.groupPermissions;
    final now = DateTime.now().millisecondsSinceEpoch ~/ 1000;

    return Scaffold(
      backgroundColor: TelegramColors.bgApp,
      body: Column(
        children: <Widget>[
          TgActionBar(
            topInset: topInset,
            title: '群组权限',
            subtitle: isOwner ? '${conv.title} · 群主可修改' : '${conv.title} · 只读查看',
            onBack: () => Navigator.of(context).pop(),
            actions: <Widget>[
              if (_saving)
                const Padding(
                  padding: EdgeInsets.symmetric(horizontal: 14),
                  child: SizedBox.square(
                    dimension: 18,
                    child: CircularProgressIndicator(strokeWidth: 2),
                  ),
                ),
            ],
          ),
          const Divider(),
          Expanded(
            child: Center(
              child: ConstrainedBox(
                constraints: const BoxConstraints(maxWidth: 680),
                child: ListView(
                  padding: EdgeInsets.only(bottom: 28 + bottomInset),
                  children: <Widget>[
                    const TelegramSectionHeader(text: '普通群友允许执行'),
                    TelegramTileGroup(
                      children: <Widget>[
                        TgSettingRow(
                          icon: Icons.chat_bubble_outline_rounded,
                          iconGradient: perms.sendMessages
                              ? TgIconGradients.blue
                              : TgIconGradients.orange,
                          title: '发送消息',
                          subtitle: perms.sendMessages
                              ? '所有群成员均可正常发言'
                              : '已开启全员禁言（仅群主与管理员可发言）',
                          trailing: Switch(
                            value: perms.sendMessages,
                            onChanged: isOwner && !_saving
                                ? (v) => _savePermissions(
                                      ctrl,
                                      perms.copyWith(sendMessages: v),
                                      successText: v ? '已关闭全员禁言' : '已开启全员禁言',
                                    )
                                : null,
                          ),
                          onTap: isOwner && !_saving
                              ? () => _savePermissions(
                                    ctrl,
                                    perms.copyWith(
                                      sendMessages: !perms.sendMessages,
                                    ),
                                  )
                              : null,
                        ),
                        TgSettingRow(
                          icon: Icons.perm_media_outlined,
                          iconGradient: TgIconGradients.cyan,
                          title: '发送媒体、语音、文件与贴纸',
                          subtitle: perms.sendMedia
                              ? '允许发送图片、视频、语音、文件和贴纸'
                              : '普通成员仅允许发送纯文本消息',
                          trailing: Switch(
                            value: perms.sendMedia,
                            onChanged: isOwner && !_saving
                                ? (v) => _savePermissions(
                                      ctrl,
                                      perms.copyWith(sendMedia: v),
                                    )
                                : null,
                          ),
                          onTap: isOwner && !_saving
                              ? () => _savePermissions(
                                    ctrl,
                                    perms.copyWith(sendMedia: !perms.sendMedia),
                                  )
                              : null,
                        ),
                        TgSettingRow(
                          icon: Icons.alternate_email_rounded,
                          iconGradient: TgIconGradients.purple,
                          title: '使用 @所有人',
                          subtitle: perms.mentionAll
                              ? '普通成员也可提醒全群成员'
                              : '仅群主与管理员可使用 @所有人',
                          trailing: Switch(
                            value: perms.mentionAll,
                            onChanged: isOwner && !_saving
                                ? (v) => _savePermissions(
                                      ctrl,
                                      perms.copyWith(mentionAll: v),
                                    )
                                : null,
                          ),
                          onTap: isOwner && !_saving
                              ? () => _savePermissions(
                                    ctrl,
                                    perms.copyWith(
                                      mentionAll: !perms.mentionAll,
                                    ),
                                  )
                              : null,
                        ),
                        TgSettingRow(
                          icon: Icons.call_outlined,
                          iconGradient: TgIconGradients.green,
                          title: '发起群语音通话',
                          subtitle: perms.startVoice
                              ? '所有群成员均可发起语音通话'
                              : '仅群主与管理员可发起语音通话',
                          trailing: Switch(
                            value: perms.startVoice,
                            onChanged: isOwner && !_saving
                                ? (v) => _savePermissions(
                                      ctrl,
                                      perms.copyWith(startVoice: v),
                                    )
                                : null,
                          ),
                          onTap: isOwner && !_saving
                              ? () => _savePermissions(
                                    ctrl,
                                    perms.copyWith(
                                      startVoice: !perms.startVoice,
                                    ),
                                  )
                              : null,
                        ),
                      ],
                    ),
                    const TelegramSectionHeader(text: '慢速模式'),
                    TgCard(
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: <Widget>[
                          Text(
                            '限制普通成员连续发言的最小间隔（群主与管理员不受限）',
                            style: TextStyle(
                              fontSize: 13,
                              color: TelegramColors.textSecondary,
                            ),
                          ),
                          const SizedBox(height: 10),
                          Wrap(
                            spacing: 8,
                            runSpacing: 8,
                            children: <Widget>[
                              for (final (int secs, String label)
                                  in _slowModeOptions)
                                ChoiceChip(
                                  label: Text(label),
                                  selected: perms.slowModeSecs == secs,
                                  onSelected: isOwner && !_saving
                                      ? (_) => _savePermissions(
                                            ctrl,
                                            perms.copyWith(slowModeSecs: secs),
                                            successText: secs == 0
                                                ? '已关闭慢速模式'
                                                : '已开启慢速模式：$label',
                                          )
                                      : null,
                                ),
                            ],
                          ),
                        ],
                      ),
                    ),
                    TelegramSectionHeader(
                      text: '成员角色与禁言 · ${conv.members.length} 人',
                    ),
                    TelegramTileGroup(
                      dividerIndent: 70,
                      children: <Widget>[
                        for (final member in conv.members)
                          _buildMemberRow(
                            ctrl,
                            conv,
                            member,
                            myPk: myPk,
                            isOwnerViewing: isOwner,
                            avatarCorners: prefs.avatarCorners,
                            now: now,
                          ),
                      ],
                    ),
                    const TgSectionFooter(
                      text:
                          '所有群权限与角色变更均由群主 BIP-340 签名并经端到端加密广播给全群成员，各端本地强校验生效。',
                    ),
                  ],
                ),
              ),
            ),
          ),
        ],
      ),
    );
  }

  Widget _buildMemberRow(
    EchoController ctrl,
    EchoConversation conv,
    String member, {
    required String myPk,
    required bool isOwnerViewing,
    required double avatarCorners,
    required int now,
  }) {
    final isMe = member == myPk;
    final contact = member.contains('@')
        ? ctrl.contactForPeer(email: member)
        : ctrl.contactForSenderId(member);
    final name = isMe
        ? (ctrl.identity?.displayName.trim().isNotEmpty == true
            ? '${ctrl.identity!.displayName}（我）'
            : '我')
        : (contact?.name.trim().isNotEmpty == true
            ? contact!.name
            : (member.length > 14 ? '${member.substring(0, 12)}…' : member));
    final isGroupOwner = conv.groupOwner == member;
    final isAdmin = conv.groupPermissions.isAdmin(member);
    final mutedUntil = conv.groupPermissions.mutedUntil(member, now);
    final isBot = contact?.isBot == true;
    final canManage = isOwnerViewing &&
        !isMe &&
        !isGroupOwner &&
        RegExp(r'^[0-9a-f]{64}$').hasMatch(member);

    String roleLabel;
    Color? roleColor;
    if (isGroupOwner) {
      roleLabel = '群主';
      roleColor = TelegramColors.accent;
    } else if (isAdmin) {
      roleLabel = '管理员';
      roleColor = TelegramColors.online;
    } else if (mutedUntil != null) {
      roleLabel = mutedUntil == 0 ? '永久禁言中' : '禁言中';
      roleColor = TelegramColors.danger;
    } else if (member.contains('@')) {
      roleLabel = '纯邮箱成员';
      roleColor = TelegramColors.textSecondary;
    } else {
      roleLabel = isBot ? '独立 Bot' : '群成员';
      roleColor = TelegramColors.textSecondary;
    }

    return TgUserRow(
      compact: true,
      leading: TelegramAvatar(
        name: name,
        size: 40,
        corners: avatarCorners,
        imagePath: isMe ? ctrl.identity?.avatarPath : contact?.avatarPath,
      ),
      title: name,
      titleWidget: Row(
        children: <Widget>[
          Flexible(
            child: Text(
              name,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(
                fontSize: 15.5,
                fontWeight: FontWeight.w500,
                color: TelegramColors.textPrimary,
              ),
            ),
          ),
          if (isBot) ...<Widget>[
            const SizedBox(width: 6),
            const TgBotBadge(compact: true),
          ],
        ],
      ),
      subtitle: roleLabel,
      subtitleColor: roleColor,
      trailing: canManage
          ? Icon(
              Icons.chevron_right_rounded,
              size: 20,
              color: TelegramColors.textMuted,
            )
          : null,
      onTap: canManage
          ? () => _showMemberActions(ctrl, conv, member, name, isBot)
          : null,
    );
  }
}
