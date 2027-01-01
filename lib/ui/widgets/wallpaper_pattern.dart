/// Telegram 风格无缝有机矢量壁纸暗纹（零图片体积，360×360 泊松散点无缝平铺）：
/// - `doodle`（电报涂鸦）：16 枚精细插画（纸飞机、猫咪、咖啡、土星、火箭、耳机、相机、猫爪、钻石、皇冠等）
/// - `space`（星际漫游）：12 枚宇宙图腾（土星、火箭、UFO、宇航员头盔、彗星、星云、望远镜、星座等）
/// - `botanical`（森系自然）：12 枚植物生态（叶脉、五瓣花、松枝、蝴蝶、四叶草、飞鸟、水滴、郁金香等）
/// - `geometry`（极简几何）：10 枚包豪斯建筑几何（拱门、棱晶、交叠圆环、嵌套六边形、罗盘、等轴立方等）
/// - `none`：纯净无纹
library;

import 'dart:math' as math;

import 'package:flutter/material.dart';

class _TileSlot {
  const _TileSlot(this.x, this.y, this.rot, this.scale, this.glyph);
  final double x;
  final double y;
  final double rot;
  final double scale;
  final int glyph;
}

class _MicroDot {
  const _MicroDot(this.x, this.y, this.kind);
  final double x;
  final double y;
  final int kind; // 0: 小圆点, 1: 四角微星, 2: 空心小环, 3: 微十字
}

/// 360×360 无缝平铺的 16 个手工调校泊松散点锚位，彻底消除呆板方阵感。
const double _kTileSize = 360.0;

const List<_TileSlot> _kSlots = <_TileSlot>[
  _TileSlot(46, 44, -0.22, 1.06, 0),
  _TileSlot(144, 34, 0.18, 0.92, 1),
  _TileSlot(238, 52, -0.14, 1.04, 2),
  _TileSlot(322, 38, 0.26, 0.88, 3),
  _TileSlot(88, 126, 0.20, 0.96, 4),
  _TileSlot(188, 118, -0.24, 1.10, 5),
  _TileSlot(288, 134, 0.15, 0.95, 6),
  _TileSlot(34, 208, 0.28, 0.90, 7),
  _TileSlot(134, 214, -0.18, 1.08, 8),
  _TileSlot(234, 202, 0.22, 0.94, 9),
  _TileSlot(326, 224, -0.20, 1.02, 10),
  _TileSlot(78, 302, -0.16, 1.04, 11),
  _TileSlot(176, 294, 0.24, 0.92, 12),
  _TileSlot(268, 312, -0.22, 1.06, 13),
  _TileSlot(344, 330, 0.14, 0.86, 14),
  _TileSlot(22, 344, -0.12, 0.88, 15),
];

/// 主图腾间隙中的微星/微尘点缀（复刻 Telegram 涂鸦壁纸特有的轻盈节奏）。
const List<_MicroDot> _kMicroDots = <_MicroDot>[
  _MicroDot(98, 66, 1),
  _MicroDot(196, 68, 0),
  _MicroDot(284, 82, 2),
  _MicroDot(42, 118, 3),
  _MicroDot(140, 156, 0),
  _MicroDot(238, 148, 1),
  _MicroDot(338, 166, 0),
  _MicroDot(84, 184, 2),
  _MicroDot(182, 178, 3),
  _MicroDot(284, 250, 1),
  _MicroDot(38, 266, 0),
  _MicroDot(128, 268, 1),
  _MicroDot(222, 264, 2),
  _MicroDot(316, 274, 3),
  _MicroDot(126, 338, 0),
  _MicroDot(224, 344, 1),
  _MicroDot(304, 16, 0),
  _MicroDot(14, 14, 2),
];

String normalizeWallpaperPattern(String raw) => switch (raw) {
  'stars' => 'space',
  'doodle' || 'space' || 'botanical' || 'geometry' || 'none' => raw,
  _ => 'doodle',
};

class WallpaperPatternPainter extends CustomPainter {
  const WallpaperPatternPainter({
    this.color = const Color(0x16FFFFFF),
    this.pattern = 'doodle',
    this.glowColor,
  });

  final Color color;
  final String pattern;

