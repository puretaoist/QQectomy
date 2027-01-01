/// Telegram 风格「我的资料」页（Tab 3）：
/// - 明确账号模型（Nostr 密钥为根身份、无服务器找回、邮箱仅作传输通道）
/// - 多账号隔离管理（新增、导入独立账号、切换、本地备注、二次确认删除）
/// - 分离「只导出账号私钥 nsec（默认遮罩+二次确认+剪贴板自动清理）」与「完整加密备份/恢复 .qqebackup」
library;

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:qr_flutter/qr_flutter.dart';

import '../../api/echo_controller.dart';
import '../prefs/ui_prefs.dart';
import '../theme/telegram_theme.dart';
import '../widgets/account_management_dialogs.dart';
import '../widgets/glass_surface.dart';
import '../widgets/telegram_avatar.dart';
import '../widgets/telegram_list_item.dart';
import '../widgets/tg_action_bar.dart';
import '../widgets/tg_popup_menu.dart';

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
                  onPressed: () =>
                      showEditDisplayNameDialog(context, ctrl, id.displayName),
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
                          : () => showExportNsecFlow(context, ctrl),
                    ),
                    TgSettingRow(
                      icon: Icons.backup_outlined,
                      iconGradient: TgIconGradients.blue,
                      title: '导出完整加密备份（.qqebackup）',
                      subtitle: '含身份、联系人、聊天记录、邮箱配置与可选媒体',
                      onTap: id == null
                          ? null
                          : () => showExportBackupDialog(context, ctrl),
                    ),
                    TgSettingRow(
                      icon: Icons.restore_rounded,
                      iconGradient: TgIconGradients.green,
                      title: '从加密备份恢复账号（.qqebackup）',
                      subtitle: '导入前预览账号、消息数与冲突策略，不静默覆盖',
                      onTap: () => showImportBackupFlow(context, ctrl),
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
                                TgPopupMenuButton(
                                  tooltip: '账号操作',
                                  size: 36,
                                  width: 184,
                                  icon: Icon(
                                    Icons.more_vert,
                                    size: 18,
                                    color: TelegramColors.textSecondary,
                                  ),
                                  itemBuilder: (_) => <TgPopupMenuItem>[
                                    TgPopupMenuItem(
                                      icon: Icons.edit_note_rounded,
                                      label: '修改本地备注',
                                      onTap: () => showEditAccountNoteDialog(
                                        context,
                                        ctrl,
                                        acc,
                                      ),
                                    ),
                                    TgPopupMenuItem(
                                      icon: Icons.delete_outline_rounded,
                                      label: '删除本地账号',
                                      danger: true,
                                      dividerBefore: true,
                                      onTap: () => showConfirmDeleteAccountDialog(
                                        context,
                                        ctrl,
                                        acc,
                                      ),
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
                                  showCreateAccountDialog(context, ctrl),
                              icon: const Icon(Icons.person_add_outlined, size: 17),
                              label: const Text('新建独立账号'),
                            ),
                            OutlinedButton.icon(
                              onPressed: () =>
                                  showImportNsecAccountDialog(context, ctrl),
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
                  dividerIndent: 16,
                  children: <Widget>[
                    TgTextDetailRow(
                      title: id?.displayName ?? '我',
                      value: '显示昵称（点此修改）',
                      onTap: id == null
                          ? null
                          : () => showEditDisplayNameDialog(
                                context,
                                ctrl,
                                id.displayName,
                              ),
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
    final action = await showGlassSheet<String>(
      context: context,
      builder: (sheetCtx) => Padding(
        padding: const EdgeInsets.symmetric(vertical: 8),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            TgSettingRow(
              icon: Icons.photo_library_outlined,
              iconGradient: TgIconGradients.blue,
              title: hasAvatar ? '更换头像' : '选择头像',
              subtitle: '自动裁剪为方形、压缩并移除图片元数据',
              onTap: () => Navigator.pop(sheetCtx, 'pick'),
            ),
            if (hasAvatar)
              TgSettingRow(
                icon: Icons.delete_outline,
                danger: true,
                title: '移除头像',
                onTap: () => Navigator.pop(sheetCtx, 'remove'),
              ),
          ],
        ),
      ),
    );
    if (action == null) return;
    await runWithErrorSnackBar(
      messenger,
      () => action == 'pick' ? ctrl.pickAndSetAvatar() : ctrl.clearAvatar(),
    );
  }
}
