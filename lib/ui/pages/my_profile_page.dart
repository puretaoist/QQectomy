/// Telegram 风格「我的资料」页（Tab 3）：大头像、昵称编辑、npub 二维码、nsec 私钥管理与通道状态。
library;

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:qr_flutter/qr_flutter.dart';

import '../../api/echo_controller.dart';
import '../../api/echo_models.dart';
import '../prefs/ui_prefs.dart';
import '../theme/telegram_theme.dart';
import '../widgets/telegram_avatar.dart';
import '../widgets/telegram_list_item.dart';
import '../widgets/tg_action_bar.dart';

class MyProfilePage extends ConsumerWidget {
  const MyProfilePage({super.key, this.bottomReserve = 80});

  final double bottomReserve;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    applyThemePalette(ref);
    final prefs = ref.watch(uiPrefsProvider);
    final ctrl = ref.watch(echoControllerProvider);
    final id = ctrl.identity;
    final topInset = MediaQuery.viewPaddingOf(context).top;

    return ColoredBox(
      color: TelegramColors.bgApp,
      child: Column(
        children: <Widget>[
          TgActionBar(
            topInset: topInset,
            title: '我的',
            actions: <Widget>[
              if (id != null)
                TgActionBar.iconButton(
                  icon: Icons.edit_outlined,
                  tooltip: '修改昵称',
                  onPressed: () => _editName(context, ctrl, id.displayName),
                ),
            ],
          ),
          Expanded(
            child: ListView(
              padding: EdgeInsets.only(top: 12, bottom: bottomReserve),
              children: <Widget>[
                // 头像与昵称区（对齐 ProfileActivity）
                Column(
                  children: <Widget>[
                    TelegramAvatar(
                      name: id?.displayName ?? '我',
                      size: 86,
                      corners: prefs.avatarCorners,
                    ),
                    const SizedBox(height: 12),
                    Text(
                      id?.displayName ?? '我',
                      style: TextStyle(
                        fontSize: 22,
                        fontWeight: FontWeight.w600,
                        color: TelegramColors.textPrimary,
                      ),
                    ),
                    const SizedBox(height: 4),
                    Text(
                      '⚡ Nostr ${ctrl.connectedRelayCount}/${ctrl.enabledRelayCount} 在线'
                      '  ·  ✉️ ${ctrl.emailConfig.enabled ? ctrl.emailConfig.email : "邮箱未配置"}',
                      style: TextStyle(
                        fontSize: 13.5,
                        color: TelegramColors.textSecondary,
                      ),
                    ),
                  ],
                ),
                const SizedBox(height: 18),

                // 二维码卡片
                if (id != null) ...<Widget>[
                  const TelegramSectionHeader(text: '我的 Nostr 名片（扫码加我）'),
                  Padding(
                    padding: const EdgeInsets.symmetric(horizontal: 12),
                    child: Container(
                      padding: const EdgeInsets.all(16),
                      decoration: BoxDecoration(
                        color: TelegramColors.isDark
                            ? TelegramColors.bgHeader
                            : TelegramColors.bgSidebar,
                        borderRadius: BorderRadius.circular(14),
                      ),
                      child: Column(
                        children: <Widget>[
                          Container(
                            padding: const EdgeInsets.all(10),
                            decoration: BoxDecoration(
                              color: Colors.white,
                              borderRadius: BorderRadius.circular(12),
                            ),
                            child: QrImageView(data: id.npub, size: 168),
                          ),
                          const SizedBox(height: 12),
                          SelectableText(
                            id.npub,
                            textAlign: TextAlign.center,
                            style: TextStyle(
                              fontSize: 12,
                              color: TelegramColors.textSecondary,
                            ),
                          ),
                          const SizedBox(height: 12),
                          Wrap(
                            spacing: 10,
                            children: <Widget>[
                              FilledButton.icon(
                                onPressed: () {
                                  Clipboard.setData(
                                    ClipboardData(text: id.npub),
                                  );
                                  ScaffoldMessenger.of(context).showSnackBar(
                                    const SnackBar(
                                      content: Text('已复制我的公钥 npub'),
                                    ),
                                  );
                                },
                                icon: const Icon(Icons.copy, size: 16),
                                label: const Text('复制 npub'),
                              ),
                              OutlinedButton.icon(
                                onPressed: () =>
                                    _showPrivateKeyDialog(context, ctrl, id),
                                icon: const Icon(Icons.key, size: 16),
                                label: const Text('备份 / 导入私钥'),
                              ),
                            ],
                          ),
                        ],
                      ),
                    ),
                  ),
                ],

                const SizedBox(height: 8),
                const TelegramSectionHeader(text: '账号与通道详情'),
                TelegramTileGroup(
                  dividerIndent: 20,
                  children: <Widget>[
                    TgTextDetailRow(
                      title: id?.displayName ?? '我',
                      value: '显示昵称（点此修改）',
                      onTap: id == null
                          ? null
                          : () => _editName(context, ctrl, id.displayName),
                    ),
                    TgTextDetailRow(
                      title: id?.pubkeyHex ?? '-',
                      value: '公钥 Hex（32 字节 secp256k1）',
                      onTap: id == null
                          ? null
                          : () {
                              Clipboard.setData(
                                ClipboardData(text: id.pubkeyHex),
                              );
                              ScaffoldMessenger.of(context).showSnackBar(
                                const SnackBar(content: Text('已复制公钥 Hex')),
                              );
                            },
                    ),
                    TgTextDetailRow(
                      title: ctrl.emailConfig.enabled
                          ? ctrl.emailConfig.email
                          : '未启用',
                      value: '邮箱兜底通道（${ctrl.emailNote}）',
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

  Future<void> _editName(
    BuildContext context,
    EchoController ctrl,
    String current,
  ) async {
    final ctl = TextEditingController(text: current);
    final ok = await showDialog<bool>(
      context: context,
      builder: (dlgCtx) => AlertDialog(
        title: const Text('修改显示昵称'),
        content: TextField(
          controller: ctl,
          autofocus: true,
          decoration: const InputDecoration(labelText: '昵称'),
        ),
        actions: <Widget>[
          TextButton(
            onPressed: () => Navigator.pop(dlgCtx, false),
            child: const Text('取消'),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(dlgCtx, true),
            child: const Text('保存'),
          ),
        ],
      ),
    );
    if (ok == true && ctl.text.trim().isNotEmpty) {
      await ctrl.setDisplayName(ctl.text.trim());
    }
  }

  Future<void> _showPrivateKeyDialog(
    BuildContext context,
    EchoController ctrl,
    EchoIdentity id,
  ) async {
    final nsecCtl = TextEditingController();
    await showDialog<void>(
      context: context,
      builder: (dlgCtx) => AlertDialog(
        title: const Text('Nostr 私钥（nsec）'),
        content: SingleChildScrollView(
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.start,
            children: <Widget>[
              const Text(
                '妥善保管，切勿发送给任何人：',
                style: TextStyle(fontSize: 12),
              ),
              const SizedBox(height: 6),
              SelectableText(id.nsec, style: const TextStyle(fontSize: 12)),
              const Divider(height: 22),
              TextField(
                controller: nsecCtl,
                decoration: const InputDecoration(
                  labelText: '导入已有 nsec1... 恢复账号',
                ),
              ),
            ],
          ),
        ),
        actions: <Widget>[
          TextButton(
            onPressed: () => Navigator.pop(dlgCtx),
            child: const Text('关闭'),
          ),
          FilledButton(
            onPressed: () async {
              final raw = nsecCtl.text.trim();
              if (raw.isEmpty) return;
              final messenger = ScaffoldMessenger.of(context);
              try {
                await ctrl.importNsec(raw);
                if (dlgCtx.mounted) Navigator.pop(dlgCtx);
                messenger.showSnackBar(
                  const SnackBar(content: Text('已导入私钥并重连中继')),
                );
              } on Object catch (e) {
                messenger.showSnackBar(SnackBar(content: Text('$e')));
              }
            },
            child: const Text('导入'),
          ),
        ],
      ),
    );
  }
}