  /// 深色模式可选微光描边色，营造 Telegram 暗黑壁纸的柔和发光质感。
  final Color? glowColor;

  @override
  void paint(Canvas canvas, Size size) {
    final mode = normalizeWallpaperPattern(pattern);
    if (size.isEmpty || mode == 'none' || color.a <= 0.001) return;

    final mainStroke = Paint()
      ..color = color
      ..style = PaintingStyle.stroke
      ..strokeWidth = 1.55
      ..strokeCap = StrokeCap.round
      ..strokeJoin = StrokeJoin.round;
    final fineStroke = Paint()
      ..color = color.withValues(alpha: (color.a * 0.78).clamp(0.0, 1.0))
      ..style = PaintingStyle.stroke
      ..strokeWidth = 1.15
      ..strokeCap = StrokeCap.round
      ..strokeJoin = StrokeJoin.round;
    final fill = Paint()
      ..color = color.withValues(alpha: (color.a * 0.72).clamp(0.0, 1.0))
      ..style = PaintingStyle.fill;
    final glow = glowColor == null
        ? null
        : (Paint()
            ..color = glowColor!
            ..style = PaintingStyle.stroke
            ..strokeWidth = 3.2
            ..strokeCap = StrokeCap.round
            ..strokeJoin = StrokeJoin.round);

    final cols = (size.width / _kTileSize).ceil() + 1;
    final rows = (size.height / _kTileSize).ceil() + 1;
    for (var r = 0; r < rows; r++) {
      for (var c = 0; c < cols; c++) {
        final ox = c * _kTileSize;
        final oy = r * _kTileSize;
        canvas.save();
        canvas.translate(ox, oy);
        for (final slot in _kSlots) {
          canvas.save();
          canvas.translate(slot.x, slot.y);
          canvas.rotate(slot.rot);
          canvas.scale(slot.scale, slot.scale);
          if (glow != null) {
            _drawPatternGlyph(canvas, mode, slot.glyph, glow, glow, fill);
          }
          _drawPatternGlyph(
            canvas,
            mode,
            slot.glyph,
            mainStroke,
            fineStroke,
            fill,
          );
          canvas.restore();
        }
        for (final dot in _kMicroDots) {
          _drawMicroAccent(canvas, dot, fineStroke, fill);
        }
        canvas.restore();
      }
    }
  }

  void _drawMicroAccent(Canvas canvas, _MicroDot d, Paint stroke, Paint fill) {
    switch (d.kind) {
      case 0:
        canvas.drawCircle(Offset(d.x, d.y), 1.6, fill);
      case 1:
        const r = 4.6;
        final p = Path()
          ..moveTo(d.x, d.y - r)
          ..quadraticBezierTo(d.x, d.y, d.x + r, d.y)
          ..quadraticBezierTo(d.x, d.y, d.x, d.y + r)
          ..quadraticBezierTo(d.x, d.y, d.x - r, d.y)
          ..quadraticBezierTo(d.x, d.y, d.x, d.y - r)
          ..close();
        canvas.drawPath(p, fill);
      case 2:
        canvas.drawCircle(Offset(d.x, d.y), 2.8, stroke);
      default:
        canvas.drawLine(Offset(d.x - 3.2, d.y), Offset(d.x + 3.2, d.y), stroke);
        canvas.drawLine(Offset(d.x, d.y - 3.2), Offset(d.x, d.y + 3.2), stroke);
    }
  }

  void _drawPatternGlyph(
    Canvas canvas,
    String mode,
    int index,
    Paint s,
    Paint f,
    Paint fill,
  ) {
    switch (mode) {
      case 'space':
        _drawSpaceGlyph(canvas, index % 12, s, f, fill);
      case 'botanical':
        _drawBotanicalGlyph(canvas, index % 12, s, f, fill);
      case 'geometry':
        _drawGeometryGlyph(canvas, index % 10, s, f, fill);
      default:
        _drawDoodleGlyph(canvas, index % 16, s, f, fill);
    }
  }

