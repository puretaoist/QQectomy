/// Telegram 风格子设置页：Nostr 公共中继、代理与 P2P 直连/穿透诊断。
library;

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../api/echo_controller.dart';
import '../../features/voice/voice_quality.dart';
import '../prefs/ui_prefs.dart';
import '../theme/telegram_theme.dart';
import '../widgets/telegram_list_item.dart';
import '../widgets/tg_action_bar.dart';

class SettingsNetworkPage extends ConsumerStatefulWidget {
  const SettingsNetworkPage({super.key, this.initialSection = 'nostr'});

  /// `'nostr'` 或 `'p2p'`，决定进入时优先展示在顶部的分组。
  final String initialSection;

  @override
  ConsumerState<SettingsNetworkPage> createState() =>
      _SettingsNetworkPageState();
}

class _SettingsNetworkPageState extends ConsumerState<SettingsNetworkPage> {
  late final TextEditingController _proxyCtl;
  late final TextEditingController _turnUrlCtl;
  late final TextEditingController _turnUserCtl;
  late final TextEditingController _turnPassCtl;
  String? _hydratedPk;
  int _hydratedGen = -1;

  @override
  void initState() {
    super.initState();
    _proxyCtl = TextEditingController();
    _turnUrlCtl = TextEditingController();
    _turnUserCtl = TextEditingController();
    _turnPassCtl = TextEditingController();
  }

  @override
  void dispose() {
    _proxyCtl.dispose();
    _turnUrlCtl.dispose();
    _turnUserCtl.dispose();
    _turnPassCtl.dispose();
    super.dispose();
  }

  void _hydrate(EchoController ctrl) {
    final pk = ctrl.identity?.pubkeyHex ?? '';
    final gen = ctrl.accountGeneration;
    if (_hydratedPk == pk && _hydratedGen == gen && pk.isNotEmpty) return;
    _hydratedPk = pk;
    _hydratedGen = gen;
    _proxyCtl.text = ctrl.nostrProxy;
    _turnUrlCtl.text = ctrl.voiceTurnUrl;
    _turnUserCtl.text = ctrl.voiceTurnUsername;
    _turnPassCtl.text = ctrl.voiceTurnCredential;
  }

