/// L4 表现层：Telegram 暗/亮两套官方调色板（对齐 Telegram Android darkblue.attheme / day.attheme / ThemeColors.java）。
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
  final Color bubbleInText;
  final Color bubbleOutTime;
  final Color bubbleInTime;
  final Color bubbleLinkOut;
  final Color bubbleLinkIn;
  final Color accent;
  final Color accentHover;
  final Color textPrimary;
  final Color textSecondary;
  final Color textMuted;
  final Color divider;
  final Color online;
  final Color badge;
  final Color badgeMuted;
  final Color danger;
  final Color glassTabSelected;
  final Color glassTabSelectedText;
  final Color glassTabUnselected;

  /// `chat_topPanelBackground`：聊天页顶栏胶囊基色（以 0.76 alpha 叠在壁纸/消息上）。
  final Color chatTopPanelBg;

  /// `chat_messagePanelBackground`：输入岛基色。
  final Color messagePanelBg;

  /// `glass_defaultIcon`：玻璃控件上的图标/辅助文字色（0xA0FFFFFF / 0x991B2227）。
  final Color glassIcon;

  /// `glass_targetMainTabs`：主界面底部 Tab 胶囊目标色（solveSrcColor 用）。
  final Color glassTargetTabs;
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
    required this.bubbleInText,
    required this.bubbleOutTime,
    required this.bubbleInTime,
    required this.bubbleLinkOut,
    required this.bubbleLinkIn,
    required this.accent,
    required this.accentHover,
    required this.textPrimary,
    required this.textSecondary,
    required this.textMuted,
    required this.divider,
    required this.online,
    required this.badge,
    required this.badgeMuted,
    required this.danger,
    required this.glassTabSelected,
    required this.glassTabSelectedText,
    required this.glassTabUnselected,
    required this.chatTopPanelBg,
    required this.messagePanelBg,
    required this.glassIcon,
    required this.glassTargetTabs,
    this.isDark = false,
  });

  static const dark = TelegramPalette(
    bgApp: Color(0xFF1D2733),
    bgSidebar: Color(0xFF1D2733),
    bgChat: Color(0xFF151E27),
    bgHeader: Color(0xFF242D39),
    bgGlassPanel: Color(0xFF212D3B),
    bgInput: Color(0xFF212D3B),
    bgHover: Color(0xFF25313F),
    bgSelected: Color(0xFF2B4156),
    bubbleOut: Color(0xFF3E618A),
    bubbleIn: Color(0xFF232E3B),
    bubbleOutText: Color(0xFFFAFAFA),
    bubbleInText: Color(0xFFFAFAFA),
    bubbleOutTime: Color(0xFF8FBCDF),
    bubbleInTime: Color(0xD98091A0),
    bubbleLinkOut: Color(0xFF9ACDFF),
    bubbleLinkIn: Color(0xFF79C4FC),
    accent: Color(0xFF229AF0),
    accentHover: Color(0xFF64B5EF),
    textPrimary: Color(0xFFFFFFFF),
    textSecondary: Color(0xFF7D8B99),
    textMuted: Color(0x7DDBF2FF),
    divider: Color(0x95000000),
    online: Color(0xFF4BCB1C),
    badge: Color(0xFF64B5EF),
    badgeMuted: Color(0xFF3E5263),
    danger: Color(0xFFE56555),
    glassTabSelected: Color(0xFF1A91E6),
    glassTabSelectedText: Color(0xFF64B5EF),
    glassTabUnselected: Color(0xFFFFFFFF),
    chatTopPanelBg: Color(0xFF212D3B),
    messagePanelBg: Color(0xFF212D3B),
    glassIcon: Color(0xD9FFFFFF),
    glassTargetTabs: Color(0xFF202E3E),
    isDark: true,
  );

  static const light = TelegramPalette(
    bgApp: Color(0xFFFFFFFF),
    bgSidebar: Color(0xFFFFFFFF),
    bgChat: Color(0xFFF1F1F3),
    bgHeader: Color(0xFFFFFFFF),
    bgGlassPanel: Color(0xFFFFFFFF),
    bgInput: Color(0xFFFFFFFF),
    bgHover: Color(0xFFF1F1F3),
    bgSelected: Color(0xFFE4F0FC),
    bubbleOut: Color(0xFF2D7ED5),
    bubbleIn: Color(0xFFF0F0F0),
    bubbleOutText: Color(0xFFFFFFFF),
    bubbleInText: Color(0xFF333333),
    bubbleOutTime: Color(0xFFC7E6FF),
    bubbleInTime: Color(0xFF939599),
    bubbleLinkOut: Color(0xFFFFFFFF),
    bubbleLinkIn: Color(0xFF3E91E0),
    accent: Color(0xFF229AF0),
    accentHover: Color(0xFF4092CD),
    textPrimary: Color(0xFF333333),
    textSecondary: Color(0xFF79817E),
    textMuted: Color(0xFF79817E),
    divider: Color(0xFFE6E6E6),
    online: Color(0xFF4BCB1C),
    badge: Color(0xFF24AEF7),
    badgeMuted: Color(0xFFBEC3C7),
    danger: Color(0xFFD55252),
    glassTabSelected: Color(0xFF1A91E6),
    glassTabSelectedText: Color(0xFF0D7FCF),
    glassTabUnselected: Color(0xFF1A1D21),
    chatTopPanelBg: Color(0xFFFFFFFF),
    messagePanelBg: Color(0xFFFFFFFF),
    glassIcon: Color(0xCC1B2227),
    glassTargetTabs: Color(0xFFFFFFFF),
    isDark: false,
  );

  TelegramPalette copyWith({
    Color? accent,
    Color? accentHover,
    Color? bgSelected,
    Color? bubbleOut,
    Color? bubbleOutText,
    Color? bubbleOutTime,
    Color? badge,
    Color? glassTabSelected,
    Color? glassTabSelectedText,
  }) =>
      TelegramPalette(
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
        bubbleOutText: bubbleOutText ?? this.bubbleOutText,
        bubbleInText: bubbleInText,
        bubbleOutTime: bubbleOutTime ?? this.bubbleOutTime,
        bubbleInTime: bubbleInTime,
        bubbleLinkOut: bubbleLinkOut,
        bubbleLinkIn: bubbleLinkIn,
        accent: accent ?? this.accent,
        accentHover: accentHover ?? this.accentHover,
        textPrimary: textPrimary,
        textSecondary: textSecondary,
        textMuted: textMuted,
        divider: divider,
        online: online,
        badge: badge ?? this.badge,
        badgeMuted: badgeMuted,
        danger: danger,
        glassTabSelected: glassTabSelected ?? this.glassTabSelected,
        glassTabSelectedText: glassTabSelectedText ?? this.glassTabSelectedText,
        glassTabUnselected: glassTabUnselected,
        chatTopPanelBg: chatTopPanelBg,
        messagePanelBg: messagePanelBg,
        glassIcon: glassIcon,
        glassTargetTabs: glassTargetTabs,
        isDark: isDark,
      );
}

