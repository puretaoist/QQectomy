/// Telegram 风格外观设置页（暗/亮切换 + 9 款强调色 + 5 款渐变壁纸 + 字号/气泡圆角/头像圆角实时预览）。
library;

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../api/echo_models.dart';
import '../prefs/ui_prefs.dart';
import '../theme/telegram_theme.dart';
import '../theme/theme_accent.dart';
import '../widgets/chat_wallpaper.dart';
import '../widgets/message_bubble.dart';
import '../widgets/telegram_list_item.dart';
import '../widgets/tg_action_bar.dart';

class AppearanceSettingsPage extends ConsumerWidget {
  const AppearanceSettingsPage({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    applyThemePalette(ref);
    final prefs = ref.watch(uiPrefsProvider);
    final notifier = ref.read(uiPrefsProvider.notifier);
    final topInset = MediaQuery.viewPaddingOf(context).top;

    final nowSec = DateTime.now().millisecondsSinceEpoch ~/ 1000;
    final sampleIn = EchoMessage(
      id: 'preview_in',
      conversationId: 'preview',
      senderId: 'alice',
      senderName: 'Alice',
      body: 'Nostr 国内直连已经通了，延迟很低！',
      transport: TransportKind.nostr,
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
      body: '太好了，大文件还能自动走 QQ 邮箱兜底。',
      transport: TransportKind.email,
      encrypted: true,
      outgoing: true,
      status: MessageStatus.sent,
      createdAt: nowSec,
    );

    return Scaffold(
      backgroundColor: TelegramColors.bgApp,
      body: Column(
        children: <Widget>[
          TgActionBar(
            topInset: topInset,
            title: '外观与主题',
            onBack: () => Navigator.of(context).pop(),
          ),
          Container(height: 1, color: TelegramColors.divider),
          Expanded(
            child: ListView(
              padding: const EdgeInsets.only(bottom: 32),
              children: <Widget>[
                // 实时聊天预览框
                Padding(
                  padding: const EdgeInsets.fromLTRB(12, 12, 12, 4),
                  child: ClipRRect(
                    borderRadius: BorderRadius.circular(14),
                    child: ChatWallpaperBackground(
                      wallpaperId: prefs.wallpaperId,
                      child: Padding(
                        padding: const EdgeInsets.symmetric(vertical: 12),
                        child: Column(
                          children: <Widget>[
                            MessageBubble(
                              message: sampleIn,
                              bubbleRadius: prefs.bubbleRadius,
                              avatarCorners: prefs.avatarCorners,
                              timeWithSeconds: prefs.timeWithSeconds,
                            ),
                            MessageBubble(
                              message: sampleOut,
                              bubbleRadius: prefs.bubbleRadius,
                              avatarCorners: prefs.avatarCorners,
                              timeWithSeconds: prefs.timeWithSeconds,
                            ),
                          ],
                        ),
                      ),
                    ),
                  ),
                ),

                const TelegramSectionHeader(text: '主题模式'),
                TelegramTileGroup(
                  children: <Widget>[
                    TgSettingRow(
                      icon: prefs.dark
                          ? Icons.dark_mode_outlined
                          : Icons.light_mode_outlined,
                      iconGradient: TgIconGradients.blueDeep,
                      title: '暗色模式（Telegram Dark Blue）',
                      trailing: Switch(
                        value: prefs.dark,
                        onChanged: notifier.setDark,
                      ),
                      onTap: notifier.toggleDark,
                    ),
                  ],
                ),

                const TelegramSectionHeader(text: '强调色'),
                Padding(
                  padding: const EdgeInsets.fromLTRB(16, 2, 16, 6),
                  child: Wrap(
                    spacing: 8,
                    runSpacing: 8,
                    children: <Widget>[
                      for (final c in accentChoices)
                        _AccentSwatch(
                          choice: c,
                          selected: prefs.accentId == c.id,
                          onTap: () => notifier.setAccent(c.id),
                        ),
                    ],
                  ),
                ),

                const TelegramSectionHeader(text: '聊天背景'),
                Padding(
                  padding: const EdgeInsets.fromLTRB(16, 4, 16, 6),
                  child: LayoutBuilder(
                    builder: (ctx, c) {
                      const gap = 10.0;
                      final itemW = (c.maxWidth - gap * 2) / 3;
                      return Wrap(
                        spacing: gap,
                        runSpacing: 12,
                        children: <Widget>[
                          for (final w in wallpaperChoices)
                            _WallpaperSwatch(
                              wallpaper: w,
                              width: itemW,
                              selected: prefs.wallpaperId == w.id,
                              onTap: () => notifier.setWallpaper(w.id),
                            ),
                        ],
                      );
                    },
                  ),
                ),

                const TelegramSectionHeader(text: '排版与圆角'),
                TelegramTileGroup(
                  dividerIndent: 20,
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
                      valueText: prefs.bubbleRadius.round().toString(),
                      value: prefs.bubbleRadius,
                      min: UiPrefs.bubbleRadiusMin,
                      max: UiPrefs.bubbleRadiusMax,
                      divisions: 20,
                      onChanged: notifier.setBubbleRadius,
                    ),
                    _SliderTile(
                      label: '头像圆角（30 = 正圆）',
                      valueText: prefs.avatarCorners.round().toString(),
                      value: prefs.avatarCorners,
                      min: UiPrefs.avatarCornersMin,
                      max: UiPrefs.avatarCornersMax,
                      divisions: 15,
                      onChanged: notifier.setAvatarCorners,
                    ),
                    TgSettingRow(
                      icon: Icons.schedule,
                      iconGradient: TgIconGradients.cyan,
                      title: '消息时间显示秒数',
                      trailing: Switch(
                        value: prefs.timeWithSeconds,
                        onChanged: notifier.setTimeWithSeconds,
                      ),
                    ),
                    TgSettingRow(
                      icon: Icons.horizontal_rule,
                      iconGradient: TgIconGradients.gray,
                      title: '隐藏列表分隔线',
                      trailing: Switch(
                        value: prefs.disableDividers,
                        onChanged: notifier.setDisableDividers,
                      ),
                    ),
                  ],
                ),
              ],
            ),
          ),
        ],
      ),
    );
  }
}