  @override
  Widget build(BuildContext context) {
    applyThemePalette(ref);
    final ctrl = ref.watch(echoControllerProvider);
    final prefs = ref.watch(uiPrefsProvider);
    _hydrate(ctrl);
    final topInset = MediaQuery.viewPaddingOf(context).top;
    final p2p = ctrl.p2pStatus;
    final activePeers =
        p2p.activePeers.where((p) => p.connected).toList(growable: false);

    final p2pWidgets = <Widget>[
      const TelegramSectionHeader(text: 'P2P 直连与穿透'),
      TelegramTileGroup(
        children: <Widget>[
          TgTextDetailRow(
            title: 'NAT 与网络探测',
            value: p2p.blockedByProxy
                ? (p2p.blockReason ?? '已因代理隐私策略禁用')
                : '${p2p.natTypeLabel} · IPv6 ${p2p.ipv6Candidates.isNotEmpty ? "就绪 (${p2p.ipv6Candidates.length})" : "未检测到"}',
          ),
          TgTextDetailRow(
            title: '公网映射地址',
            value: p2p.publicCandidate ?? '探测中 / 仅内网',
          ),
          TgSettingRow(
            icon: Icons.shield_outlined,
            iconGradient: TgIconGradients.orange,
            title: '代理模式下禁止 UDP P2P',
            trailing: Switch(
              value: p2p.strictProxyPrivacy,
              onChanged: (v) => runWithErrorSnackBar(
                ScaffoldMessenger.of(context),
                () => ctrl.setP2pStrictPrivacy(v),
              ),
            ),
            onTap: () => runWithErrorSnackBar(
              ScaffoldMessenger.of(context),
              () => ctrl.setP2pStrictPrivacy(!p2p.strictProxyPrivacy),
            ),
          ),
        ],
      ),
      const TgSectionFooter(
        text: '默认关闭：即使填写了 Nostr 代理也允许 UDP P2P 加速图片与大文件；开启后将严格禁止直连以隐藏真实 IP。',
      ),
      const TelegramSectionHeader(text: '游戏级语音通话（低延迟 / 弱网 / 音质）'),
      TgCard(
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: <Widget>[
            Text(
              '默认通话音质档位',
              style: TextStyle(
                fontSize: 13.5,
                fontWeight: FontWeight.w600,
                color: TelegramColors.textPrimary,
              ),
            ),
            const SizedBox(height: 8),
            Wrap(
              spacing: 8,
              runSpacing: 8,
              children: <Widget>[
                for (final p in VoiceQualityProfile.values)
                  ChoiceChip(
                    label: Text(p.label),
                    selected:
                        VoiceQualityProfile.fromId(prefs.voiceQualityProfile) ==
                        p,
                    onSelected: (_) => ref
                        .read(uiPrefsProvider.notifier)
                        .setVoiceQualityProfile(p.id),
                  ),
              ],
            ),
            const SizedBox(height: 6),
            Text(
              VoiceQualityProfile.fromId(prefs.voiceQualityProfile).description,
              style: TextStyle(
                fontSize: 12.5,
                color: TelegramColors.textSecondary,
              ),
            ),
            const SizedBox(height: 12),
            TextField(
              controller: _turnUrlCtl,
              style: TextStyle(
                fontSize: 14.5,
                color: TelegramColors.textPrimary,
              ),
              decoration: const InputDecoration(
                labelText: '自定义 TURN 中继（可选，用于双对称 NAT 兜底）',
                hintText: 'turn:example.com:3478 或 turns:example.com:5349',
              ),
            ),
            const SizedBox(height: 8),
            Row(
              children: <Widget>[
                Expanded(
                  child: TextField(
                    controller: _turnUserCtl,
                    style: TextStyle(
                      fontSize: 14,
                      color: TelegramColors.textPrimary,
                    ),
                    decoration: const InputDecoration(labelText: 'TURN 用户名'),
                  ),
                ),
                const SizedBox(width: 10),
                Expanded(
                  child: TextField(
                    controller: _turnPassCtl,
                    obscureText: true,
                    style: TextStyle(
                      fontSize: 14,
                      color: TelegramColors.textPrimary,
                    ),
                    decoration: const InputDecoration(labelText: 'TURN 凭据'),
                  ),
                ),
              ],
            ),
            const SizedBox(height: 10),
            Wrap(
              spacing: 8,
              runSpacing: 8,
              children: <Widget>[
                TgButton(
                  label: '保存 TURN 配置',
                  dense: true,
                  primary: true,
                  onPressed: () async {
                    final messenger = ScaffoldMessenger.of(context);
                    await runWithErrorSnackBar(messenger, () async {
                      await ctrl.setVoiceTurnConfig(
                        url: _turnUrlCtl.text,
                        username: _turnUserCtl.text,
                        credential: _turnPassCtl.text,
                      );
                      messenger.showSnackBar(
                        const SnackBar(
                          content: Text('语音 TURN 配置已加密保存至保险箱，下次通话生效'),
                        ),
                      );
                    });
                  },
                ),
                if (ctrl.voiceTurnUrl.isNotEmpty)
                  TgButton(
                    label: '清除 TURN',
                    dense: true,
                    onPressed: () async {
                      final messenger = ScaffoldMessenger.of(context);
                      await runWithErrorSnackBar(messenger, () async {
                        _turnUrlCtl.clear();
                        _turnUserCtl.clear();
                        _turnPassCtl.clear();
                        await ctrl.setVoiceTurnConfig(
                          url: '',
                          username: '',
                          credential: '',
                        );
                        messenger.showSnackBar(
                          const SnackBar(content: Text('已清除语音 TURN 配置')),
                        );
                      });
                    },
                  ),
              ],
            ),
          ],
        ),
      ),
      const TgSectionFooter(
        text: '默认启用 48kHz Opus + RFC 2198 audio/red 双包冗余抗丢包与 DSCP 语音高优先级；仅当双方均处于严格对称 NAT 时需填写自建 TURN。',
      ),
      if (activePeers.isNotEmpty) ...<Widget>[
        TelegramSectionHeader(text: '当前已直连好友 (${activePeers.length})'),
        TelegramTileGroup(
          dividerIndent: 16,
          children: <Widget>[
            for (final peer in activePeers)
              TgTextDetailRow(
                title: ctrl.contactForPeer(pubkeyHex: peer.peerPubkey)?.name ??
                    '${peer.peerPubkey.substring(0, peer.peerPubkey.length.clamp(0, 12))}…',
                value: [
                  peer.pathLabel,
                  if (peer.remoteAddr.isNotEmpty) peer.remoteAddr,
                  if (peer.qualitySummary.isNotEmpty) peer.qualitySummary,
                ].join(' · '),
              ),
          ],
        ),
      ],
    ];