TelegramPalette paletteWithAccent({required bool dark, required Color accent}) {
  final TelegramPalette base =
      dark ? TelegramPalette.dark : TelegramPalette.light;
  final Color hover = Color.lerp(accent, Colors.white, 0.22)!;
  final Color selected = Color.alphaBlend(
    accent.withValues(alpha: dark ? 0.28 : 0.14),
    base.bgApp,
  );
  return base.copyWith(
    accent: accent,
    accentHover: hover,
    bgSelected: selected,
    badge: accent,
    bubbleOut: accent,
    bubbleOutText: Colors.white,
    bubbleOutTime: Colors.white.withValues(alpha: 0.72),
    glassTabSelected: accent,
    glassTabSelectedText:
        dark ? Color.lerp(accent, Colors.white, 0.35) : accent,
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
  static Color get bubbleInText => _p.bubbleInText;
  static Color get bubbleOutTime => _p.bubbleOutTime;
  static Color get bubbleInTime => _p.bubbleInTime;
  static Color get bubbleLinkOut => _p.bubbleLinkOut;
  static Color get bubbleLinkIn => _p.bubbleLinkIn;
  static Color get accent => _p.accent;
  static Color get accentHover => _p.accentHover;
  static Color get textPrimary => _p.textPrimary;
  static Color get textSecondary => _p.textSecondary;
  static Color get textMuted => _p.textMuted;
  static Color get divider => _p.divider;
  static Color get online => _p.online;
  static Color get badge => _p.badge;
  static Color get badgeMuted => _p.badgeMuted;
  static Color get danger => _p.danger;
  static Color get glassTabSelected => _p.glassTabSelected;
  static Color get glassTabSelectedText => _p.glassTabSelectedText;
  static Color get glassTabUnselected => _p.glassTabUnselected;
  static Color get chatTopPanelBg => _p.chatTopPanelBg;
  static Color get messagePanelBg => _p.messagePanelBg;
  static Color get glassIcon => _p.glassIcon;
  static Color get glassTargetTabs => _p.glassTargetTabs;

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
  static const chatRowHeight = 72.0;
  static const avatarSize = 52.0;
  static const chatRowPadding = 10.0;
  static const chatAvatarGap = 10.0;
  static const bubbleRadius = 16.0;
  static const inputRadius = 22.0;
  static const dateChipRadius = 12.0;
  static const fontDateChip = 12.0;
  static const fontBody = 16.0;
  static const fontTimestamp = 12.0;
  static const fontTitle = 16.0;
}

OutlineInputBorder _inputBorder([Color? color, double width = 1.2]) =>
    OutlineInputBorder(
      borderRadius: BorderRadius.circular(10),
      borderSide: color == null
          ? BorderSide.none
          : BorderSide(color: color, width: width),
    );

ThemeData buildTelegramTheme({required TelegramPalette palette}) {
  final dark = palette.isDark;
  return ThemeData(
    useMaterial3: true,
    brightness: dark ? Brightness.dark : Brightness.light,
    scaffoldBackgroundColor: palette.bgApp,
    // 全局禁用 Material 投影（对话框、菜单、弹层、SnackBar、FAB 等）。
    shadowColor: Colors.transparent,
    canvasColor: palette.bgSidebar,
    dividerColor: palette.divider,
    splashFactory: InkRipple.splashFactory,
    hoverColor: palette.bgHover,
    colorScheme: ColorScheme(
      brightness: dark ? Brightness.dark : Brightness.light,
      primary: palette.accent,
      onPrimary: Colors.white,
      primaryContainer: palette.bgSelected,
      onPrimaryContainer: palette.textPrimary,
      secondary: palette.accent,
      onSecondary: Colors.white,
      surface: palette.bgSidebar,
      onSurface: palette.textPrimary,
      surfaceContainerHighest: palette.bgHover,
      onSurfaceVariant: palette.textSecondary,
      outline: palette.divider,
      error: palette.danger,
      onError: Colors.white,
    ),
    appBarTheme: AppBarTheme(
      backgroundColor: palette.bgHeader,
      foregroundColor: palette.textPrimary,
      elevation: 0,
      scrolledUnderElevation: 0,
      centerTitle: false,
      titleTextStyle: TextStyle(
        color: palette.textPrimary,
        fontSize: 20,
        fontWeight: FontWeight.w500,
      ),
    ),
    textTheme: TextTheme(
      bodyLarge: TextStyle(color: palette.textPrimary),
      bodyMedium: TextStyle(color: palette.textPrimary),
      bodySmall: TextStyle(color: palette.textSecondary),
      titleMedium: TextStyle(color: palette.textPrimary, fontSize: 16),
      titleLarge: TextStyle(
        color: palette.textPrimary,
        fontSize: 20,
        fontWeight: FontWeight.w500,
      ),
    ),
    inputDecorationTheme: InputDecorationTheme(
      filled: true,
      fillColor: dark ? const Color(0xFF1A2532) : const Color(0xFFF1F1F3),
      isDense: true,
      hintStyle: TextStyle(color: palette.textSecondary, fontSize: 14.5),
      labelStyle: TextStyle(color: palette.textSecondary, fontSize: 14.5),
      floatingLabelStyle: TextStyle(color: palette.accent, fontSize: 12.5),
      contentPadding: const EdgeInsets.symmetric(horizontal: 12, vertical: 13),
      border: _inputBorder(),
      enabledBorder: _inputBorder(),
      focusedBorder: _inputBorder(palette.accent, 1.4),
      errorBorder: _inputBorder(palette.danger, 1.2),
      focusedErrorBorder: _inputBorder(palette.danger, 1.4),
      errorStyle: TextStyle(color: palette.danger),
    ),
    switchTheme: SwitchThemeData(
      thumbColor: WidgetStateProperty.resolveWith(
        (states) => states.contains(WidgetState.disabled)
            ? palette.bgApp.withValues(alpha: 0.8)
            : Colors.white,
      ),
      trackColor: WidgetStateProperty.resolveWith(
        (states) => states.contains(WidgetState.selected)
            ? palette.accent
            : (dark ? const Color(0xFF3A4653) : const Color(0xFFD9DEE2)),
      ),
      trackOutlineColor: const WidgetStatePropertyAll<Color>(
        Colors.transparent,
      ),
    ),
    popupMenuTheme: PopupMenuThemeData(
      color: palette.bgGlassPanel,
      elevation: 6,
      shadowColor: Colors.black.withValues(alpha: dark ? 0.36 : 0.14),
      surfaceTintColor: Colors.transparent,
      textStyle: TextStyle(color: palette.textPrimary, fontSize: 15),
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(14),
        side: BorderSide(
          color: dark
              ? Colors.white.withValues(alpha: 0.09)
              : Colors.black.withValues(alpha: 0.07),
          width: 0.7,
        ),
      ),
    ),
    bottomSheetTheme: BottomSheetThemeData(
      backgroundColor: palette.bgGlassPanel,
      elevation: 0,
      modalElevation: 0,
      shadowColor: Colors.transparent,
      surfaceTintColor: Colors.transparent,
      modalBackgroundColor: palette.bgGlassPanel,
      dragHandleColor: palette.textMuted.withValues(alpha: 0.45),
      dragHandleSize: const Size(36, 4),
      shape: const RoundedRectangleBorder(
        borderRadius: BorderRadius.vertical(top: Radius.circular(20)),
      ),
    ),
    dialogTheme: DialogThemeData(
      backgroundColor: palette.bgGlassPanel,
      elevation: 8,
      shadowColor: Colors.black.withValues(alpha: dark ? 0.42 : 0.16),
      surfaceTintColor: Colors.transparent,
      insetPadding: const EdgeInsets.symmetric(horizontal: 28, vertical: 24),
      actionsPadding: const EdgeInsets.fromLTRB(16, 4, 16, 14),
      titleTextStyle: TextStyle(
        fontSize: 18,
        fontWeight: FontWeight.w700,
        color: palette.textPrimary,
      ),
      contentTextStyle: TextStyle(
        fontSize: 14.5,
        height: 1.42,
        color: palette.textSecondary,
      ),
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(20),
        side: BorderSide(
          color: dark
              ? Colors.white.withValues(alpha: 0.09)
              : Colors.black.withValues(alpha: 0.06),
          width: 0.7,
        ),
      ),
    ),
    menuTheme: const MenuThemeData(
      style: MenuStyle(
        elevation: WidgetStatePropertyAll<double>(0),
        shadowColor: WidgetStatePropertyAll<Color>(Colors.transparent),
      ),
    ),
    floatingActionButtonTheme: const FloatingActionButtonThemeData(
      elevation: 0,
      focusElevation: 0,
      hoverElevation: 0,
      highlightElevation: 0,
      disabledElevation: 0,
    ),
    snackBarTheme: SnackBarThemeData(
      backgroundColor: dark ? const Color(0xFF2C3948) : const Color(0xFF323739),
      contentTextStyle: const TextStyle(color: Colors.white),
      behavior: SnackBarBehavior.floating,
      elevation: 0,
      shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(10)),
    ),
    filledButtonTheme: FilledButtonThemeData(
      style: FilledButton.styleFrom(
        backgroundColor: palette.accent,
        foregroundColor: Colors.white,
      ),
    ),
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
