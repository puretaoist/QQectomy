/// Telegram 风格稀疏低对比壁纸涂鸦暗纹（纯矢量，零图片体积）。
/// 存在感刻意压低，只为了给毛玻璃提供可被虚化的细节纹理。
library;

import 'dart:math' as math;

import 'package:flutter/material.dart';

class WallpaperPatternPainter extends CustomPainter {
  const WallpaperPatternPainter({this.color = const Color(0x0BFFFFFF)});

  static const double _spacing = 108;
  final Color color;

  @override
  void paint(Canvas canvas, Size size) {
    if (size.isEmpty) return;
    final stroke = Paint()
      ..color = color
      ..style = PaintingStyle.stroke
      ..strokeWidth = 1.6
      ..strokeCap = StrokeCap.round
      ..strokeJoin = StrokeJoin.round;
    final fill = Paint()
      ..color = stroke.color
      ..style = PaintingStyle.fill;

    final cols = (size.width / _spacing).ceil() + 1;
    final rows = (size.height / _spacing).ceil() + 1;
    for (var r = 0; r < rows; r++) {
      for (var c = 0; c < cols; c++) {
        final cx = c * _spacing + (r.isOdd ? _spacing * 0.5 : 0.0) + 30;
        final cy = r * _spacing + 36;
        canvas.save();
        canvas.translate(cx, cy);
        canvas.rotate(((r * 5 + c * 7) % 5 - 2) * 0.09);
        _draw(canvas, (r * 3 + c * 5) % 6, stroke, fill);
        canvas.restore();
      }
    }
  }

  void _draw(Canvas canvas, int kind, Paint stroke, Paint fill) {
    switch (kind) {
      case 0: // 纸飞机
        final p = Path()
          ..moveTo(15, -12)
          ..lineTo(-13, 0)
          ..lineTo(-5, 4)
          ..lineTo(-3, 12)
          ..lineTo(3, 7)
          ..lineTo(9, 10)
          ..close();
        canvas.drawPath(p, stroke);
      case 1: // 爱心
        final p = Path()
          ..moveTo(0, 11)
          ..cubicTo(-16, 1, -14, -11, -5, -11)
          ..cubicTo(-2, -11, 0, -8, 0, -8)
          ..cubicTo(0, -8, 2, -11, 5, -11)
          ..cubicTo(14, -11, 16, 1, 0, 11)
          ..close();
        canvas.drawPath(p, stroke);
      case 2: // 对话气泡
        canvas.drawRRect(
          RRect.fromRectAndRadius(
            const Rect.fromLTWH(-14, -11, 28, 20),
            const Radius.circular(7),
          ),
          stroke,
        );
        canvas.drawLine(const Offset(-5, 9), const Offset(-7, 14), stroke);
        canvas.drawLine(const Offset(-7, 14), const Offset(1, 9), stroke);
      case 3: // 星
        final p = Path();
        for (var i = 0; i < 10; i++) {
          final a = -math.pi / 2 + i * math.pi / 5;
          final rad = i.isEven ? 13.0 : 5.5;
          final o = Offset(rad * math.cos(a), rad * math.sin(a));
          if (i == 0) {
            p.moveTo(o.dx, o.dy);
          } else {
            p.lineTo(o.dx, o.dy);
          }
        }
        p.close();
        canvas.drawPath(p, stroke);
      case 4: // 月亮
        canvas.drawArc(
          const Rect.fromLTWH(-11, -11, 22, 22),
          0.6,
          4.3,
          false,
          stroke,
        );
        canvas.drawCircle(const Offset(9, -9), 1.3, fill);
      default: // 音符
        canvas.drawOval(
          const Rect.fromLTWH(-9, 4, 10, 7),
          stroke,
        );
        canvas.drawLine(const Offset(0, 7), const Offset(0, -12), stroke);
        canvas.drawLine(const Offset(0, -12), const Offset(9, -8), stroke);
        canvas.drawLine(const Offset(9, -8), const Offset(9, 3), stroke);
        canvas.drawOval(
          const Rect.fromLTWH(0, 1, 10, 7),
          stroke,
        );
    }
  }

  @override
  bool shouldRepaint(WallpaperPatternPainter oldDelegate) =>
      oldDelegate.color != color;
}
