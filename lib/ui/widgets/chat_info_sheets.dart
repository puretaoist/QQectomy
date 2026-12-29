import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../../api/echo_controller.dart';
import '../../api/echo_models.dart';
import '../theme/telegram_theme.dart';
import 'glass_surface.dart';
import 'group_management_dialogs.dart';
import 'telegram_avatar.dart';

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
            _copyableInfoLine(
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
            _copyableInfoLine(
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
            if (conv.leftOrRemoved)
              _infoLine('群状态', '已退出或被移出（旧记录仅供只读查看）', danger: true),
            const SizedBox(height: 10),
            Wrap(
              spacing: 8,
              runSpacing: 6,
              children: <Widget>[
                if (isOwner && !conv.leftOrRemoved) ...<Widget>[
                  OutlinedButton.icon(
                    icon: const Icon(Icons.image_outlined, size: 17),
                    label: Text(
                      conv.avatarSha256 == null ? '设置群头像' : '更换群头像',
                    ),
                    onPressed: () async {
                      Navigator.of(context).pop();
                      try {
                        await ctrl.pickAndSetGroupAvatar(conv.id);
                      } on Object catch (e) {
                        messenger.showSnackBar(
                          SnackBar(content: Text('$e')),
                        );
                      }
                    },
                  ),
                  if (conv.avatarSha256 != null)
                    OutlinedButton.icon(
                      icon: const Icon(Icons.hide_image_outlined, size: 17),
                      label: const Text('移除群头像'),
                      onPressed: () async {
                        Navigator.of(context).pop();
                        try {
                          await ctrl.clearGroupAvatar(conv.id);
                        } on Object catch (e) {
                          messenger.showSnackBar(
                            SnackBar(content: Text('$e')),
                          );
                        }
                      },
                    ),
                  OutlinedButton.icon(
                    icon: const Icon(Icons.group_outlined, size: 17),
                    label: const Text('管理成员'),
                    onPressed: () async {
                      Navigator.of(context).pop();
                      await showManageGroupMembersDialog(context, ctrl, conv);
                    },
                  ),
                  OutlinedButton.icon(
                    icon: const Icon(Icons.edit_outlined, size: 17),
                    label: const Text('修改群名'),
                    onPressed: () async {
                      Navigator.of(context).pop();
                      await showRenameGroupDialog(context, ctrl, conv);
                    },
                  ),
                  OutlinedButton.icon(
                    icon: Icon(
                      Icons.delete_forever_outlined,
                      size: 17,
                      color: TelegramColors.danger,
                    ),
                    label: Text(
                      '解散群聊',
                      style: TextStyle(color: TelegramColors.danger),
                    ),
                    onPressed: () async {
                      Navigator.of(context).pop();
                      try {
                        await ctrl.disbandGroup(conv.id);
                        messenger.showSnackBar(
                          const SnackBar(content: Text('已发送签名解散通知')),
                        );
                      } on Object catch (e) {
                        messenger.showSnackBar(SnackBar(content: Text('$e')));
                      }
                    },
                  ),
                ],
                if (!conv.leftOrRemoved && !isOwner)
                  OutlinedButton.icon(
                    icon: const Icon(Icons.exit_to_app_rounded, size: 17),
                    label: const Text('退出群聊'),
                    onPressed: () async {
                      Navigator.of(context).pop();
                      try {
                        await ctrl.leaveGroup(conv.id);
                        messenger.showSnackBar(
                          const SnackBar(content: Text('已退出该群，旧消息仅本机保留')),
                        );
                      } on Object catch (e) {
                        messenger.showSnackBar(SnackBar(content: Text('$e')));
                      }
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
                final desc = ctrl.p2pStatus.blockedByProxy
                    ? '已因代理隐私策略禁用'
                    : connected
                        ? '${peer.pathLabel}（${peer.remoteAddr}）'
                        : '未直连 · 本机 ${ctrl.p2pStatus.natTypeLabel}';
                return Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: <Widget>[
                    _infoLine('P2P 状态', desc),
                    const SizedBox(height: 8),
                    Row(
                      children: <Widget>[
                        FilledButton.tonalIcon(
                          icon: const Icon(Icons.swap_horiz_rounded, size: 18),
                          label: Text(connected ? 'P2P 已直连' : '尝试 P2P 直连'),
                          onPressed: () async {
                            try {
                              await ctrl.connectP2pPeer(conv.peerPubkey!);
                              messenger.showSnackBar(
                                const SnackBar(
                                  content: Text('已通过 Nostr 加密信令发起 P2P 打洞…'),
                                ),
                              );
                            } on Object catch (e) {
                              messenger.showSnackBar(SnackBar(content: Text('$e')));
                            }
                          },
                        ),
                      ],
                    ),
                  ],
                );
              },
            ),
          ],
        ],
      ),
    ),
  );
}

Widget _infoLine(String k, String v, {bool danger = false}) => Padding(
  padding: const EdgeInsets.symmetric(vertical: 4),
  child: Row(
    crossAxisAlignment: CrossAxisAlignment.start,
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
          style: TextStyle(
            fontSize: 13.5,
            color: danger
                ? TelegramColors.danger
                : TelegramColors.textPrimary,
          ),
        ),
      ),
    ],
  ),
);

Widget _copyableInfoLine(
  String k,
  String v, {
  required VoidCallback onCopy,
}) => Padding(
  padding: const EdgeInsets.symmetric(vertical: 4),
  child: Row(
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
          maxLines: 1,
          overflow: TextOverflow.ellipsis,
          style: TextStyle(fontSize: 13.5, color: TelegramColors.textPrimary),
        ),
      ),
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
