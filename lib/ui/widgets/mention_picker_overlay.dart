/// 群聊 `@` 提及悬浮候选列表（对齐 Telegram 群聊 @ 成员与独立 Bot 补全）。
library;

import 'package:flutter/material.dart';

import '../theme/telegram_theme.dart';
import 'glass_surface.dart';
import 'telegram_avatar.dart';
import 'telegram_list_item.dart';

class MentionCandidate {
  const MentionCandidate({
    required this.name,
    required this.insertText,
    this.target,
    this.subtitle = '',
    this.avatarPath,
    this.isBot = false,
    this.isAll = false,
  });

  final String name;
  final String insertText;
  final String? target;
  final String subtitle;
  final String? avatarPath;
  final bool isBot;
  final bool isAll;
}

class MentionPickerOverlay extends StatelessWidget {
  const MentionPickerOverlay({
    super.key,
    required this.candidates,
    required this.avatarCorners,
    required this.onSelect,
  });

  final List<MentionCandidate> candidates;
  final double avatarCorners;
  final ValueChanged<MentionCandidate> onSelect;

  @override
  Widget build(BuildContext context) {
    if (candidates.isEmpty) return const SizedBox.shrink();
    return Padding(
      padding: const EdgeInsets.fromLTRB(7, 0, 7, 6),
      child: Center(
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 740, maxHeight: 220),
          child: GlassSurface.capsule(
            radius: 18,
            padding: const EdgeInsets.symmetric(vertical: 4),
            child: ListView.separated(
              shrinkWrap: true,
              padding: EdgeInsets.zero,
              itemCount: candidates.length,
              separatorBuilder: (_, _) => const Divider(indent: 56),
              itemBuilder: (_, i) {
                final c = candidates[i];
                return InkWell(
                  onTap: () => onSelect(c),
                  child: Padding(
                    padding: const EdgeInsets.symmetric(
                      horizontal: 12,
                      vertical: 8,
                    ),
                    child: Row(
                      children: <Widget>[
                        if (c.isAll)
                          CircleAvatar(
                            radius: 16,
                            backgroundColor: TelegramColors.accent
                                .withValues(alpha: 0.16),
                            child: Icon(
                              Icons.alternate_email_rounded,
                              size: 17,
                              color: TelegramColors.accent,
                            ),
                          )
                        else
                          TelegramAvatar(
                            name: c.name,
                            size: 32,
                            corners: avatarCorners,
                            imagePath: c.avatarPath,
                          ),
                        const SizedBox(width: 10),
                        Expanded(
                          child: Column(
                            crossAxisAlignment: CrossAxisAlignment.start,
                            mainAxisSize: MainAxisSize.min,
                            children: <Widget>[
                              Row(
                                children: <Widget>[
                                  Flexible(
                                    child: Text(
                                      c.name,
                                      maxLines: 1,
                                      overflow: TextOverflow.ellipsis,
                                      style: TextStyle(
                                        fontSize: 14.5,
                                        fontWeight: FontWeight.w600,
                                        color: TelegramColors.textPrimary,
                                      ),
                                    ),
                                  ),
                                  if (c.isBot) ...<Widget>[
                                    const SizedBox(width: 6),
                                    const TgBotBadge(compact: true),
                                  ],
                                ],
                              ),
                              if (c.subtitle.isNotEmpty)
                                Text(
                                  c.subtitle,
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
                      ],
                    ),
                  ),
                );
              },
            ),
          ),
        ),
      ),
    );
  }
}
