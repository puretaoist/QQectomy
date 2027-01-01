import 'package:flutter/material.dart';

import '../../api/echo_models.dart';
import '../theme/telegram_theme.dart';
import 'telegram_avatar.dart';
import 'telegram_list_item.dart';

/// Telegram 70dp 对话列表行。
class ConversationRow extends StatelessWidget {
  const ConversationRow({
    super.key,
    required this.conversation,
    required this.selected,
    required this.avatarPath,
    required this.avatarCorners,
    required this.onTap,
    this.isBot = false,
  });

  final EchoConversation conversation;
  final bool selected;
  final String? avatarPath;
  final double avatarCorners;
  final VoidCallback onTap;
  final bool isBot;

  @override
  Widget build(BuildContext context) {
    final c = conversation;
    final timeLabel = _fmtShortTime(c.lastTime);
    return Material(
      color: selected
          ? TelegramColors.accent.withValues(alpha: 0.14)
          : Colors.transparent,
      child: InkWell(
        onTap: onTap,
        child: SizedBox(
          height: TelegramMetrics.chatRowHeight,
          child: Padding(
            padding: const EdgeInsets.symmetric(
              horizontal: TelegramMetrics.chatRowPadding,
            ),
            child: Row(
              children: <Widget>[
                TelegramAvatar(
                  name: c.title,
                  size: TelegramMetrics.avatarSize,
                  corners: avatarCorners,
                  isGroup: c.kind == ConversationKind.group,
                  imagePath: avatarPath,
                ),
                const SizedBox(width: TelegramMetrics.chatAvatarGap),
                Expanded(
                  child: Column(
                    mainAxisAlignment: MainAxisAlignment.center,
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      Row(
                        children: <Widget>[
                          Expanded(
                            child: Row(
                              children: <Widget>[
                                Flexible(
                                  child: Text(
                                    c.title,
                                    maxLines: 1,
                                    overflow: TextOverflow.ellipsis,
                                    style: TextStyle(
                                      fontSize: TelegramMetrics.fontTitle,
                                      fontWeight: FontWeight.w600,
                                      color: TelegramColors.textPrimary,
                                    ),
                                  ),
                                ),
                                if (isBot)
                                  const Padding(
                                    padding: EdgeInsets.only(left: 5),
                                    child: TgBotBadge(compact: true),
                                  ),
                                if (c.hasNostr)
                                  const Padding(
                                    padding: EdgeInsets.only(left: 4),
                                    child: Icon(
                                      Icons.bolt,
                                      size: 14,
                                      color: Colors.amber,
                                    ),
                                  ),
                                if (c.hasEmail)
                                  Padding(
                                    padding: const EdgeInsets.only(left: 2),
                                    child: Icon(
                                      Icons.mail_outline,
                                      size: 13.5,
                                      color: TelegramColors.accent,
                                    ),
                                  ),
                              ],
                            ),
                          ),
                          if (timeLabel.isNotEmpty) ...<Widget>[
                            const SizedBox(width: 6),
                            Text(
                              timeLabel,
                              style: TextStyle(
                                fontSize: TelegramMetrics.fontTimestamp,
                                color: TelegramColors.textMuted,
                              ),
                            ),
                          ],
                        ],
                      ),
                      const SizedBox(height: 4),
                      Row(
                        children: <Widget>[
                          Expanded(
                            child: Text(
                              c.lastMessage.isEmpty ? '点击开始加密对话' : c.lastMessage,
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                              style: TextStyle(
                                fontSize: 14.5,
                                color: TelegramColors.textSecondary,
                              ),
                            ),
                          ),
                          if (c.unreadCount > 0) ...<Widget>[
                            const SizedBox(width: 8),
                            Container(
                              constraints: const BoxConstraints(minWidth: 22),
                              height: 22,
                              padding: const EdgeInsets.symmetric(
                                horizontal: 6,
                              ),
                              decoration: BoxDecoration(
                                color: TelegramColors.badge,
                                borderRadius: BorderRadius.circular(11),
                              ),
                              alignment: Alignment.center,
                              child: Text(
                                '${c.unreadCount}',
                                style: const TextStyle(
                                  fontSize: 12,
                                  fontWeight: FontWeight.w600,
                                  color: Colors.white,
                                ),
                              ),
                            ),
                          ],
                        ],
                      ),
                    ],
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }

  static String _fmtShortTime(int unixSecs) {
    if (unixSecs <= 0) return '';
    final dt = DateTime.fromMillisecondsSinceEpoch(unixSecs * 1000);
    final now = DateTime.now();
    if (dt.year == now.year && dt.month == now.month && dt.day == now.day) {
      final hh = dt.hour.toString().padLeft(2, '0');
      final mm = dt.minute.toString().padLeft(2, '0');
      return '$hh:$mm';
    }
    return '${dt.month}/${dt.day}';
  }
}
