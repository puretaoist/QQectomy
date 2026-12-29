/// Telegram 风格「我的资料」页（Tab 3）：
/// - 明确账号模型（Nostr 密钥为根身份、无服务器找回、邮箱仅作传输通道）
/// - 多账号隔离管理（新增、导入独立账号、切换、本地备注、二次确认删除）
/// - 分离「只导出账号私钥 nsec（默认遮罩+二次确认+剪贴板自动清理）」与「完整加密备份/恢复 .qqebackup」
library;

import 'dart:async';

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

  Color get _cardBg => TelegramColors.isDark
      ? TelegramColors.bgHeader
      : TelegramColors.bgSidebar;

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
                // 1. 头像与当前账号状态
                Column(
                  children: <Widget>[
                    Tooltip(
                      message: id?.avatarSha256 == null ? '设置头像' : '更换头像',
                      child: GestureDetector(
                        onTap: id == null
                            ? null
                            : () => _showAvatarActions(context, ctrl),
                        child: Stack(
                          clipBehavior: Clip.none,
                          children: <Widget>[
                            TelegramAvatar(
                              name: id?.displayName ?? '我',
                              size: 86,
                              corners: prefs.avatarCorners,
                              imagePath: id?.avatarPath,
                            ),
                            Positioned(
                              right: -2,
                              bottom: -2,
                              child: Container(
                                width: 28,
                                height: 28,
                                decoration: BoxDecoration(
                                  color: TelegramColors.accent,
                                  shape: BoxShape.circle,
                                  border: Border.all(
                                    color: TelegramColors.bgApp,
                                    width: 2,
                                  ),
                                ),
                                child: const Icon(
                                  Icons.photo_camera_outlined,
                                  size: 15,
                                  color: Colors.white,
                                ),
                              ),
                            ),
                          ],
                        ),
                      ),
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
                      'Nostr ${ctrl.connectedRelayCount}/${ctrl.enabledRelayCount} 在线'
                      '  ·  ${ctrl.emailConfig.enabled ? ctrl.emailConfig.email : "邮箱未配置"}',
                      style: TextStyle(
                        fontSize: 13.5,
                        color: TelegramColors.textSecondary,
                      ),
                    ),
                    const SizedBox(height: 4),
                    TextButton.icon(
                      onPressed: id == null
                          ? null
                          : () => _showAvatarActions(context, ctrl),
                      icon: const Icon(Icons.image_outlined, size: 16),
                      label: Text(
                        id?.avatarSha256 == null ? '设置头像' : '更换头像',
                      ),
                    ),
                  ],
                ),
                const SizedBox(height: 14),

                // 账号模型明确说明
                Padding(
                  padding: const EdgeInsets.symmetric(horizontal: 12),
                  child: Container(
                    padding: const EdgeInsets.all(12),
                    decoration: BoxDecoration(
                      color: TelegramColors.accent.withValues(alpha: 0.10),
                      borderRadius: BorderRadius.circular(12),
                    ),
                    child: Text(
                      '账号模型说明：本机账号以 Nostr 密钥对为根身份，邮箱仅为可选传输通道，无中心服务器找回密码。谁持有 nsec 谁控制账号；仅备份 nsec 无法恢复聊天记录，完整迁移请使用 .qqebackup 加密备份。',
                      style: TextStyle(
                        fontSize: 12,
                        height: 1.45,
                        color: TelegramColors.textPrimary,
                      ),
                    ),
                  ),
                ),

                // 2. 二维码名片
                if (id != null) ...<Widget>[
                  const TelegramSectionHeader(text: '我的 Nostr 名片（扫码加我）'),
                  Padding(
                    padding: const EdgeInsets.symmetric(horizontal: 12),
                    child: Container(
                      padding: const EdgeInsets.all(16),
                      decoration: BoxDecoration(
                        color: _cardBg,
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
                            child: QrImageView(data: id.npub, size: 160),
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
                          FilledButton.icon(
                            onPressed: () {
                              Clipboard.setData(ClipboardData(text: id.npub));
                              ScaffoldMessenger.of(context).showSnackBar(
                                const SnackBar(content: Text('已复制我的公钥 npub')),
                              );
                            },
                            icon: const Icon(Icons.copy, size: 16),
                            label: const Text('复制公钥 npub'),
                          ),
                        ],
                      ),
                    ),
                  ),
                ],

                // 3. 账号备份与私钥导出（两个明确分离的入口）
                const TelegramSectionHeader(text: '密钥与加密备份'),
                TelegramTileGroup(
                  children: <Widget>[
                    TgSettingRow(
                      icon: Icons.key_rounded,
                      iconGradient: TgIconGradients.orange,
                      title: '只导出账号密钥（nsec）',
                      subtitle: '需二次确认；仅导出身份私钥，不包含本地聊天记录',
                      onTap: id == null
                          ? null
                          : () => _showExportNsecFlow(context, ctrl),
                    ),
                    TgSettingRow(
                      icon: Icons.backup_outlined,
                      iconGradient: TgIconGradients.blue,
                      title: '导出完整加密备份（.qqebackup）',
                      subtitle: '含身份、联系人、聊天记录、邮箱配置与可选媒体',
                      onTap: id == null
                          ? null
                          : () => _showExportBackupDialog(context, ctrl),
                    ),
                    TgSettingRow(
                      icon: Icons.restore_rounded,
                      iconGradient: TgIconGradients.green,
                      title: '从加密备份恢复账号（.qqebackup）',
                      subtitle: '导入前预览账号、消息数与冲突策略，不静默覆盖',
                      onTap: () => _showImportBackupFlow(context, ctrl),
                    ),
                  ],
                ),

                // 4. 多账号管理（每账号独立数据目录隔离）
                TelegramSectionHeader(
                  text: '本地多账号（共 ${ctrl.accounts.length} 个，数据完全隔离）',
                ),
                Padding(
                  padding: const EdgeInsets.symmetric(horizontal: 12),
                  child: Container(
                    padding: const EdgeInsets.all(12),
                    decoration: BoxDecoration(
                      color: _cardBg,
                      borderRadius: BorderRadius.circular(14),
                    ),
                    child: Column(
                      children: <Widget>[
                        for (final acc in ctrl.accounts)
                          ListTile(
                            dense: true,
                            contentPadding: const EdgeInsets.symmetric(
                              horizontal: 4,
                            ),
                            leading: TelegramAvatar(
                              name: acc.displayName,
                              size: 38,
                              corners: prefs.avatarCorners,
                              imagePath: acc.pubkeyHex == id?.pubkeyHex
                                  ? id?.avatarPath
                                  : null,
                            ),
                            title: Row(
                              children: <Widget>[
                                Flexible(
                                  child: Text(
                                    acc.displayName,
                                    maxLines: 1,
                                    overflow: TextOverflow.ellipsis,
                                    style: TextStyle(
                                      fontWeight: FontWeight.w600,
                                      color: TelegramColors.textPrimary,
                                    ),
                                  ),
                                ),
                                if (acc.pubkeyHex == id?.pubkeyHex)
                                  Container(
                                    margin: const EdgeInsets.only(left: 6),
                                    padding: const EdgeInsets.symmetric(
                                      horizontal: 6,
                                      vertical: 1.5,
                                    ),
                                    decoration: BoxDecoration(
                                      color: TelegramColors.accent.withValues(
                                        alpha: 0.16,
                                      ),
                                      borderRadius: BorderRadius.circular(6),
                                    ),
                                    child: Text(
                                      '当前',
                                      style: TextStyle(
                                        fontSize: 10.5,
                                        fontWeight: FontWeight.w600,
                                        color: TelegramColors.accent,
                                      ),
                                    ),
                                  ),
                              ],
                            ),
                            subtitle: Text(
                              '${acc.localNote.isNotEmpty ? "${acc.localNote} · " : ""}'
                              '${acc.npub.length > 18 ? "${acc.npub.substring(0, 18)}…" : acc.npub}',
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                              style: TextStyle(
                                fontSize: 12,
                                color: TelegramColors.textSecondary,
                              ),
                            ),
                            trailing: Row(
                              mainAxisSize: MainAxisSize.min,
                              children: <Widget>[
                                if (acc.pubkeyHex != id?.pubkeyHex)
                                  TextButton(
                                    onPressed: () async {
                                      final messenger = ScaffoldMessenger.of(
                                        context,
                                      );
                                      try {
                                        await ctrl.switchAccount(acc.pubkeyHex);
                                        messenger.showSnackBar(
                                          SnackBar(
                                            content: Text(
                                              '已切换到账号：${acc.displayName}',
                                            ),
                                          ),
                                        );
                                      } on Object catch (e) {
                                        messenger.showSnackBar(
                                          SnackBar(content: Text('$e')),
                                        );
                                      }
                                    },
                                    child: const Text('切换'),
                                  ),
                                PopupMenuButton<String>(
                                  icon: Icon(
                                    Icons.more_vert,
                                    size: 18,
                                    color: TelegramColors.textSecondary,
                                  ),
                                  onSelected: (v) {
                                    if (v == 'note') {
                                      _editAccountNote(context, ctrl, acc);
                                    } else if (v == 'delete') {
                                      _confirmDeleteAccount(context, ctrl, acc);
                                    }
                                  },
                                  itemBuilder: (_) => <PopupMenuEntry<String>>[
                                    const PopupMenuItem<String>(
                                      value: 'note',
                                      child: Text('修改本地备注'),
                                    ),
                                    const PopupMenuItem<String>(
                                      value: 'delete',
                                      child: Text('删除本地账号'),
                                    ),
                                  ],
                                ),
                              ],
                            ),
                          ),
                        const SizedBox(height: 8),
                        Wrap(
                          spacing: 8,
                          runSpacing: 6,
                          children: <Widget>[
                            FilledButton.tonalIcon(
                              onPressed: () =>
                                  _showCreateAccountDialog(context, ctrl),
                              icon: const Icon(Icons.person_add_outlined, size: 17),
                              label: const Text('新建独立账号'),
                            ),
                            OutlinedButton.icon(
                              onPressed: () =>
                                  _showImportNsecAccountDialog(context, ctrl),
                              icon: const Icon(Icons.login_rounded, size: 17),
                              label: const Text('导入已有 nsec'),
                            ),
                          ],
                        ),
                      ],
                    ),
                  ),
                ),

                const SizedBox(height: 8),
                const TelegramSectionHeader(text: '当前账号详情'),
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

  Future<void> _showAvatarActions(
    BuildContext context,
    EchoController ctrl,
  ) async {
    final messenger = ScaffoldMessenger.of(context);
    final hasAvatar = ctrl.identity?.avatarSha256 != null;
    final action = await showModalBottomSheet<String>(
      context: context,
      builder: (sheetCtx) => SafeArea(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            ListTile(
              leading: const Icon(Icons.photo_library_outlined),
              title: Text(hasAvatar ? '更换头像' : '选择头像'),
              subtitle: const Text('自动裁剪为方形、压缩并移除图片元数据'),
              onTap: () => Navigator.pop(sheetCtx, 'pick'),
            ),
            if (hasAvatar)
              ListTile(
                leading: const Icon(Icons.delete_outline),
                title: const Text('移除头像'),
                onTap: () => Navigator.pop(sheetCtx, 'remove'),
              ),
          ],
        ),
      ),
    );
    if (action == null) return;
    try {
      if (action == 'pick') {
        await ctrl.pickAndSetAvatar();
      } else if (action == 'remove') {
        await ctrl.clearAvatar();
      }
    } on Object catch (e) {
      messenger.showSnackBar(SnackBar(content: Text('$e')));
    }
  }

  Future<void> _editName(
    BuildContext context,
    EchoController ctrl,
    String current,
  ) async {
    final ctl = TextEditingController(text: current);
    try {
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
    } finally {
      ctl.dispose();
    }
  }

  /// 二次确认导出私钥（默认遮罩显示；复制后 60 秒自动覆盖清理剪贴板）。
  Future<void> _showExportNsecFlow(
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
          actions: <Widget>[
            TextButton(
              onPressed: () => Navigator.pop(dlgCtx, false),
              child: const Text('取消'),
            ),
            FilledButton(
              onPressed: () => Navigator.pop(dlgCtx, true),
              child: const Text('确认导出'),
            ),
          ],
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

  Future<void> _showCreateAccountDialog(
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
          actions: <Widget>[
            TextButton(
              onPressed: () => Navigator.pop(dlgCtx, false),
              child: const Text('取消'),
            ),
            FilledButton(
              onPressed: () => Navigator.pop(dlgCtx, true),
              child: const Text('创建并切换'),
            ),
          ],
        ),
      );
      if (ok != true || !context.mounted) return;
      final messenger = ScaffoldMessenger.of(context);
      try {
        await ctrl.createAccount(
          displayName: nameCtl.text.trim().isEmpty ? '新账号' : nameCtl.text.trim(),
          localNote: noteCtl.text.trim(),
        );
        messenger.showSnackBar(const SnackBar(content: Text('已创建并切换到新隔离账号')));
      } on Object catch (e) {
        messenger.showSnackBar(SnackBar(content: Text('$e')));
      }
    } finally {
      nameCtl.dispose();
      noteCtl.dispose();
    }
  }

  Future<void> _showImportNsecAccountDialog(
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
                    title: const Text('导入后立即切换到该账号', style: TextStyle(fontSize: 13.5)),
                    onChanged: (v) => setState(() => switchNow = v ?? true),
                  ),
                ],
              ),
            ),
            actions: <Widget>[
              TextButton(
                onPressed: () => Navigator.pop(dlgCtx, false),
                child: const Text('取消'),
              ),
              FilledButton(
                onPressed: () => Navigator.pop(dlgCtx, true),
                child: const Text('导入'),
              ),
            ],
          ),
        ),
      );
      if (ok != true || !context.mounted) return;
      final messenger = ScaffoldMessenger.of(context);
      try {
        await ctrl.importAccount(
          nsec: nsecCtl.text,
          displayName: nameCtl.text,
          localNote: noteCtl.text,
          switchImmediately: switchNow,
        );
        messenger.showSnackBar(
          SnackBar(content: Text(switchNow ? '已导入并切换到该账号' : '已导入到本地账号列表')),
        );
      } on Object catch (e) {
        messenger.showSnackBar(SnackBar(content: Text('$e')));
      }
    } finally {
      nsecCtl.clear();
      nsecCtl.dispose();
      nameCtl.dispose();
      noteCtl.dispose();
    }
  }

  Future<void> _editAccountNote(
    BuildContext context,
    EchoController ctrl,
    EchoAccountSummary acc,
  ) async {
    final ctl = TextEditingController(text: acc.localNote);
    try {
      final ok = await showDialog<bool>(
        context: context,
        builder: (dlgCtx) => AlertDialog(
          title: const Text('修改本地账号备注'),
          content: TextField(
            controller: ctl,
            autofocus: true,
            decoration: const InputDecoration(labelText: '本地备注（仅本机可见）'),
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
      if (ok == true) {
        await ctrl.updateAccountNote(acc.pubkeyHex, ctl.text);
      }
    } finally {
      ctl.dispose();
    }
  }

  Future<void> _confirmDeleteAccount(
    BuildContext context,
    EchoController ctrl,
    EchoAccountSummary acc,
  ) async {
    final confirmCtl = TextEditingController();
    try {
      final prefix = acc.npub.length >= 12 ? acc.npub.substring(0, 12) : acc.npub;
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
          actions: <Widget>[
            TextButton(
              onPressed: () => Navigator.pop(dlgCtx, false),
              child: const Text('取消'),
            ),
            FilledButton(
              style: FilledButton.styleFrom(backgroundColor: TelegramColors.danger),
              onPressed: () => Navigator.pop(dlgCtx, true),
              child: const Text('确认删除'),
            ),
          ],
        ),
      );
      if (ok != true || !context.mounted) return;
      final messenger = ScaffoldMessenger.of(context);
      try {
        await ctrl.deleteAccount(
          pubkeyHex: acc.pubkeyHex,
          confirmNpubPrefix: confirmCtl.text,
        );
        messenger.showSnackBar(const SnackBar(content: Text('已删除本地账号')));
      } on Object catch (e) {
        messenger.showSnackBar(SnackBar(content: Text('$e')));
      }
    } finally {
      confirmCtl.dispose();
    }
  }

  Future<void> _showExportBackupDialog(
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
                    title: const Text('包含本地缓存媒体与附件', style: TextStyle(fontSize: 13.5)),
                    onChanged: (v) => setState(() => includeMedia = v ?? true),
                  ),
                ],
              ),
            ),
            actions: <Widget>[
              TextButton(
                onPressed: () => Navigator.pop(dlgCtx, false),
                child: const Text('取消'),
              ),
              FilledButton(
                onPressed: () => Navigator.pop(dlgCtx, true),
                child: const Text('导出加密备份'),
              ),
            ],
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

  Future<void> _showImportBackupFlow(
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
              actions: <Widget>[
                TextButton(
                  onPressed: () => Navigator.pop(dlgCtx, false),
                  child: const Text('取消'),
                ),
                FilledButton(
                  onPressed: () => Navigator.pop(dlgCtx, true),
                  child: const Text('解密并恢复'),
                ),
              ],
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
}
