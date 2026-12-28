/// 极简 Telegram 风格明暗主题（无重型动画，流畅省电）。
library;

import 'package:flutter/material.dart';

abstract final class EchoTheme {
  static const Color accent = Color(0xFF2AABEE);

  static ThemeData light() => ThemeData(
        useMaterial3: true,
        brightness: Brightness.light,
        colorScheme: ColorScheme.fromSeed(
          seedColor: accent,
          brightness: Brightness.light,
        ),
        shadowColor: Colors.transparent,
        scaffoldBackgroundColor: const Color(0xFFF4F6F9),
        appBarTheme: const AppBarTheme(
          backgroundColor: Colors.white,
          foregroundColor: Color(0xFF1A1D21),
          elevation: 0,
          scrolledUnderElevation: 0,
        ),
      );

  static ThemeData dark() => ThemeData(
        useMaterial3: true,
        brightness: Brightness.dark,
        colorScheme: ColorScheme.fromSeed(
          seedColor: accent,
          brightness: Brightness.dark,
        ),
        shadowColor: Colors.transparent,
        scaffoldBackgroundColor: const Color(0xFF0E1621),
        appBarTheme: const AppBarTheme(
          backgroundColor: Color(0xFF17212B),
          foregroundColor: Color(0xFFF5F7FA),
          elevation: 0,
          scrolledUnderElevation: 0,
        ),
      );
}
