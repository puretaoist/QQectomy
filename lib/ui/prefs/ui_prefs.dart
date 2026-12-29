/// L4 界面偏好持久化（暗/亮模式、强调色、聊天壁纸、字号倍率、气泡圆角、头像圆角）。
library;

import 'dart:convert';
import 'dart:io';

import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../theme/telegram_theme.dart';
import '../theme/theme_accent.dart';

class UiPrefs {
  const UiPrefs({
    this.dark = true,
    this.accentId = 'default',
    this.wallpaperId = 'plain',
    this.fontScale = 1.0,
    this.bubbleRadius = 16.0,
    this.avatarCorners = 30.0,
    this.disableDividers = true,
    this.timeWithSeconds = false,
  });

  final bool dark;
  final String accentId;
  final String wallpaperId;
  final double fontScale;
  final double bubbleRadius;
  final double avatarCorners;
  final bool disableDividers;
  final bool timeWithSeconds;

  static const double bubbleRadiusMin = 0;
  static const double bubbleRadiusMax = 20;
  static const double avatarCornersMin = 0;
  static const double avatarCornersMax = 30;

  static String accentLabel(String id) => switch (id) {
    'default' => '跟随主题',
    'violet' => '星云紫',
    'blue' => '电报蓝',
    'cyan' => '青碧',
    'green' => '翠绿',
    'orange' => '暖橙',
    'pink' => '樱粉',
    'red' => '绯红',
    'gray' => '石墨灰',
    _ => '跟随主题',
  };

  static String wallpaperLabel(String id) => switch (id) {
    'plain' => '默认渐变',
    'dusk' => '暮色紫',
    'forest' => '深林绿',
    'ocean' => '深海蓝',
    'sunset' => '晚霞暖',
    _ => '默认渐变',
  };

  UiPrefs copyWith({
    bool? dark,
    String? accentId,
    String? wallpaperId,
    double? fontScale,
    double? bubbleRadius,
    double? avatarCorners,
    bool? disableDividers,
    bool? timeWithSeconds,
  }) => UiPrefs(
    dark: dark ?? this.dark,
    accentId: accentId ?? this.accentId,
    wallpaperId: wallpaperId ?? this.wallpaperId,
    fontScale: fontScale ?? this.fontScale,
    bubbleRadius: bubbleRadius ?? this.bubbleRadius,
    avatarCorners: avatarCorners ?? this.avatarCorners,
    disableDividers: disableDividers ?? this.disableDividers,
    timeWithSeconds: timeWithSeconds ?? this.timeWithSeconds,
  );

  Map<String, dynamic> toJson() => <String, dynamic>{
    'dark': dark,
    'accentId': accentId,
    'wallpaperId': wallpaperId,
    'fontScale': fontScale,
    'bubbleRadius': bubbleRadius,
    'avatarCorners': avatarCorners,
    'disableDividers': disableDividers,
    'timeWithSeconds': timeWithSeconds,
  };

  factory UiPrefs.fromJson(Map<String, dynamic> j) => UiPrefs(
    dark: j['dark'] is bool ? j['dark'] as bool : true,
    accentId: j['accentId'] is String ? j['accentId'] as String : 'default',
    wallpaperId:
        j['wallpaperId'] is String ? j['wallpaperId'] as String : 'plain',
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
  );
}

class UiPrefsNotifier extends StateNotifier<UiPrefs> {
  UiPrefsNotifier() : super(const UiPrefs());

  File? _file;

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
      // 文件损坏回退默认，不阻断启动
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

  void setDark(bool v) {
    state = state.copyWith(dark: v);
    _persist();
  }

  void toggleDark() => setDark(!state.dark);

  void setAccent(String id) {
    state = state.copyWith(accentId: id);
    _persist();
  }

  void setWallpaper(String id) {
    state = state.copyWith(wallpaperId: id);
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
}

final uiPrefsProvider = StateNotifierProvider<UiPrefsNotifier, UiPrefs>(
  (_) => UiPrefsNotifier(),
);

/// 根据当前 [UiPrefs] 刷新全局 [TelegramColors] 调色板并返回。
TelegramPalette applyThemePalette(WidgetRef ref) {
  final prefs = ref.watch(uiPrefsProvider);
  final accent = accentColorOrNull(prefs.accentId);
  final palette = accent == null
      ? (prefs.dark ? TelegramPalette.dark : TelegramPalette.light)
      : paletteWithAccent(dark: prefs.dark, accent: accent);
  TelegramColors.use(palette);
  return palette;
}
