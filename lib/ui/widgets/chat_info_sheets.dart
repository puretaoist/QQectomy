import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../../api/echo_controller.dart';
import '../../api/echo_models.dart';
import '../pages/group_permissions_page.dart';
import '../pages/shared_media_page.dart';
import '../theme/telegram_theme.dart';
import 'glass_surface.dart';
import 'group_management_dialogs.dart';
import 'telegram_avatar.dart';
import 'telegram_list_item.dart';

void showMessageInfoSheet(BuildContext context, EchoMessage m) {
  final dt = DateTime.fromMillisecondsSinceEpoch(m.createdAt * 1000);
  showGlassSheet<void>(
    context: context,
    builder: (_) => SingleChildScrollView(
      padding: const EdgeInsets.fromLTRB(20, 16, 20, 20),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.start,
        children: <Widget>[
          Text(
            '投递详情',
            style: TextStyle(
              fontSize: 17,
              fontWeight: FontWeight.w700,
              color: TelegramColors.textPrimary,
            ),
          ),
          const SizedBox(height: 12),
          _infoLine('投递', m.deliveryDescription),
          _infoLine('状态', m.deliveryStatusLabel),
          _infoLine(
            '加密状态',
            m.encrypted ? '端到端加密' : '明文兼容邮件',
          ),
          _infoLine('发送时间', dt.toString().substring(0, 19)),
          _infoLine('消息 ID', m.id),
          if (m.error != null) _infoLine('失败原因', m.error!, danger: true),
        ],
      ),
    ),
  );
}