  // ==================== 1. 电报经典涂鸦（16 枚） ====================
  void _drawDoodleGlyph(Canvas canvas, int kind, Paint s, Paint f, Paint fill) {
    switch (kind) {
      case 0: // 纸飞机 + 虚线航迹
        final p = Path()
          ..moveTo(16, -12)
          ..lineTo(-15, -1)
          ..lineTo(-5, 4)
          ..lineTo(-3, 13)
          ..lineTo(3, 7)
          ..lineTo(10, 11)
          ..close();
        canvas.drawPath(p, s);
        canvas.drawLine(const Offset(16, -12), const Offset(-5, 4), f);
        canvas.drawLine(const Offset(-14, 9), const Offset(-10, 7), f);
        canvas.drawLine(const Offset(-18, 12), const Offset(-16, 11), f);
      case 1: // 猫咪脸（双耳 + 胡须 + 微笑）
        final head = Path()
          ..moveTo(-11, -5)
          ..lineTo(-12, -14)
          ..lineTo(-5, -9)
          ..quadraticBezierTo(0, -10, 5, -9)
          ..lineTo(12, -14)
          ..lineTo(11, -5)
          ..quadraticBezierTo(14, 4, 9, 10)
          ..quadraticBezierTo(0, 14, -9, 10)
          ..quadraticBezierTo(-14, 4, -11, -5)
          ..close();
        canvas.drawPath(head, s);
        canvas.drawCircle(const Offset(-4.5, -1), 1.3, fill);
        canvas.drawCircle(const Offset(4.5, -1), 1.3, fill);
        canvas.drawLine(const Offset(-16, 1), const Offset(-10, 2), f);
        canvas.drawLine(const Offset(-15, 5), const Offset(-10, 4.5), f);
        canvas.drawLine(const Offset(10, 2), const Offset(16, 1), f);
        canvas.drawLine(const Offset(10, 4.5), const Offset(15, 5), f);
        canvas.drawArc(
          const Rect.fromLTWH(-3, 1.5, 6, 4.5),
          0.2,
          2.7,
          false,
          f,
        );
      case 2: // 弯月 + 小星
        final moon = Path()
          ..moveTo(5, -13)
          ..arcToPoint(
            const Offset(8, 11),
            radius: const Radius.circular(13),
            largeArc: true,
            clockwise: false,
          )
          ..arcToPoint(
            const Offset(5, -13),
            radius: const Radius.circular(10),
            clockwise: true,
          );
        canvas.drawPath(moon, s);
        canvas.drawLine(const Offset(9, -7), const Offset(9, -1), f);
        canvas.drawLine(const Offset(6, -4), const Offset(12, -4), f);
      case 3: // 热咖啡杯 + 蒸汽
        canvas.drawRRect(
          RRect.fromRectAndCorners(
            const Rect.fromLTWH(-11, -2, 18, 14),
            bottomLeft: const Radius.circular(6),
            bottomRight: const Radius.circular(6),
          ),
          s,
        );
        canvas.drawArc(
          const Rect.fromLTWH(5, 0, 8, 9),
          -math.pi / 2,
          math.pi,
          false,
          s,
        );
        canvas.drawLine(const Offset(-13, 14), const Offset(9, 14), f);
        canvas.drawArc(
          const Rect.fromLTWH(-7, -11, 5, 7),
          0.4,
          2.4,
          false,
          f,
        );
        canvas.drawArc(
          const Rect.fromLTWH(-1, -12, 5, 8),
          0.4,
          2.4,
          false,
          f,
        );
      case 4: // 闪电
        final bolt = Path()
          ..moveTo(3, -15)
          ..lineTo(-10, 1)
          ..lineTo(-1, 1)
          ..lineTo(-4, 15)
          ..lineTo(10, -2)
          ..lineTo(1, -2)
          ..close();
        canvas.drawPath(bolt, s);
      case 5: // 头戴耳机
        canvas.drawArc(
          const Rect.fromLTWH(-13, -13, 26, 24),
          math.pi,
          math.pi,
          false,
          s,
        );
        canvas.drawRRect(
          RRect.fromRectAndRadius(
            const Rect.fromLTWH(-15, -1, 6, 12),
            const Radius.circular(3),
          ),
          s,
        );
        canvas.drawRRect(
          RRect.fromRectAndRadius(
            const Rect.fromLTWH(9, -1, 6, 12),
            const Radius.circular(3),
          ),
          s,
        );
        canvas.drawLine(const Offset(-12, 2), const Offset(-12, 8), f);
        canvas.drawLine(const Offset(12, 2), const Offset(12, 8), f);
      case 6: // 小火箭
        _drawRocket(canvas, s, f);
      case 7: // 切面钻石
        final gem = Path()
          ..moveTo(-9, -9)
          ..lineTo(9, -9)
          ..lineTo(15, -1)
          ..lineTo(0, 14)
          ..lineTo(-15, -1)
          ..close();
        canvas.drawPath(gem, s);
        canvas.drawLine(const Offset(-15, -1), const Offset(15, -1), f);
        canvas.drawLine(const Offset(-6, -9), const Offset(0, 14), f);
        canvas.drawLine(const Offset(6, -9), const Offset(0, 14), f);
      case 8: // 皇冠
        final crown = Path()
          ..moveTo(-13, 9)
          ..lineTo(-14, -6)
          ..lineTo(-6, 1)
          ..lineTo(0, -10)
          ..lineTo(6, 1)
          ..lineTo(14, -6)
          ..lineTo(13, 9)
          ..close();
        canvas.drawPath(crown, s);
        canvas.drawLine(const Offset(-12, 13), const Offset(12, 13), f);
      case 9: // 猫爪印
        canvas.drawOval(const Rect.fromLTWH(-7, 0, 14, 11), s);
        canvas.drawCircle(const Offset(-10, -4), 3.0, s);
        canvas.drawCircle(const Offset(-3.5, -9.5), 3.1, s);
        canvas.drawCircle(const Offset(3.5, -9.5), 3.1, s);
        canvas.drawCircle(const Offset(10, -4), 3.0, s);
      case 10: // 爱心信封
        canvas.drawRRect(
          RRect.fromRectAndRadius(
            const Rect.fromLTWH(-14, -9, 28, 19),
            const Radius.circular(3.5),
          ),
          s,
        );
        final flap = Path()
          ..moveTo(-13, -8)
          ..lineTo(0, 2)
          ..lineTo(13, -8);
        canvas.drawPath(flap, f);
        canvas.drawCircle(const Offset(0, 2), 1.8, fill);
      case 11: // 土星
        _drawSaturn(canvas, s, f);
      case 12: // 复古相机
        canvas.drawRRect(
          RRect.fromRectAndRadius(
            const Rect.fromLTWH(-14, -7, 28, 18),
            const Radius.circular(4),
          ),
          s,
        );
        final top = Path()
          ..moveTo(-6, -7)
          ..lineTo(-4, -12)
          ..lineTo(4, -12)
          ..lineTo(6, -7);
        canvas.drawPath(top, s);
        canvas.drawCircle(const Offset(0, 2), 5.2, s);
        canvas.drawCircle(const Offset(0, 2), 2.0, f);
        canvas.drawCircle(const Offset(9, -3), 1.2, fill);
      case 13: // 云朵
        final cloud = Path()
          ..moveTo(-11, 9)
          ..arcToPoint(
            const Offset(-11, -3),
            radius: const Radius.circular(6),
          )
          ..arcToPoint(
            const Offset(3, -8),
            radius: const Radius.circular(8),
          )
          ..arcToPoint(
            const Offset(12, 0),
            radius: const Radius.circular(6),
          )
          ..arcToPoint(
            const Offset(11, 9),
            radius: const Radius.circular(5),
          )
          ..close();
        canvas.drawPath(cloud, s);
      case 14: // 双连音符
        canvas.drawOval(const Rect.fromLTWH(-11, 5, 9, 6.5), s);
        canvas.drawOval(const Rect.fromLTWH(2, 2, 9, 6.5), s);
        canvas.drawLine(const Offset(-2, 8), const Offset(-2, -10), s);
        canvas.drawLine(const Offset(11, 5), const Offset(11, -13), s);
        canvas.drawLine(const Offset(-2, -10), const Offset(11, -13), s);
        canvas.drawLine(const Offset(-2, -6), const Offset(11, -9), f);
      default: // 对话气泡（含三点）
        canvas.drawRRect(
          RRect.fromRectAndRadius(
            const Rect.fromLTWH(-14, -11, 28, 19),
            const Radius.circular(7),
          ),
          s,
        );
        canvas.drawLine(const Offset(-6, 8), const Offset(-9, 14), s);
        canvas.drawLine(const Offset(-9, 14), const Offset(0, 8), s);
        canvas.drawCircle(const Offset(-5.5, -1.5), 1.4, fill);
        canvas.drawCircle(const Offset(0, -1.5), 1.4, fill);
        canvas.drawCircle(const Offset(5.5, -1.5), 1.4, fill);
    }
  }

