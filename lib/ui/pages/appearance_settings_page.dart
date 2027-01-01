/// Telegram 风格聊天外观与主题工坊：
/// - 顶部实时交互预览（含悬浮毛玻璃胶囊顶栏、日期胶囊与双色渐变消息气泡）
/// - 8 套精选完整主题横向迷你聊天卡片轮播（含极夜纯黑 AMOLED、经典青绿、星云紫韵等）
/// - 12 款双色强调色点 + 气泡渐变开关
/// - 9 款四角融合渐变壁纸 + 本地照片壁纸与毛玻璃虚化 + 4 种矢量暗纹与强度调节
/// - 字号倍率、气泡圆角、头像圆角、时间秒数、MD3 分割线与一键恢复默认
library;

import 'dart:io';

import 'package:file_selector/file_selector.dart';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../api/echo_models.dart';
import '../prefs/ui_prefs.dart';
import '../theme/telegram_theme.dart';
import '../theme/theme_accent.dart';
import '../widgets/chat_wallpaper.dart';
import '../widgets/glass_surface.dart';
import '../widgets/message_bubble.dart';
import '../widgets/telegram_avatar.dart';
import '../widgets/telegram_list_item.dart';
import '../widgets/tg_action_bar.dart';
import '../widgets/wallpaper_pattern.dart';

class AppearanceSettingsPage extends ConsumerWidget {
  const AppearanceSettingsPage({super.key});

  Future<void> _pickCustomWallpaper(
    BuildContext context,
    UiPrefsNotifier notifier,
  ) async {
    const group = XTypeGroup(
      label: '图片',
      extensions: <String>['png', 'jpg', 'jpeg', 'webp'],
    );
    final file = await openFile(acceptedTypeGroups: const <XTypeGroup>[group]);
    if (file == null || file.path.isEmpty) return;
    notifier.setCustomWallpaperPath(file.path);
  }

  Future<void> _confirmReset(
    BuildContext context,
    UiPrefsNotifier notifier,
  ) async {
    final ok = await showTgConfirmDialog(
      context,
      title: '恢复默认外观？',
      content: '将重置主题、强调色、聊天壁纸、暗纹、字号与圆角为出厂默认值。',
      confirmLabel: '恢复默认',
      danger: true,
    );
    if (ok) {
      notifier.resetDefaults();
    }
  }

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    applyThemePalette(ref);
    final prefs = ref.watch(uiPrefsProvider);
    final notifier = ref.read(uiPrefsProvider.notifier);
    final topInset = MediaQuery.viewPaddingOf(context).top;
    final bottomInset = MediaQuery.viewPaddingOf(context).bottom;

    final nowSec = DateTime.now().millisecondsSinceEpoch ~/ 1000;
    final sampleIn = EchoMessage(
      id: 'preview_in',
      conversationId: 'preview',
      senderId: 'alice',
      senderName: 'Alice',
      body: '这套新主题的渐变气泡和壁纸质感好舒服！',
      transport: TransportKind.p2p,
      encrypted: true,
      outgoing: false,
      status: MessageStatus.sent,
      createdAt: nowSec - 60,
    );
    final sampleOut = EchoMessage(
      id: 'preview_out',
      conversationId: 'preview',
      senderId: 'me',
      senderName: '我',
      body: '支持 8 套主题包、矢量暗纹和自定义照片虚化。',
      transport: TransportKind.nostr,
      encrypted: true,
      outgoing: true,
      status: MessageStatus.delivered,
      createdAt: nowSec,
    );

    final activeAccentName = prefs.accentId == 'default'
        ? UiPrefs.themeLabel(prefs.themeId)
        : UiPrefs.accentLabel(prefs.accentId);
    final customFileName = prefs.hasCustomWallpaper
        ? prefs.customWallpaperPath.split(Platform.pathSeparator).last
        : '';

