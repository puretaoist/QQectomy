/// Telegram 毛玻璃转发目标选择浮层（支持搜索会话、私聊、小群与「我的设备」）。
library;

import 'package:flutter/material.dart';

import '../../api/echo_controller.dart';
import '../../api/echo_models.dart';
import '../theme/telegram_theme.dart';
import 'glass_surface.dart';
import 'search_field_box.dart';
import 'telegram_avatar.dart';

Future<bool> showForwardTargetSheet(
  BuildContext context, {
  required EchoController ctrl,
  required List<String> messageIds,
  required double avatarCorners,
}) async {
  if (messageIds.isEmpty) return false;
  final target = await showGlassSheet<EchoConversation>(
    context: context,
    builder: (sheetCtx) => _ForwardTargetBody(
      ctrl: ctrl,
      count: messageIds.length,
      avatarCorners: avatarCorners,
    ),
  );
  if (target == null || !context.mounted) return false;
  final messenger = ScaffoldMessenger.of(context);
  try {
    await ctrl.forwardMessages(
      messageIds: messageIds,
      targetConversationId: target.id,
    );
    messenger.showSnackBar(
      SnackBar(
        content: Text('已转发 ${messageIds.length} 条消息至「${target.title}」'),
      ),
    );
    return true;
  } on Object catch (e) {
    messenger.showSnackBar(SnackBar(content: Text('转发失败：$e')));
    return false;
  }
}

class _ForwardTargetBody extends StatefulWidget {
  const _ForwardTargetBody({
    required this.ctrl,
    required this.count,
    required this.avatarCorners,
  });

  final EchoController ctrl;
  final int count;
  final double avatarCorners;

  @override
  State<_ForwardTargetBody> createState() => _ForwardTargetBodyState();
}

class _ForwardTargetBodyState extends State<_ForwardTargetBody> {
  final TextEditingController _searchCtl = TextEditingController();
  final FocusNode _searchFocus = FocusNode();
  String _query = '';

  @override
  void dispose() {
    _searchCtl.dispose();
    _searchFocus.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final q = _query.trim().toLowerCase();
    final list = widget.ctrl.acceptedConversations
        .where(
          (c) =>
              !c.leftOrRemoved &&
              (q.isEmpty ||
                  c.title.toLowerCase().contains(q) ||
                  (c.peerEmail ?? '').toLowerCase().contains(q)),
        )
        .toList(growable: false);

    return ConstrainedBox(
      constraints: BoxConstraints(
        maxHeight: MediaQuery.sizeOf(context).height * 0.68,
      ),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: <Widget>[
          Padding(
            padding: const EdgeInsets.fromLTRB(18, 14, 14, 8),
            child: Row(
              children: <Widget>[
                Expanded(
                  child: Text(
                    '转发 ${widget.count} 条消息到…',
                    style: TextStyle(
                      fontSize: 17,
                      fontWeight: FontWeight.w700,
                      color: TelegramColors.textPrimary,
                    ),
                  ),
                ),
                IconButton(
                  icon: Icon(
                    Icons.close_rounded,
                    color: TelegramColors.textSecondary,
                  ),
                  onPressed: () => Navigator.of(context).pop(),
                ),
              ],
            ),
          ),
          Padding(
            padding: const EdgeInsets.fromLTRB(14, 0, 14, 8),
            child: SearchFieldBox(
              controller: _searchCtl,
              focusNode: _searchFocus,
              hintText: '搜索对话或群聊',
              onChanged: (v) => setState(() => _query = v),
              onCleared: () => setState(() => _query = ''),
            ),
          ),
          const Divider(),
          Flexible(
            child: list.isEmpty
                ? Padding(
                    padding: const EdgeInsets.all(28),
                    child: Text(
                      '没有可选的对话',
                      style: TextStyle(color: TelegramColors.textSecondary),
                    ),
                  )
                : ListView.separated(
                    shrinkWrap: true,
                    itemCount: list.length,
                    separatorBuilder: (_, _) => const Divider(indent: 68),
                    itemBuilder: (ctx, i) {
                      final conv = list[i];
                      return ListTile(
                        leading: TelegramAvatar(
                          name: conv.title,
                          size: 42,
                          corners: widget.avatarCorners,
                          isGroup: conv.kind == ConversationKind.group,
                          imagePath: widget.ctrl.avatarPathForConversation(conv),
                        ),
                        title: Text(
                          conv.title,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: TextStyle(
                            fontWeight: FontWeight.w600,
                            color: TelegramColors.textPrimary,
                          ),
                        ),
                        subtitle: Text(
                          conv.kind == ConversationKind.group
                              ? '${conv.members.length} 位成员'
                              : (conv.isSavedMessages ? '本地传输助手' : '私聊'),
                          style: TextStyle(
                            fontSize: 12.5,
                            color: TelegramColors.textSecondary,
                          ),
                        ),
                        onTap: () => Navigator.of(ctx).pop(conv),
                      );
                    },
                  ),
          ),
        ],
      ),
    );
  }
}
