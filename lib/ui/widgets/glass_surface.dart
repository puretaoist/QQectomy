/// Telegram 统一毛玻璃容器与底部弹层（底层模糊完全委托 `glass_blur.dart`）。
library;

import 'package:flutter/material.dart';

import '../theme/telegram_theme.dart';
import 'glass_blur.dart';

class GlassSurface extends StatelessWidget {
  /// 主界面 Tab / 通用胶囊。
  const GlassSurface.capsule({
    super.key,
    required this.child,
    this.radius = 23,
    this.padding,
    this.alignment,
    this.sigma = GlassBlur.defaultSigma,
  }) : _tone = GlassBlurTone.mainTabs;

  /// 聊天页顶栏胶囊。
  const GlassSurface.chatTop({
    super.key,
    required this.child,
    this.radius = 23,
    this.padding,
    this.alignment,
    this.sigma = GlassBlur.defaultSigma,
  }) : _tone = GlassBlurTone.chatTop;

  /// 聊天页输入岛。
  const GlassSurface.input({
    super.key,
    required this.child,
    this.radius = 22,
    this.padding,
    this.alignment,
    this.sigma = GlassBlur.defaultSigma,
  }) : _tone = GlassBlurTone.input;

  /// 锚点悬浮菜单。
  const GlassSurface.popup({
    super.key,
    required this.child,
    this.radius = 14,
    this.padding,
    this.alignment,
    this.sigma = GlassBlur.defaultSigma,
  }) : _tone = GlassBlurTone.popup;

  final Widget child;
  final double radius;
  final EdgeInsetsGeometry? padding;
  final AlignmentGeometry? alignment;
  final double sigma;
  final GlassBlurTone _tone;

  @override
  Widget build(BuildContext context) => ClipRRect(
        borderRadius: BorderRadius.circular(radius),
        child: Stack(
          fit: StackFit.passthrough,
          children: <Widget>[
            Positioned.fill(
              child: GlassBlurBackdrop(tone: _tone, sigma: sigma),
            ),
            Container(padding: padding, alignment: alignment, child: child),
          ],
        ),
      );
}

/// 底部弹层：复用 Flutter 原生 `showModalBottomSheet`（20dp 圆角、原生拖动手柄与软键盘避让）。
Future<T?> showGlassSheet<T>({
  required BuildContext context,
  required WidgetBuilder builder,
  bool isScrollControlled = false,
  bool showDragHandle = true,
  double radius = 20,
  Color barrierColor = const Color(0x52000000),
}) =>
    showModalBottomSheet<T>(
      context: context,
      backgroundColor: TelegramColors.bgGlassPanel,
      isScrollControlled: isScrollControlled,
      showDragHandle: showDragHandle,
      barrierColor: barrierColor,
      clipBehavior: Clip.antiAlias,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.vertical(top: Radius.circular(radius)),
      ),
      builder: (ctx) => Padding(
        padding: EdgeInsets.only(bottom: MediaQuery.viewInsetsOf(ctx).bottom),
        child: SafeArea(top: false, child: builder(ctx)),
      ),
    );
