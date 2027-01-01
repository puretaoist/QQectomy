/// 账号、私钥导出与加密备份（`.qqebackup`）弹窗集合（从 `my_profile_page.dart` 解耦）。
library;

import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../../api/echo_controller.dart';
import '../../api/echo_models.dart';
import 'telegram_list_item.dart';

Future<void> showEditDisplayNameDialog(
  BuildContext context,
  EchoController ctrl,
  String current,
) async {
  final text = await showTgPromptDialog(
    context,
    title: '修改显示昵称',
    label: '昵称',
    initialText: current,
  );
  if (text != null && text.trim().isNotEmpty) {
    await ctrl.setDisplayName(text.trim());
  }
}

/// 二次确认导出私钥（默认遮罩显示；复制后 60 秒自动覆盖清理剪贴板）。
Future<void> showExportNsecFlow(
  BuildContext context,
  EchoController ctrl,
) async {
  final pinCtl = TextEditingController();
  try {
    final confirmed = await showDialog<bool>(
      context: context,
      builder: (dlgCtx) => AlertDialog(
        title: const Text('二次确认：导出账号私钥（nsec）'),
        content: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: <Widget>[
            const Text(
              '⚠️ 谁持有 nsec 谁就完全控制该账号，且丢失后无法找回。\n'
              '仅导出 nsec 不会包含聊天记录或媒体附件；如需迁移完整数据请使用 .qqebackup 加密备份。',
              style: TextStyle(fontSize: 13),
            ),
            if (ctrl.appLockEnabled) ...<Widget>[
              const SizedBox(height: 12),
              TextField(
                controller: pinCtl,
                obscureText: true,
                decoration: const InputDecoration(labelText: '请输入应用锁 PIN 验证'),
              ),
            ],
          ],
        ),
        actions: tgDialogActions(dlgCtx, '确认导出'),
      ),
    );
    if (confirmed != true || !context.mounted) return;
    final messenger = ScaffoldMessenger.of(context);
    try {
      final nsec = await ctrl.exportNsec(
        confirm: true,
        pin: ctrl.appLockEnabled ? pinCtl.text : null,
      );
      if (!context.mounted) return;
      final maskedNsec = nsec.length >= 14
          ? '${nsec.substring(0, 8)}${'•' * 40}${nsec.substring(nsec.length - 6)}'
          : '•' * nsec.length;
      var revealed = false;
      await showDialog<void>(
        context: context,
        builder: (dlgCtx) => StatefulBuilder(
          builder: (ctx, setState) => AlertDialog(
            title: const Text('账号私钥（请勿截屏或发给他人）'),
            content: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                Container(
                  width: double.infinity,
                  padding: const EdgeInsets.all(10),
                  decoration: BoxDecoration(
                    color: Colors.black.withValues(alpha: 0.14),
                    borderRadius: BorderRadius.circular(8),
                  ),
                  child: SelectableText(
                    revealed ? nsec : maskedNsec,
                    style: const TextStyle(fontSize: 12.5),
                  ),
                ),
                const SizedBox(height: 8),
                TextButton.icon(
                  onPressed: () => setState(() => revealed = !revealed),
                  icon: Icon(
                    revealed ? Icons.visibility_off : Icons.visibility,
                    size: 17,
                  ),
                  label: Text(revealed ? '隐藏私钥' : '显示明文私钥'),
                ),
              ],
            ),
            actions: <Widget>[
              TextButton(
                onPressed: () {
                  Clipboard.setData(ClipboardData(text: nsec));
                  messenger.showSnackBar(
                    const SnackBar(
                      content: Text('已复制私钥，请粘贴到密码管理器；60 秒后将自动清空剪贴板'),
                    ),
                  );
                  Timer(const Duration(seconds: 60), () async {
                    final cur = await Clipboard.getData(Clipboard.kTextPlain);
                    if (cur?.text == nsec) {
                      await Clipboard.setData(const ClipboardData(text: ''));
                    }
                  });
                },
                child: const Text('复制私钥（60秒后清空）'),
              ),
              FilledButton(
                onPressed: () => Navigator.pop(dlgCtx),
                child: const Text('关闭'),
              ),
            ],
          ),
        ),
      );
    } on Object catch (e) {
      messenger.showSnackBar(SnackBar(content: Text('$e')));
    }
  } finally {
    pinCtl.clear();
    pinCtl.dispose();
  }
}

Future<void> showCreateAccountDialog(
  BuildContext context,
  EchoController ctrl,
) async {
  final nameCtl = TextEditingController();
  final noteCtl = TextEditingController();
  try {
    final ok = await showDialog<bool>(
      context: context,
      builder: (dlgCtx) => AlertDialog(
        title: const Text('新建独立本地账号'),
        content: Column(
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            TextField(
              controller: nameCtl,
              decoration: const InputDecoration(labelText: '显示昵称'),
            ),
            TextField(
              controller: noteCtl,
              decoration: const InputDecoration(labelText: '本地备注（如 工作号/小号，可选）'),
            ),
          ],
        ),
        actions: tgDialogActions(dlgCtx, '创建并切换'),
      ),
    );
    if (ok != true || !context.mounted) return;
    await runWithErrorSnackBar(
      ScaffoldMessenger.of(context),
      () => ctrl.createAccount(
        displayName:
            nameCtl.text.trim().isEmpty ? '新账号' : nameCtl.text.trim(),
        localNote: noteCtl.text.trim(),
      ),
      successText: '已创建并切换到新隔离账号',
    );
  } finally {
    nameCtl.dispose();
    noteCtl.dispose();
  }
}

