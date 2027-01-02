/// Telegram `@BotFather` 风格多独立 Bot 账号管理与详情配置页：
/// - `BotPage`：列出当前账号创建的全部独立 Bot（支持创建新 Bot、一键私聊、查看状态与额度、保险箱损坏重置）；
/// - `BotDetailPage`（`ai_bot_detail_page.dart`）：编辑单个独立 Bot 的身份、模型服务、访问权限/额度、展示可扫码添加的 Bot 二维码名片、安全导出 `nsec` 与删除；
/// - `ai_bot_widgets.dart`：头图名片、状态提示条、白名单列表、模型服务商选择器。
library;

import 'package:file_selector/file_selector.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:qr_flutter/qr_flutter.dart';

import '../../api/echo_models.dart';
import '../../ui/prefs/ui_prefs.dart';
import '../../ui/theme/telegram_theme.dart';
import '../../ui/widgets/glass_surface.dart';
import '../../ui/widgets/telegram_avatar.dart';
import '../../ui/widgets/telegram_list_item.dart';
import '../../ui/widgets/tg_action_bar.dart';
import 'ai_binding.dart';
import 'ai_models.dart';
import 'ai_provider.dart';
import 'ai_session.dart';

part 'ai_bot_detail_page.dart';
part 'ai_bot_widgets.dart';

String _shortNpub(String npub) => npub.length <= 22
    ? npub
    : '${npub.substring(0, 12)}…${npub.substring(npub.length - 6)}';

Future<void> _resetCorruptVault(
  BuildContext context,
  BotManager manager,
) async {
  final ok = await showTgConfirmDialog(
    context,
    title: '重置无法读取的 Bot 保险箱？',
    content: '将清除本账号下无法解密的本地 Bot 保险箱文件。你的主账号密钥与聊天记录不受影响。',
    confirmLabel: '重置',
    danger: true,
  );
  if (!context.mounted || !ok) return;
  try {
    await manager.resetBots();
  } on AiFailure catch (e) {
    if (context.mounted) {
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text(e.message)));
    }
  }
}

Future<void> _showCreateBotDialog(
  BuildContext context,
  BotManager manager, {
  ValueChanged<String>? onOpenConversation,
}) async {
  final nameCtl = TextEditingController();
  final bioCtl = TextEditingController();
  final confirmed = await showDialog<bool>(
    context: context,
    builder: (dlgCtx) => AlertDialog(
      title: const Text('创建独立 Bot 账号'),
      content: Column(
        mainAxisSize: MainAxisSize.min,
        children: <Widget>[
          TextField(
            controller: nameCtl,
            autofocus: true,
            decoration: const InputDecoration(
              labelText: 'Bot 名字',
              hintText: '例如 翻译助手（1～32 字符，不含空格和 @）',
            ),
          ),
          const SizedBox(height: 12),
          TextField(
            controller: bioCtl,
            maxLines: 2,
            decoration: const InputDecoration(
              labelText: '简介（可选）',
              hintText: '例如 群聊摘要与多语言翻译机器人',
            ),
          ),
          const SizedBox(height: 10),
          Text(
            '系统将为该 Bot 生成独立的 Nostr 身份（npub/nsec），私钥加密保存在本机，并自动加入你的联系人列表。',
            style: TextStyle(
              fontSize: 12.5,
              height: 1.4,
              color: TelegramColors.textSecondary,
            ),
          ),
        ],
      ),
      actions: tgDialogActions(dlgCtx, '创建'),
    ),
  );
  final name = nameCtl.text.trim();
  final bio = bioCtl.text.trim();
  nameCtl.dispose();
  bioCtl.dispose();
  if (confirmed != true || !context.mounted) return;
  try {
    final created = await manager.createBot(
      name: name,
      bio: bio,
      modelConfig: <String, dynamic>{
        'base': AiProvider.openai.base,
        'model': AiProvider.openai.model,
        'seconds': 90,
      },
    );
    if (!context.mounted) return;
    await Navigator.of(context).push(
      MaterialPageRoute<void>(
        builder: (_) => BotDetailPage(
          manager: manager,
          botPubkey: created.pubkeyHex,
          onOpenConversation: onOpenConversation,
        ),
      ),
    );
  } on AiFailure catch (e) {
    if (context.mounted) {
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text(e.message)));
    }
  }
}

class BotPage extends ConsumerWidget {
  const BotPage({super.key, this.onOpenConversation});

  final ValueChanged<String>? onOpenConversation;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    applyThemePalette(ref);
    final prefs = ref.watch(uiPrefsProvider);
    final manager = ref.watch(botManagerProvider);
    final topInset = MediaQuery.viewPaddingOf(context).top;
    final bottomInset = MediaQuery.viewPaddingOf(context).bottom;

