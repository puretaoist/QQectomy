/// 全局统一毛玻璃模糊引擎（对齐 Telegram `BlurredBackgroundDrawable`）：
/// - 集中管理高斯模糊半径、色彩饱和度矩阵与 `ui.ImageFilter` 缓存
/// - 提供各场景叠色计算（底栏胶囊 / 聊天顶栏 / 输入岛 / 悬浮菜单）
/// - 提供通用 `GlassBlurBackdrop` 背景层，确保模糊与染色仅作用于下层内容、不模糊前景文字
library;

import 'dart:ui' as ui;

import 'package:flutter/material.dart';

import '../theme/telegram_theme.dart';

enum GlassBlurTone {
  mainTabs,
  chatTop,
  input,
  popup,
}

class GlassBlur {
  GlassBlur._();

  /// 叠色不透明度：兼顾毛玻璃通透感与前景文字可读性。
  static const double alpha = 0.62;

  /// 毛玻璃高斯模糊半径。
  static const double defaultSigma = 14.0;

  /// 色彩饱和度增强系数（避免浅色/深色背景模糊后发灰）。
  static const double defaultSaturation = 1.35;

  static final ui.ImageFilter _defaultFilter = _buildFilter(
    defaultSigma,
    defaultSaturation,
  );

  static List<double> _saturationMatrix(double s) => <double>[
        0.213 + 0.787 * s, 0.715 - 0.715 * s, 0.072 - 0.072 * s, 0, 0,
        0.213 - 0.213 * s, 0.715 + 0.285 * s, 0.072 - 0.072 * s, 0, 0,
        0.213 - 0.213 * s, 0.715 - 0.715 * s, 0.072 + 0.928 * s, 0, 0,
        0, 0, 0, 1, 0,
      ];

  /// 组合模糊与饱和度为单个 `ImageFilter` 交给 `BackdropFilter`；
  /// 注意不能用外层 `ColorFiltered` 包裹 `BackdropFilter`，否则采样不到下层内容。
  static ui.ImageFilter _buildFilter(double sigma, double saturation) =>
      ui.ImageFilter.compose(
        outer: ColorFilter.matrix(_saturationMatrix(saturation)),
        inner: ui.ImageFilter.blur(
          sigmaX: sigma,
          sigmaY: sigma,
          tileMode: TileMode.clamp,
        ),
      );

  static ui.ImageFilter filter({
    double sigma = defaultSigma,
    double saturation = defaultSaturation,
  }) {
    if (sigma == defaultSigma && saturation == defaultSaturation) {
      return _defaultFilter;
    }
    return _buildFilter(sigma, saturation);
  }

  /// 反解指定透明叠色，使合成结果精准落到目标玻璃色。
  static Color solveSrcColor(Color bg, Color target, double a) {
    assert(a > 0 && a <= 1);
    int channel(double out, double back) =>
        ((out - back * (1 - a)) / a).round().clamp(0, 255);
    return Color.fromARGB(
      (a * 255).round(),
      channel(target.r * 255, bg.r * 255),
      channel(target.g * 255, bg.g * 255),
      channel(target.b * 255, bg.b * 255),
    );
  }

  static Color fillColorFor(GlassBlurTone tone) => switch (tone) {
        GlassBlurTone.mainTabs => solveSrcColor(
            TelegramColors.bgApp,
            TelegramColors.glassTargetTabs,
            alpha,
          ),
        GlassBlurTone.chatTop => TelegramColors.chatTopPanelBg.withValues(
            alpha: TelegramColors.isDark ? alpha : 0.72,
          ),
        GlassBlurTone.input => TelegramColors.messagePanelBg.withValues(
            alpha: TelegramColors.isDark ? alpha : 0.74,
          ),
        GlassBlurTone.popup => TelegramColors.chatTopPanelBg.withValues(
            alpha: TelegramColors.isDark ? 0.74 : 0.80,
          ),
      };
}

/// 纯毛玻璃背景层：需放在已裁剪的 `ClipRRect` / `Stack` 底层。
class GlassBlurBackdrop extends StatelessWidget {
  const GlassBlurBackdrop({
    super.key,
    required this.tone,
    this.sigma = GlassBlur.defaultSigma,
    this.saturation = GlassBlur.defaultSaturation,
    this.tintOverride,
  });

  final GlassBlurTone tone;
  final double sigma;
  final double saturation;
  final Color? tintOverride;

  @override
  Widget build(BuildContext context) => IgnorePointer(
        child: BackdropFilter(
          filter: GlassBlur.filter(sigma: sigma, saturation: saturation),
          child: ColoredBox(
            color: tintOverride ?? GlassBlur.fillColorFor(tone),
          ),
        ),
      );
}
