/// L4 聊天背景（5 套零体积渐变预设）。
library;

import 'package:flutter/material.dart';

import '../prefs/ui_prefs.dart';
import '../theme/telegram_theme.dart';

class ChatWallpaper {
  const ChatWallpaper({required this.id, required this.colors});

  final String id;
  final List<Color> colors;

  bool get isPlain => colors.isEmpty;
  String get name => UiPrefs.wallpaperLabel(id);
}

const List<ChatWallpaper> wallpaperChoices = <ChatWallpaper>[
  ChatWallpaper(id: 'plain', colors: <Color>[]),
  ChatWallpaper(
    id: 'dusk',
    colors: <Color>[Color(0xFF1E1B2E), Color(0xFF3A2E4F)],
  ),
  ChatWallpaper(
    id: 'forest',
    colors: <Color>[Color(0xFF10261B), Color(0xFF1E4433)],
  ),
  ChatWallpaper(
    id: 'ocean',
    colors: <Color>[Color(0xFF0A2233), Color(0xFF15496B)],
  ),
  ChatWallpaper(
    id: 'sunset',
    colors: <Color>[Color(0xFF331E2B), Color(0xFF6E3A2E)],
  ),
];

ChatWallpaper wallpaperOf(String id) => wallpaperChoices.firstWhere(
  (w) => w.id == id,
  orElse: () => wallpaperChoices.first,
);

class ChatWallpaperBackground extends StatelessWidget {
  const ChatWallpaperBackground({
    super.key,
    this.wallpaperId = 'plain',
    required this.child,
  });

  final String wallpaperId;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    final w = wallpaperOf(wallpaperId);
    if (w.isPlain) {
      return ColoredBox(color: TelegramColors.bgChat, child: child);
    }
    return DecoratedBox(
      decoration: BoxDecoration(
        gradient: LinearGradient(
          begin: Alignment.topCenter,
          end: Alignment.bottomCenter,
          colors: w.colors,
        ),
      ),
      child: child,
    );
  }
}
