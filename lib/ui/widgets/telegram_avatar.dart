/// Telegram 风格圆形/可调圆角头像（8 色渐变首字，零外网依赖）。
library;

import 'dart:io';

import 'package:flutter/material.dart';

import '../theme/telegram_theme.dart';

Color _avatarColorFor(String name) {
  if (name.isEmpty) return TelegramColors.accent;
  final hash = name.codeUnits.fold<int>(0, (a, b) => (a * 31 + b) & 0x7FFFFFFF);
  const palette = <Color>[
    Color(0xFFE17076),
    Color(0xFF7BC862),
    Color(0xFFE5CA77),
    Color(0xFF65AADD),
    Color(0xFFEE7AAE),
    Color(0xFFA695E7),
    Color(0xFF6EC9CB),
    Color(0xFFFAA774),
  ];
  return palette[hash % palette.length];
}

class AvatarRepairScope extends InheritedWidget {
  const AvatarRepairScope({
    super.key,
    required this.onRepair,
    required super.child,
  });
  final VoidCallback onRepair;

  static final Map<String, DateTime> _lastRepair = <String, DateTime>{};

  static void requestOnce(String path, VoidCallback onRepair) {
    final now = DateTime.now();
    final last = _lastRepair[path];
    if (last != null && now.difference(last).inSeconds < 20) return;
    _lastRepair[path] = now;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      onRepair();
    });
  }

  @override
  bool updateShouldNotify(AvatarRepairScope oldWidget) => false;
}

class TelegramAvatar extends StatelessWidget {
  const TelegramAvatar({
    super.key,
    required this.name,
    this.size = TelegramMetrics.avatarSize,
    this.corners = 30.0,
    this.isGroup = false,
    this.imagePath,
  });

  final String name;
  final double size;
  final double corners;
  final bool isGroup;
  final String? imagePath;

  @override
  Widget build(BuildContext context) {
    final radius = corners * size / 56.0;
    final base = _avatarColorFor(name);
    final lighter = Color.lerp(base, Colors.white, 0.18)!;
    final box = Container(
      width: size,
      height: size,
      decoration: BoxDecoration(
        gradient: LinearGradient(
          begin: Alignment.topCenter,
          end: Alignment.bottomCenter,
          colors: <Color>[lighter, base],
        ),
        borderRadius: BorderRadius.circular(radius),
      ),
      alignment: Alignment.center,
      child: isGroup
          ? Icon(Icons.group, color: Colors.white, size: size * 0.48)
          : Text(
              name.isEmpty ? '?' : name.characters.first.toUpperCase(),
              style: TextStyle(
                color: Colors.white,
                fontSize: size * 0.42,
                fontWeight: FontWeight.w600,
              ),
            ),
    );
    Widget content = box;
    final path = (imagePath ?? '').trim();
    if (path.isNotEmpty) {
      final cacheExtent = (size * MediaQuery.of(context).devicePixelRatio)
          .ceil()
          .clamp(1, 512)
          .toInt();
      content = Image.file(
        File(path),
        width: size,
        height: size,
        fit: BoxFit.cover,
        gaplessPlayback: true,
        filterQuality: FilterQuality.medium,
        cacheWidth: cacheExtent,
        cacheHeight: cacheExtent,
        frameBuilder: (_, child, frame, wasSynchronouslyLoaded) =>
            frame == null && !wasSynchronouslyLoaded ? box : child,
        errorBuilder: (ctx, _, _) {
          final repair = ctx
              .getInheritedWidgetOfExactType<AvatarRepairScope>()
              ?.onRepair;
          if (repair != null) {
            AvatarRepairScope.requestOnce(path, repair);
          }
          return box;
        },
      );
    }
    return radius >= size / 2
        ? ClipOval(child: content)
        : ClipRRect(borderRadius: BorderRadius.circular(radius), child: content);
  }
}
