/// L4 界面偏好持久化（主题预设、暗/亮模式、强调色、气泡渐变、壁纸/暗纹/本地图、字号与圆角）。
library;

import 'dart:convert';
import 'dart:io';

import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../theme/telegram_theme.dart';
import '../theme/theme_accent.dart';

class UiPrefs {
  const UiPrefs({
    this.themeId = 'day_night',
    this.dark = true,
    this.accentId = 'default',
    this.bubbleGradient = true,
    this.wallpaperId = 'plain',
    this.wallpaperPattern = 'doodle',
    this.wallpaperPatternOpacity = 0.45,
    this.customWallpaperPath = '',
    this.wallpaperBlur = 0.0,
    this.fontScale = 1.0,
    this.bubbleRadius = 16.0,
    this.avatarCorners = 30.0,
    this.disableDividers = true,
    this.timeWithSeconds = false,
    this.ctrlEnterToSend = false,
    this.inAppNotifications = true,
    this.systemNotifications = true,
    this.voiceQualityProfile = 'gaming',
  });

  final String themeId;
  final bool dark;
  final String accentId;
  final bool bubbleGradient;
  final String wallpaperId;
  final String wallpaperPattern;
  final double wallpaperPatternOpacity;
  final String customWallpaperPath;
  final double wallpaperBlur;
  final double fontScale;
  final double bubbleRadius;
  final double avatarCorners;
  final bool disableDividers;
  final bool timeWithSeconds;
  final bool ctrlEnterToSend;
  final bool inAppNotifications;
  final bool systemNotifications;
  final String voiceQualityProfile;

  static const double bubbleRadiusMin = 0;
  static const double bubbleRadiusMax = 20;
  static const double avatarCornersMin = 0;
  static const double avatarCornersMax = 30;
  static const double wallpaperBlurMax = 16.0;

  bool get hasCustomWallpaper => customWallpaperPath.trim().isNotEmpty;

  static String themeLabel(String id) => themePresetOf(id).name;

  static String accentLabel(String id) => switch (id) {
    'default' => '跟随主题',
    'blue' => '电报蓝',
    'indigo' => '深靛蓝',
    'violet' => '星云紫',
    'orchid' => '兰花紫',
    'pink' => '樱花粉',
    'red' => '绯红',
    'orange' => '晚霞橙',
    'amber' => '琥珀金',
    'green' => '翠玉绿',
    'cyan' => '极光青',
    'gray' => '石墨灰',
    _ => '跟随主题',
  };

  static String wallpaperLabel(String id) => switch (id) {
    'plain' => '蔚蓝星河',
    'forest' => '经典翠林',
    'dusk' => '暮色星云',
    'ocean' => '极光深海',
    'sunset' => '落日余晖',
    'blossom' => '樱花微醺',
    'midnight' => '极夜黑曜',
    'mint' => '莫兰迪绿',
    'sand' => '暖沙米白',
    _ => '蔚蓝星河',
  };

  static String patternLabel(String id) => switch (id) {
    'doodle' => '电报涂鸦',
    'space' || 'stars' => '星际漫游',
    'botanical' => '森系自然',
    'geometry' => '极简几何',
    'none' => '纯净无纹',
    _ => '电报涂鸦',
  };

  UiPrefs copyWith({
    String? themeId,
    bool? dark,
    String? accentId,
    bool? bubbleGradient,
    String? wallpaperId,
    String? wallpaperPattern,
    double? wallpaperPatternOpacity,
    String? customWallpaperPath,
    double? wallpaperBlur,
    double? fontScale,
    double? bubbleRadius,
    double? avatarCorners,
    bool? disableDividers,
    bool? timeWithSeconds,
    bool? ctrlEnterToSend,
    bool? inAppNotifications,
    bool? systemNotifications,
    String? voiceQualityProfile,
  }) => UiPrefs(
    themeId: themeId ?? this.themeId,
    dark: dark ?? this.dark,
    accentId: accentId ?? this.accentId,
    bubbleGradient: bubbleGradient ?? this.bubbleGradient,
    wallpaperId: wallpaperId ?? this.wallpaperId,
    wallpaperPattern: wallpaperPattern ?? this.wallpaperPattern,
    wallpaperPatternOpacity:
        wallpaperPatternOpacity ?? this.wallpaperPatternOpacity,
    customWallpaperPath: customWallpaperPath ?? this.customWallpaperPath,
    wallpaperBlur: wallpaperBlur ?? this.wallpaperBlur,
    fontScale: fontScale ?? this.fontScale,
    bubbleRadius: bubbleRadius ?? this.bubbleRadius,
    avatarCorners: avatarCorners ?? this.avatarCorners,
    disableDividers: disableDividers ?? this.disableDividers,
    timeWithSeconds: timeWithSeconds ?? this.timeWithSeconds,
    ctrlEnterToSend: ctrlEnterToSend ?? this.ctrlEnterToSend,
    inAppNotifications: inAppNotifications ?? this.inAppNotifications,
    systemNotifications: systemNotifications ?? this.systemNotifications,
    voiceQualityProfile: voiceQualityProfile ?? this.voiceQualityProfile,
  );

