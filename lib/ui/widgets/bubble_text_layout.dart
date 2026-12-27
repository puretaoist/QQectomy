/// Telegram 气泡内联时间排版（正文先独立换行，末行放得下则并排显示时间戳）。
library;

import 'dart:math' as math;

import 'package:flutter/material.dart';

class BubbleTextLayout extends StatelessWidget {
  const BubbleTextLayout({
    super.key,
    required this.text,
    required this.style,
    required this.metadata,
    required this.metadataWidth,
    this.textWidget,
  });

  final String text;
  final TextStyle style;
  final Widget metadata;
  final double metadataWidth;
  final Widget? textWidget;

  @override
  Widget build(BuildContext context) => LayoutBuilder(
    builder: (context, constraints) {
      final resolvedStyle = DefaultTextStyle.of(context).style.merge(style);
      final scaler = MediaQuery.textScalerOf(context);
      final direction = Directionality.of(context);
      final painter = TextPainter(
        text: TextSpan(text: text, style: resolvedStyle),
        textDirection: direction,
        textScaler: scaler,
        locale: Localizations.maybeLocaleOf(context),
      )..layout(maxWidth: constraints.maxWidth);
      final lines = painter.computeLineMetrics();
      final last = lines.isEmpty ? 0.0 : lines.last.width;
      final bodyWidth = lines.fold<double>(0, (w, l) => math.max(w, l.width));
      final separate = last + 6 + metadataWidth > constraints.maxWidth;
      final width = math.min(
        constraints.maxWidth,
        math.max(
          metadataWidth,
          separate ? bodyWidth : math.max(bodyWidth, last + 6 + metadataWidth),
        ),
      );
      final height = painter.height;
      painter.dispose();
      return SizedBox(
        width: width,
        child: Stack(
          children: <Widget>[
            Padding(
              padding: EdgeInsets.only(bottom: separate ? scaler.scale(15) : 0),
              child:
                  textWidget ??
                  Text(
                    text,
                    style: style,
                    textWidthBasis: TextWidthBasis.longestLine,
                  ),
            ),
            Positioned(
              right: 0,
              top:
                  math.max(0, height - scaler.scale(14)) +
                  (separate ? scaler.scale(15) : 0),
              child: metadata,
            ),
          ],
        ),
      );
    },
  );
}
