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
  final Color bubbleOutEnd;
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
    Color? bubbleOutEnd,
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
  }) : bubbleOutEnd = bubbleOutEnd ?? bubbleOut;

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
    bubbleOutEnd: Color(0xFF2B5278),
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
    // MD3 outlineVariant：暗色表面采用低对比度中性灰蓝，避免生硬纯黑横线。
    divider: Color(0xFF303E4D),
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
    bubbleOutEnd: Color(0xFF1F66C2),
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
    // MD3 outlineVariant：浅色表面柔和细线。
    divider: Color(0xFFE0E3E7),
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
    Color? bubbleOutEnd,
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
        bubbleOutEnd: bubbleOutEnd ?? this.bubbleOutEnd,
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

/// Telegram 风格整套主题预设（统筹背景层次、MD3 outlineVariant、渐变气泡、强调色与默认壁纸）。
class TelegramThemePreset {
  const TelegramThemePreset({
    required this.id,
    required this.name,
    required this.defaultWallpaperId,
    required this.dark,
    required this.light,
    this.preferDark = false,
  });

  final String id;
  final String name;
  final String defaultWallpaperId;
  final TelegramPalette dark;
  final TelegramPalette light;
  final bool preferDark;

  TelegramPalette paletteFor({required bool isDark}) => isDark ? dark : light;
}

TelegramPalette _tintedDark({
  required Color bgApp,
  required Color bgChat,
  required Color bgHeader,
  required Color bgGlass,
  required Color bubbleIn,
  required Color bubbleOut,
  required Color bubbleOutEnd,
  required Color accent,
  required Color divider,
  Color textSecondary = const Color(0xFF8A96A3),
}) {
  final hover = Color.lerp(bgHeader, Colors.white, 0.04)!;
  final selected = Color.alphaBlend(accent.withValues(alpha: 0.24), bgApp);
  return TelegramPalette(
    bgApp: bgApp,
    bgSidebar: bgApp,
    bgChat: bgChat,
    bgHeader: bgHeader,
    bgGlassPanel: bgGlass,
    bgInput: bgGlass,
    bgHover: hover,
    bgSelected: selected,
    bubbleOut: bubbleOut,
    bubbleOutEnd: bubbleOutEnd,
    bubbleIn: bubbleIn,
    bubbleOutText: const Color(0xFFFFFFFF),
    bubbleInText: const Color(0xFFFAFAFA),
    bubbleOutTime: Colors.white.withValues(alpha: 0.76),
    bubbleInTime: textSecondary.withValues(alpha: 0.88),
    bubbleLinkOut: const Color(0xFFC9E5FF),
    bubbleLinkIn: Color.lerp(accent, Colors.white, 0.35)!,
    accent: accent,
    accentHover: Color.lerp(accent, Colors.white, 0.22)!,
    textPrimary: const Color(0xFFFFFFFF),
    textSecondary: textSecondary,
    textMuted: textSecondary.withValues(alpha: 0.72),
    divider: divider,
    online: const Color(0xFF4BCB1C),
    badge: accent,
    badgeMuted: Color.lerp(bgHeader, Colors.white, 0.16)!,
    danger: const Color(0xFFE56555),
    glassTabSelected: accent,
    glassTabSelectedText: Color.lerp(accent, Colors.white, 0.34)!,
    glassTabUnselected: const Color(0xFFFFFFFF),
    chatTopPanelBg: bgGlass,
    messagePanelBg: bgGlass,
    glassIcon: const Color(0xD9FFFFFF),
    glassTargetTabs: bgGlass,
    isDark: true,
  );
}