  Map<String, dynamic> toJson() => <String, dynamic>{
    'themeId': themeId,
    'dark': dark,
    'accentId': accentId,
    'bubbleGradient': bubbleGradient,
    'wallpaperId': wallpaperId,
    'wallpaperPattern': wallpaperPattern,
    'wallpaperPatternOpacity': wallpaperPatternOpacity,
    'customWallpaperPath': customWallpaperPath,
    'wallpaperBlur': wallpaperBlur,
    'fontScale': fontScale,
    'bubbleRadius': bubbleRadius,
    'avatarCorners': avatarCorners,
    'disableDividers': disableDividers,
    'timeWithSeconds': timeWithSeconds,
    'ctrlEnterToSend': ctrlEnterToSend,
    'inAppNotifications': inAppNotifications,
    'systemNotifications': systemNotifications,
    'voiceQualityProfile': voiceQualityProfile,
  };

  factory UiPrefs.fromJson(Map<String, dynamic> j) => UiPrefs(
    themeId: j['themeId'] is String ? j['themeId'] as String : 'day_night',
    dark: j['dark'] is bool ? j['dark'] as bool : true,
    accentId: j['accentId'] is String ? j['accentId'] as String : 'default',
    bubbleGradient:
        j['bubbleGradient'] is bool ? j['bubbleGradient'] as bool : true,
    wallpaperId:
        j['wallpaperId'] is String ? j['wallpaperId'] as String : 'plain',
    wallpaperPattern:
        j['wallpaperPattern'] is String ? j['wallpaperPattern'] as String : 'doodle',
    wallpaperPatternOpacity: (j['wallpaperPatternOpacity'] is num)
        ? (j['wallpaperPatternOpacity'] as num).toDouble().clamp(0.0, 1.0)
        : 0.45,
    customWallpaperPath: j['customWallpaperPath'] is String
        ? j['customWallpaperPath'] as String
        : '',
    wallpaperBlur: (j['wallpaperBlur'] is num)
        ? (j['wallpaperBlur'] as num).toDouble().clamp(0.0, wallpaperBlurMax)
        : 0.0,
    fontScale: (j['fontScale'] is num)
        ? (j['fontScale'] as num).toDouble().clamp(0.85, 1.35)
        : 1.0,
    bubbleRadius: (j['bubbleRadius'] is num)
        ? (j['bubbleRadius'] as num)
            .toDouble()
            .clamp(bubbleRadiusMin, bubbleRadiusMax)
        : 16.0,
    avatarCorners: (j['avatarCorners'] is num)
        ? (j['avatarCorners'] as num)
            .toDouble()
            .clamp(avatarCornersMin, avatarCornersMax)
        : 30.0,
    disableDividers:
        j['disableDividers'] is bool ? j['disableDividers'] as bool : true,
    timeWithSeconds:
        j['timeWithSeconds'] is bool ? j['timeWithSeconds'] as bool : false,
    ctrlEnterToSend:
        j['ctrlEnterToSend'] is bool ? j['ctrlEnterToSend'] as bool : false,
    inAppNotifications: j['inAppNotifications'] is bool
        ? j['inAppNotifications'] as bool
        : true,
    systemNotifications: j['systemNotifications'] is bool
        ? j['systemNotifications'] as bool
        : true,
    voiceQualityProfile: j['voiceQualityProfile'] is String
        ? j['voiceQualityProfile'] as String
        : 'gaming',
  );
}

class UiPrefsNotifier extends Notifier<UiPrefs> {
  File? _file;

  @override
  UiPrefs build() => const UiPrefs();