  // ==================== 2. 星际漫游（12 枚） ====================
  void _drawSpaceGlyph(Canvas canvas, int kind, Paint s, Paint f, Paint fill) {
    switch (kind) {
      case 0:
        _drawSaturn(canvas, s, f);
      case 1:
        _drawRocket(canvas, s, f);
      case 2: // UFO 飞碟
        canvas.drawArc(
          const Rect.fromLTWH(-7, -11, 14, 12),
          math.pi,
          math.pi,
          false,
          s,
        );
        canvas.drawOval(const Rect.fromLTWH(-16, -4, 32, 9), s);
        canvas.drawCircle(const Offset(-7, 0.5), 1.2, fill);
        canvas.drawCircle(const Offset(0, 1.5), 1.2, fill);
        canvas.drawCircle(const Offset(7, 0.5), 1.2, fill);
        canvas.drawLine(const Offset(-6, 7), const Offset(-9, 13), f);
        canvas.drawLine(const Offset(6, 7), const Offset(9, 13), f);
      case 3: // 宇航员头盔
        canvas.drawCircle(Offset.zero, 12, s);
        canvas.drawRRect(
          RRect.fromRectAndRadius(
            const Rect.fromLTWH(-8, -5, 16, 10),
            const Radius.circular(5),
          ),
          s,
        );
        canvas.drawArc(
          const Rect.fromLTWH(-5, -3, 6, 4),
          math.pi,
          1.4,
          false,
          f,
        );
      case 4: // 彗星
        canvas.drawCircle(const Offset(8, -7), 4.5, s);
        canvas.drawLine(const Offset(3, -3), const Offset(-14, 11), s);
        canvas.drawLine(const Offset(4, 0), const Offset(-10, 13), f);
        canvas.drawLine(const Offset(0, -6), const Offset(-12, 4), f);
      case 5: // 弯月环形山
        final moon = Path()
          ..moveTo(5, -13)
          ..arcToPoint(
            const Offset(8, 12),
            radius: const Radius.circular(13),
            largeArc: true,
            clockwise: false,
          )
          ..arcToPoint(
            const Offset(5, -13),
            radius: const Radius.circular(9.5),
            clockwise: true,
          );
        canvas.drawPath(moon, s);
        canvas.drawCircle(const Offset(-4, 1), 2.1, f);
      case 6: // 望远镜
        canvas.save();
        canvas.rotate(-0.45);
        canvas.drawRRect(
          RRect.fromRectAndRadius(
            const Rect.fromLTWH(-13, -4, 24, 7),
            const Radius.circular(2),
          ),
          s,
        );
        canvas.restore();
        canvas.drawLine(const Offset(0, 2), const Offset(-8, 14), f);
        canvas.drawLine(const Offset(0, 2), const Offset(8, 14), f);
        canvas.drawLine(const Offset(0, 2), const Offset(0, 13), f);
      case 7: // 旋涡星系
        canvas.drawCircle(Offset.zero, 2.2, fill);
        for (var arm = 0; arm < 2; arm++) {
          final sign = arm == 0 ? 1.0 : -1.0;
          final p = Path()
            ..moveTo(0, 0)
            ..cubicTo(sign * 8, -4, sign * 14, 6, sign * 5, 13);
          canvas.drawPath(p, s);
        }
        canvas.drawCircle(const Offset(-11, -7), 1.3, fill);
        canvas.drawCircle(const Offset(12, 6), 1.3, fill);
      case 8: // 四角星芒
        final p = Path()
          ..moveTo(0, -14)
          ..quadraticBezierTo(0, 0, 14, 0)
          ..quadraticBezierTo(0, 0, 0, 14)
          ..quadraticBezierTo(0, 0, -14, 0)
          ..quadraticBezierTo(0, 0, 0, -14)
          ..close();
        canvas.drawPath(p, s);
      case 9: // 小星座连线
        const pts = <Offset>[
          Offset(-12, 6),
          Offset(-3, -9),
          Offset(8, -4),
          Offset(13, 9),
        ];
        for (var i = 0; i < pts.length - 1; i++) {
          canvas.drawLine(pts[i], pts[i + 1], f);
        }
        for (final pt in pts) {
          canvas.drawCircle(pt, 2.1, fill);
        }
      case 10: // 双轨道原子环
        canvas.drawCircle(Offset.zero, 2.4, fill);
        canvas.save();
        canvas.rotate(0.55);
        canvas.drawOval(const Rect.fromLTWH(-14, -5.5, 28, 11), s);
        canvas.restore();
        canvas.save();
        canvas.rotate(-0.55);
        canvas.drawOval(const Rect.fromLTWH(-14, -5.5, 28, 11), f);
        canvas.restore();
      default: // 五角星
        _drawFiveStar(canvas, 12.5, s);
    }
  }

