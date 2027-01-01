/// Telegram 风格子设置页：邮箱兜底通道（支持 QQ 邮箱一键预设与 IMAP/SMTP 加密凭据保存）。
library;

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../api/echo_controller.dart';
import '../../api/echo_models.dart';
import '../prefs/ui_prefs.dart';
import '../theme/telegram_theme.dart';
import '../widgets/telegram_list_item.dart';
import '../widgets/tg_action_bar.dart';

class SettingsEmailPage extends ConsumerStatefulWidget {
  const SettingsEmailPage({super.key});

  @override
  ConsumerState<SettingsEmailPage> createState() => _SettingsEmailPageState();
}

class _SettingsEmailPageState extends ConsumerState<SettingsEmailPage> {
  late final TextEditingController _emailCtl;
  late final TextEditingController _authCtl;
  late final TextEditingController _imapHostCtl;
  late final TextEditingController _imapPortCtl;
  late final TextEditingController _smtpHostCtl;
  late final TextEditingController _smtpPortCtl;
  late final TextEditingController _folderCtl;
  bool _enabled = false;
  String? _hydratedPk;
  int _hydratedGen = -1;

  @override
  void initState() {
    super.initState();
    _emailCtl = TextEditingController();
    _authCtl = TextEditingController();
    _imapHostCtl = TextEditingController(text: 'imap.qq.com');
    _imapPortCtl = TextEditingController(text: '993');
    _smtpHostCtl = TextEditingController(text: 'smtp.qq.com');
    _smtpPortCtl = TextEditingController(text: '465');
    _folderCtl = TextEditingController(text: 'QQectomy');
  }

  @override
  void dispose() {
    _emailCtl.dispose();
    _authCtl.dispose();
    _imapHostCtl.dispose();
    _imapPortCtl.dispose();
    _smtpHostCtl.dispose();
    _smtpPortCtl.dispose();
    _folderCtl.dispose();
    super.dispose();
  }

  void _hydrate(EchoController ctrl) {
    final pk = ctrl.identity?.pubkeyHex ?? '';
    final gen = ctrl.accountGeneration;
    if (_hydratedPk == pk && _hydratedGen == gen && pk.isNotEmpty) return;
    _hydratedPk = pk;
    _hydratedGen = gen;
    final cfg = ctrl.emailConfig;
    _enabled = cfg.enabled;
    _emailCtl.text = cfg.email;
    _authCtl.text = cfg.authCode;
    _imapHostCtl.text = cfg.imapHost;
    _imapPortCtl.text = '${cfg.imapPort}';
    _smtpHostCtl.text = cfg.smtpHost;
    _smtpPortCtl.text = '${cfg.smtpPort}';
    _folderCtl.text = cfg.chatFolder;
  }

  Widget _hostPortRow(
    TextEditingController hostCtl,
    TextEditingController portCtl,
    String hostLabel,
  ) =>
      Row(
        children: <Widget>[
          Expanded(
            flex: 3,
            child: TextField(
              controller: hostCtl,
              decoration: InputDecoration(labelText: hostLabel),
            ),
          ),
          const SizedBox(width: 8),
          Expanded(
            child: TextField(
              controller: portCtl,
              keyboardType: TextInputType.number,
              decoration: const InputDecoration(labelText: '端口'),
            ),
          ),
        ],
      );