    return Scaffold(
      backgroundColor: TelegramColors.bgApp,
      body: Column(
        children: <Widget>[
          TgActionBar(
            topInset: topInset,
            title: '外观与主题',
            subtitle:
                '${UiPrefs.themeLabel(prefs.themeId)} · ${prefs.dark ? "深色" : "浅色"}',
            onBack: () => Navigator.of(context).pop(),
            actions: <Widget>[
              TgActionBar.iconButton(
                icon: prefs.dark
                    ? Icons.light_mode_outlined
                    : Icons.dark_mode_outlined,
                tooltip: prefs.dark ? '切换浅色模式' : '切换深色模式',
                onPressed: notifier.toggleDark,
              ),
            ],
          ),
          const Divider(),
          Expanded(
            child: Center(
              child: ConstrainedBox(
                constraints: const BoxConstraints(maxWidth: 720),
                child: ListView(
                  padding: EdgeInsets.only(bottom: 32 + bottomInset),
                  children: <Widget>[
                    // 1. Telegram 风格实时聊天预览（含悬浮毛玻璃胶囊 + 日期胶囊 + 渐变气泡）
                    _LiveThemePreview(
                      prefs: prefs,
                      sampleIn: sampleIn,
                      sampleOut: sampleOut,
                    ),

                    // 2. 精选主题（横向迷你聊天卡片轮播）
                    const TelegramSectionHeader(text: '精选主题'),
                    SizedBox(
                      height: 138,
                      child: ListView.separated(
                        scrollDirection: Axis.horizontal,
                        padding: const EdgeInsets.symmetric(
                          horizontal: 14,
                          vertical: 4,
                        ),
                        itemCount: telegramThemePresets.length,
                        separatorBuilder: (_, _) => const SizedBox(width: 10),
                        itemBuilder: (_, i) {
                          final preset = telegramThemePresets[i];
                          return _ThemePresetCard(
                            preset: preset,
                            isDark: prefs.dark,
                            useGradient: prefs.bubbleGradient,
                            selected: prefs.themeId == preset.id,
                            onTap: () => notifier.applyThemePreset(preset.id),
                          );
                        },
                      ),
                    ),
                    const SizedBox(height: 8),
                    TelegramTileGroup(
                      children: <Widget>[
                        Padding(
                          padding: const EdgeInsets.symmetric(
                            horizontal: 16,
                            vertical: 10,
                          ),
                          child: Row(
                            children: <Widget>[
                              Expanded(
                                child: Text(
                                  '显示模式',
                                  style: TextStyle(
                                    fontSize: 15.5,
                                    color: TelegramColors.textPrimary,
                                  ),
                                ),
                              ),
                              SegmentedButton<bool>(
                                showSelectedIcon: false,
                                style: ButtonStyle(
                                  visualDensity: VisualDensity.compact,
                                  tapTargetSize:
                                      MaterialTapTargetSize.shrinkWrap,
                                  side: WidgetStatePropertyAll<BorderSide>(
                                    BorderSide(color: TelegramColors.divider),
                                  ),
                                ),
                                segments: const <ButtonSegment<bool>>[
                                  ButtonSegment<bool>(
                                    value: false,
                                    icon: Icon(
                                      Icons.light_mode_outlined,
                                      size: 16,
                                    ),
                                    label: Text('浅色'),
                                  ),
                                  ButtonSegment<bool>(
                                    value: true,
                                    icon: Icon(
                                      Icons.dark_mode_outlined,
                                      size: 16,
                                    ),
                                    label: Text('深色'),
                                  ),
                                ],
                                selected: <bool>{prefs.dark},
                                onSelectionChanged: (set) =>
                                    notifier.setDark(set.first),
                              ),
                            ],
                          ),
                        ),
                        TgSettingRow(
                          icon: Icons.gradient_rounded,
                          iconGradient: TgIconGradients.purple,
                          title: '气泡双色渐变',
                          subtitle: '发出消息呈现 Telegram 标志性对角渐变层次',
                          trailing: Switch(
                            value: prefs.bubbleGradient,
                            onChanged: notifier.setBubbleGradient,
                          ),
                          onTap: () =>
                              notifier.setBubbleGradient(!prefs.bubbleGradient),
                        ),
                      ],
                    ),

                    // 3. 强调色（12 款双色圆点）
                    TelegramSectionHeader(text: '强调色 · $activeAccentName'),
                    TgCard(
                      padding: const EdgeInsets.symmetric(
                        horizontal: 12,
                        vertical: 12,
                      ),
                      child: Wrap(
                        spacing: 6,
                        runSpacing: 8,
                        alignment: WrapAlignment.start,
                        children: <Widget>[
                          for (final c in accentChoices)
                            _AccentSwatch(
                              choice: c,
                              useGradient: prefs.bubbleGradient,
                              selected: prefs.accentId == c.id,
                              onTap: () => notifier.setAccent(c.id),
                            ),
                        ],
                      ),
                    ),

                    // 4. 聊天背景、本地照片与矢量暗纹
                    const TelegramSectionHeader(text: '聊天背景与暗纹'),
                    SizedBox(
                      height: 118,
                      child: ListView.separated(
                        scrollDirection: Axis.horizontal,
                        padding: const EdgeInsets.symmetric(
                          horizontal: 14,
                          vertical: 4,
                        ),
                        itemCount: wallpaperChoices.length + 1,
                        separatorBuilder: (_, _) => const SizedBox(width: 10),
                        itemBuilder: (_, i) {
                          if (i == 0) {
                            return _CustomPhotoWallpaperTile(
                              selected: prefs.hasCustomWallpaper,
                              imagePath: prefs.customWallpaperPath,
                              onTap: () =>
                                  _pickCustomWallpaper(context, notifier),
                            );
                          }
                          final w = wallpaperChoices[i - 1];
                          return _WallpaperSwatch(
                            wallpaper: w,
                            pattern: prefs.wallpaperPattern,
                            patternOpacity: prefs.wallpaperPatternOpacity,
                            selected: !prefs.hasCustomWallpaper &&
                                prefs.wallpaperId == w.id,
                            onTap: () => notifier.setWallpaper(w.id),
                          );
                        },
                      ),
                    ),
                    const SizedBox(height: 8),
                    TelegramTileGroup(
                      dividerIndent: 16,
                      children: <Widget>[
                        if (prefs.hasCustomWallpaper) ...<Widget>[
                          TgSettingRow(
                            icon: Icons.photo_outlined,
                            iconGradient: TgIconGradients.blue,
                            title: '自定义背景图片',
                            subtitle: customFileName,
                            trailing: TextButton(
                              onPressed: () =>
                                  notifier.setCustomWallpaperPath(''),
                              child: const Text('移除'),
                            ),
                            onTap: () =>
                                _pickCustomWallpaper(context, notifier),
                          ),
                          _SliderTile(
                            label: '背景毛玻璃虚化',
                            valueText: prefs.wallpaperBlur < 0.5
                                ? '关闭'
                                : '${prefs.wallpaperBlur.round()} px',
                            value: prefs.wallpaperBlur,
                            min: 0,
                            max: UiPrefs.wallpaperBlurMax,
                            divisions: 16,
                            onChanged: notifier.setWallpaperBlur,
                          ),
                        ] else ...<Widget>[
                          Padding(
                            padding: const EdgeInsets.fromLTRB(16, 12, 16, 10),
                            child: Column(
                              crossAxisAlignment: CrossAxisAlignment.start,
                              children: <Widget>[
                                Text(
                                  '背景暗纹样式',
                                  style: TextStyle(
                                    fontSize: 15,
                                    color: TelegramColors.textPrimary,
                                  ),
                                ),
                                const SizedBox(height: 10),
                                SizedBox(
                                  width: double.infinity,
                                  child: SegmentedButton<String>(
                                    showSelectedIcon: false,
                                    style: ButtonStyle(
                                      visualDensity: VisualDensity.compact,
                                      side: WidgetStatePropertyAll<BorderSide>(
                                        BorderSide(
                                          color: TelegramColors.divider,
                                        ),
                                      ),
                                    ),
                                    segments: const <ButtonSegment<String>>[
                                      ButtonSegment<String>(
                                        value: 'doodle',
                                        label: Text('涂鸦'),
                                      ),
                                      ButtonSegment<String>(
                                        value: 'space',
                                        label: Text('星际'),
                                      ),
                                      ButtonSegment<String>(
                                        value: 'botanical',
                                        label: Text('森系'),
                                      ),
                                      ButtonSegment<String>(
                                        value: 'geometry',
                                        label: Text('几何'),
                                      ),
                                      ButtonSegment<String>(
                                        value: 'none',
                                        label: Text('无纹'),
                                      ),
                                    ],
                                    selected: <String>{
                                      normalizeWallpaperPattern(
                                        prefs.wallpaperPattern,
                                      ),
                                    },
                                    onSelectionChanged: (set) =>
                                        notifier.setWallpaperPattern(set.first),
                                  ),
                                ),
                              ],
                            ),
                          ),
                          if (prefs.wallpaperPattern != 'none')
                            _SliderTile(
                              label: '暗纹对比度',
                              valueText:
                                  '${(prefs.wallpaperPatternOpacity * 100).round()}%',
                              value: prefs.wallpaperPatternOpacity,
                              min: 0.0,
                              max: 1.0,
                              divisions: 20,
                              onChanged: notifier.setWallpaperPatternOpacity,
                            ),
                        ],
                      ],
                    ),

                    // 5. 排版、圆角与列表细节
                    const TelegramSectionHeader(text: '排版与圆角'),
                    TelegramTileGroup(
                      dividerIndent: 16,
                      children: <Widget>[
                        _SliderTile(
                          label: '文字大小倍率',
                          valueText: '${(prefs.fontScale * 100).round()}%',
                          value: prefs.fontScale,
                          min: 0.85,
                          max: 1.35,
                          divisions: 10,
                          onChanged: notifier.setFontScale,
                        ),
                        _SliderTile(
                          label: '消息气泡圆角',
                          valueText: '${prefs.bubbleRadius.round()} dp',
                          value: prefs.bubbleRadius,
                          min: UiPrefs.bubbleRadiusMin,
                          max: UiPrefs.bubbleRadiusMax,
                          divisions: 20,
                          onChanged: notifier.setBubbleRadius,
                        ),
                        _SliderTile(
                          label: '头像圆角（30 = 正圆）',
                          valueText: prefs.avatarCorners >= 29.5
                              ? '正圆'
                              : '${prefs.avatarCorners.round()} dp',
                          value: prefs.avatarCorners,
                          min: UiPrefs.avatarCornersMin,
                          max: UiPrefs.avatarCornersMax,
                          divisions: 15,
                          onChanged: notifier.setAvatarCorners,
                        ),
                        TgSettingRow(
                          icon: Icons.keyboard_return_rounded,
                          iconGradient: TgIconGradients.blue,
                          title: '使用 Ctrl+Enter 发送消息',
                          subtitle: '关闭时按 Enter 直接发送，Shift+Enter 换行',
                          trailing: Switch(
                            value: prefs.ctrlEnterToSend,
                            onChanged: notifier.setCtrlEnterToSend,
                          ),
                          onTap: () => notifier
                              .setCtrlEnterToSend(!prefs.ctrlEnterToSend),
                        ),
                        TgSettingRow(
                          icon: Icons.schedule_rounded,
                          iconGradient: TgIconGradients.cyan,
                          title: '消息时间显示秒数',
                          trailing: Switch(
                            value: prefs.timeWithSeconds,
                            onChanged: notifier.setTimeWithSeconds,
                          ),
                          onTap: () => notifier
                              .setTimeWithSeconds(!prefs.timeWithSeconds),
                        ),
                        TgSettingRow(
                          icon: Icons.horizontal_rule_rounded,
                          iconGradient: TgIconGradients.gray,
                          title: '隐藏首页列表分割线',
                          subtitle: '关闭后按 MD3 规范展示 1dp 内缩细线',
                          trailing: Switch(
                            value: prefs.disableDividers,
                            onChanged: notifier.setDisableDividers,
                          ),
                          onTap: () => notifier
                              .setDisableDividers(!prefs.disableDividers),
                        ),
                      ],
                    ),

                    const SizedBox(height: 16),
                    TelegramTileGroup(
                      children: <Widget>[
                        TgSettingRow(
                          icon: Icons.restart_alt_rounded,
                          danger: true,
                          title: '恢复默认外观',
                          subtitle: '重置主题、壁纸、暗纹与圆角参数',
                          onTap: () => _confirmReset(context, notifier),
                        ),
                      ],
                    ),
                  ],
                ),
              ),
            ),
          ),
        ],
      ),
    );
  }
}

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
