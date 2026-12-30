/// Telegram 统一毛玻璃表面（基于 Flutter 原生 BackdropFilter + ClipRRect）与底部弹层。
library;

import 'dart:ui' as ui;

import 'package:flutter/material.dart';

import '../theme/telegram_theme.dart';
import 'glass_capsule_border.dart';

enum _GlassKind { mainTabs, chatTop, input }

/// 对应 Telegram `DownscaleScrollableNoiseSuppressor` 的玻璃滤镜链：
/// `blur` 模糊 + `Saturation` 饱和度增强，经 `ImageFilter.compose` 合并为
/// 单个 ImageFilter 交给 BackdropFilter。
///
/// 注意：不能用 `ColorFiltered` 包住 `BackdropFilter`。实测该结构下
/// BackdropFilter 采样不到下层内容，胶囊会退化成一块实色。
class _GlassFilter {
  static const double saturation = 1.35;

  static List<double> get _saturationMatrix {
    const s = saturation;
    return <double>[
      0.213 + 0.787 * s, 0.715 - 0.715 * s, 0.072 - 0.072 * s, 0, 0,
      0.213 - 0.213 * s, 0.715 + 0.285 * s, 0.072 - 0.072 * s, 0, 0,
      0.213 - 0.213 * s, 0.715 - 0.715 * s, 0.072 + 0.928 * s, 0, 0,
      0, 0, 0, 1, 0,
    ];
  }

  static ui.ImageFilter filter(double sigma) => ui.ImageFilter.compose(
        outer: ColorFilter.matrix(_saturationMatrix),
        inner: ui.ImageFilter.blur(
          sigmaX: sigma,
          sigmaY: sigma,
          tileMode: TileMode.clamp,
        ),
      );
}

class GlassSurface extends StatelessWidget {
  /// 主界面 Tab 胶囊（mainTabs 参数）。
  const GlassSurface.capsule({
    super.key,
    required this.child,
    this.radius = 23,
    this.showBorder = true,
    this.padding,
    this.alignment,
  }) : _kind = _GlassKind.mainTabs;

  /// 聊天页顶栏胶囊（topPanelChatActivity 参数）。
  const GlassSurface.chatTop({
    super.key,
    required this.child,
    this.radius = 23,
    this.showBorder = true,
    this.padding,
    this.alignment,
  }) : _kind = _GlassKind.chatTop;

  /// 聊天页输入岛（ChatActivity blurredBackgroundColorProvider 参数）。
  const GlassSurface.input({
    super.key,
    required this.child,
    this.radius = 22,
    this.showBorder = true,
    this.padding,
    this.alignment,
  }) : _kind = _GlassKind.input;

  final Widget child;
  final double radius;
  final bool showBorder;
  final EdgeInsetsGeometry? padding;
  final AlignmentGeometry? alignment;
  final _GlassKind _kind;

  @override
  Widget build(BuildContext context) {
    final br = BorderRadius.circular(radius);
    final (base, strokeTop, strokeBottom) = switch (_kind) {
      _GlassKind.mainTabs => (
          GlassCapsule.tabFill(),
          GlassCapsule.strokeTop(),
          GlassCapsule.strokeBottom(),
        ),
      _GlassKind.chatTop => (
          GlassCapsule.chatTopFill(),
          GlassCapsule.chatTopStrokeTop(),
          GlassCapsule.chatTopStrokeBottom(),
        ),
      _GlassKind.input => (
          GlassCapsule.inputFill(),
          GlassCapsule.inputStrokeTop(),
          GlassCapsule.inputStrokeBottom(),
        ),
    };

    // 模糊、增饱和与染色只作用于背景，不能过滤 child（否则文字会糊）。
    final content = Stack(
      fit: StackFit.passthrough,
      children: <Widget>[
        Positioned.fill(
          child: IgnorePointer(
            child: BackdropFilter(
              filter: _GlassFilter.filter(GlassCapsule.blurSigma),
              child: ColoredBox(color: base),
            ),
          ),
        ),
        Container(padding: padding, alignment: alignment, child: child),
      ],
    );

    final bordered = showBorder
        ? GlassCapsuleBorder(
            radius: radius,
            topColor: strokeTop,
            bottomColor: strokeBottom,
            strokeWidth: GlassCapsule.strokeWidth,
            child: content,
          )
        : content;

    return ClipRRect(borderRadius: br, child: bordered);
  }
}

/// 底部弹层：TG 弹层圆角 14dp，暗色不透明底色保证表单可读性。
Future<T?> showGlassSheet<T>({
  required BuildContext context,
  required WidgetBuilder builder,
  bool isScrollControlled = false,
  double radius = 14,
  Color barrierColor = const Color(0x59000000),
}) =>
    showModalBottomSheet<T>(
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
