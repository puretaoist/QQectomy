/// Telegram 分组风格设置页（Tab 2）：外观入口 + Nostr 中继/代理 + QQ 邮箱兜底 + 本地存储配额。
library;

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../api/echo_controller.dart';
import '../../api/echo_models.dart';
import '../prefs/ui_prefs.dart';
import '../theme/telegram_theme.dart';
import '../widgets/telegram_list_item.dart';
import '../widgets/tg_action_bar.dart';
import 'appearance_settings_page.dart';

class SettingsPage extends ConsumerStatefulWidget {
  const SettingsPage({
    super.key,
    this.bottomReserve = 80,
    this.showBack = false,
  });

  final double bottomReserve;
  final bool showBack;

  @override
  ConsumerState<SettingsPage> createState() => _SettingsPageState();
}

class _SettingsPageState extends ConsumerState<SettingsPage> {
  late final TextEditingController _proxyCtl;
  late final TextEditingController _emailCtl;
  late final TextEditingController _authCtl;
  late final TextEditingController _imapHostCtl;
  late final TextEditingController _imapPortCtl;
  late final TextEditingController _smtpHostCtl;
  late final TextEditingController _smtpPortCtl;
  late final TextEditingController _folderCtl;
  bool _emailEnabled = false;
  String? _hydratedAccountPk;
  int _hydratedGeneration = -1;