Future<void> showImportNsecAccountDialog(
  BuildContext context,
  EchoController ctrl,
) async {
  final nsecCtl = TextEditingController();
  final nameCtl = TextEditingController();
  final noteCtl = TextEditingController();
  try {
    var switchNow = true;
    final ok = await showDialog<bool>(
      context: context,
      builder: (dlgCtx) => StatefulBuilder(
        builder: (ctx, setState) => AlertDialog(
          title: const Text('导入已有 nsec（独立账号目录）'),
          content: SingleChildScrollView(
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                const Text(
                  '导入会在独立目录创建账号，不会覆盖或混用当前账号的聊天记录与配置。',
                  style: TextStyle(fontSize: 12.5),
                ),
                const SizedBox(height: 8),
                TextField(
                  controller: nsecCtl,
                  obscureText: true,
                  decoration: const InputDecoration(
                    labelText: 'nsec1... 或 64 位 hex 私钥',
                  ),
                ),
                TextField(
                  controller: nameCtl,
                  decoration: const InputDecoration(labelText: '显示昵称（可选）'),
                ),
                TextField(
                  controller: noteCtl,
                  decoration: const InputDecoration(labelText: '本地备注（可选）'),
                ),
                CheckboxListTile(
                  value: switchNow,
                  contentPadding: EdgeInsets.zero,
                  title: const Text(
                    '导入后立即切换到该账号',
                    style: TextStyle(fontSize: 13.5),
                  ),
                  onChanged: (v) => setState(() => switchNow = v ?? true),
                ),
              ],
            ),
          ),
          actions: tgDialogActions(dlgCtx, '导入'),
        ),
      ),
    );
    if (ok != true || !context.mounted) return;
    await runWithErrorSnackBar(
      ScaffoldMessenger.of(context),
      () => ctrl.importAccount(
        nsec: nsecCtl.text,
        displayName: nameCtl.text,
        localNote: noteCtl.text,
        switchImmediately: switchNow,
      ),
      successText: switchNow ? '已导入并切换到该账号' : '已导入到本地账号列表',
    );
  } finally {
    nsecCtl.clear();
    nsecCtl.dispose();
    nameCtl.dispose();
    noteCtl.dispose();
  }
}

Future<void> showEditAccountNoteDialog(
  BuildContext context,
  EchoController ctrl,
  EchoAccountSummary acc,
) async {
  final text = await showTgPromptDialog(
    context,
    title: '修改本地账号备注',
    label: '本地备注（仅本机可见）',
    initialText: acc.localNote,
  );
  if (text != null) {
    await ctrl.updateAccountNote(acc.pubkeyHex, text);
  }
}

Future<void> showConfirmDeleteAccountDialog(
  BuildContext context,
  EchoController ctrl,
  EchoAccountSummary acc,
) async {
  final confirmCtl = TextEditingController();
  try {
    final prefix =
        acc.npub.length >= 12 ? acc.npub.substring(0, 12) : acc.npub;
    final ok = await showDialog<bool>(
      context: context,
      builder: (dlgCtx) => AlertDialog(
        title: const Text('删除本地账号'),
        content: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: <Widget>[
            Text(
              '⚠️ 将永久删除本机上「${acc.displayName}」的密钥保险箱、聊天记录、联系人与媒体。\n'
              '注意：本地删除不保证删除公共 Relay、对方设备或邮箱中的历史副本。\n\n'
              '请输入该账号 npub 前 12 位确认：$prefix',
              style: const TextStyle(fontSize: 13),
            ),
            const SizedBox(height: 10),
            TextField(
              controller: confirmCtl,
              decoration: InputDecoration(labelText: '输入 $prefix 确认删除'),
            ),
          ],
        ),
        actions: tgDialogActions(dlgCtx, '确认删除', danger: true),
      ),
    );
    if (ok != true || !context.mounted) return;
    await runWithErrorSnackBar(
      ScaffoldMessenger.of(context),
      () => ctrl.deleteAccount(
        pubkeyHex: acc.pubkeyHex,
        confirmNpubPrefix: confirmCtl.text,
      ),
      successText: '已删除本地账号',
    );
  } finally {
    confirmCtl.dispose();
  }
}

