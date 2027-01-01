/// Telegram 风格低对比矢量壁纸暗纹（支持经典涂鸦 / 星空微尘 / 几何极简 / 纯净无纹，零图片体积）。
library;

import 'dart:math' as math;

import 'package:flutter/material.dart';

class WallpaperPatternPainter extends CustomPainter {
  const WallpaperPatternPainter({
    this.color = const Color(0x0BFFFFFF),
    this.pattern = 'doodle',
  });

  static const double _doodleSpacing = 108;
  static const double _starsSpacing = 76;
  static const double _geoSpacing = 88;

  final Color color;
  final String pattern;

  @override
  void paint(Canvas canvas, Size size) {
    if (size.isEmpty || pattern == 'none' || color.a <= 0.001) return;
    final stroke = Paint()
      ..color = color
      ..style = PaintingStyle.stroke
      ..strokeWidth = 1.5
      ..strokeCap = StrokeCap.round
      ..strokeJoin = StrokeJoin.round;
    final fill = Paint()
      ..color = color
      ..style = PaintingStyle.fill;

    switch (pattern) {
      case 'stars':
        _paintStars(canvas, size, stroke, fill);
      case 'geometry':
        _paintGeometry(canvas, size, stroke);
      default:
        _paintDoodle(canvas, size, stroke, fill);
    }
  }

  void _paintDoodle(Canvas canvas, Size size, Paint stroke, Paint fill) {
    final cols = (size.width / _doodleSpacing).ceil() + 1;
    final rows = (size.height / _doodleSpacing).ceil() + 1;
    for (var r = 0; r < rows; r++) {
      for (var c = 0; c < cols; c++) {
        final cx =
            c * _doodleSpacing + (r.isOdd ? _doodleSpacing * 0.5 : 0.0) + 30;
        final cy = r * _doodleSpacing + 36;
        canvas.save();
        canvas.translate(cx, cy);
        canvas.rotate(((r * 5 + c * 7) % 5 - 2) * 0.09);
        _drawDoodleGlyph(canvas, (r * 3 + c * 5) % 6, stroke, fill);
        canvas.restore();
      }
    }
  }

  void _paintStars(Canvas canvas, Size size, Paint stroke, Paint fill) {
    final cols = (size.width / _starsSpacing).ceil() + 1;
    final rows = (size.height / _starsSpacing).ceil() + 1;
    for (var r = 0; r < rows; r++) {
      for (var c = 0; c < cols; c++) {
        final hash = (r * 31 + c * 17) & 0xFF;
        final dx = ((hash % 19) - 9) * 1.4;
        final dy = (((hash >> 3) % 19) - 9) * 1.4;
        final cx = c * _starsSpacing + (r.isOdd ? 34.0 : 12.0) + dx;
        final cy = r * _starsSpacing + 22.0 + dy;
        switch (hash % 5) {
          case 0: // 四角星芒
            const rad = 7.5;
            final p = Path()
              ..moveTo(cx, cy - rad)
              ..quadraticBezierTo(cx, cy, cx + rad, cy)
              ..quadraticBezierTo(cx, cy, cx, cy + rad)
              ..quadraticBezierTo(cx, cy, cx - rad, cy)
              ..quadraticBezierTo(cx, cy, cx, cy - rad)
              ..close();
            canvas.drawPath(p, fill);
          case 1: // 小圆星点
            canvas.drawCircle(Offset(cx, cy), 2.1, fill);
          case 2: // 微十字星
            canvas.drawLine(Offset(cx - 4.5, cy), Offset(cx + 4.5, cy), stroke);
            canvas.drawLine(Offset(cx, cy - 4.5), Offset(cx, cy + 4.5), stroke);
          case 3: // 细环星轨
            canvas.drawCircle(Offset(cx, cy), 4.2, stroke);
          default: // 双微尘
            canvas.drawCircle(Offset(cx, cy), 1.4, fill);
            canvas.drawCircle(Offset(cx + 12, cy - 8), 1.1, fill);
        }
      }
    }
  }

  void _paintGeometry(Canvas canvas, Size size, Paint stroke) {
    final cols = (size.width / _geoSpacing).ceil() + 1;
    final rows = (size.height / _geoSpacing).ceil() + 1;
    for (var r = 0; r < rows; r++) {
      for (var c = 0; c < cols; c++) {
        final cx = c * _geoSpacing + (r.isOdd ? _geoSpacing * 0.5 : 0.0) + 24;
        final cy = r * _geoSpacing + 28;
        canvas.save();
        canvas.translate(cx, cy);
        canvas.rotate(((r + c * 2) % 4) * (math.pi / 12));
        switch ((r * 3 + c) % 4) {
          case 0: // 菱形
            final p = Path()
              ..moveTo(0, -11)
              ..lineTo(11, 0)
              ..lineTo(0, 11)
              ..lineTo(-11, 0)
              ..close();
            canvas.drawPath(p, stroke);
          case 1: // 同心弧
            canvas.drawCircle(Offset.zero, 9.5, stroke);
            canvas.drawCircle(Offset.zero, 3.5, stroke);
          case 2: // 圆角胶囊
            canvas.drawRRect(
              RRect.fromRectAndRadius(
                const Rect.fromLTWH(-12, -5, 24, 10),
                const Radius.circular(5),
              ),
              stroke,
            );
          default: // 三角
            final p = Path()
              ..moveTo(0, -10)
              ..lineTo(10, 8)
              ..lineTo(-10, 8)
              ..close();
            canvas.drawPath(p, stroke);
        }
        canvas.restore();
      }
    }
  }

  void _drawDoodleGlyph(Canvas canvas, int kind, Paint stroke, Paint fill) {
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
        canvas.drawOval(const Rect.fromLTWH(-9, 4, 10, 7), stroke);
        canvas.drawLine(const Offset(0, 7), const Offset(0, -12), stroke);
        canvas.drawLine(const Offset(0, -12), const Offset(9, -8), stroke);
        canvas.drawLine(const Offset(9, -8), const Offset(9, 3), stroke);
        canvas.drawOval(const Rect.fromLTWH(0, 1, 10, 7), stroke);
    }
  }

  @override
  bool shouldRepaint(WallpaperPatternPainter oldDelegate) =>
      oldDelegate.color != color || oldDelegate.pattern != pattern;
}