  Future<void> bindDirectory(String dirPath) async {
    _file = File('$dirPath${Platform.pathSeparator}ui_prefs.json');
    try {
      if (_file!.existsSync()) {
        final raw = jsonDecode(_file!.readAsStringSync());
        if (raw is Map<String, dynamic>) {
          state = UiPrefs.fromJson(raw);
          return;
        }
      }
      state = const UiPrefs();
    } catch (_) {
      state = const UiPrefs();
    }
  }

  void _persist() {
    final f = _file;
    if (f == null) return;
    try {
      f.parent.createSync(recursive: true);
      f.writeAsStringSync(jsonEncode(state.toJson()));
    } catch (_) {}
  }

  /// 一键套用整套 Telegram 主题预设（同步强调色、推荐壁纸，极夜纯黑自动切入暗色）。
  void applyThemePreset(String themeId) {
    final preset = themePresetOf(themeId);
    state = state.copyWith(
      themeId: preset.id,
      accentId: 'default',
      wallpaperId: preset.defaultWallpaperId,
      customWallpaperPath: '',
      dark: preset.preferDark ? true : state.dark,
    );
    _persist();
  }

  void setDark(bool v) {
    state = state.copyWith(dark: v);
    _persist();
  }

  void toggleDark() => setDark(!state.dark);

  void setAccent(String id) {
    state = state.copyWith(accentId: id);
    _persist();
  }

  void setBubbleGradient(bool v) {
    state = state.copyWith(bubbleGradient: v);
    _persist();
  }

  void setWallpaper(String id) {
    state = state.copyWith(wallpaperId: id, customWallpaperPath: '');
    _persist();
  }

  void setWallpaperPattern(String pattern) {
    state = state.copyWith(wallpaperPattern: pattern);
    _persist();
  }

  void setWallpaperPatternOpacity(double v) {
    state = state.copyWith(wallpaperPatternOpacity: v.clamp(0.0, 1.0));
    _persist();
  }

  void setCustomWallpaperPath(String path) {
    state = state.copyWith(customWallpaperPath: path.trim());
    _persist();
  }

  void setWallpaperBlur(double v) {
    state = state.copyWith(
      wallpaperBlur: v.clamp(0.0, UiPrefs.wallpaperBlurMax),
    );
    _persist();
  }

  void setFontScale(double v) {
    state = state.copyWith(fontScale: v.clamp(0.85, 1.35));
    _persist();
  }

  void setBubbleRadius(double v) {
    state = state.copyWith(
      bubbleRadius: v.clamp(UiPrefs.bubbleRadiusMin, UiPrefs.bubbleRadiusMax),
    );
    _persist();
  }

  void setAvatarCorners(double v) {
    state = state.copyWith(
      avatarCorners: v.clamp(
        UiPrefs.avatarCornersMin,
        UiPrefs.avatarCornersMax,
      ),
    );
    _persist();
  }

  void setDisableDividers(bool v) {
    state = state.copyWith(disableDividers: v);
    _persist();
  }

  void setTimeWithSeconds(bool v) {
    state = state.copyWith(timeWithSeconds: v);
    _persist();
  }

  void setCtrlEnterToSend(bool v) {
    state = state.copyWith(ctrlEnterToSend: v);
    _persist();
  }

  void setInAppNotifications(bool v) {
    state = state.copyWith(inAppNotifications: v);
    _persist();
  }

  void setSystemNotifications(bool v) {
    state = state.copyWith(systemNotifications: v);
    _persist();
  }

  void setVoiceQualityProfile(String profileId) {
    state = state.copyWith(voiceQualityProfile: profileId);
    _persist();
  }

  void resetDefaults() {
    state = const UiPrefs();
    _persist();
  }
}

final uiPrefsProvider = NotifierProvider<UiPrefsNotifier, UiPrefs>(
  UiPrefsNotifier.new,
);

/// 根据当前 [UiPrefs] 刷新全局 [TelegramColors] 调色板并返回。
TelegramPalette applyThemePalette(WidgetRef ref) {
  final prefs = ref.watch(uiPrefsProvider);
  final palette = resolveThemePalette(
    themeId: prefs.themeId,
    dark: prefs.dark,
    accentOverride: accentColorOrNull(prefs.accentId),
    accentEndOverride: accentSecondaryOrNull(prefs.accentId),
  );
  TelegramColors.use(palette);
  return palette;
}