TelegramPalette _tintedLight({
  required Color bgApp,
  required Color bgChat,
  required Color bgHeader,
  required Color bubbleIn,
  required Color bubbleOut,
  required Color bubbleOutEnd,
  required Color accent,
  required Color divider,
  Color bubbleOutText = const Color(0xFFFFFFFF),
  Color? bubbleOutTime,
}) {
  final selected = Color.alphaBlend(accent.withValues(alpha: 0.13), bgApp);
  return TelegramPalette(
    bgApp: bgApp,
    bgSidebar: bgApp,
    bgChat: bgChat,
    bgHeader: bgHeader,
    bgGlassPanel: bgHeader,
    bgInput: bgHeader,
    bgHover: Color.lerp(bgApp, Colors.black, 0.035)!,
    bgSelected: selected,
    bubbleOut: bubbleOut,
    bubbleOutEnd: bubbleOutEnd,
    bubbleIn: bubbleIn,
    bubbleOutText: bubbleOutText,
    bubbleInText: const Color(0xFF1F2429),
    bubbleOutTime: bubbleOutTime ?? bubbleOutText.withValues(alpha: 0.74),
    bubbleInTime: const Color(0xFF8A9199),
    bubbleLinkOut: bubbleOutText,
    bubbleLinkIn: accent,
    accent: accent,
    accentHover: Color.lerp(accent, Colors.black, 0.10)!,
    textPrimary: const Color(0xFF1F2429),
    textSecondary: const Color(0xFF707982),
    textMuted: const Color(0xFF8B949E),
    divider: divider,
    online: const Color(0xFF39B54A),
    badge: accent,
    badgeMuted: const Color(0xFFBEC3C7),
    danger: const Color(0xFFD55252),
    glassTabSelected: accent,
    glassTabSelectedText: Color.lerp(accent, Colors.black, 0.14)!,
    glassTabUnselected: const Color(0xFF1A1D21),
    chatTopPanelBg: bgHeader,
    messagePanelBg: bgHeader,
    glassIcon: const Color(0xCC1B2227),
    glassTargetTabs: bgHeader,
    isDark: false,
  );
}

