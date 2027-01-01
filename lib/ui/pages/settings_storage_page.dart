/// Telegram `CacheControlActivity` 风格子设置页：本地存储占用、媒体缓存配额与一键清理。
library;

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../api/echo_controller.dart';
import '../prefs/ui_prefs.dart';
import '../theme/telegram_theme.dart';
import '../widgets/telegram_list_item.dart';
import '../widgets/tg_action_bar.dart';

class SettingsStoragePage extends ConsumerStatefulWidget {
  const SettingsStoragePage({super.key});

  @override
  ConsumerState<SettingsStoragePage> createState() =>
      _SettingsStoragePageState();
}

class _SettingsStoragePageState extends ConsumerState<SettingsStoragePage> {
  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) {
        ref.read(echoControllerProvider).refreshStorageStats();
      }
    });
  }

  @override
  Widget build(BuildContext context) {
    applyThemePalette(ref);
    final ctrl = ref.watch(echoControllerProvider);
    final stats = ctrl.storageStats;
    final topInset = MediaQuery.viewPaddingOf(context).top;
    final ratio = stats.mediaQuotaBytes > 0
        ? (stats.mediaBytes / stats.mediaQuotaBytes).clamp(0.0, 1.0)
        : 0.0;

    return Scaffold(
      backgroundColor: TelegramColors.bgApp,
      body: Column(
        children: <Widget>[
          TgActionBar(
            topInset: topInset,
            title: '数据与存储',
            onBack: () => Navigator.of(context).pop(),
          ),
          Container(height: 0.7, color: TelegramColors.divider),
          Expanded(
            child: ListView(
              padding: const EdgeInsets.only(top: 10, bottom: 32),
              children: <Widget>[
                TgCard(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      Row(
                        children: <Widget>[
                          Expanded(
                            child: Text(
                              '媒体缓存占用',
                              style: TextStyle(
                                fontSize: 15,
                                fontWeight: FontWeight.w600,
                                color: TelegramColors.textPrimary,
                              ),
                            ),
                          ),
                          Text(
                            '${formatByteSize(stats.mediaBytes)} / ${formatByteSize(stats.mediaQuotaBytes)}',
                            style: TextStyle(
                              fontSize: 13.5,
                              fontWeight: FontWeight.w600,
                              color: TelegramColors.accent,
                            ),
                          ),
                        ],
                      ),
                      const SizedBox(height: 10),
                      ClipRRect(
                        borderRadius: BorderRadius.circular(4),
                        child: LinearProgressIndicator(
                          value: ratio,
                          minHeight: 7,
                          backgroundColor:
                              TelegramColors.divider.withValues(alpha: 0.6),
                          color: ratio > 0.85
                              ? TelegramColors.danger
                              : TelegramColors.accent,
                        ),
                      ),
                      const SizedBox(height: 10),
                      Text(
                        '本地数据库：${formatByteSize(stats.dbBytes)}  ·  聊天消息：${stats.messageCount} 条',
                        style: TextStyle(
                          fontSize: 13,
                          color: TelegramColors.textSecondary,
                        ),
                      ),
                    ],
                  ),
                ),
                const TelegramSectionHeader(text: '媒体缓存上限'),
                TelegramTileGroup(
                  dividerIndent: 20,
                  children: <Widget>[
                    for (final mb in <int>[32, 64, 128, 256])
                      ListTile(
                        dense: true,
                        contentPadding: const EdgeInsets.symmetric(
                          horizontal: 18,
                        ),
                        title: Text(
                          '$mb MB',
                          style: TextStyle(
                            fontSize: 15.5,
                            color: TelegramColors.textPrimary,
                          ),
                        ),
                        trailing: stats.mediaQuotaBytes == mb * 1024 * 1024
                            ? Icon(
                                Icons.check_rounded,
                                size: 20,
                                color: TelegramColors.accent,
                              )
                            : null,
                        onTap: () => ctrl.setMediaQuotaMb(mb),
                      ),
                  ],
                ),
                const TgSectionFooter(
                  text: '超出配额时按 LRU 自动淘汰最久未访问的图片与附件缓存，文字记录始终保留。',
                ),
                const SizedBox(height: 10),
                TelegramTileGroup(
                  children: <Widget>[
                    TgSettingRow(
                      icon: Icons.cleaning_services_outlined,
                      danger: true,
                      title: '清空本地媒体缓存',
                      subtitle: '释放图片/视频/附件缓存，保留全部文字与表情收藏',
                      onTap: () async {
                        final messenger = ScaffoldMessenger.of(context);
                        await ctrl.clearMediaCache();
                        messenger.showSnackBar(
                          const SnackBar(content: Text('媒体缓存已清空')),
                        );
                      },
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
