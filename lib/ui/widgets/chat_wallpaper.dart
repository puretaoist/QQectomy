/// L4 聊天背景：复刻 Telegram `MotionBackgroundDrawable` 4 锚点有机径向流体渐变
/// + 4 套无缝矢量插画暗纹（暗色微光 / 浅色调和印纹）+ 本地图片毛玻璃虚化。
library;

import 'dart:async';
import 'dart:io';
import 'dart:math' as math;
import 'dart:typed_data';
import 'dart:ui' as ui;

import 'package:flutter/foundation.dart' show listEquals;
import 'package:flutter/material.dart';

import '../prefs/ui_prefs.dart';
import '../theme/telegram_theme.dart';
import 'wallpaper_pattern.dart';

class ChatWallpaper {
  const ChatWallpaper({
    required this.id,
    required this.dark,
    required this.light,
  });

  final String id;

  /// 深色模式四角色：[左上, 右上, 左下, 右下]，对应 Telegram `ColorWallpaper`。
  final List<Color> dark;

  /// 亮色模式四角色，同一顺序。
  final List<Color> light;

  String get name => UiPrefs.wallpaperLabel(id);
}

const List<ChatWallpaper> wallpaperChoices = <ChatWallpaper>[
  // 蔚蓝星河（Telegram 经典蓝紫/蓝绿）
  ChatWallpaper(
    id: 'plain',
    dark: <Color>[
      Color(0xFF1F3D66),
      Color(0xFF141E3E),
      Color(0xFF184A5C),
      Color(0xFF284B47),
    ],
    light: <Color>[
      Color(0xFF8DC0EB),
      Color(0xFFB9D1EA),
      Color(0xFFC6B1EF),
      Color(0xFFEBD7EF),
    ],
  ),
  // 经典翠林（Telegram 出厂经典绿）
  ChatWallpaper(
    id: 'forest',
    dark: <Color>[
      Color(0xFF2F543D),
      Color(0xFF152D1E),
      Color(0xFF394D33),
      Color(0xFF113836),
    ],
    light: <Color>[
      Color(0xFFDBDDBB),
      Color(0xFF6BA587),
      Color(0xFFD5D88D),
      Color(0xFF88B884),
    ],
  ),
  // 暮色星云
  ChatWallpaper(
    id: 'dusk',
    dark: <Color>[
      Color(0xFF472048),
      Color(0xFF251A46),
      Color(0xFF42314A),
      Color(0xFF1B1638),
    ],
    light: <Color>[
      Color(0xFFDAEAC8),
      Color(0xFFA2B4FF),
      Color(0xFFECCBFF),
      Color(0xFFB9E2FF),
    ],
  ),
  // 极光深海
  ChatWallpaper(
    id: 'ocean',
    dark: <Color>[
      Color(0xFF1B4563),
      Color(0xFF142240),
      Color(0xFF145666),
      Color(0xFF122940),
    ],
    light: <Color>[
      Color(0xFF97BEEB),
      Color(0xFFB1E9EA),
      Color(0xFFC6B1EF),
      Color(0xFFD6EEF8),
    ],
  ),
  // 落日余晖
  ChatWallpaper(
    id: 'sunset',
    dark: <Color>[
      Color(0xFF432622),
      Color(0xFF56362B),
      Color(0xFF2B1923),
      Color(0xFF482D3B),
    ],
    light: <Color>[
      Color(0xFFF1B383),
      Color(0xFFF5E69C),
      Color(0xFFF2AFC6),
      Color(0xFFEFC98A),
    ],
  ),
  // 樱花微醺
  ChatWallpaper(
    id: 'blossom',
    dark: <Color>[
      Color(0xFF49203A),
      Color(0xFF281834),
      Color(0xFF522744),
      Color(0xFF21142B),
    ],
    light: <Color>[
      Color(0xFFFAD0E0),
      Color(0xFFFCE6D4),
      Color(0xFFE5C8F5),
      Color(0xFFF8D6E8),
    ],
  ),
  // 极夜黑曜（适配 AMOLED 纯黑主题）
  ChatWallpaper(
    id: 'midnight',
    dark: <Color>[
      Color(0xFF0E1626),
      Color(0xFF05070B),
      Color(0xFF131E30),
      Color(0xFF06090F),
    ],
    light: <Color>[
      Color(0xFFE8ECF2),
      Color(0xFFF4F6FA),
      Color(0xFFDCE3ED),
      Color(0xFFEDF1F7),
    ],
  ),
  // 莫兰迪绿
  ChatWallpaper(
    id: 'mint',
    dark: <Color>[
      Color(0xFF1D4138),
      Color(0xFF13272A),
      Color(0xFF274B3F),
      Color(0xFF102A26),
    ],
    light: <Color>[
      Color(0xFFCDE9DE),
      Color(0xFFE7F3D8),
      Color(0xFFB7DFDC),
      Color(0xFFDCEEE4),
    ],
  ),
  // 暖沙米白
  ChatWallpaper(
    id: 'sand',
    dark: <Color>[
      Color(0xFF383127),
      Color(0xFF221F1B),
      Color(0xFF42392D),
      Color(0xFF27221D),
    ],
    light: <Color>[
      Color(0xFFF3E8D8),
      Color(0xFFE9DFCF),
      Color(0xFFF7EFE2),
      Color(0xFFE6D6C2),
    ],
  ),
];

