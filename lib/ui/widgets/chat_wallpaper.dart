/// L4 聊天背景：复刻 Telegram 内置四角融合渐变壁纸 + 4 种可调强度矢量暗纹 + 本地图片毛玻璃虚化。
library;

import 'dart:io';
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

  /// 深色模式四角色：[左上, 右上, 左下, 右下]，对应 Telegram `ColorWallpaper(color, gc1, gc2, gc3)`。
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
      Color(0xFF1E3557),
      Color(0xFF151A36),
      Color(0xFF1C4352),
      Color(0xFF2A4541),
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
      Color(0xFF2D4836),
      Color(0xFF172B19),
      Color(0xFF364331),
      Color(0xFF103231),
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
      Color(0xFF3A1C3A),
      Color(0xFF24193C),
      Color(0xFF392E3E),
      Color(0xFF1A1632),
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
      Color(0xFF1A3A52),
      Color(0xFF142038),
      Color(0xFF164A57),
      Color(0xFF13263A),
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
      Color(0xFF36211E),
      Color(0xFF4A312A),
      Color(0xFF261820),
      Color(0xFF3E2934),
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
      Color(0xFF3B1D31),
      Color(0xFF24172D),
      Color(0xFF46243A),
      Color(0xFF1E1426),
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
      Color(0xFF0A0D14),
      Color(0xFF050608),
      Color(0xFF0E1420),
      Color(0xFF06080C),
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
      Color(0xFF19352E),
      Color(0xFF132425),
      Color(0xFF223E35),
      Color(0xFF102421),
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
      Color(0xFF2E2922),
      Color(0xFF1F1D1A),
      Color(0xFF383127),
      Color(0xFF24201C),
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
  String? _pendingKey;

  @override
  void dispose() {
    _mesh?.dispose();
    super.dispose();
  }

  /// 把四个角颜色烧进一张 2×2 像素图，绘制时放大做双线性插值即为四角融合渐变。
  Future<void> _ensureMesh(String key, List<Color> colors) async {
    if (_meshKey == key || _pendingKey == key) return;
    _pendingKey = key;
    final recorder = ui.PictureRecorder();
    final canvas = Canvas(recorder);
    canvas.drawRect(const Rect.fromLTWH(0, 0, 1, 1), Paint()..color = colors[0]);
    canvas.drawRect(const Rect.fromLTWH(1, 0, 1, 1), Paint()..color = colors[1]);
    canvas.drawRect(const Rect.fromLTWH(0, 1, 1, 1), Paint()..color = colors[2]);
    canvas.drawRect(const Rect.fromLTWH(1, 1, 1, 1), Paint()..color = colors[3]);
    final picture = recorder.endRecording();
    ui.Image? img;
    try {
      img = await picture.toImage(2, 2);
    } catch (_) {
      img = null;
    } finally {
      picture.dispose();
    }
    if (!mounted) {
      img?.dispose();
      return;
    }
    if (img == null) {
      _pendingKey = null;
      return;
    }
    final old = _mesh;
    setState(() {
      _mesh = img;
      _meshKey = key;
      _pendingKey = null;
    });
    if (old != null) {
      WidgetsBinding.instance.addPostFrameCallback((_) => old.dispose());
    }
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
          // 暗色模式柔光压暗、浅色模式微亮雾面，保障消息气泡与文字清晰可读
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
    final key = '${w.id}:${dark ? 'd' : 'l'}';
    if (_meshKey != key) {
      _ensureMesh(key, colors);
    }
    // 暗纹 alpha 在 0%..100% 之间映射到 0.00..0.14（默认 45% ≈ 0.063，柔和且可供毛玻璃透底）
    final alpha = (widget.patternOpacity.clamp(0.0, 1.0) * (dark ? 0.13 : 0.11));
    final patternColor =
        (dark ? Colors.white : Colors.black).withValues(alpha: alpha);

    return CustomPaint(
      painter: _MeshGradientPainter(
        image: _meshKey == key ? _mesh : null,
        colors: colors,
        pattern: widget.pattern,
        patternColor: patternColor,
      ),
      child: widget.child,
    );
  }
}

class _MeshGradientPainter extends CustomPainter {
  const _MeshGradientPainter({
    required this.image,
    required this.colors,
    required this.pattern,
    required this.patternColor,
  });

  final ui.Image? image;
  final List<Color> colors;
  final String pattern;
  final Color patternColor;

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
            colors: colors,
          ).createShader(rect),
      );
    } else {
      final matrix = Matrix4.diagonal3Values(
        size.width / 2,
        size.height / 2,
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
    ).paint(canvas, size);
  }

  @override
  bool shouldRepaint(_MeshGradientPainter old) =>
      old.image != image ||
      !listEquals(old.colors, colors) ||
      old.pattern != pattern ||
      old.patternColor != patternColor;
}