final List<TelegramThemePreset> telegramThemePresets = <TelegramThemePreset>[
  TelegramThemePreset(
    id: 'day_night',
    name: '电报日夜',
    defaultWallpaperId: 'plain',
    dark: TelegramPalette.dark,
    light: TelegramPalette.light,
  ),
  TelegramThemePreset(
    id: 'classic',
    name: '经典青绿',
    defaultWallpaperId: 'forest',
    dark: _tintedDark(
      bgApp: const Color(0xFF17212B),
      bgChat: const Color(0xFF0E1621),
      bgHeader: const Color(0xFF1F2C38),
      bgGlass: const Color(0xFF1B2734),
      bubbleIn: const Color(0xFF1F2B38),
      bubbleOut: const Color(0xFF2B6CB0),
      bubbleOutEnd: const Color(0xFF22538C),
      accent: const Color(0xFF3AA0F3),
      divider: const Color(0xFF2B3947),
    ),
    light: _tintedLight(
      bgApp: const Color(0xFFFFFFFF),
      bgChat: const Color(0xFFE7EFE3),
      bgHeader: const Color(0xFFFFFFFF),
      bubbleIn: const Color(0xFFFFFFFF),
      bubbleOut: const Color(0xFFE3FCCF),
      bubbleOutEnd: const Color(0xFFD2F5B8),
      accent: const Color(0xFF2AABEE),
      divider: const Color(0xFFE0E5E0),
      bubbleOutText: const Color(0xFF1D2B1E),
      bubbleOutTime: const Color(0xFF5D9257),
    ),
  ),
  TelegramThemePreset(
    id: 'amoled',
    name: '极夜纯黑',
    defaultWallpaperId: 'midnight',
    preferDark: true,
    dark: _tintedDark(
      bgApp: const Color(0xFF000000),
      bgChat: const Color(0xFF000000),
      bgHeader: const Color(0xFF121316),
      bgGlass: const Color(0xFF14161A),
      bubbleIn: const Color(0xFF1A1C21),
      bubbleOut: const Color(0xFF2B7BF0),
      bubbleOutEnd: const Color(0xFF1A57C4),
      accent: const Color(0xFF3FA0FF),
      divider: const Color(0xFF24272D),
      textSecondary: const Color(0xFF8C929C),
    ),
    light: _tintedLight(
      bgApp: const Color(0xFFFAFAFC),
      bgChat: const Color(0xFFF0F1F5),
      bgHeader: const Color(0xFFFFFFFF),
      bubbleIn: const Color(0xFFFFFFFF),
      bubbleOut: const Color(0xFF262A33),
      bubbleOutEnd: const Color(0xFF3B414F),
      accent: const Color(0xFF2C313C),
      divider: const Color(0xFFE2E4EA),
    ),
  ),
  TelegramThemePreset(
    id: 'tinted_purple',
    name: '星云紫韵',
    defaultWallpaperId: 'dusk',
    dark: _tintedDark(
      bgApp: const Color(0xFF1B1726),
      bgChat: const Color(0xFF13101C),
      bgHeader: const Color(0xFF251F35),
      bgGlass: const Color(0xFF221C32),
      bubbleIn: const Color(0xFF28223A),
      bubbleOut: const Color(0xFF7D5CF0),
      bubbleOutEnd: const Color(0xFF5C43C4),
      accent: const Color(0xFF9C84F5),
      divider: const Color(0xFF352D4A),
      textSecondary: const Color(0xFF9B93B2),
    ),
    light: _tintedLight(
      bgApp: const Color(0xFFFAF8FE),
      bgChat: const Color(0xFFF1ECFA),
      bgHeader: const Color(0xFFFFFFFF),
      bubbleIn: const Color(0xFFFFFFFF),
      bubbleOut: const Color(0xFF7E61EA),
      bubbleOutEnd: const Color(0xFF9A6BF2),
      accent: const Color(0xFF7B5CE6),
      divider: const Color(0xFFE5DFF0),
    ),
  ),
  TelegramThemePreset(
    id: 'emerald',
    name: '森语翠林',
    defaultWallpaperId: 'mint',
    dark: _tintedDark(
      bgApp: const Color(0xFF14201C),
      bgChat: const Color(0xFF0E1714),
      bgHeader: const Color(0xFF1C2C26),
      bgGlass: const Color(0xFF192823),
      bubbleIn: const Color(0xFF1F312B),
      bubbleOut: const Color(0xFF2A9D6F),
      bubbleOutEnd: const Color(0xFF1D7A5E),
      accent: const Color(0xFF3CC28A),
      divider: const Color(0xFF293F37),
      textSecondary: const Color(0xFF8AA399),
    ),
    light: _tintedLight(
      bgApp: const Color(0xFFF6FBF8),
      bgChat: const Color(0xFFEAF4EE),
      bgHeader: const Color(0xFFFFFFFF),
      bubbleIn: const Color(0xFFFFFFFF),
      bubbleOut: const Color(0xFF2AA16F),
      bubbleOutEnd: const Color(0xFF1E8465),
      accent: const Color(0xFF249767),
      divider: const Color(0xFFDCE9E2),
    ),
  ),
  TelegramThemePreset(
    id: 'sunset',
    name: '晚霞琥珀',
    defaultWallpaperId: 'sunset',
    dark: _tintedDark(
      bgApp: const Color(0xFF221A1B),
      bgChat: const Color(0xFF181213),
      bgHeader: const Color(0xFF2E2324),
      bgGlass: const Color(0xFF2A2022),
      bubbleIn: const Color(0xFF342729),
      bubbleOut: const Color(0xFFE66D45),
      bubbleOutEnd: const Color(0xFFC94F38),
      accent: const Color(0xFFF28B50),
      divider: const Color(0xFF423234),
      textSecondary: const Color(0xFFA89295),
    ),
    light: _tintedLight(
      bgApp: const Color(0xFFFFFBF7),
      bgChat: const Color(0xFFFBF0E6),
      bgHeader: const Color(0xFFFFFFFF),
      bubbleIn: const Color(0xFFFFFFFF),
      bubbleOut: const Color(0xFFEC7444),
      bubbleOutEnd: const Color(0xFFF29A4B),
      accent: const Color(0xFFE46D3A),
      divider: const Color(0xFFEEE2D7),
    ),
  ),
  TelegramThemePreset(
    id: 'rose',
    name: '樱花绯红',
    defaultWallpaperId: 'blossom',
    dark: _tintedDark(
      bgApp: const Color(0xFF21171F),
      bgChat: const Color(0xFF171016),
      bgHeader: const Color(0xFF2D202A),
      bgGlass: const Color(0xFF291D26),
      bubbleIn: const Color(0xFF332430),
      bubbleOut: const Color(0xFFDF4F88),
      bubbleOutEnd: const Color(0xFFB83E7D),
      accent: const Color(0xFFF06B9E),
      divider: const Color(0xFF422F3E),
      textSecondary: const Color(0xFFA890A2),
    ),
    light: _tintedLight(
      bgApp: const Color(0xFFFFF8FB),
      bgChat: const Color(0xFFFBEBF2),
      bgHeader: const Color(0xFFFFFFFF),
      bubbleIn: const Color(0xFFFFFFFF),
      bubbleOut: const Color(0xFFE6538A),
      bubbleOutEnd: const Color(0xFFC6469A),
      accent: const Color(0xFFDD4880),
      divider: const Color(0xFFF0DFE7),
    ),
  ),
  TelegramThemePreset(
    id: 'arctic',
    name: '极光冰蓝',
    defaultWallpaperId: 'ocean',
    dark: _tintedDark(
      bgApp: const Color(0xFF13202A),
      bgChat: const Color(0xFF0D171F),
      bgHeader: const Color(0xFF1B2C38),
      bgGlass: const Color(0xFF172733),
      bubbleIn: const Color(0xFF1E3240),
      bubbleOut: const Color(0xFF169EC9),
      bubbleOutEnd: const Color(0xFF226EC7),
      accent: const Color(0xFF32B8E6),
      divider: const Color(0xFF273D4D),
      textSecondary: const Color(0xFF839CAB),
    ),
    light: _tintedLight(
      bgApp: const Color(0xFFF6FBFE),
      bgChat: const Color(0xFFE8F4FA),
      bgHeader: const Color(0xFFFFFFFF),
      bubbleIn: const Color(0xFFFFFFFF),
      bubbleOut: const Color(0xFF189BC7),
      bubbleOutEnd: const Color(0xFF2B79D9),
      accent: const Color(0xFF1494C2),
      divider: const Color(0xFFDCE8F0),
    ),
  ),
];

