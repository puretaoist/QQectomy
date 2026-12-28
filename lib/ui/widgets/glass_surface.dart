/// Telegram 统一毛玻璃表面（基于 Flutter 原生 BackdropFilter + ClipRRect）与底部弹层。
library;

import 'dart:ui' as ui;

import 'package:flutter/material.dart';

import '../theme/telegram_theme.dart';
import 'glass_capsule_border.dart';

enum _GlassKind { custom, mainTabs, chatTop, input }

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
  }) : _kind = _GlassKind.custom;

  /// 主界面 Tab 胶囊（mainTabs 参数）。
  const GlassSurface.capsule({
    super.key,
    required this.child,
    this.radius = 23,
    this.showBorder = true,
    this.padding,
    this.alignment,
  }) : _kind = _GlassKind.mainTabs,
       color = null,
       blurSigma = GlassCapsule.blurSigma,
       shadow = true;

  /// 聊天页顶栏胶囊（topPanelChatActivity 参数）。
  const GlassSurface.chatTop({
    super.key,
    required this.child,
    this.radius = 23,
    this.showBorder = true,
    this.padding,
    this.alignment,
  }) : _kind = _GlassKind.chatTop,
       color = null,
       blurSigma = GlassCapsule.blurSigma,
       shadow = true;

  /// 聊天页输入岛（ChatActivity blurredBackgroundColorProvider 参数）。
  const GlassSurface.input({
    super.key,
    required this.child,
    this.radius = 22,
    this.showBorder = true,
    this.padding,
    this.alignment,
  }) : _kind = _GlassKind.input,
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
  final _GlassKind _kind;

  @override
  Widget build(BuildContext context) {
    final dark = Theme.of(context).brightness == Brightness.dark;
    final br = BorderRadius.circular(radius);
    late final Color base;
    late final Color strokeTop;
    late final Color strokeBottom;
    late final List<BoxShadow> boxShadows;
    switch (_kind) {
      case _GlassKind.mainTabs:
        base = GlassCapsule.tabFill();
        strokeTop = GlassCapsule.strokeTop();
        strokeBottom = GlassCapsule.strokeBottom();
        boxShadows = GlassCapsule.shadows();
        break;
      case _GlassKind.chatTop:
        base = GlassCapsule.chatTopFill();
        strokeTop = GlassCapsule.chatTopStrokeTop();
        strokeBottom = GlassCapsule.chatTopStrokeBottom();
        boxShadows = GlassCapsule.chatTopShadows();
        break;
      case _GlassKind.input:
        base = GlassCapsule.inputFill();
        strokeTop = GlassCapsule.inputStrokeTop();
        strokeBottom = GlassCapsule.inputStrokeBottom();
        boxShadows = GlassCapsule.chatTopShadows();
        break;
      case _GlassKind.custom:
        base = color ?? TelegramColors.bgGlassPanel.withValues(alpha: 0.78);
        strokeTop = dark ? const Color(0x1AFFFFFF) : Colors.white;
        strokeBottom = strokeTop;
        boxShadows = shadow
            ? <BoxShadow>[
                BoxShadow(
                  color: Colors.black.withValues(alpha: dark ? 0.28 : 0.12),
                  blurRadius: 12,
                  offset: const Offset(0, 3),
                ),
              ]
            : const <BoxShadow>[];
        break;
    }

    Widget content = Container(
      padding: padding,
      alignment: alignment,
      decoration: BoxDecoration(color: base, borderRadius: br),
      foregroundDecoration: _kind == _GlassKind.custom && showBorder
          ? BoxDecoration(
              borderRadius: br,
              border: Border.all(color: strokeTop, width: 0.55),
            )
          : null,
      child: child,
    );

    if (_kind != _GlassKind.custom && showBorder) {
      content = GlassCapsuleBorder(
        radius: radius,
        topColor: strokeTop,
        bottomColor: strokeBottom,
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
      decoration: BoxDecoration(borderRadius: br, boxShadow: boxShadows),
      child: surface,
    );
  }
}

/// 底部弹层：TG 弹层圆角 14dp，暗色不透明底色保证表单可读性。
Future<T?> showGlassSheet<T>({
  required BuildContext context,
  required WidgetBuilder builder,
  bool isScrollControlled = false,
  double radius = 14,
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
      child: Material(
        color: TelegramColors.bgGlassPanel,
        clipBehavior: Clip.antiAlias,
        shape: RoundedRectangleBorder(borderRadius: br),
        child: SafeArea(top: false, child: builder(ctx)),
      ),
    );
  },
);