ChatWallpaper wallpaperOf(String id) => wallpaperChoices.firstWhere(
  (w) => w.id == id,
  orElse: () => wallpaperChoices.first,
);

/// 全局 LRU 缓存预烘焙好的 48×48 有机 4 锚点流体渐变图，避免列表多卡片重复计算。
final Map<String, Future<ui.Image>> _meshImageCache =
    <String, Future<ui.Image>>{};

const List<(double, double)> _kOrganicAnchors = <(double, double)>[
  (0.18, 0.14),
  (0.86, 0.24),
  (0.16, 0.82),
  (0.80, 0.88),
];

Future<ui.Image> _getOrBakeOrganicMesh(
  String key,
  List<Color> colors, {
  required bool dark,
}) {
  return _meshImageCache.putIfAbsent(key, () {
    if (_meshImageCache.length > 32) {
      _meshImageCache.clear();
    }
    return _bakeOrganicMeshImage(colors, dark: dark);
  });
}

Future<ui.Image> _bakeOrganicMeshImage(
  List<Color> rawColors, {
  required bool dark,
}) {
  const dim = 48;
  // 暗色模式压暗基底 28%，使对话气泡更沉稳且为微光图腾留出层次空间
  final colors = dark
      ? rawColors
          .map((c) => Color.lerp(c, const Color(0xFF090E16), 0.28)!)
          .toList(growable: false)
      : rawColors;

  final rgba = Uint8List(dim * dim * 4);
  var offset = 0;
  for (var y = 0; y < dim; y++) {
    final v = (y + 0.5) / dim;
    for (var x = 0; x < dim; x++) {
      final u = (x + 0.5) / dim;
      var wSum = 0.0;
      var rSum = 0.0;
      var gSum = 0.0;
      var bSum = 0.0;
      for (var i = 0; i < 4; i++) {
        final (ax, ay) = _kOrganicAnchors[i];
        final dx = u - ax;
        final dy = v - ay;
        final w = 1.0 / math.pow(dx * dx + dy * dy + 0.14, 1.35);
        final c = colors[i];
        wSum += w;
        rSum += c.r * w;
        gSum += c.g * w;
        bSum += c.b * w;
      }
      rgba[offset++] = ((rSum / wSum) * 255).round().clamp(0, 255);
      rgba[offset++] = ((gSum / wSum) * 255).round().clamp(0, 255);
      rgba[offset++] = ((bSum / wSum) * 255).round().clamp(0, 255);
      rgba[offset++] = 255;
    }
  }
  final completer = Completer<ui.Image>();
  ui.decodeImageFromPixels(
    rgba,
    dim,
    dim,
    ui.PixelFormat.rgba8888,
    completer.complete,
  );
  return completer.future;
}

Color _averageColor(List<Color> colors) {
  var r = 0.0;
  var g = 0.0;
  var b = 0.0;
  for (final c in colors) {
    r += c.r;
    g += c.g;
    b += c.b;
  }
  final n = colors.length;
  return Color.from(alpha: 1, red: r / n, green: g / n, blue: b / n);
}

class ChatWallpaperBackground extends StatefulWidget {
  const ChatWallpaperBackground({
    super.key,
    this.wallpaperId = 'plain',
    this.pattern = 'doodle',
    this.patternOpacity = 0.45,
    this.customImagePath = '',
    this.blur = 0.0,
    this.darkOverride,
    required this.child,
  });

  final String wallpaperId;
  final String pattern;
  final double patternOpacity;
  final String customImagePath;
  final double blur;
  final bool? darkOverride;
  final Widget child;

  @override
  State<ChatWallpaperBackground> createState() =>
      _ChatWallpaperBackgroundState();
}

class _ChatWallpaperBackgroundState extends State<ChatWallpaperBackground> {
  ui.Image? _mesh;
  String? _meshKey;

