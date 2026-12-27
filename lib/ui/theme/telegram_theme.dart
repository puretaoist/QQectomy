/// L4 表现层：Telegram 暗/亮两套官方调色板（逐 key 对齐 Telegram Android darkblue.attheme / day.attheme）。
library;

import 'package:flutter/material.dart';

class TelegramPalette {
  final Color bgApp;
  final Color bgSidebar;
  final Color bgChat;
  final Color bgHeader;
  final Color bgGlassPanel;
  final Color bgInput;
  final Color bgHover;
  final Color bgSelected;
  final Color bubbleOut;
  final Color bubbleIn;
  final Color bubbleOutText;
  final Color bubbleOutTime;
  final Color accent;
  final Color accentHover;
  final Color textPrimary;
  final Color textSecondary;
  final Color textMuted;
  final Color divider;
  final Color online;
  final Color badge;
  final Color danger;
  final Color glassTabSelected;
  final Color glassTabSelectedText;
  final Color glassTabUnselected;
  final bool isDark;

  const TelegramPalette({
    required this.bgApp,
    required this.bgSidebar,
    required this.bgChat,
    required this.bgHeader,
    required this.bgGlassPanel,
    required this.bgInput,
    required this.bgHover,
    required this.bgSelected,
    required this.bubbleOut,
    required this.bubbleIn,
    required this.bubbleOutText,
    required this.bubbleOutTime,
    required this.accent,
    required this.accentHover,
    required this.textPrimary,
    required this.textSecondary,
    required this.textMuted,
    required this.divider,
    required this.online,
    required this.badge,
    required this.danger,
    required this.glassTabSelected,
    required this.glassTabSelectedText,
    required this.glassTabUnselected,
    this.isDark = false,
  });

  static const dark = TelegramPalette(
    bgApp: Color(0xFF1D2733),
    bgSidebar: Color(0xFF1D2733),
    bgChat: Color(0xFF151E27),
    bgHeader: Color(0xFF242D39),
    bgGlassPanel: Color(0xFF212D3B),
    bgInput: Color(0xFF1D2733),
    bgHover: Color(0xFF25313F),
    bgSelected: Color(0xFF314A61),
    bubbleOut: Color(0xFF3E618A),
    bubbleIn: Color(0xFF232E3B),
    bubbleOutText: Color(0xFFFAFAFA),
    bubbleOutTime: Color(0xFF8FBCDF),
    accent: Color(0xFF61A3D7),
    accentHover: Color(0xFF7DB6E4),
    textPrimary: Color(0xFFFAFAFA),
    textSecondary: Color(0xFF8091A0),
    textMuted: Color(0xFF798997),
    divider: Color(0xFF283545),
    online: Color(0xFF0AC630),
    badge: Color(0xFF61A3D7),
    danger: Color(0xFFFF5C5C),
    glassTabSelected: Color(0xFF229AF0),
    glassTabSelectedText: Color(0xFF229AF0),
    glassTabUnselected: Color(0xFFFFFFFF),
    isDark: true,
  );

  static const light = TelegramPalette(
    bgApp: Color(0xFFFFFFFF),
    bgSidebar: Color(0xFFFFFFFF),
    bgChat: Color(0xFFE6EBEE),
    bgHeader: Color(0xFFFFFFFF),
    bgGlassPanel: Color(0xFFFFFFFF),
    bgInput: Color(0xFFFFFFFF),
    bgHover: Color(0xFFF1F4F6),
    bgSelected: Color(0xFF3390EC),
    bubbleOut: Color(0xFFEEFFDE),
    bubbleIn: Color(0xFFFFFFFF),
    bubbleOutText: Color(0xFF000000),
    bubbleOutTime: Color(0xFF62A03F),
    accent: Color(0xFF3390EC),
    accentHover: Color(0xFF54A9DE),
    textPrimary: Color(0xFF000000),
    textSecondary: Color(0xFF707579),
    textMuted: Color(0xFFA2ACB4),
    divider: Color(0xFFE4E4E5),
    online: Color(0xFF0AC630),
    badge: Color(0xFF3390EC),
    danger: Color(0xFFE53935),
    glassTabSelected: Color(0xFF229AF0),
    glassTabSelectedText: Color(0xFF229AF0),
    glassTabUnselected: Color(0xFF333333),
    isDark: false,
  );