Future<void> showExportBackupDialog(
  BuildContext context,
  EchoController ctrl,
) async {
  final passCtl = TextEditingController();
  final pass2Ctl = TextEditingController();
  try {
    var includeMedia = true;
    final ok = await showDialog<bool>(
      context: context,
      builder: (dlgCtx) => StatefulBuilder(
        builder: (ctx, setState) => AlertDialog(
          title: const Text('导出完整加密备份（.qqebackup）'),
          content: SingleChildScrollView(
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                const Text(
                  '使用强口令（PBKDF2-HMAC-SHA256 + XChaCha20-Poly1305）加密打包当前账号全部数据，文件内不含明文密钥或授权码。',
                  style: TextStyle(fontSize: 12.5),
                ),
                const SizedBox(height: 10),
                TextField(
                  controller: passCtl,
                  obscureText: true,
                  decoration: const InputDecoration(labelText: '设置备份口令（至少 6 位）'),
                ),
                TextField(
                  controller: pass2Ctl,
                  obscureText: true,
                  decoration: const InputDecoration(labelText: '再次确认口令'),
                ),
                CheckboxListTile(
                  value: includeMedia,
                  contentPadding: EdgeInsets.zero,
                  title: const Text(
                    '包含本地缓存媒体与附件',
                    style: TextStyle(fontSize: 13.5),
                  ),
                  onChanged: (v) => setState(() => includeMedia = v ?? true),
                ),
              ],
            ),
          ),
          actions: tgDialogActions(dlgCtx, '导出加密备份'),
        ),
      ),
    );
    if (ok != true || !context.mounted) return;
    final messenger = ScaffoldMessenger.of(context);
    if (passCtl.text != pass2Ctl.text) {
      messenger.showSnackBar(const SnackBar(content: Text('两次输入的备份口令不一致')));
      return;
    }
    try {
      final preview = await ctrl.exportAccountBackup(
        passphrase: passCtl.text,
        includeMedia: includeMedia,
      );
      if (!context.mounted) return;
      await showDialog<void>(
        context: context,
        builder: (dlgCtx) => AlertDialog(
          title: const Text('加密备份导出成功'),
          content: SelectableText(
            '账号：${preview.displayName}\n'
            '消息：${preview.messageCount} 条  ·  会话：${preview.conversationCount} 个\n'
            '文件路径：\n${preview.filePath}',
            style: const TextStyle(fontSize: 13),
          ),
          actions: <Widget>[
            TextButton(
              onPressed: () {
                Clipboard.setData(ClipboardData(text: preview.filePath));
                messenger.showSnackBar(const SnackBar(content: Text('已复制备份路径')));
              },
              child: const Text('复制路径'),
            ),
            FilledButton(
              onPressed: () => Navigator.pop(dlgCtx),
              child: const Text('完成'),
            ),
          ],
        ),
      );
    } on Object catch (e) {
      messenger.showSnackBar(SnackBar(content: Text('$e')));
    }
  } finally {
    passCtl.clear();
    pass2Ctl.clear();
    passCtl.dispose();
    pass2Ctl.dispose();
  }
}

Future<void> showImportBackupFlow(
  BuildContext context,
  EchoController ctrl,
) async {
  final messenger = ScaffoldMessenger.of(context);
  final path = await ctrl.pickBackupFilePath();
  if (path == null || path.isEmpty || !context.mounted) return;
  try {
    final preview = await ctrl.previewAccountBackup(path);
    if (!context.mounted) return;
    final passCtl = TextEditingController();
    try {
      var overwrite = false;
      final ok = await showDialog<bool>(
        context: context,
        builder: (dlgCtx) => StatefulBuilder(
          builder: (ctx, setState) => AlertDialog(
            title: const Text('备份预览与恢复确认'),
            content: SingleChildScrollView(
              child: Column(
                mainAxisSize: MainAxisSize.min,
                crossAxisAlignment: CrossAxisAlignment.start,
                children: <Widget>[
                  Text(
                    '账号：${preview.displayName}\n'
                    'npub：${preview.npub}\n'
                    '消息：${preview.messageCount} 条 · 会话：${preview.conversationCount} 个\n'
                    '媒体：${preview.includesMedia ? "${(preview.mediaBytes / 1024).toStringAsFixed(1)} KB" : "未包含"}',
                    style: const TextStyle(fontSize: 13),
                  ),
                  if (preview.conflictExists) ...<Widget>[
                    const SizedBox(height: 8),
                    CheckboxListTile(
                      value: overwrite,
                      contentPadding: EdgeInsets.zero,
                      title: const Text(
                        '本地已存在该账号，允许覆盖本地副本',
                        style: TextStyle(fontSize: 13, color: Colors.orange),
                      ),
                      onChanged: (v) => setState(() => overwrite = v ?? false),
                    ),
                  ],
                  const SizedBox(height: 8),
                  TextField(
                    controller: passCtl,
                    obscureText: true,
                    decoration: const InputDecoration(labelText: '输入备份加密口令'),
                  ),
                ],
              ),
            ),
            actions: tgDialogActions(dlgCtx, '解密并恢复'),
          ),
        ),
      );
      if (ok != true || !context.mounted) return;
      await ctrl.importAccountBackup(
        filePath: path,
        passphrase: passCtl.text,
        overwriteExisting: overwrite,
      );
      messenger.showSnackBar(const SnackBar(content: Text('加密备份恢复成功并已切换账号')));
    } finally {
      passCtl.clear();
      passCtl.dispose();
    }
  } on Object catch (e) {
    messenger.showSnackBar(SnackBar(content: Text('$e')));
  }
}