  void _loadMesh(String key, List<Color> colors, {required bool dark}) {
    if (_meshKey == key) return;
    _meshKey = key;
    _getOrBakeOrganicMesh(key, colors, dark: dark).then((img) {
      if (!mounted || _meshKey != key) return;
      setState(() => _mesh = img);
    });
  }

  @override
  Widget build(BuildContext context) {
    final dark = widget.darkOverride ?? TelegramColors.isDark;
    final customPath = widget.customImagePath.trim();
    final customFile = customPath.isNotEmpty ? File(customPath) : null;
    if (customFile != null && customFile.existsSync()) {
      Widget photo = Image.file(
        customFile,
        fit: BoxFit.cover,
        gaplessPlayback: true,
      );
      if (widget.blur > 0.2) {
        photo = ImageFiltered(
          imageFilter: ui.ImageFilter.blur(
            sigmaX: widget.blur,
            sigmaY: widget.blur,
          ),
          child: photo,
        );
      }
      return Stack(
        fit: StackFit.passthrough,
        children: <Widget>[
          Positioned.fill(child: ClipRect(child: photo)),
          Positioned.fill(
            child: IgnorePointer(
              child: ColoredBox(
                color: dark
                    ? Colors.black.withValues(alpha: 0.34)
                    : Colors.white.withValues(alpha: 0.12),
              ),
            ),
          ),
          widget.child,
        ],
      );
    }

    final w = wallpaperOf(widget.wallpaperId);
    final colors = dark ? w.dark : w.light;
    final key = '${w.id}:${dark ? 'd' : 'l'}:v2';
    if (_meshKey != key) {
      _loadMesh(key, colors, dark: dark);
    }

    // Telegram 同款图腾色调：
    // - 暗色模式：同色系提亮微光图腾 + 极柔外晕，呈宝石质感
    // - 浅色模式：同色系加深印纹，宛如高级信纸压花
    final avg = _averageColor(colors);
    final strength = widget.patternOpacity.clamp(0.0, 1.0);
    final Color patternColor;
    final Color? glowColor;
    if (dark) {
      final luminous = Color.lerp(avg, Colors.white, 0.56)!;
      patternColor = luminous.withValues(alpha: strength * 0.22);
      glowColor = luminous.withValues(alpha: strength * 0.06);
    } else {
      final tintedInk = Color.lerp(avg, Colors.black, 0.58)!;
      patternColor = tintedInk.withValues(alpha: strength * 0.18);
      glowColor = null;
    }

    return CustomPaint(
      painter: _OrganicMeshPainter(
        image: _meshKey == key ? _mesh : null,
        colors: colors,
        dark: dark,
        pattern: widget.pattern,
        patternColor: patternColor,
        glowColor: glowColor,
      ),
      child: widget.child,
    );
  }
}

class _OrganicMeshPainter extends CustomPainter {
  const _OrganicMeshPainter({
    required this.image,
    required this.colors,
    required this.dark,
    required this.pattern,
    required this.patternColor,
    this.glowColor,
  });

  final ui.Image? image;
  final List<Color> colors;
  final bool dark;
  final String pattern;
  final Color patternColor;
  final Color? glowColor;

  @override
  void paint(Canvas canvas, Size size) {
    if (size.isEmpty) return;
    final rect = Offset.zero & size;
    final img = image;
    if (img == null) {
      canvas.drawRect(
        rect,
        Paint()
          ..shader = LinearGradient(
            begin: Alignment.topLeft,
            end: Alignment.bottomRight,
            colors: dark
                ? colors
                    .map((c) => Color.lerp(c, const Color(0xFF090E16), 0.28)!)
                    .toList(growable: false)
                : colors,
          ).createShader(rect),
      );
    } else {
      final matrix = Matrix4.diagonal3Values(
        size.width / img.width,
        size.height / img.height,
        1,
      );
      final shader = ui.ImageShader(
        img,
        TileMode.clamp,
        TileMode.clamp,
        matrix.storage,
        filterQuality: FilterQuality.medium,
      );
      canvas.drawRect(rect, Paint()..shader = shader);
    }
    WallpaperPatternPainter(
      color: patternColor,
      pattern: pattern,
      glowColor: glowColor,
    ).paint(canvas, size);
  }

  @override
  bool shouldRepaint(_OrganicMeshPainter old) =>
      old.image != image ||
      old.dark != dark ||
      !listEquals(old.colors, colors) ||
      old.pattern != pattern ||
      old.patternColor != patternColor ||
      old.glowColor != glowColor;
}