    if (manager == null) {
      return _BotStateScaffold(
        topInset: topInset,
        child: const _CenteredMessage(
          icon: Icons.lock_outline_rounded,
          title: '请先解锁账号',
          subtitle: '解锁当前账号后即可创建和管理独立 Bot 账号。',
        ),
      );
    }

    return ListenableBuilder(
      listenable: manager,
      builder: (_, _) {
        if (!manager.ready) {
          if (manager.error == null) {
            return _BotStateScaffold(
              topInset: topInset,
              child: const Center(child: CircularProgressIndicator()),
            );
          }
          return _BotStateScaffold(
            topInset: topInset,
            child: _CenteredMessage(
              icon: Icons.error_outline_rounded,
              iconColor: TelegramColors.danger,
              title: '无法读取 Bot 保险箱',
              subtitle: manager.error!,
              action: FilledButton.tonalIcon(
                onPressed: manager.saving
                    ? null
                    : () => _resetCorruptVault(context, manager),
                icon: const Icon(Icons.restart_alt_rounded, size: 18),
                label: const Text('重置本机 Bot 保险箱'),
              ),
            ),
          );
        }

        final bots = manager.bots;
        final enabledCount = bots.where((b) => b.enabled).length;

        void openChat(HostedBot bot) {
          final cb = onOpenConversation;
          if (cb == null) return;
          Navigator.of(context).pop();
          cb(bot.dmConversationId);
        }

        return Scaffold(
          backgroundColor: TelegramColors.bgApp,
          body: Column(
            children: <Widget>[
              TgActionBar(
                topInset: topInset,
                title: '我的 Bot',
                subtitle: bots.isEmpty
                    ? '独立 npub 身份 · 端到端加密'
                    : '${bots.length} 个独立 Bot · $enabledCount 个运行中',
                onBack: () => Navigator.of(context).pop(),
                actions: <Widget>[
                  if (manager.anyRunning)
                    TgActionBar.iconButton(
                      icon: Icons.stop_circle_outlined,
                      tooltip: '停止全部正在生成的 Bot',
                      onPressed: manager.stopAll,
                    ),
                  if (!manager.saving && bots.length < 8)
                    TgActionBar.iconButton(
                      icon: Icons.add_rounded,
                      tooltip: '创建独立 Bot 账号',
                      onPressed: () => _showCreateBotDialog(
                        context,
                        manager,
                        onOpenConversation: onOpenConversation,
                      ),
                    ),
                ],
              ),
              const Divider(),
              Expanded(
                child: bots.isEmpty
                    ? _CenteredMessage(
                        icon: Icons.smart_toy_outlined,
                        title: '创建你的独立 Bot 账号',
                        subtitle:
                            '每个 Bot 拥有独立的 Nostr 身份（npub/nsec），\n'
                            '可加好友、入小群并带有专属 BOT 标识，\n'
                            '支持防无限循环与本机直连离线对话。',
                        action: FilledButton.icon(
                          onPressed: manager.saving
                              ? null
                              : () => _showCreateBotDialog(
                                    context,
                                    manager,
                                    onOpenConversation: onOpenConversation,
                                  ),
                          icon: const Icon(Icons.add_rounded, size: 19),
                          label: const Text('创建独立 Bot 账号'),
                        ),
                      )
                    : Center(
                        child: ConstrainedBox(
                          constraints: const BoxConstraints(maxWidth: 680),
                          child: ListView(
                            padding: EdgeInsets.only(
                              top: 12,
                              bottom: 28 + bottomInset,
                            ),
                            children: <Widget>[
                              const TelegramSectionHeader(text: '独立 Bot 列表'),
                              TelegramTileGroup(
                                dividerIndent: 70,
                                children: <Widget>[
                                  for (final bot in bots)
                                    _BotListRow(
                                      bot: bot,
                                      running: manager.isRunning(bot.pubkeyHex),
                                      activity: manager.activityOf(
                                        bot.pubkeyHex,
                                      ),
                                      botError: manager.errorOf(bot.pubkeyHex),
                                      avatarCorners: prefs.avatarCorners,
                                      onOpenChat: onOpenConversation != null
                                          ? () => openChat(bot)
                                          : null,
                                      onTap: () => Navigator.of(context).push(
                                        MaterialPageRoute<void>(
                                          builder: (_) => BotDetailPage(
                                            manager: manager,
                                            botPubkey: bot.pubkeyHex,
                                            onOpenConversation:
                                                onOpenConversation,
                                          ),
                                        ),
                                      ),
                                    ),
                                ],
                              ),
                              const SizedBox(height: 10),
                              TelegramTileGroup(
                                children: <Widget>[
                                  TgSettingRow(
                                    icon: Icons.add_circle_outline_rounded,
                                    iconGradient: TgIconGradients.blue,
                                    title: '新建独立 Bot 账号',
                                    subtitle:
                                        '当前 ${bots.length} / 8 个（每个 Bot 独立密钥与模型配置）',
                                    onTap: manager.saving || bots.length >= 8
                                        ? null
                                        : () => _showCreateBotDialog(
                                              context,
                                              manager,
                                              onOpenConversation:
                                                  onOpenConversation,
                                            ),
                                  ),
                                ],
                              ),
                              const TgSectionFooter(
                                text:
                                    'Bot 私钥由本机加密保险箱独立保管，不进入聊天历史。'
                                    '协议层内置防循环保护，Bot 之间绝不会互相触发。',
                              ),
                            ],
                          ),
                        ),
                      ),
              ),
            ],
          ),
        );
      },
    );
  }
}

