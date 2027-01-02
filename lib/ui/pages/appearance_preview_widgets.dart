part of 'appearance_settings_page.dart';

/// 顶部实时预览：复刻 Telegram 外观页（含悬浮玻璃胶囊顶栏 + 日期胶囊 + 真实双气泡）。
class _LiveThemePreview extends StatelessWidget {
  const _LiveThemePreview({
    required this.prefs,
    required this.sampleIn,
    required this.sampleOut,
  });

  final UiPrefs prefs;
  final EchoMessage sampleIn;
  final EchoMessage sampleOut;

  @override
  Widget build(BuildContext context) => Padding(
        padding: const EdgeInsets.fromLTRB(12, 12, 12, 4),
        child: ClipRRect(
          borderRadius: BorderRadius.circular(18),
          child: DecoratedBox(
            decoration: BoxDecoration(
              border: Border.all(
                color: TelegramColors.divider,
                width: 0.8,
              ),
              borderRadius: BorderRadius.circular(18),
            ),
            child: ChatWallpaperBackground(
              wallpaperId: prefs.wallpaperId,
              pattern: prefs.wallpaperPattern,
              patternOpacity: prefs.wallpaperPatternOpacity,
              customImagePath: prefs.customWallpaperPath,
              blur: prefs.wallpaperBlur,
              child: Padding(
                padding: const EdgeInsets.fromLTRB(8, 10, 8, 12),
                child: Column(
                  children: <Widget>[
                    // 迷你毛玻璃标题胶囊预览
                    Center(
                      child: GlassSurface.chatTop(
                        radius: 20,
                        padding: const EdgeInsets.fromLTRB(5, 4, 12, 4),
                        child: Row(
                          mainAxisSize: MainAxisSize.min,
                          children: <Widget>[
                            TelegramAvatar(
                              name: 'Alice',
                              size: 28,
                              corners: prefs.avatarCorners,
                            ),
                            const SizedBox(width: 8),
                            Column(
                              crossAxisAlignment: CrossAxisAlignment.start,
                              mainAxisSize: MainAxisSize.min,
                              children: <Widget>[
                                Text(
                                  'Alice',
                                  style: TextStyle(
                                    fontSize: 13.5,
                                    fontWeight: FontWeight.w600,
                                    color: TelegramColors.textPrimary,
                                    height: 1.15,
                                  ),
                                ),
                                Text(
                                  'P2P 直连 · 18ms',
                                  style: TextStyle(
                                    fontSize: 10.5,
                                    color: TelegramColors.online,
                                    height: 1.15,
                                  ),
                                ),
                              ],
                            ),
                          ],
                        ),
                      ),
                    ),
                    const SizedBox(height: 8),
                    // 日期胶囊
                    Container(
                      padding: const EdgeInsets.symmetric(
                        horizontal: 10,
                        vertical: 2.5,
                      ),
                      decoration: BoxDecoration(
                        color: TelegramColors.isDark
                            ? Colors.black.withValues(alpha: 0.36)
                            : Colors.black.withValues(alpha: 0.22),
                        borderRadius: BorderRadius.circular(11),
                      ),
                      child: const Text(
                        '今天',
                        style: TextStyle(
                          color: Colors.white,
                          fontSize: 11.5,
                          fontWeight: FontWeight.w500,
                        ),
                      ),
                    ),
                    const SizedBox(height: 6),
                    MessageBubble(
                      message: sampleIn,
                      bubbleRadius: prefs.bubbleRadius,
                      avatarCorners: prefs.avatarCorners,
                      timeWithSeconds: prefs.timeWithSeconds,
                      useGradient: prefs.bubbleGradient,
                    ),
                    MessageBubble(
                      message: sampleOut,
                      bubbleRadius: prefs.bubbleRadius,
                      avatarCorners: prefs.avatarCorners,
                      timeWithSeconds: prefs.timeWithSeconds,
                      useGradient: prefs.bubbleGradient,
                    ),
                  ],
                ),
              ),
            ),
          ),
        ),
      );
}