TelegramThemePreset themePresetOf(String id) =>
    telegramThemePresets.firstWhere(
      (t) => t.id == id,
      orElse: () => telegramThemePresets.first,
    );

TelegramPalette paletteWithAccent({
  required bool dark,
  required Color accent,
  Color? accentEnd,
  TelegramPalette? baseOverride,
}) {
  final TelegramPalette base =
      baseOverride ?? (dark ? TelegramPalette.dark : TelegramPalette.light);
  final Color hover = Color.lerp(accent, Colors.white, 0.22)!;
  final Color end = accentEnd ?? Color.lerp(accent, Colors.black, 0.16)!;
  final Color selected = Color.alphaBlend(
    accent.withValues(alpha: dark ? 0.26 : 0.13),
    base.bgApp,
  );
  return base.copyWith(
    accent: accent,
    accentHover: hover,
    bgSelected: selected,
    badge: accent,
    bubbleOut: accent,
    bubbleOutEnd: end,
    bubbleOutText: Colors.white,
    bubbleOutTime: Colors.white.withValues(alpha: 0.74),
    glassTabSelected: accent,
    glassTabSelectedText:
        dark ? Color.lerp(accent, Colors.white, 0.35) : accent,
  );
}

TelegramPalette resolveThemePalette({
  required String themeId,
  required bool dark,
  Color? accentOverride,
  Color? accentEndOverride,
}) {
  final base = themePresetOf(themeId).paletteFor(isDark: dark);
  if (accentOverride == null) return base;
  return paletteWithAccent(
    dark: dark,
    accent: accentOverride,
    accentEnd: accentEndOverride,
    baseOverride: base,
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
  static Color get bubbleOutEnd => _p.bubbleOutEnd;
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
    dividerTheme: DividerThemeData(
      color: palette.divider,
      thickness: 1,
      space: 1,
    ),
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
      outlineVariant: palette.divider,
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