  // ==================== 3. 森系自然（12 枚） ====================
  void _drawBotanicalGlyph(Canvas canvas, int kind, Paint s, Paint f, Paint fill) {
    switch (kind) {
      case 0: // 叶脉叶片
        final leaf = Path()
          ..moveTo(0, -14)
          ..quadraticBezierTo(13, -4, 9, 8)
          ..quadraticBezierTo(0, 14, -9, 8)
          ..quadraticBezierTo(-13, -4, 0, -14)
          ..close();
        canvas.drawPath(leaf, s);
        canvas.drawLine(const Offset(0, -11), const Offset(0, 14), f);
        canvas.drawLine(const Offset(0, -2), const Offset(6, -5), f);
        canvas.drawLine(const Offset(0, 3), const Offset(-6, 0), f);
        canvas.drawLine(const Offset(0, 7), const Offset(5, 4), f);
      case 1: // 五瓣花
        for (var i = 0; i < 5; i++) {
          canvas.save();
          canvas.rotate(i * (2 * math.pi / 5));
          canvas.drawOval(const Rect.fromLTWH(-4, -14, 8, 11), s);
          canvas.restore();
        }
        canvas.drawCircle(Offset.zero, 3.0, f);
      case 2: // 蕨类松枝
        canvas.drawLine(const Offset(0, 14), const Offset(0, -14), s);
        for (var y = -9.0; y <= 7.0; y += 5.5) {
          final span = 10.0 - (y.abs() * 0.28);
          canvas.drawLine(Offset(0, y), Offset(-span, y - 4), f);
          canvas.drawLine(Offset(0, y), Offset(span, y - 4), f);
        }
      case 3: // 蝴蝶
        canvas.drawLine(const Offset(0, -8), const Offset(0, 10), s);
        canvas.drawOval(const Rect.fromLTWH(-14, -11, 13, 12), s);
        canvas.drawOval(const Rect.fromLTWH(1, -11, 13, 12), s);
        canvas.drawOval(const Rect.fromLTWH(-11, 0, 10, 10), f);
        canvas.drawOval(const Rect.fromLTWH(1, 0, 10, 10), f);
      case 4: // 四叶草
        for (var i = 0; i < 4; i++) {
          canvas.save();
          canvas.rotate(i * math.pi / 2 + math.pi / 4);
          canvas.drawCircle(const Offset(0, -6.5), 5.2, s);
          canvas.restore();
        }
        canvas.drawLine(const Offset(0, 3), const Offset(3, 15), f);
      case 5: // 晨露水滴
        final drop = Path()
          ..moveTo(0, -14)
          ..quadraticBezierTo(12, 1, 9, 8)
          ..arcToPoint(
            const Offset(-9, 8),
            radius: const Radius.circular(9.5),
          )
          ..quadraticBezierTo(-12, 1, 0, -14)
          ..close();
        canvas.drawPath(drop, s);
        canvas.drawArc(
          const Rect.fromLTWH(-5, 1, 8, 9),
          2.2,
          1.4,
          false,
          f,
        );
      case 6: // 暖阳
        canvas.drawCircle(Offset.zero, 6.2, s);
        for (var i = 0; i < 8; i++) {
          final a = i * math.pi / 4;
          final r1 = 9.5;
          final r2 = i.isEven ? 14.0 : 12.2;
          canvas.drawLine(
            Offset(r1 * math.cos(a), r1 * math.sin(a)),
            Offset(r2 * math.cos(a), r2 * math.sin(a)),
            f,
          );
        }
      case 7: // 飞鸟剪影
        final bird = Path()
          ..moveTo(-15, -3)
          ..quadraticBezierTo(-7, -11, 0, -1)
          ..quadraticBezierTo(7, -11, 15, -3);
        canvas.drawPath(bird, s);
        final wing = Path()
          ..moveTo(-7, 5)
          ..quadraticBezierTo(-3, 0, 1, 5)
          ..quadraticBezierTo(5, 0, 9, 5);
        canvas.drawPath(wing, f);
      case 8: // 郁金香花苞
        final cup = Path()
          ..moveTo(-8, -11)
          ..lineTo(-8, 0)
          ..quadraticBezierTo(-8, 8, 0, 8)
          ..quadraticBezierTo(8, 8, 8, 0)
          ..lineTo(8, -11)
          ..lineTo(3, -5)
          ..lineTo(0, -12)
          ..lineTo(-3, -5)
          ..close();
        canvas.drawPath(cup, s);
        canvas.drawLine(const Offset(0, 8), const Offset(0, 15), f);
      case 9: // 水波纹
        for (var row = -6.0; row <= 6.0; row += 6.0) {
          final p = Path()
            ..moveTo(-13, row)
            ..quadraticBezierTo(-6.5, row - 4, 0, row)
            ..quadraticBezierTo(6.5, row + 4, 13, row);
          canvas.drawPath(p, row == 0 ? s : f);
        }
      case 10: // 橡果
        canvas.drawArc(
          const Rect.fromLTWH(-10, -9, 20, 11),
          math.pi,
          math.pi,
          true,
          s,
        );
        canvas.drawLine(const Offset(0, -9), const Offset(2, -13), f);
        final nut = Path()
          ..moveTo(-8, -3)
          ..quadraticBezierTo(-9, 9, 0, 13)
          ..quadraticBezierTo(9, 9, 8, -3);
        canvas.drawPath(nut, s);
      default: // 嫩芽
        canvas.drawLine(const Offset(0, 13), const Offset(0, -2), s);
        canvas.drawOval(const Rect.fromLTWH(-12, -10, 11, 7), s);
        canvas.drawOval(const Rect.fromLTWH(1, -12, 11, 7), f);
    }
  }