/// Telegram 风格迷你主题卡片（渲染该主题的真实壁纸 + 双气泡胶囊 + 选中态描边）。
class _ThemePresetCard extends StatelessWidget {
  const _ThemePresetCard({
    required this.preset,
    required this.isDark,
    required this.useGradient,
    required this.selected,
    required this.onTap,
  });

  final TelegramThemePreset preset;
  final bool isDark;
  final bool useGradient;
  final bool selected;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final effectiveDark = preset.preferDark ? true : isDark;
    final p = preset.paletteFor(isDark: effectiveDark);
    final radius = BorderRadius.circular(16);

    return Semantics(
      button: true,
      selected: selected,
      label: '主题：${preset.name}',
      child: InkWell(
        onTap: onTap,
        borderRadius: radius,
        child: SizedBox(
          width: 92,
          child: Column(
            children: <Widget>[
              AnimatedContainer(
                duration: const Duration(milliseconds: 180),
                curve: Curves.easeOutCubic,
                width: 92,
                height: 104,
                padding: const EdgeInsets.all(2.5),
                decoration: BoxDecoration(
                  borderRadius: radius,
                  border: Border.all(
                    color: selected ? p.accent : TelegramColors.divider,
                    width: selected ? 2.2 : 0.9,
                  ),
                ),
                child: ClipRRect(
                  borderRadius: BorderRadius.circular(12.5),
                  child: Stack(
                    children: <Widget>[
                      Positioned.fill(
                        child: ChatWallpaperBackground(
                          wallpaperId: preset.defaultWallpaperId,
                          pattern: 'none',
                          darkOverride: effectiveDark,
                          child: Padding(
                            padding: const EdgeInsets.symmetric(
                              horizontal: 8,
                              vertical: 12,
                            ),
                            child: Column(
                              mainAxisAlignment: MainAxisAlignment.center,
                              children: <Widget>[
                                // 收件迷你气泡
                                Align(
                                  alignment: Alignment.centerLeft,
                                  child: Container(
                                    width: 48,
                                    height: 18,
                                    decoration: BoxDecoration(
                                      color: p.bubbleIn,
                                      borderRadius: const BorderRadius.only(
                                        topLeft: Radius.circular(8),
                                        topRight: Radius.circular(8),
                                        bottomRight: Radius.circular(8),
                                        bottomLeft: Radius.circular(3),
                                      ),
                                    ),
                                  ),
                                ),
                                const SizedBox(height: 8),
                                // 发件迷你渐变气泡
                                Align(
                                  alignment: Alignment.centerRight,
                                  child: Container(
                                    width: 52,
                                    height: 20,
                                    decoration: BoxDecoration(
                                      color: useGradient ? null : p.bubbleOut,
                                      gradient: useGradient
                                          ? LinearGradient(
                                              begin: Alignment.topLeft,
                                              end: Alignment.bottomRight,
                                              colors: <Color>[
                                                p.bubbleOut,
                                                p.bubbleOutEnd,
                                              ],
                                            )
                                          : null,
                                      borderRadius: const BorderRadius.only(
                                        topLeft: Radius.circular(8),
                                        topRight: Radius.circular(8),
                                        bottomLeft: Radius.circular(8),
                                        bottomRight: Radius.circular(3),
                                      ),
                                    ),
                                  ),
                                ),
                              ],
                            ),
                          ),
                        ),
                      ),
                      if (selected)
                        Positioned(
                          right: 5,
                          top: 5,
                          child: Container(
                            width: 19,
                            height: 19,
                            decoration: BoxDecoration(
                              color: p.accent,
                              shape: BoxShape.circle,
                            ),
                            child: const Icon(
                              Icons.check_rounded,
                              size: 13,
                              color: Colors.white,
                            ),
                          ),
                        ),
                    ],
                  ),
                ),
              ),
              const SizedBox(height: 5),
              Text(
                preset.name,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(
                  fontSize: 12,
                  fontWeight: selected ? FontWeight.w600 : FontWeight.w400,
                  color: selected
                      ? TelegramColors.accent
                      : TelegramColors.textSecondary,
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// Telegram 风格双色渐变强调色圆点。
class _AccentSwatch extends StatelessWidget {
  const _AccentSwatch({
    required this.choice,
    required this.useGradient,
    required this.selected,
    required this.onTap,
  });

  final AccentChoice choice;
  final bool useGradient;
  final bool selected;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) => Tooltip(
        message: choice.name,
        child: Semantics(
          button: true,
          selected: selected,
          label: '强调色：${choice.name}',
          child: InkResponse(
            onTap: onTap,
            radius: 24,
            child: SizedBox(
              width: 44,
              height: 44,
              child: Center(
                child: AnimatedContainer(
                  duration: const Duration(milliseconds: 180),
                  curve: Curves.easeOutCubic,
                  width: 42,
                  height: 42,
                  padding: const EdgeInsets.all(3.5),
                  decoration: BoxDecoration(
                    shape: BoxShape.circle,
                    border: Border.all(
                      color: selected ? choice.color : Colors.transparent,
                      width: 2,
                    ),
                  ),
                  child: DecoratedBox(
                    decoration: BoxDecoration(
                      color: useGradient ? null : choice.color,
                      gradient: useGradient
                          ? LinearGradient(
                              begin: Alignment.topLeft,
                              end: Alignment.bottomRight,
                              colors: <Color>[choice.color, choice.secondary],
                            )
                          : null,
                      shape: BoxShape.circle,
                    ),
                    child: selected
                        ? const Icon(
                            Icons.check_rounded,
                            size: 19,
                            color: Colors.white,
                          )
                        : (choice.isDefault
                            ? Icon(
                                Icons.auto_awesome_rounded,
                                size: 15,
                                color: Colors.white.withValues(alpha: 0.9),
                              )
                            : null),
                  ),
                ),
              ),
            ),
          ),
        ),
      );
}

class _CustomPhotoWallpaperTile extends StatelessWidget {
  const _CustomPhotoWallpaperTile({
    required this.selected,
    required this.imagePath,
    required this.onTap,
  });

  final bool selected;
  final String imagePath;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final radius = BorderRadius.circular(14);
    final file = imagePath.isNotEmpty ? File(imagePath) : null;
    final hasFile = file != null && file.existsSync();
    return InkWell(
      onTap: onTap,
      borderRadius: radius,
      child: SizedBox(
        width: 82,
        child: Column(
          children: <Widget>[
            AnimatedContainer(
              duration: const Duration(milliseconds: 180),
              width: 82,
              height: 84,
              padding: const EdgeInsets.all(2),
              decoration: BoxDecoration(
                borderRadius: radius,
                border: Border.all(
                  color: selected
                      ? TelegramColors.accent
                      : TelegramColors.divider,
                  width: selected ? 2 : 0.9,
                ),
              ),
              child: ClipRRect(
                borderRadius: BorderRadius.circular(11),
                child: hasFile
                    ? Stack(
                        fit: StackFit.expand,
                        children: <Widget>[
                          Image.file(file, fit: BoxFit.cover),
                          if (selected) const Center(child: _SelectedBadge()),
                        ],
                      )
                    : ColoredBox(
                        color: TelegramColors.isDark
                            ? TelegramColors.bgHeader
                            : TelegramColors.bgHover,
                        child: Column(
                          mainAxisAlignment: MainAxisAlignment.center,
                          children: <Widget>[
                            Icon(
                              Icons.add_photo_alternate_outlined,
                              size: 24,
                              color: TelegramColors.accent,
                            ),
                            const SizedBox(height: 3),
                            Text(
                              '相册',
                              style: TextStyle(
                                fontSize: 11,
                                color: TelegramColors.textSecondary,
                              ),
                            ),
                          ],
                        ),
                      ),
              ),
            ),
            const SizedBox(height: 5),
            Text(
              '本地图片',
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(
                fontSize: 12,
                color: selected
                    ? TelegramColors.accent
                    : TelegramColors.textSecondary,
                fontWeight: selected ? FontWeight.w600 : FontWeight.w400,
              ),
            ),
          ],
        ),
      ),
    );
  }
}

/// Telegram 风格渐变壁纸竖卡缩略图。
class _WallpaperSwatch extends StatelessWidget {
  const _WallpaperSwatch({
    required this.wallpaper,
    required this.pattern,
    required this.patternOpacity,
    required this.selected,
    required this.onTap,
  });

  final ChatWallpaper wallpaper;
  final String pattern;
  final double patternOpacity;
  final bool selected;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final radius = BorderRadius.circular(14);
    return Semantics(
      button: true,
      selected: selected,
      label: '聊天背景：${wallpaper.name}',
      child: InkWell(
        onTap: onTap,
        borderRadius: radius,
        child: SizedBox(
          width: 82,
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: <Widget>[
              AnimatedContainer(
                duration: const Duration(milliseconds: 180),
                curve: Curves.easeOutCubic,
                width: 82,
                height: 84,
                padding: const EdgeInsets.all(2),
                decoration: BoxDecoration(
                  borderRadius: radius,
                  border: Border.all(
                    color: selected
                        ? TelegramColors.accent
                        : Colors.transparent,
                    width: 2,
                  ),
                ),
                child: ClipRRect(
                  borderRadius: BorderRadius.circular(11),
                  child: ChatWallpaperBackground(
                    wallpaperId: wallpaper.id,
                    pattern: pattern,
                    patternOpacity: patternOpacity,
                    child: selected
                        ? const Center(child: _SelectedBadge())
                        : const SizedBox.expand(),
                  ),
                ),
              ),
              const SizedBox(height: 5),
              Text(
                wallpaper.name,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(
                  fontSize: 12,
                  color: selected
                      ? TelegramColors.accent
                      : TelegramColors.textSecondary,
                  fontWeight: selected ? FontWeight.w600 : FontWeight.w400,
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

class _SelectedBadge extends StatelessWidget {
  const _SelectedBadge();

  @override
  Widget build(BuildContext context) => Container(
        width: 22,
        height: 22,
        decoration: const BoxDecoration(
          color: Color(0x77000000),
          shape: BoxShape.circle,
        ),
        child: const Icon(Icons.check_rounded, size: 15, color: Colors.white),
      );
}

class _SliderTile extends StatelessWidget {
  const _SliderTile({
    required this.label,
    required this.valueText,
    required this.value,
    required this.min,
    required this.max,
    required this.divisions,
    required this.onChanged,
  });

  final String label;
  final String valueText;
  final double value;
  final double min;
  final double max;
  final int divisions;
  final ValueChanged<double> onChanged;

  @override
  Widget build(BuildContext context) => Padding(
        padding: const EdgeInsets.fromLTRB(18, 10, 18, 4),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: <Widget>[
            Row(
              mainAxisAlignment: MainAxisAlignment.spaceBetween,
              children: <Widget>[
                Text(
                  label,
                  style: TextStyle(
                    color: TelegramColors.textPrimary,
                    fontSize: 15,
                  ),
                ),
                Text(
                  valueText,
                  style: TextStyle(
                    color: TelegramColors.accent,
                    fontSize: 14,
                    fontWeight: FontWeight.w600,
                  ),
                ),
              ],
            ),
            Slider(
              value: value,
              min: min,
              max: max,
              divisions: divisions,
              onChanged: onChanged,
            ),
          ],
        ),
      );
}