/// Telegram 风格圆形强调色色点：选中时外圈同色描边 + 白色对勾。
class _AccentSwatch extends StatelessWidget {
  const _AccentSwatch({
    required this.choice,
    required this.selected,
    required this.onTap,
  });

  final AccentChoice choice;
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
              width: 44,
              height: 44,
              padding: const EdgeInsets.all(4),
              decoration: BoxDecoration(
                shape: BoxShape.circle,
                border: Border.all(
                  color: selected
                      ? choice.color
                      : Colors.transparent,
                  width: 2,
                ),
              ),
              child: DecoratedBox(
                decoration: BoxDecoration(
                  color: choice.color,
                  shape: BoxShape.circle,
                ),
                child: selected
                    ? const Icon(
                        Icons.check_rounded,
                        size: 20,
                        color: Colors.white,
                      )
                    : null,
              ),
            ),
          ),
        ),
      ),
    ),
  );
}

/// Telegram 风格渐变壁纸缩略图：直接渲染真实壁纸，选中时品牌色描边 + 对勾。
class _WallpaperSwatch extends StatelessWidget {
  const _WallpaperSwatch({
    required this.wallpaper,
    required this.width,
    required this.selected,
    required this.onTap,
  });

  final ChatWallpaper wallpaper;
  final double width;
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
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            AnimatedContainer(
              duration: const Duration(milliseconds: 180),
              curve: Curves.easeOutCubic,
              width: width,
              height: 68,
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
                borderRadius: BorderRadius.circular(10),
                child: ChatWallpaperBackground(
                  wallpaperId: wallpaper.id,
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
                fontWeight: selected
                    ? FontWeight.w600
                    : FontWeight.w400,
              ),
            ),
          ],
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
      color: Color(0x66000000),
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
              style: TextStyle(color: TelegramColors.textPrimary, fontSize: 15),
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
