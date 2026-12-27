import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:qr_flutter/qr_flutter.dart';

import '../../api/echo_controller.dart';
import '../../api/echo_models.dart';

class SettingsPage extends ConsumerStatefulWidget {
  const SettingsPage({super.key});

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
  bool _syncedFromCtrl = false;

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
    if (_syncedFromCtrl) return;
    _syncedFromCtrl = true;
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

  @override
  Widget build(BuildContext context) {
    final ctrl = ref.watch(echoControllerProvider);
    final id = ctrl.identity;
    _hydrateFromCtrl(ctrl);

    return Scaffold(
      appBar: AppBar(title: const Text('设置与双通道配置')),
      body: ListView(
        padding: const EdgeInsets.all(14),
        children: <Widget>[
          // 1. Nostr 身份卡片
          Card(
            child: Padding(
              padding: const EdgeInsets.all(14),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: <Widget>[
                  const Text(
                    '我的身份（Nostr 公私钥）',
                    style: TextStyle(fontSize: 16, fontWeight: FontWeight.w600),
                  ),
                  const SizedBox(height: 10),
                  if (id != null) ...<Widget>[
                    Center(
                      child: Container(
                        padding: const EdgeInsets.all(8),
                        color: Colors.white,
                        child: QrImageView(
                          data: id.npub,
                          size: 148,
                        ),
                      ),
                    ),
                    const SizedBox(height: 8),
                    SelectableText(
                      id.npub,
                      style: const TextStyle(fontSize: 12),
                    ),
                    const SizedBox(height: 8),
                    Wrap(
                      spacing: 8,
                      children: <Widget>[
                        OutlinedButton.icon(
                          icon: const Icon(Icons.copy, size: 16),
                          label: const Text('复制 npub'),
                          onPressed: () {
                            Clipboard.setData(ClipboardData(text: id.npub));
                            ScaffoldMessenger.of(context).showSnackBar(
                              const SnackBar(content: Text('已复制公钥 npub')),
                            );
                          },
                        ),
                        OutlinedButton.icon(
                          icon: const Icon(Icons.key, size: 16),
                          label: const Text('备份/导入私钥'),
                          onPressed: () => _showKeyDialog(context, ctrl, id),
                        ),
                      ],
                    ),
                  ],
                ],
              ),
            ),
          ),
          const SizedBox(height: 12),

          // 2. Nostr Relays
          Card(
            child: Padding(
              padding: const EdgeInsets.all(14),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: <Widget>[
                  Row(
                    mainAxisAlignment: MainAxisAlignment.spaceBetween,
                    children: <Widget>[
                      Text(
                        '⚡ Nostr 公共中继 (${ctrl.connectedRelayCount}/${ctrl.enabledRelayCount})',
                        style: const TextStyle(
                          fontSize: 16,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                      Row(
                        mainAxisSize: MainAxisSize.min,
                        children: <Widget>[
                          IconButton(
                            tooltip: '立即重连全部中继',
                            icon: const Icon(Icons.refresh, size: 19),
                            onPressed: () => ctrl.reconnectRelays(),
                          ),
                          TextButton.icon(
                            icon: const Icon(Icons.add, size: 18),
                            label: const Text('添加'),
                            onPressed: () => _showAddRelayDialog(context, ctrl),
                          ),
                        ],
                      ),
                    ],
                  ),
                  TextField(
                    controller: _proxyCtl,
                    decoration: const InputDecoration(
                      labelText: 'Nostr 代理（国内直连超时时填，如 http://127.0.0.1:7890）',
                      hintText: '留空直连，支持 http:// 与 socks5://',
                      isDense: true,
                    ),
                  ),
                  const SizedBox(height: 6),
                  Wrap(
                    spacing: 8,
                    runSpacing: 4,
                    children: <Widget>[
                      ActionChip(
                        label: const Text('重置为国内直连中继'),
                        onPressed: () async {
                          final messenger = ScaffoldMessenger.of(context);
                          await ctrl.resetDefaultRelays();
                          messenger.showSnackBar(
                            const SnackBar(content: Text('已切换为 5 个实测直连中继并重连')),
                          );
                        },
                      ),
                      ActionChip(
                        label: const Text('填入 127.0.0.1:7890'),
                        onPressed: () =>
                            _proxyCtl.text = 'http://127.0.0.1:7890',
                      ),
                      ActionChip(
                        label: const Text('清空直连'),
                        onPressed: () => _proxyCtl.clear(),
                      ),
                      FilledButton.tonal(
                        onPressed: () async {
                          final messenger = ScaffoldMessenger.of(context);
                          await ctrl.setNostrProxy(_proxyCtl.text);
                          messenger.showSnackBar(
                            const SnackBar(content: Text('代理已保存，正在重连中继…')),
                          );
                        },
                        child: const Text('保存并重连'),
                      ),
                    ],
                  ),
                  const Divider(height: 18),
                  for (final r in ctrl.relays)
                    ListTile(
                      dense: true,
                      contentPadding: EdgeInsets.zero,
                      leading: Icon(
                        Icons.circle,
                        size: 11,
                        color: r.connected ? Colors.green : Colors.grey,
                      ),
                      title: Text(r.url, style: const TextStyle(fontSize: 13)),
                      subtitle: r.lastError == null
                          ? null
                          : Text(
                              r.lastError!,
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                              style: const TextStyle(fontSize: 11),
                            ),
                      trailing: Row(
                        mainAxisSize: MainAxisSize.min,
                        children: <Widget>[
                          Switch(
                            value: r.enabled,
                            onChanged: (v) => ctrl.toggleRelay(r.url, v),
                          ),
                          IconButton(
                            icon: const Icon(Icons.delete_outline, size: 18),
                            onPressed: () => ctrl.removeRelay(r.url),
                          ),
                        ],
                      ),
                    ),
                ],
              ),
            ),
          ),
          const SizedBox(height: 12),

          // 3. 邮箱兜底（QQ 邮箱一键预设）
          Card(
            child: Padding(
              padding: const EdgeInsets.all(14),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: <Widget>[
                  Row(
                    mainAxisAlignment: MainAxisAlignment.spaceBetween,
                    children: <Widget>[
                      const Text(
                        '✉️ 邮箱兜底（兼容 QQ 邮箱）',
                        style: TextStyle(
                          fontSize: 16,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                      Switch(
                        value: _emailEnabled,
                        onChanged: (v) => setState(() => _emailEnabled = v),
                      ),
                    ],
                  ),
                  Text(
                    '状态：${ctrl.emailNote}',
                    style: Theme.of(context).textTheme.bodySmall,
                  ),
                  const SizedBox(height: 8),
                  Wrap(
                    spacing: 8,
                    children: <Widget>[
                      ActionChip(
                        label: const Text('一键填入 QQ 邮箱参数'),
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
                    ],
                  ),
                  TextField(
                    controller: _emailCtl,
                    keyboardType: TextInputType.emailAddress,
                    decoration: const InputDecoration(
                      labelText: '邮箱地址（如 123456@qq.com）',
                    ),
                  ),
                  TextField(
                    controller: _authCtl,
                    obscureText: true,
                    decoration: const InputDecoration(
                      labelText: 'IMAP/SMTP 授权码（QQ邮箱设置→账户生成16位码）',
                    ),
                  ),
                  Row(
                    children: <Widget>[
                      Expanded(
                        flex: 3,
                        child: TextField(
                          controller: _imapHostCtl,
                          decoration: const InputDecoration(labelText: 'IMAP 主机'),
                        ),
                      ),
                      const SizedBox(width: 8),
                      Expanded(
                        child: TextField(
                          controller: _imapPortCtl,
                          keyboardType: TextInputType.number,
                          decoration: const InputDecoration(labelText: '端口'),
                        ),
                      ),
                    ],
                  ),
                  Row(
                    children: <Widget>[
                      Expanded(
                        flex: 3,
                        child: TextField(
                          controller: _smtpHostCtl,
                          decoration: const InputDecoration(labelText: 'SMTP 主机'),
                        ),
                      ),
                      const SizedBox(width: 8),
                      Expanded(
                        child: TextField(
                          controller: _smtpPortCtl,
                          keyboardType: TextInputType.number,
                          decoration: const InputDecoration(labelText: '端口'),
                        ),
                      ),
                    ],
                  ),
                  const SizedBox(height: 10),
                  Row(
                    children: <Widget>[
                      FilledButton(
                        onPressed: () async {
                          final cfg = EchoEmailConfig(
                            enabled: _emailEnabled,
                            email: _emailCtl.text.trim(),
                            authCode: _authCtl.text.trim(),
                            imapHost: _imapHostCtl.text.trim(),
                            imapPort: int.tryParse(_imapPortCtl.text) ?? 993,
                            smtpHost: _smtpHostCtl.text.trim(),
                            smtpPort: int.tryParse(_smtpPortCtl.text) ?? 465,
                            chatFolder: _folderCtl.text.trim().isEmpty
                                ? 'QQectomy'
                                : _folderCtl.text.trim(),
                            lastUid: ctrl.emailConfig.lastUid,
                          );
                          await ctrl.saveEmailConfig(cfg);
                          if (!context.mounted) return;
                          ScaffoldMessenger.of(context).showSnackBar(
                            const SnackBar(content: Text('邮箱配置已保存')),
                          );
                        },
                        child: const Text('保存配置'),
                      ),
                      const SizedBox(width: 8),
                      OutlinedButton(
                        onPressed: _emailEnabled
                            ? () async {
                                try {
                                  await ctrl.syncEmailNow();
                                } on Object catch (e) {
                                  if (!context.mounted) return;
                                  ScaffoldMessenger.of(context).showSnackBar(
                                    SnackBar(content: Text('$e')),
                                  );
                                }
                              }
                            : null,
                        child: const Text('立即拉取邮件'),
                      ),
                    ],
                  ),
                ],
              ),
            ),
          ),
          const SizedBox(height: 12),

          // 4. 存储与内存配额
          Card(
            child: Padding(
              padding: const EdgeInsets.all(14),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: <Widget>[
                  const Text(
                    '本地存储配额（SQLite + 媒体 LRU 上限）',
                    style: TextStyle(fontSize: 16, fontWeight: FontWeight.w600),
                  ),
                  const SizedBox(height: 8),
                  Text(
                    '数据库：${_fmtBytes(ctrl.storageStats.dbBytes)}  ·  '
                    '消息数：${ctrl.storageStats.messageCount} 条\n'
                    '媒体缓存：${_fmtBytes(ctrl.storageStats.mediaBytes)} / '
                    '${_fmtBytes(ctrl.storageStats.mediaQuotaBytes)}',
                  ),
                  const SizedBox(height: 10),
                  Wrap(
                    spacing: 8,
                    children: <Widget>[
                      for (final mb in <int>[32, 64, 128, 256])
                        ChoiceChip(
                          label: Text('${mb}MB'),
                          selected:
                              ctrl.storageStats.mediaQuotaBytes ==
                              mb * 1024 * 1024,
                          onSelected: (_) => ctrl.setMediaQuotaMb(mb),
                        ),
                    ],
                  ),
                  const SizedBox(height: 8),
                  OutlinedButton.icon(
                    icon: const Icon(Icons.cleaning_services_outlined, size: 16),
                    label: const Text('清空媒体缓存（保留文字记录）'),
                    onPressed: () async {
                      await ctrl.clearMediaCache();
                      if (!context.mounted) return;
                      ScaffoldMessenger.of(context).showSnackBar(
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
    );
  }

  Future<void> _showAddRelayDialog(
    BuildContext context,
    EchoController ctrl,
  ) async {
    final urlCtl = TextEditingController(text: 'wss://');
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
      try {
        await ctrl.addRelay(urlCtl.text);
      } on Object catch (e) {
        if (!context.mounted) return;
        ScaffoldMessenger.of(context).showSnackBar(
          SnackBar(content: Text('$e')),
        );
      }
    }
  }

  Future<void> _showKeyDialog(
    BuildContext context,
    EchoController ctrl,
    EchoIdentity id,
  ) async {
    final nsecCtl = TextEditingController();
    await showDialog<void>(
      context: context,
      builder: (dlgCtx) => AlertDialog(
        title: const Text('私钥管理（请勿泄露给他人）'),
        content: SingleChildScrollView(
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.start,
            children: <Widget>[
              const Text('当前私钥（nsec）：', style: TextStyle(fontSize: 12)),
              const SizedBox(height: 4),
              SelectableText(id.nsec, style: const TextStyle(fontSize: 12)),
              const Divider(height: 20),
              TextField(
                controller: nsecCtl,
                decoration: const InputDecoration(
                  labelText: '导入已有 nsec1... 私钥替换身份',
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
              try {
                await ctrl.importNsec(raw);
                if (!dlgCtx.mounted) return;
                Navigator.pop(dlgCtx);
              } on Object catch (e) {
                if (!context.mounted) return;
                ScaffoldMessenger.of(context).showSnackBar(
                  SnackBar(content: Text('$e')),
                );
              }
            },
            child: const Text('导入'),
          ),
        ],
      ),
    );
  }

  static String _fmtBytes(int bytes) {
    if (bytes < 1024) return '${bytes}B';
    if (bytes < 1024 * 1024) return '${(bytes / 1024).toStringAsFixed(1)}KB';
    return '${(bytes / (1024 * 1024)).toStringAsFixed(1)}MB';
  }
}
