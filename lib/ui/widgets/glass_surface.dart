/// Telegram 13 统一毛玻璃表面（基于 Flutter 原生 BackdropFilter + ClipRRect）与毛玻璃底部弹层。
library;

import 'dart:ui' as ui;

import 'package:flutter/material.dart';

import '../theme/telegram_theme.dart';
import 'glass_capsule_border.dart';

class GlassSurface extends StatelessWidget {
  const GlassSurface({
    super.key,
    required this.child,
    this.radius = 23,
    this.color,
    this.blurSigma = 20,
    this.showBorder = true,
    this.padding,
    this.shadow = false,
    this.alignment,
  }) : capsule = false;

  /// Telegram 官方玻璃胶囊档（顶部三胶囊、悬浮输入栏、跳到底部圆钮、4 槽底栏共用）。
  const GlassSurface.capsule({
    super.key,
    required this.child,
    this.radius = 23,
    this.showBorder = true,
    this.padding,
    this.alignment,
  }) : capsule = true,
       color = null,
       blurSigma = GlassCapsule.blurSigma,
       shadow = true;

  final Widget child;
  final double radius;
  final Color? color;
  final double blurSigma;
  final bool showBorder;
  final EdgeInsetsGeometry? padding;
  final bool shadow;
  final AlignmentGeometry? alignment;
  final bool capsule;

  @override
  Widget build(BuildContext context) {
    final dark = Theme.of(context).brightness == Brightness.dark;
    final base = capsule
        ? GlassCapsule.fill()
        : (color ?? TelegramColors.bgGlassPanel.withValues(alpha: 0.78));
    final br = BorderRadius.circular(radius);

    Widget content = Container(
      padding: padding,
      alignment: alignment,
      decoration: BoxDecoration(color: base, borderRadius: br),
      foregroundDecoration: !capsule && showBorder
          ? BoxDecoration(
              borderRadius: br,
              border: Border.all(
                color: dark ? const Color(0x1AFFFFFF) : Colors.white,
                width: 0.55,
              ),
            )
          : null,
      child: child,
    );

    if (capsule && showBorder) {
      content = GlassCapsuleBorder(
        radius: radius,
        topColor: GlassCapsule.strokeTop(),
        bottomColor: GlassCapsule.strokeBottom(),
        strokeWidth: GlassCapsule.strokeWidth,
        child: content,
      );
    }

    final surface = ClipRRect(
      borderRadius: br,
      child: BackdropFilter(
        filter: ui.ImageFilter.blur(sigmaX: blurSigma, sigmaY: blurSigma),
        child: content,
      ),
    );

    if (!shadow) return surface;
    return DecoratedBox(
      decoration: BoxDecoration(
        borderRadius: br,
        boxShadow: capsule
            ? GlassCapsule.shadows()
            : <BoxShadow>[
                BoxShadow(
                  color: Colors.black.withValues(alpha: dark ? 0.28 : 0.12),
                  blurRadius: 12,
                  offset: const Offset(0, 3),
                ),
              ],
      ),
      child: surface,
    );
  }
}

/// Telegram 毛玻璃底部弹层（封装 Flutter 原生 showModalBottomSheet + BackdropFilter）。
Future<T?> showGlassSheet<T>({
  required BuildContext context,
  required WidgetBuilder builder,
  bool isScrollControlled = false,
  double radius = 16,
  Color barrierColor = const Color(0x59000000),
}) => showModalBottomSheet<T>(
  context: context,
  backgroundColor: Colors.transparent,
  isScrollControlled: isScrollControlled,
  barrierColor: barrierColor,
  builder: (ctx) {
    final br = BorderRadius.vertical(top: Radius.circular(radius));
    return ClipRRect(
      borderRadius: br,
      child: BackdropFilter(
        filter: ui.ImageFilter.blur(sigmaX: 18, sigmaY: 18),
        child: Material(
          color: TelegramColors.bgSidebar.withValues(alpha: 0.92),
          clipBehavior: Clip.antiAlias,
          shape: RoundedRectangleBorder(borderRadius: br),
          child: SafeArea(top: false, child: builder(ctx)),
        ),
      ),
    );
  },
);
