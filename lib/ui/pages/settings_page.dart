/// Telegram 分组目录式设置页（Tab 2）：
/// - 对齐 Telegram Android 设置首页：顶部原地搜索过滤 + 分组圆角卡片 + 右侧蓝色状态摘要 + 独立子设置页
/// - 复杂配置解耦至 `settings_network_page.dart`、`settings_email_page.dart`、`settings_storage_page.dart`
library;

import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../api/echo_controller.dart';
import '../../features/ai/ai_page.dart';
import '../../features/notifications/notifications_controller.dart';
import '../prefs/ui_prefs.dart';
import '../theme/telegram_theme.dart';
import '../widgets/chat_search_bar.dart';
import '../widgets/telegram_list_item.dart';
import '../widgets/tg_action_bar.dart';
import 'appearance_settings_page.dart';
import 'settings_email_page.dart';
import 'settings_network_page.dart';
import 'settings_storage_page.dart';

class SettingsPage extends ConsumerStatefulWidget {
  const SettingsPage({
    super.key,
    this.bottomReserve = 80,
    this.onOpenConversation,
  });

  final double bottomReserve;
  final ValueChanged<String>? onOpenConversation;

  @override
  ConsumerState<SettingsPage> createState() => _SettingsPageState();
}

class _SettingsPageState extends ConsumerState<SettingsPage> {
  bool _searchOpen = false;
  final TextEditingController _searchCtl = TextEditingController();
  final FocusNode _searchFocus = FocusNode();
  String _query = '';

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      ref.read(echoControllerProvider).refreshStorageStats();
    });
  }

  @override
  void dispose() {
    _searchCtl.dispose();
    _searchFocus.dispose();
    super.dispose();
  }

  void _toggleSearch(bool open) {
    setState(() {
      _searchOpen = open;
      if (!open) {
        _query = '';
        _searchCtl.clear();
      }
    });
    if (open) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted) _searchFocus.requestFocus();
      });
    } else {
      _searchFocus.unfocus();
    }
  }

  void _push(Widget page) {
    Navigator.of(context).push(MaterialPageRoute<void>(builder: (_) => page));
  }

  bool _matches(List<String> tokens, String keywords) {
    if (tokens.isEmpty) return true;
    final lower = keywords.toLowerCase();
    return tokens.every(lower.contains);
  }

  Widget _chevron() => Icon(
        Icons.chevron_right_rounded,
        color: TelegramColors.textMuted,
        size: 20,
      );

  Widget _valueChevron(String value) => Row(
        mainAxisSize: MainAxisSize.min,
        children: <Widget>[
          ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 130),
            child: Text(
              value,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(fontSize: 14.5, color: TelegramColors.accent),
            ),
          ),
          const SizedBox(width: 2),
          _chevron(),
        ],
      );

  @override
  Widget build(BuildContext context) {
    applyThemePalette(ref);
    final prefs = ref.watch(uiPrefsProvider);
    final ctrl = ref.watch(echoControllerProvider);
    final topInset = MediaQuery.viewPaddingOf(context).top;
    final tokens = splitSearchTokens(_query);

    final p2p = ctrl.p2pStatus;
    final activePeers = p2p.activePeers.where((p) => p.connected).length;
    final p2pSummary = p2p.blockedByProxy
        ? '严格隐私'
        : activePeers > 0
            ? '${p2p.natTypeLabel} · $activePeers人'
            : p2p.natTypeLabel;
    final relaySummary = '${ctrl.connectedRelayCount}/${ctrl.enabledRelayCount}';
    final emailSummary = !ctrl.emailConfig.enabled
        ? '未启用'
        : (ctrl.emailConnected ? '已连接' : '待机');
    final storageSummary = formatByteSize(ctrl.storageStats.mediaBytes);

    final appearanceRows = <Widget>[
      if (_matches(tokens, '聊天外观 壁纸 主题 强调色 字号 气泡 头像 appearance theme'))
        TgSettingRow(
          icon: Icons.palette_outlined,
          iconGradient: TgIconGradients.purple,
          title: '聊天外观与壁纸',
          subtitle:
              '${UiPrefs.themeLabel(prefs.themeId)} · ${prefs.hasCustomWallpaper ? "本地图片" : UiPrefs.wallpaperLabel(prefs.wallpaperId)}',
          trailing: _chevron(),
          onTap: () => _push(const AppearanceSettingsPage()),
        ),
      if (_matches(tokens, '夜间模式 深色 浅色 dark light theme'))
        TgSettingRow(
          icon: prefs.dark
              ? Icons.dark_mode_outlined
              : Icons.light_mode_outlined,
          iconGradient: TgIconGradients.blueDeep,
          title: '夜间模式',
          trailing: Switch(
            value: prefs.dark,
            onChanged: (v) => ref.read(uiPrefsProvider.notifier).setDark(v),
          ),
          onTap: () => ref.read(uiPrefsProvider.notifier).toggleDark(),
        ),
    ];

    final networkRows = <Widget>[
      if (_matches(tokens, '我的 Bot AI 人工智能 助手 模型 自动回复 机器人'))
        TgSettingRow(
          icon: Icons.smart_toy_outlined,
          iconGradient: TgIconGradients.purple,
          title: '我的 Bot',
          subtitle: '管理独立 Bot 账号、权限与模型',
          trailing: _chevron(),
          onTap: () => _push(
            BotPage(onOpenConversation: widget.onOpenConversation),
          ),
        ),
      if (_matches(tokens, 'nostr 中继 relay 代理 proxy socks5 http'))
        TgSettingRow(
          icon: Icons.bolt_rounded,
          iconGradient: TgIconGradients.blue,
          title: 'Nostr 中继与代理',
          subtitle: ctrl.nostrProxy.isEmpty ? '直连模式' : ctrl.nostrProxy,
          trailing: _valueChevron(relaySummary),
          onTap: () => _push(const SettingsNetworkPage(initialSection: 'nostr')),
        ),
      if (_matches(tokens, 'p2p 直连 穿透 nat stun ipv6 隐私'))
        TgSettingRow(
          icon: Icons.swap_horiz_rounded,
          iconGradient: TgIconGradients.green,
          title: 'P2P 直连与穿透',
          subtitle: p2p.blockedByProxy
              ? '代理严格隐私模式已禁用直连'
              : '图片与大文件零中继加速',
          trailing: _valueChevron(p2pSummary),
          onTap: () => _push(const SettingsNetworkPage(initialSection: 'p2p')),
        ),
      if (_matches(tokens, '邮箱 email qq imap smtp 兜底 授权码'))
        TgSettingRow(
          icon: Icons.mail_outline_rounded,
          iconGradient: TgIconGradients.cyan,
          title: '邮箱兜底通道',
          subtitle: ctrl.emailConfig.email.isNotEmpty
              ? ctrl.emailConfig.email
              : '兼容 QQ 邮箱 / IMAP / SMTP',
          trailing: _valueChevron(emailSummary),
          onTap: () => _push(const SettingsEmailPage()),
        ),
    ];

    final securityRows = <Widget>[
      if (_matches(tokens, '已读回执 read receipt 隐私 蓝勾 双勾'))
        TgSettingRow(
          icon: Icons.done_all_rounded,
          iconGradient: TgIconGradients.blue,
          title: '发送已读回执',
          subtitle: '查看私聊消息后向互信好友同步“已读”状态',
          trailing: Switch(
            value: ctrl.readReceiptsEnabled,
            onChanged: (v) => ctrl.setReadReceiptsEnabled(v),
          ),
          onTap: () => ctrl.setReadReceiptsEnabled(!ctrl.readReceiptsEnabled),
        ),
      if (_matches(tokens, '系统通知 推送 提醒 后台 托盘 system notification'))
        TgSettingRow(
          icon: Icons.notifications_outlined,
          iconGradient: TgIconGradients.orange,
          title: '系统通知',
          subtitle: '后台或最小化时通过系统通知栏/托盘提醒新消息',
          trailing: Switch(
            value: prefs.systemNotifications,
            onChanged: (v) {
              ref.read(uiPrefsProvider.notifier).setSystemNotifications(v);
              if (v) {
                unawaited(SystemNotificationService.requestPermission());
              }
            },
          ),
          onTap: () {
            final next = !prefs.systemNotifications;
            ref.read(uiPrefsProvider.notifier).setSystemNotifications(next);
            if (next) {
              unawaited(SystemNotificationService.requestPermission());
            }
          },
        ),
      if (_matches(tokens, '应用内通知 横幅 提醒 banner notification'))
        TgSettingRow(
          icon: Icons.notifications_active_outlined,
          iconGradient: TgIconGradients.cyan,
          title: '应用内新消息横幅',
          subtitle: '前台收到其他会话消息时在顶部弹出快捷预览',
          trailing: Switch(
            value: prefs.inAppNotifications,
            onChanged: (v) =>
                ref.read(uiPrefsProvider.notifier).setInAppNotifications(v),
          ),
          onTap: () => ref
              .read(uiPrefsProvider.notifier)
              .setInAppNotifications(!prefs.inAppNotifications),
        ),
      if (_matches(tokens, '应用锁 pin 密钥 保险箱 安全 vault lock'))
        TgSettingRow(
          icon: Icons.lock_outline_rounded,
          iconGradient: TgIconGradients.orange,
          title: '应用锁 PIN',
          subtitle: ctrl.vaultMode == 'windows_dpapi'
              ? 'Windows DPAPI 凭据保护'
              : '本地沙箱加密保险箱 (0600)',
          trailing: _valueChevron(ctrl.appLockEnabled ? '已启用' : '未启用'),
          onTap: () => _manageAppLockPin(context, ctrl),
        ),
      if (_matches(tokens, '存储 缓存 配额 清理 数据库 空间 storage cache'))
        TgSettingRow(
          icon: Icons.pie_chart_outline_rounded,
          iconGradient: TgIconGradients.gray,
          title: '数据与存储',
          subtitle:
              '${ctrl.storageStats.messageCount} 条消息 · 上限 ${formatByteSize(ctrl.storageStats.mediaQuotaBytes)}',
          trailing: _valueChevron(storageSummary),
          onTap: () => _push(const SettingsStoragePage()),
        ),
    ];

    final hasAny = appearanceRows.isNotEmpty ||
        networkRows.isNotEmpty ||
        securityRows.isNotEmpty;

    return ColoredBox(
      color: TelegramColors.bgApp,
      child: Column(
        children: <Widget>[
          TgActionBar(
            topInset: topInset,
            title: '设置',
            subtitle:
                'Nostr $relaySummary · ${ctrl.emailConfig.enabled ? (ctrl.emailConnected ? "邮箱已连" : "邮箱待机") : "邮箱未配"}',
            searching: _searchOpen,
            searchController: _searchCtl,
            searchFocus: _searchFocus,
            searchHint: '搜索设置（代理、邮箱、P2P、缓存…）',
            onSearchChanged: (v) => setState(() => _query = v),
            onSearchCleared: () => setState(() => _query = ''),
            onExitSearch: () => _toggleSearch(false),
            actions: <Widget>[
              TgActionBar.iconButton(
                icon: Icons.search_rounded,
                tooltip: '搜索设置',
                onPressed: () => _toggleSearch(true),
              ),
            ],
          ),
          if (!prefs.disableDividers) const Divider(),
          Expanded(
            child: !hasAny
                ? Center(
                    child: Text(
                      '没有匹配的设置项',
                      style: TextStyle(color: TelegramColors.textSecondary),
                    ),
                  )
                : ListView(
                    padding: EdgeInsets.only(
                      top: 4,
                      bottom: widget.bottomReserve,
                    ),
                    children: <Widget>[
                      if (appearanceRows.isNotEmpty) ...<Widget>[
                        const TelegramSectionHeader(text: '外观与主题'),
                        TelegramTileGroup(children: appearanceRows),
                      ],
                      if (networkRows.isNotEmpty) ...<Widget>[
                        const TelegramSectionHeader(text: '网络与传输通道'),
                        TelegramTileGroup(children: networkRows),
                        const TgSectionFooter(
                          text: '消息按 P2P 直连 → Nostr 中继 → 邮箱兜底自动路由，全程端到端加密。',
                        ),
                      ],
                      if (securityRows.isNotEmpty) ...<Widget>[
                        const TelegramSectionHeader(text: '隐私、安全与存储'),
                        TelegramTileGroup(children: securityRows),
                        if (ctrl.vaultNotice.isNotEmpty)
                          TgSectionFooter(text: ctrl.vaultNotice),
                      ],
                    ],
                  ),
          ),
        ],
      ),
    );
  }

  Future<void> _manageAppLockPin(
    BuildContext context,
    EchoController ctrl,
  ) async {
    final turningOff = ctrl.appLockEnabled;
    final pin = await showTgPromptDialog(
      context,
      title: turningOff ? '关闭应用锁 PIN' : '设置应用锁 PIN',
      label: turningOff ? '输入当前 PIN 确认关闭' : '设置 4～32 位应用锁 PIN',
      confirmLabel: '确定',
      obscureText: true,
      keyboardType: TextInputType.number,
    );
    if (pin == null || !context.mounted) return;
    await runWithErrorSnackBar(
      ScaffoldMessenger.of(context),
      () => turningOff ? ctrl.clearAppLockPin(pin) : ctrl.setAppLockPin(pin),
      successText: turningOff ? '应用锁已关闭' : '应用锁 PIN 已启用',
    );
  }
}