class _BotListRow extends StatelessWidget {
  const _BotListRow({
    required this.bot,
    required this.running,
    required this.activity,
    required this.botError,
    required this.avatarCorners,
    required this.onTap,
    this.onOpenChat,
  });

  final HostedBot bot;
  final bool running;
  final String? activity;
  final String? botError;
  final double avatarCorners;
  final VoidCallback onTap;
  final VoidCallback? onOpenChat;

  @override
  Widget build(BuildContext context) {
    final quotaText = bot.dailyLimit > 0
        ? '今日 ${bot.usedToday}/${bot.dailyLimit}'
        : '不限额度';
    final statusLine = botError ??
        activity ??
        (running
            ? '正在生成回复…'
            : (bot.enabled
                ? '运行中 · ${bot.accessMode.label} · $quotaText'
                : '已暂停 · ${_shortNpub(bot.npub)}'));
    final subColor = botError != null
        ? TelegramColors.danger
        : (bot.enabled ? TelegramColors.online : null);

    return TgUserRow(
      leading: Stack(
        clipBehavior: Clip.none,
        children: <Widget>[
          TelegramAvatar(
            name: bot.name,
            size: 46,
            corners: avatarCorners,
            imagePath: bot.avatarPath,
          ),
          Positioned(
            right: -1,
            bottom: -1,
            child: Container(
              width: 13,
              height: 13,
              decoration: BoxDecoration(
                color: bot.enabled
                    ? TelegramColors.online
                    : TelegramColors.textMuted,
                shape: BoxShape.circle,
                border: Border.all(
                  color: TelegramColors.isDark
                      ? TelegramColors.bgHeader
                      : TelegramColors.bgSidebar,
                  width: 2,
                ),
              ),
            ),
          ),
        ],
      ),
      title: bot.name,
      titleWidget: Row(
        children: <Widget>[
          Flexible(
            child: Text(
              bot.name,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(
                fontSize: 16,
                fontWeight: FontWeight.w600,
                color: TelegramColors.textPrimary,
              ),
            ),
          ),
          const SizedBox(width: 6),
          const TgBotBadge(compact: true),
        ],
      ),
      subtitle: statusLine,
      subtitleColor: subColor,
      trailing: Row(
        mainAxisSize: MainAxisSize.min,
        children: <Widget>[
          if (onOpenChat != null)
            IconButton(
              tooltip: '打开与 Bot 的私聊',
              icon: Icon(
                Icons.chat_bubble_outline_rounded,
                size: 20,
                color: TelegramColors.accent,
              ),
              onPressed: onOpenChat,
            ),
          Icon(
            Icons.chevron_right_rounded,
            size: 20,
            color: TelegramColors.textMuted,
          ),
        ],
      ),
      onTap: onTap,
    );
  }
}

class _BotStateScaffold extends StatelessWidget {
  const _BotStateScaffold({required this.topInset, required this.child});

  final double topInset;
  final Widget child;

  @override
  Widget build(BuildContext context) => Scaffold(
        backgroundColor: TelegramColors.bgApp,
        body: Column(
          children: <Widget>[
            TgActionBar(
              topInset: topInset,
              title: '我的 Bot',
              onBack: () => Navigator.of(context).pop(),
            ),
            const Divider(),
            Expanded(child: child),
          ],
        ),
      );
}

class _CenteredMessage extends StatelessWidget {
  const _CenteredMessage({
    required this.icon,
    required this.title,
    required this.subtitle,
    this.iconColor,
    this.action,
  });

  final IconData icon;
  final String title;
  final String subtitle;
  final Color? iconColor;
  final Widget? action;

  @override
  Widget build(BuildContext context) => Center(
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 32),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: <Widget>[
              Icon(icon, size: 46, color: iconColor ?? TelegramColors.accent),
              const SizedBox(height: 12),
              Text(
                title,
                style: TextStyle(
                  fontSize: 17,
                  fontWeight: FontWeight.w600,
                  color: TelegramColors.textPrimary,
                ),
              ),
              const SizedBox(height: 6),
              Text(
                subtitle,
                textAlign: TextAlign.center,
                style: TextStyle(
                  fontSize: 13.5,
                  height: 1.45,
                  color: TelegramColors.textSecondary,
                ),
              ),
              if (action != null) ...<Widget>[
                const SizedBox(height: 16),
                action!,
              ],
            ],
          ),
        ),
      );
}