  @override
  Widget build(BuildContext context) {
    applyThemePalette(ref);
    final ctrl = ref.watch(echoControllerProvider);
    _hydrate(ctrl);
    final topInset = MediaQuery.viewPaddingOf(context).top;

    return Scaffold(
      backgroundColor: TelegramColors.bgApp,
      body: Column(
        children: <Widget>[
          TgActionBar(
            topInset: topInset,
            title: '邮箱兜底通道',
            subtitle: ctrl.emailNote,
            onBack: () => Navigator.of(context).pop(),
            actions: <Widget>[
              if (_enabled)
                TgActionBar.iconButton(
                  icon: Icons.sync_rounded,
                  tooltip: '立即拉取邮件',
                  onPressed: () => runWithErrorSnackBar(
                    ScaffoldMessenger.of(context),
                    ctrl.syncEmailNow,
                    successText: '正在同步邮箱…',
                  ),
                ),
            ],
          ),
          Container(height: 0.7, color: TelegramColors.divider),
          Expanded(
            child: ListView(
              padding: const EdgeInsets.only(top: 10, bottom: 32),
              children: <Widget>[
                TelegramTileGroup(
                  children: <Widget>[
                    TgSettingRow(
                      icon: Icons.mail_outline_rounded,
                      iconGradient: TgIconGradients.cyan,
                      title: '启用邮箱兜底',
                      subtitle: '大附件与离线消息自动降级投递',
                      trailing: Switch(
                        value: _enabled,
                        onChanged: (v) => setState(() => _enabled = v),
                      ),
                      onTap: () => setState(() => _enabled = !_enabled),
                    ),
                    TgSettingRow(
                      icon: Icons.auto_fix_high_rounded,
                      iconGradient: TgIconGradients.blue,
                      title: '一键填入 QQ 邮箱参数',
                      onTap: () {
                        setState(() {
                          _enabled = true;
                          _imapHostCtl.text = 'imap.qq.com';
                          _imapPortCtl.text = '993';
                          _smtpHostCtl.text = 'smtp.qq.com';
                          _smtpPortCtl.text = '465';
                          _folderCtl.text = 'QQectomy';
                        });
                      },
                    ),
                  ],
                ),
                const TelegramSectionHeader(text: '账号与服务器'),
                TgCard(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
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
                          hintText: 'QQ 邮箱设置 → 账户生成的 16 位授权码',
                        ),
                      ),
                      const SizedBox(height: 10),
                      _hostPortRow(_imapHostCtl, _imapPortCtl, 'IMAP 主机'),
                      const SizedBox(height: 10),
                      _hostPortRow(_smtpHostCtl, _smtpPortCtl, 'SMTP 主机'),
                      const SizedBox(height: 14),
                      Row(
                        children: <Widget>[
                          TgButton(
                            label: '保存配置',
                            primary: true,
                            onPressed: () => _save(ctrl),
                          ),
                          const SizedBox(width: 10),
                          TgButton(
                            label: '立即同步',
                            onPressed: _enabled
                                ? () => runWithErrorSnackBar(
                                      ScaffoldMessenger.of(context),
                                      ctrl.syncEmailNow,
                                      successText: '正在同步邮箱…',
                                    )
                                : null,
                          ),
                        ],
                      ),
                    ],
                  ),
                ),
                const TgSectionFooter(
                  text: '授权码仅保存在本地加密保险箱，不以明文写入 SQLite；邮件正文与附件均经过端到端加密。',
                ),
              ],
            ),
          ),
        ],
      ),
    );
  }

  Future<void> _save(EchoController ctrl) async {
    final messenger = ScaffoldMessenger.of(context);
    final imapPort = int.tryParse(_imapPortCtl.text.trim()) ?? 993;
    final smtpPort = int.tryParse(_smtpPortCtl.text.trim()) ?? 465;
    if (imapPort < 1 ||
        imapPort > 65535 ||
        smtpPort < 1 ||
        smtpPort > 65535) {
      messenger.showSnackBar(
        const SnackBar(content: Text('IMAP / SMTP 端口必须在 1～65535 之间')),
      );
      return;
    }
    final cfg = EchoEmailConfig(
      enabled: _enabled,
      email: _emailCtl.text.trim(),
      authCode: _authCtl.text.trim(),
      imapHost: _imapHostCtl.text.trim(),
      imapPort: imapPort,
      smtpHost: _smtpHostCtl.text.trim(),
      smtpPort: smtpPort,
      chatFolder:
          _folderCtl.text.trim().isEmpty ? 'QQectomy' : _folderCtl.text.trim(),
      lastUid: ctrl.emailConfig.lastUid,
    );
    try {
      await ctrl.saveEmailConfig(cfg);
      if (!mounted) return;
      _emailCtl.text = ctrl.emailConfig.email;
      _authCtl.text = ctrl.emailConfig.authCode;
      messenger.showSnackBar(
        SnackBar(content: Text('邮箱配置已保存：${ctrl.emailConfig.email}')),
      );
    } on Object catch (e) {
      messenger.showSnackBar(SnackBar(content: Text('$e')));
    }
  }
}