void showConversationInfoSheet(
  BuildContext context,
  EchoController ctrl,
  EchoConversation conv,
) {
  final messenger = ScaffoldMessenger.of(context);
  final myPk = ctrl.identity?.pubkeyHex ?? '';
  final isOwner = conv.groupOwner != null && conv.groupOwner == myPk;
  showGlassSheet<void>(
    context: context,
    builder: (_) => SingleChildScrollView(
      padding: const EdgeInsets.fromLTRB(20, 18, 20, 22),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.start,
        children: <Widget>[
          Row(
            children: <Widget>[
              TelegramAvatar(
                name: conv.title,
                size: 48,
                isGroup: conv.kind == ConversationKind.group,
                imagePath: ctrl.avatarPathForConversation(conv),
              ),
              const SizedBox(width: 14),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: <Widget>[
                    Text(
                      conv.title,
                      style: TextStyle(
                        fontSize: 18,
                        fontWeight: FontWeight.w700,
                        color: TelegramColors.textPrimary,
                      ),
                    ),
                    const SizedBox(height: 2),
                    Text(
                      '通道：${conv.preferredRoute.label}',
                      style: TextStyle(
                        fontSize: 13,
                        color: TelegramColors.textSecondary,
                      ),
                    ),
                  ],
                ),
              ),
            ],
          ),
          const SizedBox(height: 14),
          if (conv.peerPubkey != null && conv.peerPubkey!.isNotEmpty)
            _infoLine(
              'Nostr 公钥',
              conv.peerPubkey!,
              onCopy: () {
                Clipboard.setData(ClipboardData(text: conv.peerPubkey!));
                messenger.showSnackBar(
                  const SnackBar(content: Text('已复制对方公钥')),
                );
              },
            ),
          if (conv.peerEmail != null && conv.peerEmail!.isNotEmpty)
            _infoLine(
              '兜底邮箱',
              conv.peerEmail!,
              onCopy: () {
                Clipboard.setData(ClipboardData(text: conv.peerEmail!));
                messenger.showSnackBar(
                  const SnackBar(content: Text('已复制对方邮箱')),
                );
              },
            ),
          if (conv.kind == ConversationKind.group) ...<Widget>[
            _infoLine(
              '加密小群成员',
              '${conv.members.length}/$kGroupMaxMembers 人（含自己） · v${conv.groupVersion}',
            ),
            if (!conv.leftOrRemoved)
              _infoLine(
                '群权限状态',
                [
                  if (!conv.groupPermissions.sendMessages) '全员禁言',
                  if (!conv.groupPermissions.sendMedia) '禁发媒体',
                  if (conv.groupPermissions.slowModeSecs > 0)
                    '慢速 ${conv.groupPermissions.slowModeSecs}s',
                  if (conv.groupPermissions.admins.isNotEmpty)
                    '${conv.groupPermissions.admins.length} 名管理员',
                  if (conv.groupPermissions.mutedMembers.isNotEmpty)
                    '${conv.groupPermissions.mutedMembers.length} 人禁言',
                ].isEmpty
                    ? '默认全员开放'
                    : [
                        if (!conv.groupPermissions.sendMessages) '全员禁言',
                        if (!conv.groupPermissions.sendMedia) '禁发媒体',
                        if (conv.groupPermissions.slowModeSecs > 0)
                          '慢速 ${conv.groupPermissions.slowModeSecs}s',
                        if (conv.groupPermissions.admins.isNotEmpty)
                          '${conv.groupPermissions.admins.length} 名管理员',
                        if (conv.groupPermissions.mutedMembers.isNotEmpty)
                          '${conv.groupPermissions.mutedMembers.length} 人禁言',
                      ].join(' · '),
              ),
            if (conv.leftOrRemoved)
              _infoLine('群状态', '已退出或被移出（旧记录仅供只读查看）', danger: true),
            const SizedBox(height: 10),
            Wrap(
              spacing: 8,
              runSpacing: 8,
              children: <Widget>[
                if (!conv.leftOrRemoved)
                  TgButton(
                    icon: Icons.admin_panel_settings_outlined,
                    label: isOwner ? '群组权限与角色' : '查看群权限',
                    primary: isOwner,
                    dense: true,
                    onPressed: () {
                      Navigator.of(context).pop();
                      Navigator.of(context).push(
                        MaterialPageRoute<void>(
                          builder: (_) => GroupPermissionsPage(
                            conversationId: conv.id,
                          ),
                        ),
                      );
                    },
                  ),
                if (isOwner && !conv.leftOrRemoved) ...<Widget>[
                  TgButton(
                    icon: Icons.image_outlined,
                    label: conv.avatarSha256 == null ? '设置群头像' : '更换群头像',
                    dense: true,
                    onPressed: () {
                      Navigator.of(context).pop();
                      runWithErrorSnackBar(
                        messenger,
                        () => ctrl.pickAndSetGroupAvatar(conv.id),
                      );
                    },
                  ),
                  if (conv.avatarSha256 != null)
                    TgButton(
                      icon: Icons.hide_image_outlined,
                      label: '移除群头像',
                      dense: true,
                      onPressed: () {
                        Navigator.of(context).pop();
                        runWithErrorSnackBar(
                          messenger,
                          () => ctrl.clearGroupAvatar(conv.id),
                        );
                      },
                    ),
                  TgButton(
                    icon: Icons.group_outlined,
                    label: '管理成员',
                    dense: true,
                    onPressed: () async {
                      Navigator.of(context).pop();
                      await showManageGroupMembersDialog(context, ctrl, conv);
                    },
                  ),
                  TgButton(
                    icon: Icons.edit_outlined,
                    label: '修改群名',
                    dense: true,
                    onPressed: () async {
                      Navigator.of(context).pop();
                      await showRenameGroupDialog(context, ctrl, conv);
                    },
                  ),
                  TextButton.icon(
                    icon: Icon(
                      Icons.delete_forever_outlined,
                      size: 17,
                      color: TelegramColors.danger,
                    ),
                    label: Text(
                      '解散群聊',
                      style: TextStyle(color: TelegramColors.danger),
                    ),
                    onPressed: () {
                      Navigator.of(context).pop();
                      runWithErrorSnackBar(
                        messenger,
                        () => ctrl.disbandGroup(conv.id),
                        successText: '已发送签名解散通知',
                      );
                    },
                  ),
                ],
                if (!conv.leftOrRemoved && !isOwner)
                  TextButton.icon(
                    icon: Icon(
                      Icons.exit_to_app_rounded,
                      size: 17,
                      color: TelegramColors.danger,
                    ),
                    label: Text(
                      '退出群聊',
                      style: TextStyle(color: TelegramColors.danger),
                    ),
                    onPressed: () {
                      Navigator.of(context).pop();
                      runWithErrorSnackBar(
                        messenger,
                        () => ctrl.leaveGroup(conv.id),
                        successText: '已退出该群，旧消息仅本机保留',
                      );
                    },
                  ),
              ],
            ),
          ],
          if (conv.peerPubkey != null && conv.peerPubkey!.isNotEmpty) ...<Widget>[
            const SizedBox(height: 6),
            Builder(
              builder: (_) {
                final peer = ctrl.p2pStatus.peerStatus(conv.peerPubkey);
                final connected = peer != null && peer.connected;
                final quality = connected ? peer.qualitySummary : '';
                final desc = ctrl.p2pStatus.blockedByProxy
                    ? '已因代理隐私策略禁用'
                    : connected
                        ? quality.isNotEmpty
                            ? '${peer.pathLabel}（${peer.remoteAddr}）· $quality'
                            : '${peer.pathLabel}（${peer.remoteAddr}）'
                        : '未直连 · 本机 ${ctrl.p2pStatus.natTypeLabel}';
                return Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: <Widget>[
                    _infoLine('P2P 状态', desc),
                    const SizedBox(height: 8),
                    Row(
                      children: <Widget>[
                        TgButton(
                          icon: Icons.swap_horiz_rounded,
                          label: connected ? 'P2P 已直连' : '尝试 P2P 直连',
                          primary: !connected,
                          dense: true,
                          onPressed: () => runWithErrorSnackBar(
                            messenger,
                            () => ctrl.connectP2pPeer(conv.peerPubkey!),
                            successText: '已通过 Nostr 加密信令发起 P2P 打洞…',
                          ),
                        ),
                      ],
                    ),
                  ],
                );
              },
            ),
          ],
          const SizedBox(height: 12),
          const Divider(),
          const SizedBox(height: 8),
          Wrap(
            spacing: 8,
            runSpacing: 8,
            children: <Widget>[
              TgButton(
                icon: Icons.perm_media_outlined,
                label: '共享媒体与文件',
                dense: true,
                onPressed: () {
                  Navigator.of(context).pop();
                  Navigator.of(context).push(
                    MaterialPageRoute<void>(
                      builder: (_) => SharedMediaPage(
                        ctrl: ctrl,
                        conversation: conv,
                      ),
                    ),
                  );
                },
              ),
              TgButton(
                icon: conv.pinned
                    ? Icons.push_pin_rounded
                    : Icons.push_pin_outlined,
                label: conv.pinned ? '取消置顶' : '置顶对话',
                dense: true,
                onPressed: () {
                  Navigator.of(context).pop();
                  runWithErrorSnackBar(
                    messenger,
                    () => ctrl.setConversationFlags(
                      conversationId: conv.id,
                      pinned: !conv.pinned,
                    ),
                    successText: conv.pinned ? '已取消置顶' : '已置顶对话',
                  );
                },
              ),
              TgButton(
                icon: conv.archived
                    ? Icons.unarchive_outlined
                    : Icons.archive_outlined,
                label: conv.archived ? '移出归档' : '归档对话',
                dense: true,
                onPressed: () {
                  Navigator.of(context).pop();
                  runWithErrorSnackBar(
                    messenger,
                    () => ctrl.setConversationFlags(
                      conversationId: conv.id,
                      archived: !conv.archived,
                    ),
                    successText: conv.archived ? '已移出归档' : '已归档对话',
                  );
                },
              ),
              TextButton.icon(
                icon: Icon(
                  Icons.cleaning_services_outlined,
                  size: 17,
                  color: TelegramColors.danger,
                ),
                label: Text(
                  '清空聊天记录',
                  style: TextStyle(color: TelegramColors.danger),
                ),
                onPressed: () async {
                  final ok = await showTgConfirmDialog(
                    context,
                    title: '清空本地聊天记录？',
                    content: '仅删除本机该会话的全部历史消息，不影响对方设备。',
                    confirmLabel: '清空',
                    danger: true,
                  );
                  if (!ok || !context.mounted) return;
                  Navigator.of(context).pop();
                  await runWithErrorSnackBar(
                    messenger,
                    () => ctrl.clearConversation(conv.id),
                    successText: '已清空本地聊天记录',
                  );
                },
              ),
            ],
          ),
        ],
      ),
    ),
  );
}

Widget _infoLine(
  String k,
  String v, {
  bool danger = false,
  VoidCallback? onCopy,
}) =>
    Padding(
      padding: const EdgeInsets.symmetric(vertical: 4),
      child: Row(
        crossAxisAlignment:
            onCopy != null ? CrossAxisAlignment.center : CrossAxisAlignment.start,
        children: <Widget>[
          SizedBox(
            width: 82,
            child: Text(
              k,
              style: TextStyle(fontSize: 13.5, color: TelegramColors.textSecondary),
            ),
          ),
          Expanded(
            child: Text(
              v,
              maxLines: onCopy != null ? 1 : null,
              overflow: onCopy != null ? TextOverflow.ellipsis : null,
              style: TextStyle(
                fontSize: 13.5,
                color: danger ? TelegramColors.danger : TelegramColors.textPrimary,
              ),
            ),
          ),
          if (onCopy != null)
            IconButton(
              visualDensity: VisualDensity.compact,
              icon: Icon(
                Icons.copy_rounded,
                size: 16,
                color: TelegramColors.accent,
              ),
              onPressed: onCopy,
            ),
        ],
      ),
    );