  TelegramPalette copyWith({
    Color? accent,
    Color? accentHover,
    Color? bgSelected,
    Color? bubbleOut,
    Color? bubbleOutTime,
    Color? badge,
  }) => TelegramPalette(
    bgApp: bgApp,
    bgSidebar: bgSidebar,
    bgChat: bgChat,
    bgHeader: bgHeader,
    bgGlassPanel: bgGlassPanel,
    bgInput: bgInput,
    bgHover: bgHover,
    bgSelected: bgSelected ?? this.bgSelected,
    bubbleOut: bubbleOut ?? this.bubbleOut,
    bubbleIn: bubbleIn,
    bubbleOutText: bubbleOutText,
    bubbleOutTime: bubbleOutTime ?? this.bubbleOutTime,
    accent: accent ?? this.accent,
    accentHover: accentHover ?? this.accentHover,
    textPrimary: textPrimary,
    textSecondary: textSecondary,
    textMuted: textMuted,
    divider: divider,
    online: online,
    badge: badge ?? this.badge,
    danger: danger,
    glassTabSelected: glassTabSelected,
    glassTabSelectedText: glassTabSelectedText,
    glassTabUnselected: glassTabUnselected,
    isDark: isDark,
  );
}

TelegramPalette paletteWithAccent({required bool dark, required Color accent}) {
  final TelegramPalette base = dark
      ? TelegramPalette.dark
      : TelegramPalette.light;
  final Color hover = Color.lerp(accent, Colors.white, 0.22)!;
  final Color selected = dark
      ? Color.alphaBlend(accent.withValues(alpha: 0.30), base.bgApp)
      : accent;
  return base.copyWith(
    accent: accent,
    accentHover: hover,
    bgSelected: selected,
    badge: accent,
    bubbleOut: dark ? accent : null,
  );
}

class TelegramColors {
  static TelegramPalette _p = TelegramPalette.dark;

  static void use(TelegramPalette p) => _p = p;
  static TelegramPalette get current => _p;
  static bool get isDark => _p.isDark;

  static Color get bgApp => _p.bgApp;
  static Color get bgSidebar => _p.bgSidebar;
  static Color get bgChat => _p.bgChat;
  static Color get bgHeader => _p.bgHeader;
  static Color get bgGlassPanel => _p.bgGlassPanel;
  static Color get bgInput => _p.bgInput;
  static Color get bgHover => _p.bgHover;
  static Color get bgSelected => _p.bgSelected;
  static Color get bubbleOut => _p.bubbleOut;
  static Color get bubbleIn => _p.bubbleIn;
  static Color get bubbleOutText => _p.bubbleOutText;
  static Color get bubbleOutTime => _p.bubbleOutTime;
  static Color get accent => _p.accent;
  static Color get accentHover => _p.accentHover;
  static Color get textPrimary => _p.textPrimary;
  static Color get textSecondary => _p.textSecondary;
  static Color get textMuted => _p.textMuted;
  static Color get divider => _p.divider;
  static Color get online => _p.online;
  static Color get badge => _p.badge;
  static Color get danger => _p.danger;
  static Color get glassTabSelected => _p.glassTabSelected;
  static Color get glassTabSelectedText => _p.glassTabSelectedText;
  static Color get glassTabUnselected => _p.glassTabUnselected;