  @override
  void initState() {
    super.initState();
    _proxyCtl = TextEditingController();
    _emailCtl = TextEditingController();
    _authCtl = TextEditingController();
    _imapHostCtl = TextEditingController(text: 'imap.qq.com');
    _imapPortCtl = TextEditingController(text: '993');
    _smtpHostCtl = TextEditingController(text: 'smtp.qq.com');
    _smtpPortCtl = TextEditingController(text: '465');
    _folderCtl = TextEditingController(text: 'QQectomy');
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      ref.read(echoControllerProvider).refreshStorageStats();
    });
  }

  @override
  void dispose() {
    _proxyCtl.dispose();
    _emailCtl.dispose();
    _authCtl.dispose();
    _imapHostCtl.dispose();
    _imapPortCtl.dispose();
    _smtpHostCtl.dispose();
    _smtpPortCtl.dispose();
    _folderCtl.dispose();
    super.dispose();
  }

  void _hydrateFromCtrl(EchoController ctrl) {
    final pk = ctrl.identity?.pubkeyHex ?? '';
    final gen = ctrl.accountGeneration;
    if (_hydratedAccountPk == pk &&
        _hydratedGeneration == gen &&
        pk.isNotEmpty) {
      return;
    }
    _hydratedAccountPk = pk;
    _hydratedGeneration = gen;
    _proxyCtl.text = ctrl.nostrProxy;
    final cfg = ctrl.emailConfig;
    _emailEnabled = cfg.enabled;
    _emailCtl.text = cfg.email;
    _authCtl.text = cfg.authCode;
    _imapHostCtl.text = cfg.imapHost;
    _imapPortCtl.text = '${cfg.imapPort}';
    _smtpHostCtl.text = cfg.smtpHost;
    _smtpPortCtl.text = '${cfg.smtpPort}';
    _folderCtl.text = cfg.chatFolder;
  }

  Color get _cardBg => TelegramColors.isDark
      ? TelegramColors.bgHeader
      : TelegramColors.bgSidebar;

  @override
  Widget build(BuildContext context) {
    applyThemePalette(ref);
    final prefs = ref.watch(uiPrefsProvider);
    final ctrl = ref.watch(echoControllerProvider);
    _hydrateFromCtrl(ctrl);
    final topInset = MediaQuery.viewPaddingOf(context).top;

    return ColoredBox(
      color: TelegramColors.bgApp,
      child: Column(
        children: <Widget>[
          TgActionBar(
            topInset: topInset,
            onBack: widget.showBack ? () => Navigator.of(context).pop() : null,
            title: '设置',
            subtitle:
                'Nostr ${ctrl.connectedRelayCount}/${ctrl.enabledRelayCount}'
                '  ·  ${ctrl.emailConfig.enabled ? (ctrl.emailConnected ? "邮箱已连" : "邮箱待机") : "邮箱未配"}',
          ),
          Expanded(
            child: ListView(
              padding: EdgeInsets.only(top: 6, bottom: widget.bottomReserve),
              children: <Widget>[
                // 1. 外观与界面
                const TelegramSectionHeader(text: '外观与主题'),
                TelegramTileGroup(
                  children: <Widget>[
                    TgSettingRow(
                      icon: Icons.palette_outlined,
                      iconGradient: TgIconGradients.purple,
                      title: '聊天外观与壁纸',
                      subtitle:
                          '${prefs.dark ? "深色" : "浅色"} · ${UiPrefs.accentLabel(prefs.accentId)} · ${UiPrefs.wallpaperLabel(prefs.wallpaperId)}',
                      trailing: Icon(
                        Icons.chevron_right,
                        color: TelegramColors.textMuted,
                        size: 20,
                      ),
                      onTap: () => Navigator.of(context).push(
                        MaterialPageRoute<void>(
                          builder: (_) => const AppearanceSettingsPage(),
                        ),
                      ),
                    ),
                    TgSettingRow(
                      icon: prefs.dark
                          ? Icons.dark_mode_outlined
                          : Icons.light_mode_outlined,
                      iconGradient: TgIconGradients.blueDeep,
                      title: '夜间模式',
                      trailing: Switch(
                        value: prefs.dark,
                        onChanged: (v) =>
                            ref.read(uiPrefsProvider.notifier).setDark(v),
                      ),
                      onTap: () =>
                          ref.read(uiPrefsProvider.notifier).toggleDark(),
                    ),
                  ],
                ),

                // 2. 密钥保险箱与应用锁
                const TelegramSectionHeader(text: '安全与密钥保护'),
                Padding(
                  padding: const EdgeInsets.symmetric(horizontal: 12),
                  child: Container(
                    padding: const EdgeInsets.all(14),
                    decoration: BoxDecoration(
                      color: _cardBg,
                      borderRadius: BorderRadius.circular(14),
                    ),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: <Widget>[
                        Row(
                          children: <Widget>[
                            Expanded(
                              child: Column(
                                crossAxisAlignment: CrossAxisAlignment.start,
                                children: <Widget>[
                                  Text(
                                    '应用锁 PIN（启动与导出私钥前验证）',
                                    style: TextStyle(
                                      fontSize: 15,
                                      fontWeight: FontWeight.w500,
                                      color: TelegramColors.textPrimary,
                                    ),
                                  ),
                                  const SizedBox(height: 2),
                                  Text(
                                    ctrl.appLockEnabled ? '已启用应用锁' : '未启用',
                                    style: TextStyle(
                                      fontSize: 12,
                                      color: TelegramColors.textSecondary,
                                    ),
                                  ),
                                ],
                              ),
                            ),
                            TgButton(
                              label: ctrl.appLockEnabled ? '关闭 PIN' : '设置 PIN',
                              dense: true,
                              onPressed: () => _manageAppLockPin(context, ctrl),
                            ),
                          ],
                        ),
                        const SizedBox(height: 8),
                        Text(
                          '存储保护：${ctrl.vaultMode == "windows_dpapi" ? "Windows DPAPI 用户凭据保护" : "本地沙箱加密保险箱 (0600)"}\n'
                          '${ctrl.vaultNotice}',
                          style: TextStyle(
                            fontSize: 12,
                            height: 1.4,
                            color: TelegramColors.textSecondary,
                          ),
                        ),
                      ],
                    ),
                  ),
                ),

                // 3. Nostr 中继与代理
                TelegramSectionHeader(
                  text:
                      'Nostr 公共中继 (${ctrl.connectedRelayCount}/${ctrl.enabledRelayCount})',
                ),
                Padding(
                  padding: const EdgeInsets.symmetric(horizontal: 12),
                  child: Container(
                    padding: const EdgeInsets.all(14),
                    decoration: BoxDecoration(
                      color: _cardBg,
                      borderRadius: BorderRadius.circular(14),
                    ),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: <Widget>[
                        Row(
                          children: <Widget>[
                            Expanded(
                              child: Text(
                                '主力通道（NIP-17 端到端加密）',
                                style: TextStyle(
                                  fontSize: 13.5,
                                  color: TelegramColors.textSecondary,
                                ),
                              ),
                            ),
                            IconButton(
                              tooltip: '立即重连全部中继',
                              icon: Icon(
                                Icons.refresh,
                                size: 20,
                                color: TelegramColors.accent,
                              ),
                              onPressed: () => ctrl.reconnectRelays(),
                            ),
                            TgButton(
                              label: '添加',
                              icon: Icons.add_rounded,
                              dense: true,
                              onPressed: () =>
                                  _showAddRelayDialog(context, ctrl),
                            ),
                          ],
                        ),
                        const SizedBox(height: 6),
                        TextField(
                          controller: _proxyCtl,
                          style: TextStyle(
                            fontSize: 14.5,
                            color: TelegramColors.textPrimary,
                          ),
                          decoration: const InputDecoration(
                            labelText: 'Nostr 代理',
                            hintText: 'http://127.0.0.1:7890（留空直连，支持 http/socks5）',
                          ),
                        ),
                        const SizedBox(height: 10),
                        Wrap(
                          spacing: 8,
                          runSpacing: 8,
                          children: <Widget>[
                            TgButton(
                              label: '重置直连中继',
                              dense: true,
                              onPressed: () async {
                                final messenger = ScaffoldMessenger.of(context);
                                await ctrl.resetDefaultRelays();
                                messenger.showSnackBar(
                                  const SnackBar(
                                    content: Text('已切换为 5 个实测直连中继并重连'),
                                  ),
                                );
                              },
                            ),
                            TgButton(
                              label: '填入本地代理',
                              dense: true,
                              onPressed: () =>
                                  _proxyCtl.text = 'http://127.0.0.1:7890',
                            ),
                            TgButton(
                              label: '清空',
                              dense: true,
                              onPressed: () => _proxyCtl.clear(),
                            ),
                            TgButton(
                              label: '保存并重连',
                              dense: true,
                              primary: true,
                              onPressed: () async {
                                final messenger = ScaffoldMessenger.of(context);
                                await ctrl.setNostrProxy(_proxyCtl.text);
                                messenger.showSnackBar(
                                  const SnackBar(
                                    content: Text('代理已保存，正在重连中继…'),
                                  ),
                                );
                              },
                            ),
                          ],
                        ),
                        Divider(height: 20, color: TelegramColors.divider),
                        for (final r in ctrl.relays)
                          Padding(
                            padding: const EdgeInsets.symmetric(vertical: 4),
                            child: Row(
                              children: <Widget>[
                                Icon(
                                  Icons.circle,
                                  size: 10,
                                  color: r.connected
                                      ? TelegramColors.online
                                      : TelegramColors.textMuted,
                                ),
                                const SizedBox(width: 10),
                                Expanded(
                                  child: Column(
                                    crossAxisAlignment:
                                        CrossAxisAlignment.start,
                                    children: <Widget>[
                                      Row(
                                        children: <Widget>[
                                          Expanded(
                                            child: Text(
                                              r.url,
                                              maxLines: 1,
                                              overflow: TextOverflow.ellipsis,
                                              style: TextStyle(
                                                fontSize: 13.5,
                                                color:
                                                    TelegramColors.textPrimary,
                                              ),
                                            ),
                                          ),
                                          if (r.connected && r.rttMs != null)
                                            Padding(
                                              padding: const EdgeInsets.only(
                                                left: 6,
                                              ),
                                              child: Text(
                                                '${r.rttMs}ms',
                                                style: TextStyle(
                                                  fontSize: 11.5,
                                                  color: TelegramColors.online,
                                                  fontWeight: FontWeight.w600,
                                                ),
                                              ),
                                            ),
                                        ],
                                      ),
                                      if (r.lastError != null)
                                        Text(
                                          r.lastError!,
                                          maxLines: 1,
                                          overflow: TextOverflow.ellipsis,
                                          style: TextStyle(
                                            fontSize: 11.5,
                                            color: TelegramColors.textSecondary,
                                          ),
                                        ),
                                    ],
                                  ),
                                ),
                                Switch(
                                  value: r.enabled,
                                  onChanged: (v) => ctrl.toggleRelay(r.url, v),
                                ),
                                IconButton(
                                  tooltip: '删除中继',
                                  icon: Icon(
                                    Icons.delete_outline,
                                    size: 18,
                                    color: TelegramColors.textSecondary,
                                  ),
                                  onPressed: () => ctrl.removeRelay(r.url),
                                ),
                              ],
                            ),
                          ),
                      ],
                    ),
                  ),
                ),

                // 3.5 P2P 直连与穿透状态
                const TelegramSectionHeader(text: 'P2P 直连与穿透（图片/大文件加速）'),
                Padding(
                  padding: const EdgeInsets.symmetric(horizontal: 12),
                  child: Container(
                    padding: const EdgeInsets.all(14),
                    decoration: BoxDecoration(
                      color: _cardBg,
                      borderRadius: BorderRadius.circular(14),
                    ),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: <Widget>[
                        Text(
                          ctrl.p2pStatus.blockedByProxy
                              ? (ctrl.p2pStatus.blockReason ??
                                  '已开启代理严格隐私模式，当前禁止 UDP P2P')
                              : 'NAT 类型：${ctrl.p2pStatus.natTypeLabel}  ·  '
                                'IPv6：${ctrl.p2pStatus.ipv6Candidates.isNotEmpty ? "已就绪 (${ctrl.p2pStatus.ipv6Candidates.length})" : "未检测到"}\n'
                                '公网映射：${ctrl.p2pStatus.publicCandidate ?? "探测中 / 仅内网"}  ·  '
                                '已直连好友：${ctrl.p2pStatus.activePeers.where((p) => p.connected).length} 人',
                          style: TextStyle(
                            fontSize: 13,
                            height: 1.5,
                            color: TelegramColors.textPrimary,
                          ),
                        ),
                        Divider(height: 18, color: TelegramColors.divider),
                        Row(
                          children: <Widget>[
                            Expanded(
                              child: Column(
                                crossAxisAlignment: CrossAxisAlignment.start,
                                children: <Widget>[
                                  Text(
                                    '配置代理时严格禁止 UDP P2P',
                                    style: TextStyle(
                                      fontSize: 14.5,
                                      fontWeight: FontWeight.w500,
                                      color: TelegramColors.textPrimary,
                                    ),
                                  ),
                                  const SizedBox(height: 2),
                                  Text(
                                    '默认关闭：即使填写了 Nostr 代理也允许 UDP P2P 传图；开启后可在代理模式下防止真实 IP 暴露给好友',
                                    style: TextStyle(
                                      fontSize: 12,
                                      color: TelegramColors.textSecondary,
                                    ),
                                  ),
                                ],
                              ),
                            ),
                            Switch(
                              value: ctrl.p2pStatus.strictProxyPrivacy,
                              onChanged: (v) async {
                                final messenger = ScaffoldMessenger.of(context);
                                try {
                                  await ctrl.setP2pStrictPrivacy(v);
                                } on Object catch (e) {
                                  messenger.showSnackBar(
                                    SnackBar(content: Text('$e')),
                                  );
                                }
                              },
                            ),
                          ],
                        ),
                      ],
                    ),
                  ),
                ),

                // 3. 邮箱兜底（QQ 邮箱一键预设）
                const TelegramSectionHeader(text: '邮箱兜底（兼容 QQ 邮箱）'),
                Padding(
                  padding: const EdgeInsets.symmetric(horizontal: 12),
                  child: Container(
                    padding: const EdgeInsets.all(14),
                    decoration: BoxDecoration(
                      color: _cardBg,
                      borderRadius: BorderRadius.circular(14),
                    ),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: <Widget>[
                        Row(
                          children: <Widget>[
                            Expanded(
                              child: Column(
                                crossAxisAlignment: CrossAxisAlignment.start,
                                children: <Widget>[
                                  Text(
                                    '启用邮箱通道（大附件 / 离线兜底）',
                                    style: TextStyle(
                                      fontSize: 15,
                                      fontWeight: FontWeight.w500,
                                      color: TelegramColors.textPrimary,
                                    ),
                                  ),
                                  const SizedBox(height: 2),
                                  Text(
                                    '状态：${ctrl.emailNote}',
                                    style: TextStyle(
                                      fontSize: 12.5,
                                      color: TelegramColors.textSecondary,
                                    ),
                                  ),
                                ],
                              ),
                            ),
                            Switch(
                              value: _emailEnabled,
                              onChanged: (v) =>
                                  setState(() => _emailEnabled = v),
                            ),
                          ],
                        ),
                        const SizedBox(height: 10),
                        TgButton(
                          label: '一键填入 QQ 邮箱参数',
                          dense: true,
                          onPressed: () {
                            setState(() {
                              _emailEnabled = true;
                              _imapHostCtl.text = 'imap.qq.com';
                              _imapPortCtl.text = '993';
                              _smtpHostCtl.text = 'smtp.qq.com';
                              _smtpPortCtl.text = '465';
                              _folderCtl.text = 'QQectomy';
                            });
                          },
                        ),
                        const SizedBox(height: 10),
                        TextField(
                          controller: _emailCtl,
                          keyboardType: TextInputType.emailAddress,
                          decoration: const InputDecoration(
                            labelText: '邮箱地址',
                            hintText: '如 123456@qq.com，只填 QQ 号自动补全',
                          ),
                        ),
                        const SizedBox(height: 10),
                        TextField(
                          controller: _authCtl,
                          obscureText: true,
                          decoration: const InputDecoration(
                            labelText: 'IMAP/SMTP 授权码',
                            hintText: 'QQ 邮箱设置 → 账户生成的 16 位码',
                          ),
                        ),
                        const SizedBox(height: 10),
                        Row(
                          children: <Widget>[
                            Expanded(
                              flex: 3,
                              child: TextField(
                                controller: _imapHostCtl,
                                decoration: const InputDecoration(
                                  labelText: 'IMAP 主机',
                                ),
                              ),
                            ),
                            const SizedBox(width: 8),
                            Expanded(
                              child: TextField(
                                controller: _imapPortCtl,
                                keyboardType: TextInputType.number,
                                decoration: const InputDecoration(
                                  labelText: '端口',
                                ),
                              ),
                            ),
                          ],
                        ),
                        const SizedBox(height: 10),
                        Row(
                          children: <Widget>[
                            Expanded(
                              flex: 3,
                              child: TextField(
                                controller: _smtpHostCtl,
                                decoration: const InputDecoration(
                                  labelText: 'SMTP 主机',
                                ),
                              ),
                            ),
                            const SizedBox(width: 8),
                            Expanded(
                              child: TextField(
                                controller: _smtpPortCtl,
                                keyboardType: TextInputType.number,
                                decoration: const InputDecoration(
                                  labelText: '端口',
                                ),
                              ),
                            ),
                          ],
                        ),
                        const SizedBox(height: 12),
                        Row(
                          children: <Widget>[
                            TgButton(
                              label: '保存配置',
                              primary: true,
                              dense: true,
                              onPressed: () async {
                                final messenger = ScaffoldMessenger.of(context);
                                final imapPort =
                                    int.tryParse(_imapPortCtl.text.trim()) ??
                                        993;
                                final smtpPort =
                                    int.tryParse(_smtpPortCtl.text.trim()) ??
                                        465;
                                if (imapPort < 1 ||
                                    imapPort > 65535 ||
                                    smtpPort < 1 ||
                                    smtpPort > 65535) {
                                  messenger.showSnackBar(
                                    const SnackBar(
                                      content: Text('IMAP / SMTP 端口必须在 1～65535 之间'),
                                    ),
                                  );
                                  return;
                                }
                                final cfg = EchoEmailConfig(
                                  enabled: _emailEnabled,
                                  email: _emailCtl.text.trim(),
                                  authCode: _authCtl.text.trim(),
                                  imapHost: _imapHostCtl.text.trim(),
                                  imapPort: imapPort,
                                  smtpHost: _smtpHostCtl.text.trim(),
                                  smtpPort: smtpPort,
                                  chatFolder: _folderCtl.text.trim().isEmpty
                                      ? 'QQectomy'
                                      : _folderCtl.text.trim(),
                                  lastUid: ctrl.emailConfig.lastUid,
                                );
                                try {
                                  await ctrl.saveEmailConfig(cfg);
                                  if (!mounted) return;
                                  _emailCtl.text = ctrl.emailConfig.email;
                                  _authCtl.text = ctrl.emailConfig.authCode;
                                  messenger.showSnackBar(
                                    SnackBar(
                                      content: Text(
                                        '邮箱配置已保存：${ctrl.emailConfig.email}',
                                      ),
                                    ),
                                  );
                                } on Object catch (e) {
                                  messenger.showSnackBar(
                                    SnackBar(content: Text('$e')),
                                  );
                                }
                              },
                            ),
                            const SizedBox(width: 8),
                            TgButton(
                              label: '立即拉取邮件',
                              dense: true,
                              onPressed: _emailEnabled
                                  ? () async {
                                      final messenger = ScaffoldMessenger.of(
                                        context,
                                      );
                                      try {
                                        await ctrl.syncEmailNow();
                                      } on Object catch (e) {
                                        messenger.showSnackBar(
                                          SnackBar(content: Text('$e')),
                                        );
                                      }
                                    }
                                  : null,
                            ),
                          ],
                        ),
                      ],
                    ),
                  ),
                ),

                // 4. 存储与内存配额
                const TelegramSectionHeader(text: '本地存储与媒体配额'),
                Padding(
                  padding: const EdgeInsets.symmetric(horizontal: 12),
                  child: Container(
                    padding: const EdgeInsets.all(14),
                    decoration: BoxDecoration(
                      color: _cardBg,
                      borderRadius: BorderRadius.circular(14),
                    ),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: <Widget>[
                        Text(
                          '数据库：${_fmtBytes(ctrl.storageStats.dbBytes)}  ·  '
                          '消息数：${ctrl.storageStats.messageCount} 条\n'
                          '媒体缓存：${_fmtBytes(ctrl.storageStats.mediaBytes)} / '
                          '${_fmtBytes(ctrl.storageStats.mediaQuotaBytes)}',
                          style: TextStyle(
                            fontSize: 13.5,
                            height: 1.5,
                            color: TelegramColors.textPrimary,
                          ),
                        ),
                        const SizedBox(height: 10),
                        Wrap(
                          spacing: 8,
                          runSpacing: 8,
                          children: <Widget>[
                            for (final mb in <int>[32, 64, 128, 256])
                              TgButton(
                                label: '${mb}MB',
                                dense: true,
                                primary:
                                    ctrl.storageStats.mediaQuotaBytes ==
                                    mb * 1024 * 1024,
                                onPressed: () => ctrl.setMediaQuotaMb(mb),
                              ),
                          ],
                        ),
                        const SizedBox(height: 10),
                        TgButton(
                          label: '清空媒体缓存（保留文字记录）',
                          icon: Icons.cleaning_services_outlined,
                          dense: true,
                          onPressed: () async {
                            final messenger = ScaffoldMessenger.of(context);
                            await ctrl.clearMediaCache();
                            messenger.showSnackBar(
                              const SnackBar(content: Text('媒体缓存已清空')),
                            );
                          },
                        ),
                      ],
                    ),
                  ),
                ),
              ],
            ),
          ),
        ],
      ),
    );
  }

  Future<void> _showAddRelayDialog(
    BuildContext context,
    EchoController ctrl,
  ) async {
    final urlCtl = TextEditingController(text: 'wss://');
    try {
      final ok = await showDialog<bool>(
        context: context,
        builder: (dlgCtx) => AlertDialog(
          title: const Text('添加 Nostr Relay'),
          content: TextField(
            controller: urlCtl,
            decoration: const InputDecoration(labelText: 'wss://...'),
          ),
          actions: <Widget>[
            TextButton(
              onPressed: () => Navigator.pop(dlgCtx, false),
              child: const Text('取消'),
            ),
            FilledButton(
              onPressed: () => Navigator.pop(dlgCtx, true),
              child: const Text('添加'),
            ),
          ],
        ),
      );
      if (ok == true) {
        if (!context.mounted) return;
        final messenger = ScaffoldMessenger.of(context);
        try {
          await ctrl.addRelay(urlCtl.text);
        } on Object catch (e) {
          messenger.showSnackBar(SnackBar(content: Text('$e')));
        }
      }
    } finally {
      urlCtl.dispose();
    }
  }

  Future<void> _manageAppLockPin(
    BuildContext context,
    EchoController ctrl,
  ) async {
    final pinCtl = TextEditingController();
    final turningOff = ctrl.appLockEnabled;
    try {
      final ok = await showDialog<bool>(
        context: context,
        builder: (dlgCtx) => AlertDialog(
          title: Text(turningOff ? '关闭应用锁 PIN' : '设置应用锁 PIN'),
          content: TextField(
            controller: pinCtl,
            obscureText: true,
            autofocus: true,
            keyboardType: TextInputType.number,
            decoration: InputDecoration(
              labelText: turningOff ? '输入当前 PIN 确认关闭' : '设置 4～32 位应用锁 PIN',
            ),
          ),
          actions: <Widget>[
            TextButton(
              onPressed: () => Navigator.pop(dlgCtx, false),
              child: const Text('取消'),
            ),
            FilledButton(
              onPressed: () => Navigator.pop(dlgCtx, true),
              child: const Text('确定'),
            ),
          ],
        ),
      );
      if (ok != true || !context.mounted) return;
      final messenger = ScaffoldMessenger.of(context);
      try {
        if (turningOff) {
          await ctrl.clearAppLockPin(pinCtl.text);
          messenger.showSnackBar(const SnackBar(content: Text('应用锁已关闭')));
        } else {
          await ctrl.setAppLockPin(pinCtl.text);
          messenger.showSnackBar(const SnackBar(content: Text('应用锁 PIN 已启用')));
        }
      } on Object catch (e) {
        messenger.showSnackBar(SnackBar(content: Text('$e')));
      }
    } finally {
      pinCtl.clear();
      pinCtl.dispose();
    }
  }

  static String _fmtBytes(int bytes) {
    if (bytes < 1024) return '${bytes}B';
    if (bytes < 1024 * 1024) return '${(bytes / 1024).toStringAsFixed(1)}KB';
    return '${(bytes / (1024 * 1024)).toStringAsFixed(1)}MB';
  }
}
