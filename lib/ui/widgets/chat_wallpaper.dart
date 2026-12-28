/// L4 聊天背景：复刻 Telegram 内置渐变壁纸（4 角色值取自 Telegram Android
/// `WallpapersListActivity.defaultColorsDark / defaultColorsLight`），
/// 用 2×2 双线性网格着色还原官方的四角融合渐变，零图片体积、无花纹。
library;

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
  // 官方默认蓝绿（dark #1 / light 蓝紫）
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
  // 紫色暮光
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
  // 官方默认绿（light 即 Telegram 经典出厂配色）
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
  // 深海蓝青
  ChatWallpaper(
    id: 'ocean',
    dark: <Color>[
      Color(0xFF1E3557),
      Color(0xFF182036),
      Color(0xFF1C4352),
      Color(0xFF16263A),
    ],
    light: <Color>[
      Color(0xFF97BEEB),
      Color(0xFFB1E9EA),
      Color(0xFFC6B1EF),
      Color(0xFFEFB7DC),
    ],
  ),
  // 晚霞暖棕 / 暖橙
  ChatWallpaper(
    id: 'sunset',
    dark: <Color>[
      Color(0xFF2C211B),
      Color(0xFF44332A),
      Color(0xFF22191F),
      Color(0xFF3B2D36),
    ],
    light: <Color>[
      Color(0xFFEAA36E),
      Color(0xFFF0E486),
      Color(0xFFF29EBF),
      Color(0xFFE8C06E),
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
    required this.child,
  });

  final String wallpaperId;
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
    final w = wallpaperOf(widget.wallpaperId);
    final dark = TelegramColors.isDark;
    final colors = dark ? w.dark : w.light;
    final key = '${w.id}:${dark ? 'd' : 'l'}';
    if (_meshKey != key) {
      _ensureMesh(key, colors);
    }
    // 用 CustomPaint 包住 child：尺寸跟随 child，既能在聊天页铺满，
    // 也能在外观设置页的 ListView 预览框（高度不受限）里正常布局。
    return CustomPaint(
      painter: _MeshGradientPainter(
        image: _meshKey == key ? _mesh : null,
        colors: colors,
        patternColor: dark
            ? const Color(0x0BFFFFFF)
            : const Color(0x0A000000),
      ),
      child: widget.child,
    );
  }
}

class _MeshGradientPainter extends CustomPainter {
  const _MeshGradientPainter({
    required this.image,
    required this.colors,
    required this.patternColor,
  });

  final ui.Image? image;
  final List<Color> colors;
  final Color patternColor;

  @override
  void paint(Canvas canvas, Size size) {
    if (size.isEmpty) return;
    final rect = Offset.zero & size;
    final img = image;
    if (img == null) {
      // 首帧兜底（2×2 网格图就绪前的极短瞬间）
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
      // 图片像素 [0,2]×[0,2] 直接拉伸铺满整个背景，四角像素即四角色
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
    // 涂鸦暗纹并入背景 painter，保证画在消息气泡与顶栏之下。
    WallpaperPatternPainter(color: patternColor).paint(canvas, size);
  }

  @override
  bool shouldRepaint(_MeshGradientPainter old) =>
      old.image != image ||
      !listEquals(old.colors, colors) ||
      old.patternColor != patternColor;
}