  // ==================== 4. 极简几何（10 枚） ====================
  void _drawGeometryGlyph(Canvas canvas, int kind, Paint s, Paint f, Paint fill) {
    switch (kind) {
      case 0: // 包豪斯双拱门
        final outer = Path()
          ..moveTo(-11, 12)
          ..lineTo(-11, -1)
          ..arcToPoint(
            const Offset(11, -1),
            radius: const Radius.circular(11),
          )
          ..lineTo(11, 12)
          ..close();
        canvas.drawPath(outer, s);
        final inner = Path()
          ..moveTo(-5.5, 12)
          ..lineTo(-5.5, 1)
          ..arcToPoint(
            const Offset(5.5, 1),
            radius: const Radius.circular(5.5),
          )
          ..lineTo(5.5, 12);
        canvas.drawPath(inner, f);
      case 1: // 嵌套六边形
        _drawHexagon(canvas, 13, s);
        _drawHexagon(canvas, 6.5, f);
      case 2: // 交叠双环
        canvas.drawCircle(const Offset(-5, 0), 8.5, s);
        canvas.drawCircle(const Offset(5, 0), 8.5, f);
      case 3: // 棱晶菱形
        final d = Path()
          ..moveTo(0, -14)
          ..lineTo(12, 0)
          ..lineTo(0, 14)
          ..lineTo(-12, 0)
          ..close();
        canvas.drawPath(d, s);
        canvas.drawLine(const Offset(0, -14), const Offset(0, 14), f);
        canvas.drawLine(const Offset(-12, 0), const Offset(12, 0), f);
      case 4: // 等轴立方体
        _drawHexagon(canvas, 12, s);
        canvas.drawLine(Offset.zero, const Offset(0, 12), f);
        canvas.drawLine(Offset.zero, const Offset(-10.4, -6), f);
        canvas.drawLine(Offset.zero, const Offset(10.4, -6), f);
      case 5: // 极简胶囊 + 圆点
        canvas.drawRRect(
          RRect.fromRectAndRadius(
            const Rect.fromLTWH(-14, -6, 28, 12),
            const Radius.circular(6),
          ),
          s,
        );
        canvas.drawCircle(const Offset(-6, 0), 2.3, fill);
        canvas.drawLine(const Offset(0, 0), const Offset(9, 0), f);
      case 6: // 建筑十字准星
        canvas.drawCircle(Offset.zero, 7.5, s);
        canvas.drawLine(const Offset(-14, 0), const Offset(-4, 0), f);
        canvas.drawLine(const Offset(4, 0), const Offset(14, 0), f);
        canvas.drawLine(const Offset(0, -14), const Offset(0, -4), f);
        canvas.drawLine(const Offset(0, 4), const Offset(0, 14), f);
      case 7: // 阶梯折线丝带
        final zig = Path()
          ..moveTo(-14, 7)
          ..lineTo(-7, -7)
          ..lineTo(0, 7)
          ..lineTo(7, -7)
          ..lineTo(14, 7);
        canvas.drawPath(zig, s);
      case 8: // 同心四分之一弧
        for (final r in <double>[6, 11, 16]) {
          canvas.drawArc(
            Rect.fromLTWH(-10, -10, r * 2, r * 2),
            0,
            math.pi / 2,
            false,
            r == 11 ? s : f,
          );
        }
      default: // 3×3 建筑点阵
        for (var y = -7.0; y <= 7.0; y += 7.0) {
          for (var x = -7.0; x <= 7.0; x += 7.0) {
            canvas.drawCircle(Offset(x, y), 1.6, fill);
          }
        }
    }
  }

