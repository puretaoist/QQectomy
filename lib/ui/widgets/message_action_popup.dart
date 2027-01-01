/// Telegram 消息气泡旁毛玻璃浮层菜单（委托统一 `tg_popup_menu.dart`，支持顶部快捷表情条）。
library;

import 'package:flutter/material.dart';

import 'reaction_bar.dart';
import 'tg_popup_menu.dart';

class TgPopupAction {
  const TgPopupAction({
    required this.icon,
    required this.label,
    required this.onTap,
    this.danger = false,
  });

  final IconData icon;
  final String label;
  final VoidCallback onTap;
  final bool danger;
}

Future<void> showMessageActionPopup(
  BuildContext context, {
  required Rect anchor,
  required bool outgoing,
  required List<TgPopupAction> items,
  ValueChanged<String>? onSelectReaction,
  Set<String> selectedReactions = const <String>{},
}) =>
    showTgPopupMenu(
      context,
      anchor: anchor,
      alignRight: outgoing,
      width: 204,
      barrierAlpha: 0.20,
      header: onSelectReaction == null
          ? null
          : QuickReactionStrip(
              selectedEmojis: selectedReactions,
              onSelect: (emoji) {
                Navigator.of(context, rootNavigator: true).pop();
                onSelectReaction(emoji);
              },
            ),
      items: <TgPopupMenuItem>[
        for (final a in items)
          TgPopupMenuItem(
            icon: a.icon,
            label: a.label,
            onTap: a.onTap,
            danger: a.danger,
          ),
      ],
    );
