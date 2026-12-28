/// Telegram 玻璃胶囊叠色与上下异色 0.4dp 描边。
library;

import 'dart:math' as math;

import 'package:flutter/material.dart';

import '../theme/telegram_theme.dart';

Color solveSrcColor(Color bg, Color target, double alpha) {
  assert(alpha > 0 && alpha <= 1);
  int channel(double out, double back) =>
      ((out - back * (1 - alpha)) / alpha).round().clamp(0, 255);
  return Color.fromARGB(
    (alpha * 255).round(),
    channel(target.r * 255, bg.r * 255),
    channel(target.g * 255, bg.g * 255),
    channel(target.b * 255, bg.b * 255),
  );
}

class GlassCapsule {
  GlassCapsule._();

  /// LiteMode.FLAG_LIQUID_GLASS 开启时官方用 0.85，关闭时 0.76。
  static const double alpha = 0.76;
  static const double strokeWidth = 0.4;
  static const double blurSigma = 24;
  static const double shadowBlurRadius = 2.667;
  static const Offset shadowOffset = Offset(0, 0.85);

  /// mainTabs 底栏胶囊（solveSrcColor(bg, glass_targetMainTabs, 0.76)）。
  static Color tabFill() =>
      solveSrcColor(TelegramColors.bgApp, TelegramColors.glassTargetTabs, alpha);

  /// topPanelChatActivity：基色 chat_topPanelBackground * 0.76。
  static Color chatTopFill() =>
      TelegramColors.chatTopPanelBg.withValues(alpha: alpha);

  /// 输入岛：浅色 216/255，暗色 0.76（ChatActivity.java blurredBackgroundColorProvider）。
  static Color inputFill() => TelegramColors.messagePanelBg.withValues(
    alpha: TelegramColors.isDark ? alpha : 216 / 255,
  );

  static Color strokeTop() => TelegramColors.isDark
      ? const Color(0x06FFFFFF)
      : const Color(0x11000000);

  static Color strokeBottom() => TelegramColors.isDark
      ? const Color(0x11FFFFFF)
      : const Color(0x20000000);

  static Color chatTopStrokeTop() =>
      TelegramColors.isDark ? const Color(0x20FFFFFF) : Colors.white;

  static Color chatTopStrokeBottom() =>
      TelegramColors.isDark ? const Color(0x14FFFFFF) : Colors.white;

  static Color inputStrokeTop() =>
      TelegramColors.isDark ? const Color(0x16FFFFFF) : Colors.white;

  static Color inputStrokeBottom() =>
      TelegramColors.isDark ? const Color(0x14FFFFFF) : Colors.white;

  static List<BoxShadow> shadows() => <BoxShadow>[
    BoxShadow(
      color: TelegramColors.isDark
          ? const Color(0x04FFFFFF)
          : const Color(0x20000000),
      blurRadius: shadowBlurRadius,
      offset: shadowOffset,
    ),
  ];

  static List<BoxShadow> chatTopShadows() => <BoxShadow>[
    BoxShadow(
      color: TelegramColors.isDark
          ? Colors.transparent
          : const Color(0x20000000),
      blurRadius: 2.5,
      offset: const Offset(0, 0.85),
    ),
  ];
}

class GlassCapsuleBorder extends StatelessWidget {
  const GlassCapsuleBorder({
    super.key,
    required this.radius,
    required this.topColor,
    required this.bottomColor,
    this.strokeWidth = 0.4,
    required this.child,
  });

  final double radius;
  final Color topColor;
  final Color bottomColor;
  final double strokeWidth;
  final Widget child;

  @override
  Widget build(BuildContext context) => CustomPaint(
    foregroundPainter: _CapsuleBorderPainter(
      radius: radius,
      topColor: topColor,
      bottomColor: bottomColor,
      strokeWidth: strokeWidth,
    ),
    child: child,
  );
}

class _CapsuleBorderPainter extends CustomPainter {
  const _CapsuleBorderPainter({
    required this.radius,
    required this.topColor,
    required this.bottomColor,
    required this.strokeWidth,
  });

  final double radius;
  final Color topColor;
  final Color bottomColor;
  final double strokeWidth;

  @override
  void paint(Canvas canvas, Size size) {
    if (size.isEmpty || strokeWidth <= 0) return;
    if (topColor.a <= 0 && bottomColor.a <= 0) return;
    final half = strokeWidth / 2;
    final outline = RRect.fromRectAndRadius(
      (Offset.zero & size).deflate(half),
      Radius.circular(math.max(0, radius - half)),
    );
    final paint = Paint()
      ..style = PaintingStyle.stroke
      ..strokeWidth = strokeWidth;
    final mid = size.height / 2;
    if (topColor.a > 0) {
      canvas.save();
      canvas.clipRect(Rect.fromLTRB(0, 0, size.width, mid));
      canvas.drawRRect(outline, paint..color = topColor);
      canvas.restore();
    }
    if (bottomColor.a > 0) {
      canvas.save();
      canvas.clipRect(Rect.fromLTRB(0, mid, size.width, size.height));
      canvas.drawRRect(outline, paint..color = bottomColor);
      canvas.restore();
    }
  }

  @override
  bool shouldRepaint(_CapsuleBorderPainter old) =>
      old.radius != radius ||
      old.topColor != topColor ||
      old.bottomColor != bottomColor ||
      old.strokeWidth != strokeWidth;
}