    final nostrWidgets = <Widget>[
      const TelegramSectionHeader(text: 'Nostr 代理'),
      TgCard(
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: <Widget>[
            TextField(
              controller: _proxyCtl,
              style: TextStyle(
                fontSize: 15,
                color: TelegramColors.textPrimary,
              ),
              decoration: const InputDecoration(
                labelText: '代理地址（留空直连）',
                hintText: 'http://127.0.0.1:7890 或 socks5://127.0.0.1:7890',
              ),
            ),
            const SizedBox(height: 10),
            Wrap(
              spacing: 8,
              runSpacing: 8,
              children: <Widget>[
                TgButton(
                  label: '保存并重连',
                  dense: true,
                  primary: true,
                  onPressed: () async {
                    final messenger = ScaffoldMessenger.of(context);
                    await ctrl.setNostrProxy(_proxyCtl.text);
                    messenger.showSnackBar(
                      const SnackBar(content: Text('代理已保存，正在重连中继…')),
                    );
                  },
                ),
                TgButton(
                  label: '填入本地代理',
                  dense: true,
                  onPressed: () => _proxyCtl.text = 'http://127.0.0.1:7890',
                ),
                TgButton(
                  label: '清空',
                  dense: true,
                  onPressed: () => _proxyCtl.clear(),
                ),
                TgButton(
                  label: '重置直连中继',
                  dense: true,
                  onPressed: () async {
                    final messenger = ScaffoldMessenger.of(context);
                    await ctrl.resetDefaultRelays();
                    messenger.showSnackBar(
                      const SnackBar(content: Text('已重置为 5 个实测直连中继并重连')),
                    );
                  },
                ),
              ],
            ),
          ],
        ),
      ),
      const TgSectionFooter(
        text: '仅作用于 Nostr WebSocket 连接；留空时使用国内可直连中继。',
      ),
      TelegramSectionHeader(
        text: '公共中继 (${ctrl.connectedRelayCount}/${ctrl.enabledRelayCount})',
      ),
      TelegramTileGroup(
        dividerIndent: 38,
        children: <Widget>[
          for (final r in ctrl.relays)
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 6, 8, 6),
              child: Row(
                children: <Widget>[
                  Icon(
                    Icons.circle,
                    size: 10,
                    color: r.connected
                        ? TelegramColors.online
                        : TelegramColors.textMuted,
                  ),
                  const SizedBox(width: 12),
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: <Widget>[
                        Row(
                          children: <Widget>[
                            Expanded(
                              child: Text(
                                r.url,
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                                style: TextStyle(
                                  fontSize: 14.5,
                                  color: TelegramColors.textPrimary,
                                ),
                              ),
                            ),
                            if (r.connected && r.rttMs != null)
                              Padding(
                                padding: const EdgeInsets.only(left: 6),
                                child: Text(
                                  '${r.rttMs}ms',
                                  style: TextStyle(
                                    fontSize: 12,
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
                              fontSize: 12,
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
                      size: 19,
                      color: TelegramColors.textSecondary,
                    ),
                    onPressed: () => ctrl.removeRelay(r.url),
                  ),
                ],
              ),
            ),
          TgSettingRow(
            icon: Icons.add_rounded,
            title: '添加自定义中继',
            onTap: () => _showAddRelayDialog(context, ctrl),
          ),
        ],
      ),
    ];

    return Scaffold(
      backgroundColor: TelegramColors.bgApp,
      body: Column(
        children: <Widget>[
          TgActionBar(
            topInset: topInset,
            title: widget.initialSection == 'p2p' ? 'P2P 直连与网络' : 'Nostr 中继与网络',
            onBack: () => Navigator.of(context).pop(),
            actions: <Widget>[
              TgActionBar.iconButton(
                icon: Icons.refresh_rounded,
                tooltip: '重连全部中继并刷新 STUN',
                onPressed: () => ctrl.reconnectRelays(),
              ),
              TgActionBar.iconButton(
                icon: Icons.add_rounded,
                tooltip: '添加中继',
                onPressed: () => _showAddRelayDialog(context, ctrl),
              ),
            ],
          ),
          const Divider(),
          Expanded(
            child: ListView(
              padding: const EdgeInsets.only(top: 6, bottom: 32),
              children: widget.initialSection == 'p2p'
                  ? <Widget>[...p2pWidgets, ...nostrWidgets]
                  : <Widget>[...nostrWidgets, ...p2pWidgets],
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
    final url = await showTgPromptDialog(
      context,
      title: '添加 Nostr Relay',
      label: 'wss://...',
      initialText: 'wss://',
      confirmLabel: '添加',
    );
    if (url == null || !context.mounted) return;
    await runWithErrorSnackBar(
      ScaffoldMessenger.of(context),
      () => ctrl.addRelay(url),
    );
  }
}
