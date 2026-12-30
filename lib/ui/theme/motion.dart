/// L4 主题动效常量（对齐 Telegram Android 150/200/250ms 节拍）。
library;

import 'package:flutter/animation.dart';

class Motion {
  const Motion._();

  static const Duration fast = Duration(milliseconds: 150);

  static const Curve enter = Curves.easeOutCubic;
  static const Curve exit = Curves.easeInCubic;
}