  static const List<Color> _nameColorsDark = <Color>[
    Color(0xFFE88878),
    Color(0xFFE8AB5A),
    Color(0xFF8C8DEA),
    Color(0xFF7DD071),
    Color(0xFF53CCC6),
    Color(0xFF5CADEA),
    Color(0xFFE8749A),
  ];
  static const List<Color> _nameColorsLight = <Color>[
    Color(0xFFCC5049),
    Color(0xFFD67722),
    Color(0xFF836FE6),
    Color(0xFF40A920),
    Color(0xFF309EBA),
    Color(0xFF2586D6),
    Color(0xFFCB4F86),
  ];

  static List<Color> get nameColors =>
      current.isDark ? _nameColorsDark : _nameColorsLight;

  static Color nameColorFor(String senderId) {
    if (senderId.isEmpty) return accent;
    final hash = senderId.codeUnits.fold<int>(
      0,
      (a, b) => (a * 31 + b) & 0x7FFFFFFF,
    );
    return nameColors[hash % nameColors.length];
  }
}

class TelegramMetrics {
  static const sidebarWidth = 320.0;
  static const headerHeight = 56.0;
  static const inputHeight = 48.0;
  static const chatRowHeight = 70.0;
  static const avatarSize = 52.0;
  static const chatRowPadding = 11.0;
  static const chatAvatarGap = 13.0;
  static const bubbleAvatarSize = 42.0;
  static const bubbleRadius = 17.0;
  static const bubbleTailRadius = 5.0;
  static const inputRadius = 20.0;
  static const dateChipRadius = 12.0;
  static const fontDateChip = 12.0;
  static const fontBody = 16.0;
  static const fontTimestamp = 12.0;
  static const fontTitle = 17.0;
}

ThemeData buildTelegramTheme({
  required TelegramPalette palette,
  bool useSystemFonts = true,
}) {
  final dark = palette.isDark;
  return ThemeData(
    useMaterial3: true,
    brightness: dark ? Brightness.dark : Brightness.light,
    scaffoldBackgroundColor: palette.bgApp,
    colorScheme: dark
        ? ColorScheme.dark(
            primary: palette.accent,
            surface: palette.bgSidebar,
            onSurface: palette.textPrimary,
            error: palette.danger,
          )
        : ColorScheme.light(
            primary: palette.accent,
            surface: palette.bgSidebar,
            onSurface: palette.textPrimary,
            error: palette.danger,
          ),
    fontFamily: useSystemFonts ? null : 'Roboto',
    splashFactory: InkRipple.splashFactory,
    hoverColor: palette.bgHover,
    pageTransitionsTheme: const PageTransitionsTheme(
      builders: <TargetPlatform, PageTransitionsBuilder>{
        TargetPlatform.android: TgPageTransitionsBuilder(),
        TargetPlatform.iOS: TgPageTransitionsBuilder(),
        TargetPlatform.macOS: TgPageTransitionsBuilder(),
        TargetPlatform.windows: TgPageTransitionsBuilder(),
        TargetPlatform.linux: TgPageTransitionsBuilder(),
        TargetPlatform.fuchsia: TgPageTransitionsBuilder(),
      },
    ),
  );
}

class TgPageTransitionsBuilder extends PageTransitionsBuilder {
  const TgPageTransitionsBuilder();

  @override
  Duration get transitionDuration => const Duration(milliseconds: 220);

  @override
  Widget buildTransitions<T>(
    PageRoute<T> route,
    BuildContext context,
    Animation<double> animation,
    Animation<double> secondaryAnimation,
    Widget child,
  ) {
    final curved = CurvedAnimation(
      parent: animation,
      curve: Curves.easeOutCubic,
      reverseCurve: Curves.easeInCubic,
    );
    return FadeTransition(
      opacity: CurvedAnimation(
        parent: animation,
        curve: const Interval(0, 0.7, curve: Curves.easeOut),
      ),
      child: SlideTransition(
        position: Tween<Offset>(
          begin: const Offset(0.08, 0),
          end: Offset.zero,
        ).animate(curved),
        child: child,
      ),
    );
  }
}
