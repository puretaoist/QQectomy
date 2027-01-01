/// Telegram 风格消息表情回应组件：
/// - `QuickReactionStrip`：悬浮菜单上方的一键常用表情条（👍 ❤️ 😂 🔥 🎉 👀）
/// - `MessageReactionChips`：气泡下方互动回应胶囊（高亮自己已点，点击即切换）
library;

import 'package:flutter/material.dart';

import '../theme/telegram_theme.dart';
import 'glass_surface.dart';

const List<String> kQuickReactions = <String>[
  '👍',
  '❤️',
  '😂',
  '🔥',
  '🎉',
  '👀',
];

class QuickReactionStrip extends StatelessWidget {
  const QuickReactionStrip({
    super.key,
    required this.onSelect,
    this.selectedEmojis = const <String>{},
  });

  final ValueChanged<String> onSelect;
  final Set<String> selectedEmojis;

  @override
  Widget build(BuildContext context) => GlassSurface.popup(
        radius: 24,
        padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 4),
        child: Material(
          color: Colors.transparent,
          child: Row(
            mainAxisSize: MainAxisSize.min,
            children: <Widget>[
              for (final emoji in kQuickReactions)
                InkWell(
                  onTap: () => onSelect(emoji),
                  customBorder: const CircleBorder(),
                  child: Container(
                    width: 36,
                    height: 36,
                    alignment: Alignment.center,
                    decoration: selectedEmojis.contains(emoji)
                        ? BoxDecoration(
                            color: TelegramColors.accent
                                .withValues(alpha: 0.22),
                            shape: BoxShape.circle,
                          )
                        : null,
                    child: Text(
                      emoji,
                      style: const TextStyle(fontSize: 20),
                    ),
                  ),
                ),
            ],
          ),
        ),
      );
}

class MessageReactionChips extends StatelessWidget {
  const MessageReactionChips({
    super.key,
    required this.reactions,
    required this.myPubkey,
    required this.outgoing,
    required this.onToggle,
  });

  final Map<String, List<String>> reactions;
  final String myPubkey;
  final bool outgoing;
  final ValueChanged<String> onToggle;

  @override
  Widget build(BuildContext context) {
    if (reactions.isEmpty) return const SizedBox.shrink();
    return Padding(
      padding: const EdgeInsets.only(top: 4),
      child: Wrap(
        spacing: 5,
        runSpacing: 4,
        alignment: outgoing ? WrapAlignment.end : WrapAlignment.start,
        children: <Widget>[
          for (final entry in reactions.entries)
            Builder(
              builder: (_) {
                final mine =
                    myPubkey.isNotEmpty && entry.value.contains(myPubkey);
                final bg = mine
                    ? TelegramColors.accent.withValues(
                        alpha: TelegramColors.isDark ? 0.34 : 0.20,
                      )
                    : TelegramColors.bgSidebar.withValues(
                        alpha: TelegramColors.isDark ? 0.72 : 0.85,
                      );
                final fg = mine
                    ? TelegramColors.accent
                    : TelegramColors.textPrimary;
                return Material(
                  color: bg,
                  shape: StadiumBorder(
                    side: BorderSide(
                      color: mine
                          ? TelegramColors.accent.withValues(alpha: 0.65)
                          : TelegramColors.divider,
                      width: 0.8,
                    ),
                  ),
                  child: InkWell(
                    onTap: () => onToggle(entry.key),
                    customBorder: const StadiumBorder(),
                    child: Padding(
                      padding: const EdgeInsets.symmetric(
                        horizontal: 8,
                        vertical: 3,
                      ),
                      child: Row(
                        mainAxisSize: MainAxisSize.min,
                        children: <Widget>[
                          Text(entry.key, style: const TextStyle(fontSize: 13)),
                          const SizedBox(width: 4),
                          Text(
                            '${entry.value.length}',
                            style: TextStyle(
                              fontSize: 11.5,
                              fontWeight: FontWeight.w600,
                              color: fg,
                            ),
                          ),
                        ],
                      ),
                    ),
                  ),
                );
              },
            ),
        ],
      ),
    );
  }
}