  void _drawSaturn(Canvas canvas, Paint s, Paint f) {
    canvas.drawCircle(Offset.zero, 7.2, s);
    canvas.save();
    canvas.rotate(-0.42);
    canvas.drawOval(const Rect.fromLTWH(-16, -4.2, 32, 8.4), f);
    canvas.restore();
  }

  void _drawRocket(Canvas canvas, Paint s, Paint f) {
    final body = Path()
      ..moveTo(0, -15)
      ..quadraticBezierTo(8, -6, 6, 8)
      ..lineTo(-6, 8)
      ..quadraticBezierTo(-8, -6, 0, -15)
      ..close();
    canvas.drawPath(body, s);
    canvas.drawCircle(const Offset(0, -3), 2.5, f);
    canvas.drawLine(const Offset(-6, 3), const Offset(-11, 9), s);
    canvas.drawLine(const Offset(6, 3), const Offset(11, 9), s);
    canvas.drawLine(const Offset(-2.5, 11), const Offset(0, 15), f);
    canvas.drawLine(const Offset(2.5, 11), const Offset(0, 15), f);
  }

  void _drawFiveStar(Canvas canvas, double outerR, Paint s) {
    final p = Path();
    for (var i = 0; i < 10; i++) {
      final a = -math.pi / 2 + i * math.pi / 5;
      final rad = i.isEven ? outerR : outerR * 0.44;
      final o = Offset(rad * math.cos(a), rad * math.sin(a));
      if (i == 0) {
        p.moveTo(o.dx, o.dy);
      } else {
        p.lineTo(o.dx, o.dy);
      }
    }
    p.close();
    canvas.drawPath(p, s);
  }

  void _drawHexagon(Canvas canvas, double r, Paint paint) {
    final p = Path();
    for (var i = 0; i < 6; i++) {
      final a = -math.pi / 2 + i * math.pi / 3;
      final o = Offset(r * math.cos(a), r * math.sin(a));
      if (i == 0) {
        p.moveTo(o.dx, o.dy);
      } else {
        p.lineTo(o.dx, o.dy);
      }
    }
    p.close();
    canvas.drawPath(p, paint);
  }

  @override
  bool shouldRepaint(WallpaperPatternPainter oldDelegate) =>
      oldDelegate.color != color ||
      oldDelegate.pattern != pattern ||
      oldDelegate.glowColor != glowColor;
}
