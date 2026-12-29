import 'package:flutter/material.dart';

import '../../api/echo_models.dart';
import '../theme/telegram_theme.dart';

class MessageRequestsBanner extends StatelessWidget {
  const MessageRequestsBanner({
    super.key,
    required this.requests,
    required this.onRespond,
  });

  final List<EchoConversation> requests;
  final Future<void> Function(String cid, String action) onRespond;

  @override
  Widget build(BuildContext context) => Container(
    margin: const EdgeInsets.fromLTRB(12, 8, 12, 6),
    padding: const EdgeInsets.all(12),
    decoration: BoxDecoration(
      color: TelegramColors.accent.withValues(alpha: 0.11),
      borderRadius: BorderRadius.circular(14),
    ),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: <Widget>[
        Text(
          '消息请求与群邀请（${requests.length}）',
          style: TextStyle(
            fontSize: 13.5,
            fontWeight: FontWeight.w700,
            color: TelegramColors.accent,
          ),
        ),
        const SizedBox(height: 6),
        for (final req in requests)
          Padding(
            padding: const EdgeInsets.only(top: 6),
            child: Row(
              children: <Widget>[
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      Text(
                        '${req.kind == ConversationKind.group ? "[群邀请] " : ""}${req.title}',
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(
                          fontWeight: FontWeight.w600,
                          color: TelegramColors.textPrimary,
                        ),
                      ),
                      Text(
                        req.lastMessage,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(
                          fontSize: 12,
                          color: TelegramColors.textSecondary,
                        ),
                      ),
                    ],
                  ),
                ),
                TextButton(
                  onPressed: () => onRespond(req.id, 'accept'),
                  child: const Text('接受'),
                ),
                TextButton(
                  onPressed: () => onRespond(req.id, 'reject'),
                  child: const Text('拒绝'),
                ),
                TextButton(
                  onPressed: () => onRespond(req.id, 'block'),
                  child: Text(
                    '拉黑',
                    style: TextStyle(color: TelegramColors.danger),
                  ),
                ),
              ],
            ),
          ),
      ],
    ),
  );
}
