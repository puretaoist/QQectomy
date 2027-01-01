/// Telegram `@BotFather` 风格多独立 Bot 账号管理与详情配置页：
/// - `BotPage`：列出当前账号创建的全部独立 Bot（支持创建新 Bot、一键私聊、查看状态与额度、保险箱损坏重置）；
/// - `BotDetailPage`：编辑单个独立 Bot 的身份、模型服务、访问权限/额度、展示可扫码添加的 Bot 二维码名片、安全导出 `nsec` 与删除。
library;

import 'dart:convert';

import 'package:file_selector/file_selector.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:qr_flutter/qr_flutter.dart';

import '../../api/avatar_processor.dart';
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

enum _NoticeTone { info, success, error }

class BotDetailPage extends ConsumerStatefulWidget {
  const BotDetailPage({
    super.key,
    required this.manager,
    required this.botPubkey,
    this.onOpenConversation,
  });

  final BotManager manager;
  final String botPubkey;
  final ValueChanged<String>? onOpenConversation;

  @override
  ConsumerState<BotDetailPage> createState() => _BotDetailPageState();
}

class _BotDetailPageState extends ConsumerState<BotDetailPage> {
  BotManager get manager => widget.manager;
  HostedBot? get _saved => manager.botByPubkey(widget.botPubkey);

  late final TextEditingController _name;
  late final TextEditingController _bio;
  late final TextEditingController _role;
  late final TextEditingController _base;
  late final TextEditingController _model;
  late final TextEditingController _proxy;
  late final TextEditingController _seconds;
  late final TextEditingController _dailyLimit;
  late final TextEditingController _perMinuteLimit;
  final TextEditingController _key = TextEditingController();

  late Set<String> _chats;
  late bool _enabled;
  late bool _contextEnabled;
  late BotAccessMode _accessMode;
  late bool _showAdvanced;
  bool _forget = false;
  bool _obscureKey = true;
  String? _notice;
  _NoticeTone _noticeTone = _NoticeTone.info;

  @override
  void initState() {
    super.initState();
    final initial = _saved ??
        HostedBot(
          pubkeyHex: widget.botPubkey,
          npub: widget.botPubkey,
          name: '',
        );
    _name = TextEditingController(text: initial.name);
    _bio = TextEditingController(text: initial.bio);
    _role = TextEditingController(text: initial.role);
    _base = TextEditingController(text: initial.base);
    final matched = AiProvider.match(initial.base);
    _model = TextEditingController(
      text: initial.model.isEmpty ? matched.model : initial.model,
    );
    _proxy = TextEditingController(text: initial.proxy);
    _seconds = TextEditingController(text: initial.seconds.toString());
    _dailyLimit = TextEditingController(text: initial.dailyLimit.toString());
    _perMinuteLimit = TextEditingController(
      text: initial.perMinuteLimit.toString(),
    );
    _chats = <String>{...initial.allowedChats};
    _enabled = initial.enabled;
    _contextEnabled = initial.contextEnabled;
    _accessMode = initial.accessMode;
    _showAdvanced = initial.proxy.isNotEmpty || initial.seconds != 90;
  }

  @override
  void dispose() {
    for (final c in <TextEditingController>[
      _name,
      _bio,
      _role,
      _base,
      _model,
      _key,
      _proxy,
      _seconds,
      _dailyLimit,
      _perMinuteLimit,
    ]) {
      c.dispose();
    }
    super.dispose();
  }

  AiProvider get _provider => AiProvider.match(_base.text);
  bool get _localPreset =>
      _provider == AiProvider.ollama || _provider == AiProvider.lmStudio;

  bool get _keepKey {
    final saved = _saved;
    return !_forget &&
        saved != null &&
        saved.key.isNotEmpty &&
        _base.text.trim() == saved.base;
  }

  void _setNotice(String? text, [_NoticeTone tone = _NoticeTone.info]) {
    setState(() {
      _notice = text;
      _noticeTone = tone;
    });
  }

  void _selectProvider(AiProvider next) {
    if (next == _provider) return;
    setState(() {
      _forget = true;
      _key.clear();
      _base.text = next.base;
      _model.text = next.model;
      _notice = null;
    });
  }

  HostedBot _readDraft(HostedBot saved) => saved.copyWith(
        name: _name.text.trim(),
        bio: _bio.text.trim(),
        role: _role.text.trim(),
        enabled: _enabled,
        contextEnabled: _contextEnabled,
        accessMode: _accessMode,
        allowedChats: Set<String>.unmodifiable(_chats),
        dailyLimit: int.tryParse(_dailyLimit.text.trim()) ?? -1,
        perMinuteLimit: int.tryParse(_perMinuteLimit.text.trim()) ?? -1,
        base: _base.text.trim(),
        model: _model.text.trim(),
        key: _keepKey && _key.text.isEmpty ? saved.key : _key.text.trim(),
        proxy: _localPreset ? '' : _proxy.text.trim(),
        seconds: int.tryParse(_seconds.text.trim()) ?? 0,
      );

  Future<void> _submit({bool test = false}) async {
    final saved = _saved;
    if (saved == null) return;
    final next = _readDraft(saved);
    try {
      next.validate(requireModel: test || next.enabled);
      final target = next.local ? '本机模型' : next.toAiConfig().endpoint.host;
      if (test || next.enabled) {
        final ok = await showDialog<bool>(
          context: context,
          builder: (ctx) => AlertDialog(
            title: Text(test ? '测试 $target' : '启用独立 Bot「${next.name}」？'),
            content: Text(
              test
                  ? '将角色设定和“你好，请简短回应。”发送至 $target，可能消耗模型额度。'
                  : '访问权限：${next.accessMode.label}。'
                      '收到授权用户的私聊或群内「@${next.name} 问题」时，本机将通过 $target 生成回答，'
                      '并以该 Bot 的独立 npub 身份端到端加密回发（自动防 Bot 互触发）。'
                      '${next.contextEnabled ? '最近 30 分钟内最多 6 轮问答也会发给 $target，同群成员共享该群的 Bot 问答。' : ''}'
                      '提交给模型的内容超出聊天端到端加密范围。',
            ),
            actions: tgDialogActions(ctx, test ? '发送测试' : '保存并启用'),
          ),
        );
        if (!mounted || ok != true) return;
      }
      _setNotice(null);
      if (test) {
        final result = await manager.test(next);
        if (mounted) _setNotice('测试成功：$result', _NoticeTone.success);
      } else {
        await manager.saveBot(next);
        if (!mounted) return;
        _key.clear();
        setState(() {
          _forget = false;
          _notice = next.enabled ? '独立 Bot 已保存并上线' : '配置已保存（当前已暂停）';
          _noticeTone = _NoticeTone.success;
        });
        ScaffoldMessenger.of(context).showSnackBar(
          SnackBar(content: Text(next.enabled ? 'Bot 已启用' : 'Bot 配置已保存')),
        );
      }
    } on AiFailure catch (e) {
      if (mounted) _setNotice(e.message, _NoticeTone.error);
    }
  }

  Future<void> _clearContext() async {
    final ok = await showTgConfirmDialog(
      context,
      title: '清空此 Bot 的对话记忆？',
      content: '将停止生成并清空该 Bot 在所有私聊和群聊中的临时记忆。聊天记录和已提交给模型的内容不受影响。',
      confirmLabel: '清空',
      danger: true,
    );
    if (!mounted || !ok) return;
    try {
      await manager.clearContext(widget.botPubkey);
      if (mounted) _setNotice('对话记忆已清空', _NoticeTone.success);
    } on AiFailure catch (e) {
      if (mounted) _setNotice(e.message, _NoticeTone.error);
    }
  }

  Future<void> _pause() async {
    final saved = _saved;
    if (saved == null) return;
    try {
      await manager.saveBot(saved.copyWith(enabled: false));
      if (!mounted) return;
      setState(() {
        _enabled = false;
        _notice = '该 Bot 已暂停响应';
        _noticeTone = _NoticeTone.info;
      });
    } on AiFailure catch (e) {
      if (mounted) _setNotice(e.message, _NoticeTone.error);
    }
  }

  Future<void> _pickProvider() async {
    if (manager.isRunning(widget.botPubkey) || manager.saving) return;
    final picked = await showGlassSheet<AiProvider>(
      context: context,
      isScrollControlled: true,
      builder: (_) => _ProviderPickerSheet(current: _provider),
    );
    if (picked != null && mounted) _selectProvider(picked);
  }

  Future<void> _pickAccessMode() async {
    if (manager.saving) return;
    final picked = await showGlassSheet<BotAccessMode>(
      context: context,
      builder: (ctx) => ListView(
        shrinkWrap: true,
        children: <Widget>[
          Padding(
            padding: const EdgeInsets.fromLTRB(16, 4, 16, 8),
            child: Text(
              '谁可以触发此 Bot',
              style: TextStyle(
                fontSize: 16.5,
                fontWeight: FontWeight.w600,
                color: TelegramColors.textPrimary,
              ),
            ),
          ),
          for (final mode in BotAccessMode.values)
            ListTile(
              title: Text(
                mode.label,
                style: TextStyle(
                  fontWeight:
                      mode == _accessMode ? FontWeight.w600 : FontWeight.w400,
                  color: mode == _accessMode
                      ? TelegramColors.accent
                      : TelegramColors.textPrimary,
                ),
              ),
              subtitle: Text(
                mode.description,
                style: TextStyle(
                  fontSize: 12.5,
                  color: TelegramColors.textSecondary,
                ),
              ),
              trailing: mode == _accessMode
                  ? Icon(Icons.check_rounded, color: TelegramColors.accent)
                  : null,
              onTap: () => Navigator.pop(ctx, mode),
            ),
          const SizedBox(height: 10),
        ],
      ),
    );
    if (picked != null && mounted) {
      setState(() => _accessMode = picked);
    }
  }

  Future<void> _showBotCardDialog(HostedBot bot) async {
    await showDialog<void>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: Row(
          children: <Widget>[
            Flexible(
              child: Text(
                bot.name,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
              ),
            ),
            const SizedBox(width: 6),
            const TgBotBadge(compact: true),
          ],
        ),
        content: SizedBox(
          width: 280,
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: <Widget>[
              Container(
                padding: const EdgeInsets.all(12),
                decoration: BoxDecoration(
                  color: Colors.white,
                  borderRadius: BorderRadius.circular(14),
                ),
                child: QrImageView(
                  data: bot.npub,
                  size: 196,
                  backgroundColor: Colors.white,
                ),
              ),
              const SizedBox(height: 12),
              SelectableText(
                bot.npub,
                textAlign: TextAlign.center,
                style: TextStyle(
                  fontSize: 12,
                  fontFamily: 'monospace',
                  color: TelegramColors.textSecondary,
                ),
              ),
              const SizedBox(height: 8),
              Text(
                '好友添加此 npub 后可与该 Bot 私聊，或将其拉入加密小群后通过 @${bot.name} 提问。',
                textAlign: TextAlign.center,
                style: TextStyle(
                  fontSize: 12.5,
                  color: TelegramColors.textSecondary,
                ),
              ),
            ],
          ),
        ),
        actions: <Widget>[
          TextButton(
            onPressed: () => Navigator.pop(ctx),
            child: const Text('关闭'),
          ),
          FilledButton.icon(
            onPressed: () async {
              final messenger = ScaffoldMessenger.of(context);
              await Clipboard.setData(ClipboardData(text: bot.npub));
              if (!ctx.mounted) return;
              Navigator.pop(ctx);
              messenger.showSnackBar(
                const SnackBar(content: Text('已复制 Bot npub 地址')),
              );
            },
            icon: const Icon(Icons.copy_rounded, size: 16),
            label: const Text('复制 npub'),
          ),
        ],
      ),
    );
  }

  Future<void> _exportNsec(HostedBot bot, bool appLockEnabled) async {
    String? pin;
    if (appLockEnabled) {
      pin = await showTgPromptDialog(
        context,
        title: '验证应用锁 PIN',
        label: '输入应用锁 PIN 以导出 Bot 私钥',
        confirmLabel: '下一步',
        obscureText: true,
        keyboardType: TextInputType.number,
      );
      if (pin == null || !mounted) return;
    }
    final ok = await showDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: Text('导出「${bot.name}」的私钥 (nsec)？'),
        content: const Text(
          '持有该 nsec 即可完全接管此 Bot 账号身份。请勿在公共聊天中泄露，仅在需要迁移到其他设备时导出。',
        ),
        actions: tgDialogActions(ctx, '确认导出', danger: true),
      ),
    );
    if (ok != true || !mounted) return;
    try {
      final nsec = await manager.exportBotNsec(
        bot.pubkeyHex,
        confirm: true,
        pin: pin,
      );
      if (!mounted) return;
      await showDialog<void>(
        context: context,
        builder: (ctx) => AlertDialog(
          title: Text('${bot.name} 私钥 (nsec)'),
          content: SelectableText(
            nsec,
            style: const TextStyle(fontFamily: 'monospace', fontSize: 13),
          ),
          actions: <Widget>[
            TextButton(
              onPressed: () => Navigator.pop(ctx),
              child: const Text('关闭'),
            ),
            FilledButton.icon(
              onPressed: () async {
                final messenger = ScaffoldMessenger.of(context);
                await Clipboard.setData(ClipboardData(text: nsec));
                if (!ctx.mounted) return;
                Navigator.pop(ctx);
                messenger.showSnackBar(
                  const SnackBar(content: Text('已复制 Bot nsec，请妥善保管')),
                );
              },
              icon: const Icon(Icons.copy_rounded, size: 16),
              label: const Text('复制 nsec'),
            ),
          ],
        ),
      );
    } on AiFailure catch (e) {
      if (mounted) _setNotice(e.message, _NoticeTone.error);
    }
  }

  Future<void> _showBotAvatarActions(HostedBot bot) async {
    if (manager.saving) return;
    final messenger = ScaffoldMessenger.of(context);
    await showGlassSheet<void>(
      context: context,
      builder: (sheetCtx) => ListView(
        shrinkWrap: true,
        children: <Widget>[
          ListTile(
            leading: Icon(Icons.photo_library_outlined, color: TelegramColors.accent),
            title: Text(
              bot.avatarSha256 == null ? '从相册选择 Bot 头像' : '更换 Bot 头像',
              style: TextStyle(color: TelegramColors.textPrimary),
            ),
            subtitle: Text(
              '自动居中裁剪为 ≤28KB 方形 PNG，并同步给好友',
              style: TextStyle(color: TelegramColors.textSecondary, fontSize: 12.5),
            ),
            onTap: () async {
              Navigator.pop(sheetCtx);
              const group = XTypeGroup(
                label: '头像图片',
                extensions: <String>['png', 'jpg', 'jpeg', 'webp'],
              );
              final picked = await openFile(
                acceptedTypeGroups: const <XTypeGroup>[group],
              );
              if (picked == null || picked.path.isEmpty) return;
              try {
                final pngBytes = await normalizeAvatarFile(picked.path);
                await manager.setBotAvatar(
                  bot.pubkeyHex,
                  base64Encode(pngBytes),
                );
                if (mounted) {
                  _setNotice('Bot 头像已更新并同步给联系人', _NoticeTone.success);
                }
              } on Object catch (e) {
                messenger.showSnackBar(SnackBar(content: Text('$e')));
              }
            },
          ),
          if (bot.avatarSha256 != null)
            ListTile(
              leading: Icon(Icons.delete_outline_rounded, color: TelegramColors.danger),
              title: Text(
                '清除 Bot 头像',
                style: TextStyle(color: TelegramColors.danger),
              ),
              onTap: () async {
                Navigator.pop(sheetCtx);
                try {
                  await manager.clearBotAvatar(bot.pubkeyHex);
                  if (mounted) {
                    _setNotice('Bot 头像已清除', _NoticeTone.info);
                  }
                } on Object catch (e) {
                  messenger.showSnackBar(SnackBar(content: Text('$e')));
                }
              },
            ),
          const SizedBox(height: 8),
        ],
      ),
    );
  }

  Future<void> _deleteBot(HostedBot bot) async {
    final ok = await showDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: Text('删除独立 Bot「${bot.name}」？'),
        content: const Text(
          '将永久删除本机保管的该 Bot 私钥与模型配置（未导出 nsec 将无法找回该 Bot 身份）。已有聊天记录保留在本地。',
        ),
        actions: tgDialogActions(ctx, '永久删除', danger: true),
      ),
    );
    if (ok != true || !mounted) return;
    try {
      await manager.deleteBot(bot.pubkeyHex);
      if (mounted) Navigator.of(context).pop();
    } on AiFailure catch (e) {
      if (mounted) _setNotice(e.message, _NoticeTone.error);
    }
  }

  Widget _field(
    TextEditingController field,
    String label, {
    String? hint,
    String? prefixText,
    int minLines = 1,
    int maxLines = 1,
    TextInputType? keyboardType,
  }) {
    final secret = field == _key;
    return TextField(
      controller: field,
      obscureText: secret && _obscureKey,
      enableSuggestions: false,
      autocorrect: false,
      enableIMEPersonalizedLearning: !secret,
      keyboardType: keyboardType,
      minLines: minLines,
      maxLines: secret ? 1 : maxLines,
      style: TextStyle(fontSize: 15, color: TelegramColors.textPrimary),
      onChanged: (_) {
        if (field == _base) {
          _key.clear();
          _forget = true;
        }
        if (_notice != null || field == _base || field == _name) {
          setState(() => _notice = null);
        }
      },
      decoration: InputDecoration(
        labelText: label,
        hintText: hint,
        prefixText: prefixText,
        alignLabelWithHint: maxLines > 1,
        suffixIcon: secret
            ? Row(
                mainAxisSize: MainAxisSize.min,
                children: <Widget>[
                  if (_keepKey)
                    IconButton(
                      tooltip: '不再使用已存 Key',
                      icon: Icon(
                        Icons.close_rounded,
                        size: 18,
                        color: TelegramColors.textSecondary,
                      ),
                      onPressed: () => setState(() {
                        _forget = true;
                        _key.clear();
                      }),
                    ),
                  IconButton(
                    tooltip: _obscureKey ? '显示 Key' : '隐藏 Key',
                    icon: Icon(
                      _obscureKey
                          ? Icons.visibility_outlined
                          : Icons.visibility_off_outlined,
                      size: 19,
                      color: TelegramColors.textSecondary,
                    ),
                    onPressed: () => setState(() => _obscureKey = !_obscureKey),
                  ),
                ],
              )
            : null,
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    applyThemePalette(ref);
    final prefs = ref.watch(uiPrefsProvider);
    final eligible = ref.watch(botChatsProvider);
    final appLockEnabled = ref.watch(botAppLockEnabledProvider);
    final topInset = MediaQuery.viewPaddingOf(context).top;
    final bottomInset = MediaQuery.viewPaddingOf(context).bottom;

    return ListenableBuilder(
      listenable: manager,
      builder: (_, _) {
        final saved = _saved;
        if (saved == null) {
          return _BotStateScaffold(
            topInset: topInset,
            child: const _CenteredMessage(
              icon: Icons.smart_toy_outlined,
              title: '该 Bot 已被删除',
              subtitle: '请返回上一页查看其他 Bot。',
            ),
          );
        }

        final running = manager.isRunning(saved.pubkeyHex);
        final botError = manager.errorOf(saved.pubkeyHex);
        final botActivity = manager.activityOf(saved.pubkeyHex);
        final displayName =
            _name.text.trim().isNotEmpty ? _name.text.trim() : saved.name;
        final advancedSummary = <String>[
          '${_seconds.text.trim().isEmpty ? "90" : _seconds.text.trim()}s',
          if (!_localPreset)
            (_proxy.text.trim().isEmpty ? '直连' : _proxy.text.trim()),
        ].join(' · ');

        final bannerText = _notice ?? botError ?? botActivity;
        final bannerTone = _notice != null
            ? _noticeTone
            : botError != null
                ? _NoticeTone.error
                : _NoticeTone.info;

        void openDirectChat() {
          final cb = widget.onOpenConversation;
          if (cb == null) return;
          Navigator.of(context).pop();
          if (Navigator.of(context).canPop()) {
            Navigator.of(context).pop();
          }
          cb(saved.dmConversationId);
        }

        return Scaffold(
          backgroundColor: TelegramColors.bgApp,
          body: Column(
            children: <Widget>[
              TgActionBar(
                topInset: topInset,
                title: displayName,
                subtitle: saved.enabled
                    ? '独立 Bot · 今日 ${saved.usedToday}/${saved.dailyLimit > 0 ? saved.dailyLimit : "∞"}'
                    : '独立 Bot · 已暂停',
                onBack: () => Navigator.of(context).pop(),
                actions: <Widget>[
                  if (running)
                    TgActionBar.iconButton(
                      icon: Icons.stop_circle_outlined,
                      tooltip: '停止当前生成并清空队列',
                      onPressed: () => manager.stopBot(saved.pubkeyHex),
                    ),
                  if (manager.saving)
                    const Padding(
                      padding: EdgeInsets.symmetric(horizontal: 12),
                      child: SizedBox(
                        width: 18,
                        height: 18,
                        child: CircularProgressIndicator(strokeWidth: 2),
                      ),
                    )
                  else
                    TgActionBar.iconButton(
                      icon: Icons.check_rounded,
                      tooltip: '保存 Bot',
                      onPressed: () => _submit(),
                    ),
                ],
              ),
              const Divider(),
              Expanded(
                child: Center(
                  child: ConstrainedBox(
                    constraints: const BoxConstraints(maxWidth: 680),
                    child: ListView(
                      padding: EdgeInsets.only(
                        top: 16,
                        bottom: 28 + bottomInset,
                      ),
                      children: <Widget>[
                        _BotHeroHeader(
                          displayName: displayName,
                          npub: saved.npub,
                          avatarPath: saved.avatarPath,
                          enabled: saved.enabled,
                          running: running,
                          saving: manager.saving,
                          providerLabel: _provider.label,
                          avatarCorners: prefs.avatarCorners,
                          onEditAvatar: () => _showBotAvatarActions(saved),
                          onCopyNpub: () async {
                            await Clipboard.setData(
                              ClipboardData(text: saved.npub),
                            );
                            if (context.mounted) {
                              ScaffoldMessenger.of(context).showSnackBar(
                                const SnackBar(content: Text('已复制 Bot npub')),
                              );
                            }
                          },
                          onOpenChat: widget.onOpenConversation != null
                              ? openDirectChat
                              : null,
                          onShowQr: () => _showBotCardDialog(saved),
                          onTest: () => _submit(test: true),
                          onPause: saved.enabled ? _pause : null,
                          onStop: running
                              ? () => manager.stopBot(saved.pubkeyHex)
                              : null,
                        ),

                        if (bannerText != null) ...<Widget>[
                          const SizedBox(height: 12),
                          _StatusBanner(
                            text: bannerText,
                            tone: bannerTone,
                            onDismiss: _notice != null
                                ? () => _setNotice(null)
                                : null,
                          ),
                        ],

                        const SizedBox(height: 14),

                        // 1. 启用总开关
                        TelegramTileGroup(
                          children: <Widget>[
                            TgSettingRow(
                              icon: Icons.bolt_rounded,
                              iconGradient: _enabled
                                  ? TgIconGradients.green
                                  : TgIconGradients.gray,
                              title: '启用此 Bot',
                              subtitle: _enabled
                                  ? '在线监听 Nostr 与本机私聊/群聊触发'
                                  : '暂停时仅保存配置，不自动回复',
                              trailing: Switch(
                                value: _enabled,
                                onChanged: manager.saving
                                    ? null
                                    : (v) => setState(() => _enabled = v),
                              ),
                              onTap: manager.saving
                                  ? null
                                  : () => setState(() => _enabled = !_enabled),
                            ),
                          ],
                        ),

                        // 2. 身份与角色
                        const TelegramSectionHeader(text: '身份与角色'),
                        TgCard(
                          child: Column(
                            children: <Widget>[
                              _field(
                                _name,
                                'Bot 名字',
                                prefixText: '@',
                                hint: '例如 翻译助手',
                              ),
                              const SizedBox(height: 12),
                              _field(
                                _bio,
                                '简介（可选）',
                                hint: '例如 简洁精准的编程与翻译机器人',
                              ),
                              const SizedBox(height: 12),
                              _field(
                                _role,
                                '角色设定（系统提示词）',
                                minLines: 2,
                                maxLines: 4,
                                hint: '例如 你是一个专业、礼貌的群聊助手，回答尽量简短',
                              ),
                            ],
                          ),
                        ),
                        const TgSectionFooter(
                          text:
                              '私聊直接发文字触发；群聊遵循 Privacy Mode，仅响应「@名字 问题」或「/ask@名字 问题」。',
                        ),

                        // 3. 模型服务
                        const TelegramSectionHeader(text: '模型服务'),
                        TelegramTileGroup(
                          children: <Widget>[
                            TgSettingRow(
                              icon: Icons.hub_outlined,
                              iconGradient: TgIconGradients.blue,
                              title: '模型服务商',
                              subtitle:
                                  _localPreset ? '本机接口，无需 API Key，可离线对话' : null,
                              trailing: Row(
                                mainAxisSize: MainAxisSize.min,
                                children: <Widget>[
                                  ConstrainedBox(
                                    constraints: const BoxConstraints(
                                      maxWidth: 168,
                                    ),
                                    child: Text(
                                      _provider.label,
                                      maxLines: 1,
                                      overflow: TextOverflow.ellipsis,
                                      style: TextStyle(
                                        fontSize: 14.5,
                                        color: TelegramColors.accent,
                                      ),
                                    ),
                                  ),
                                  const SizedBox(width: 2),
                                  Icon(
                                    Icons.chevron_right_rounded,
                                    size: 20,
                                    color: TelegramColors.textMuted,
                                  ),
                                ],
                              ),
                              onTap: _pickProvider,
                            ),
                          ],
                        ),
                        const SizedBox(height: 10),
                        TgCard(
                          child: Column(
                            crossAxisAlignment: CrossAxisAlignment.stretch,
                            children: <Widget>[
                              _field(
                                _base,
                                '接口地址',
                                hint: 'https://example.com/v1',
                                keyboardType: TextInputType.url,
                              ),
                              const SizedBox(height: 12),
                              _field(
                                _model,
                                _provider == AiProvider.doubao
                                    ? '模型 ID 或接入点 ID'
                                    : '模型名称',
                                hint: '填写实际可用的模型 ID',
                              ),
                              const SizedBox(height: 12),
                              _field(
                                _key,
                                _keepKey
                                    ? 'API Key（已加密保存，留空沿用）'
                                    : (_localPreset
                                        ? 'API Key（本机可留空）'
                                        : 'API Key'),
                              ),
                            ],
                          ),
                        ),
                        const SizedBox(height: 10),
                        TelegramTileGroup(
                          children: <Widget>[
                            TgSettingRow(
                              icon: Icons.tune_rounded,
                              iconGradient: TgIconGradients.gray,
                              title: '高级网络设置',
                              subtitle: advancedSummary,
                              trailing: Icon(
                                _showAdvanced
                                    ? Icons.expand_less_rounded
                                    : Icons.expand_more_rounded,
                                size: 20,
                                color: TelegramColors.textMuted,
                              ),
                              onTap: () => setState(
                                () => _showAdvanced = !_showAdvanced,
                              ),
                            ),
                            if (_showAdvanced)
                              Padding(
                                padding: const EdgeInsets.fromLTRB(
                                  16,
                                  10,
                                  16,
                                  14,
                                ),
                                child: Column(
                                  children: <Widget>[
                                    if (!_localPreset) ...<Widget>[
                                      _field(
                                        _proxy,
                                        'HTTP 代理（选填）',
                                        hint: '127.0.0.1:7890',
                                        keyboardType: TextInputType.url,
                                      ),
                                      const SizedBox(height: 12),
                                    ],
                                    _field(
                                      _seconds,
                                      '请求超时（10～300 秒）',
                                      keyboardType: TextInputType.number,
                                    ),
                                  ],
                                ),
                              ),
                          ],
                        ),

                        // 4. 权限与额度控制
                        const TelegramSectionHeader(text: '访问权限与额度'),
                        TelegramTileGroup(
                          children: <Widget>[
                            TgSettingRow(
                              icon: Icons.shield_outlined,
                              iconGradient: TgIconGradients.orange,
                              title: '触发权限',
                              subtitle: _accessMode.description,
                              value: _accessMode.label,
                              onTap: _pickAccessMode,
                            ),
                            TgSettingRow(
                              icon: Icons.forum_outlined,
                              iconGradient: TgIconGradients.blue,
                              title: '多轮对话',
                              subtitle: '私聊按人记忆，同群共享对 Bot 的问答',
                              trailing: Switch(
                                value: _contextEnabled,
                                onChanged: manager.saving
                                    ? null
                                    : (v) =>
                                          setState(() => _contextEnabled = v),
                              ),
                              onTap: manager.saving
                                  ? null
                                  : () => setState(
                                      () => _contextEnabled = !_contextEnabled,
                                    ),
                            ),
                            if (saved.contextEnabled)
                              TgSettingRow(
                                icon: Icons.history_toggle_off_rounded,
                                iconGradient: TgIconGradients.gray,
                                title: '清空对话记忆',
                                subtitle: '仅保留最近 30 分钟内最多 6 轮，保存配置后清空',
                                onTap: manager.saving ? null : _clearContext,
                              ),
                          ],
                        ),
                        const SizedBox(height: 10),
                        TgCard(
                          child: Row(
                            children: <Widget>[
                              Expanded(
                                child: _field(
                                  _dailyLimit,
                                  '每日模型调用额度（0 不限）',
                                  keyboardType: TextInputType.number,
                                ),
                              ),
                              const SizedBox(width: 12),
                              Expanded(
                                child: _field(
                                  _perMinuteLimit,
                                  '每分钟限流/人',
                                  keyboardType: TextInputType.number,
                                ),
                              ),
                            ],
                          ),
                        ),
                        if (_accessMode == BotAccessMode.allowlist) ...<Widget>[
                          Padding(
                            padding: const EdgeInsets.fromLTRB(20, 12, 12, 2),
                            child: Row(
                              children: <Widget>[
                                Expanded(
                                  child: Text(
                                    '白名单会话 · ${_chats.length}',
                                    style: TextStyle(
                                      fontSize: 14,
                                      fontWeight: FontWeight.bold,
                                      color: TelegramColors.accent,
                                    ),
                                  ),
                                ),
                                if (eligible.length > 1)
                                  TextButton(
                                    onPressed: () => setState(() {
                                      final all = eligible.every(
                                        (c) => _chats.contains(c.id),
                                      );
                                      for (final c in eligible) {
                                        if (all) {
                                          _chats.remove(c.id);
                                        } else {
                                          _chats.add(c.id);
                                        }
                                      }
                                    }),
                                    child: Text(
                                      eligible.every(
                                        (c) => _chats.contains(c.id),
                                      )
                                          ? '取消全选'
                                          : '全选',
                                    ),
                                  ),
                              ],
                            ),
                          ),
                          _ChatAccessList(
                            eligible: eligible,
                            chats: _chats,
                            avatarCorners: prefs.avatarCorners,
                            onToggle: (id) => setState(() {
                              if (!_chats.remove(id)) _chats.add(id);
                            }),
                          ),
                        ],
                        const TgSectionFooter(
                          text:
                              '创建者本人始终可与自己的 Bot 对话。Bot 回复仅通过 Nostr 端到端加密发出，绝不触发邮箱发送，且自动屏蔽其他 Bot 防止无限循环。',
                        ),

                        // 5. 保存按钮
                        Padding(
                          padding: const EdgeInsets.fromLTRB(12, 16, 12, 8),
                          child: SizedBox(
                            height: 48,
                            child: FilledButton.icon(
                              onPressed:
                                  manager.saving ? null : () => _submit(),
                              style: FilledButton.styleFrom(
                                shape: RoundedRectangleBorder(
                                  borderRadius: BorderRadius.circular(14),
                                ),
                              ),
                              icon: manager.saving
                                  ? const SizedBox(
                                      width: 17,
                                      height: 17,
                                      child: CircularProgressIndicator(
                                        strokeWidth: 2,
                                        color: Colors.white,
                                      ),
                                    )
                                  : const Icon(Icons.check_rounded, size: 19),
                              label: Text(
                                manager.saving
                                    ? '正在保存…'
                                    : (_enabled ? '保存并启用 Bot' : '保存 Bot 配置'),
                                style: const TextStyle(
                                  fontSize: 15.5,
                                  fontWeight: FontWeight.w600,
                                ),
                              ),
                            ),
                          ),
                        ),

                        // 6. 账号密钥与危险操作
                        const TelegramSectionHeader(text: 'Bot 账号安全'),
                        TelegramTileGroup(
                          children: <Widget>[
                            TgSettingRow(
                              icon: Icons.key_outlined,
                              iconGradient: TgIconGradients.purple,
                              title: '导出 Bot 私钥 (nsec)',
                              subtitle: '仅在需要迁移 Bot 身份时使用，需二次确认',
                              onTap: manager.saving
                                  ? null
                                  : () => _exportNsec(saved, appLockEnabled),
                            ),
                            TgSettingRow(
                              icon: Icons.delete_outline_rounded,
                              danger: true,
                              title: '删除此 Bot 账号',
                              subtitle: '停止运行并移除本机保管的私钥与配置',
                              onTap: manager.saving
                                  ? null
                                  : () => _deleteBot(saved),
                            ),
                          ],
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

class _BotHeroHeader extends StatelessWidget {
  const _BotHeroHeader({
    required this.displayName,
    required this.npub,
    required this.enabled,
    required this.running,
    required this.saving,
    required this.providerLabel,
    required this.avatarCorners,
    required this.onEditAvatar,
    required this.onCopyNpub,
    required this.onShowQr,
    required this.onTest,
    this.avatarPath,
    this.onOpenChat,
    this.onPause,
    this.onStop,
  });

  final String displayName;
  final String npub;
  final String? avatarPath;
  final bool enabled;
  final bool running;
  final bool saving;
  final String providerLabel;
  final double avatarCorners;
  final VoidCallback onEditAvatar;
  final VoidCallback onCopyNpub;
  final VoidCallback onShowQr;
  final VoidCallback onTest;
  final VoidCallback? onOpenChat;
  final VoidCallback? onPause;
  final VoidCallback? onStop;

  @override
  Widget build(BuildContext context) {
    final statusLabel = running
        ? '正在生成回复…'
        : (enabled ? '运行中 · $providerLabel' : '已暂停 · $providerLabel');
    return Column(
      children: <Widget>[
        Tooltip(
          message: avatarPath == null ? '设置 Bot 头像' : '更换 Bot 头像',
          child: GestureDetector(
            onTap: saving ? null : onEditAvatar,
            child: Stack(
              clipBehavior: Clip.none,
              children: <Widget>[
                TelegramAvatar(
                  name: displayName.isEmpty ? 'Bot' : displayName,
                  size: 78,
                  corners: avatarCorners,
                  imagePath: avatarPath,
                ),
                Positioned(
                  right: -2,
                  bottom: -2,
                  child: Container(
                    width: 26,
                    height: 26,
                    decoration: BoxDecoration(
                      color: TelegramColors.accent,
                      shape: BoxShape.circle,
                      border: Border.all(
                        color: TelegramColors.bgApp,
                        width: 2.2,
                      ),
                    ),
                    child: const Icon(
                      Icons.photo_camera_outlined,
                      size: 13.5,
                      color: Colors.white,
                    ),
                  ),
                ),
              ],
            ),
          ),
        ),
        const SizedBox(height: 10),
        Row(
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            Flexible(
              child: Text(
                displayName.isEmpty ? '未命名 Bot' : displayName,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(
                  fontSize: 20,
                  fontWeight: FontWeight.w700,
                  color: TelegramColors.textPrimary,
                ),
              ),
            ),
            const SizedBox(width: 7),
            const TgBotBadge(),
          ],
        ),
        const SizedBox(height: 4),
        Text(
          statusLabel,
          style: TextStyle(
            fontSize: 13,
            color: enabled ? TelegramColors.online : TelegramColors.textSecondary,
          ),
        ),
        const SizedBox(height: 6),
        InkWell(
          onTap: onCopyNpub,
          borderRadius: BorderRadius.circular(12),
          child: Container(
            padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 4),
            decoration: BoxDecoration(
              color: TelegramColors.accent.withValues(alpha: 0.1),
              borderRadius: BorderRadius.circular(12),
            ),
            child: Row(
              mainAxisSize: MainAxisSize.min,
              children: <Widget>[
                Text(
                  _shortNpub(npub),
                  style: TextStyle(
                    fontSize: 12,
                    fontFamily: 'monospace',
                    color: TelegramColors.accent,
                  ),
                ),
                const SizedBox(width: 5),
                Icon(
                  Icons.copy_rounded,
                  size: 13,
                  color: TelegramColors.accent,
                ),
              ],
            ),
          ),
        ),
        const SizedBox(height: 14),
        Wrap(
          spacing: 12,
          runSpacing: 10,
          alignment: WrapAlignment.center,
          children: <Widget>[
            if (onOpenChat != null)
              _HeroActionPill(
                icon: Icons.chat_bubble_outline_rounded,
                label: '发消息',
                onTap: onOpenChat,
              ),
            _HeroActionPill(
              icon: Icons.qr_code_2_rounded,
              label: '名片码',
              onTap: onShowQr,
            ),
            _HeroActionPill(
              icon: Icons.science_outlined,
              label: '测试',
              onTap: saving || running ? null : onTest,
            ),
            if (onStop != null)
              _HeroActionPill(
                icon: Icons.stop_rounded,
                label: '停止',
                danger: true,
                onTap: onStop,
              )
            else if (onPause != null)
              _HeroActionPill(
                icon: Icons.pause_rounded,
                label: '暂停',
                onTap: saving ? null : onPause,
              ),
          ],
        ),
      ],
    );
  }
}

class _HeroActionPill extends StatelessWidget {
  const _HeroActionPill({
    required this.icon,
    required this.label,
    required this.onTap,
    this.danger = false,
  });

  final IconData icon;
  final String label;
  final VoidCallback? onTap;
  final bool danger;

  @override
  Widget build(BuildContext context) {
    final fg = onTap == null
        ? TelegramColors.textMuted
        : (danger ? TelegramColors.danger : TelegramColors.accent);
    final bg = TelegramColors.isDark
        ? TelegramColors.bgHeader
        : TelegramColors.bgSidebar;
    return Material(
      color: bg,
      borderRadius: BorderRadius.circular(14),
      child: InkWell(
        onTap: onTap,
        borderRadius: BorderRadius.circular(14),
        child: SizedBox(
          width: 74,
          height: 58,
          child: Column(
            mainAxisAlignment: MainAxisAlignment.center,
            children: <Widget>[
              Icon(icon, size: 21, color: fg),
              const SizedBox(height: 4),
              Text(
                label,
                style: TextStyle(
                  fontSize: 12,
                  fontWeight: FontWeight.w500,
                  color: fg,
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

class _StatusBanner extends StatelessWidget {
  const _StatusBanner({
    required this.text,
    required this.tone,
    this.onDismiss,
  });

  final String text;
  final _NoticeTone tone;
  final VoidCallback? onDismiss;

  @override
  Widget build(BuildContext context) {
    final (Color accent, IconData icon) = switch (tone) {
      _NoticeTone.success => (
          TelegramColors.online,
          Icons.check_circle_outline_rounded,
        ),
      _NoticeTone.error => (
          TelegramColors.danger,
          Icons.error_outline_rounded,
        ),
      _NoticeTone.info => (TelegramColors.accent, Icons.info_outline_rounded),
    };
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 12),
      child: Container(
        padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 10),
        decoration: BoxDecoration(
          color: accent.withValues(alpha: TelegramColors.isDark ? 0.18 : 0.11),
          borderRadius: BorderRadius.circular(13),
          border: Border.all(color: accent.withValues(alpha: 0.35), width: 0.7),
        ),
        child: Row(
          children: <Widget>[
            Icon(icon, size: 19, color: accent),
            const SizedBox(width: 10),
            Expanded(
              child: Text(
                text,
                style: TextStyle(
                  fontSize: 13.5,
                  height: 1.35,
                  color: TelegramColors.textPrimary,
                ),
              ),
            ),
            if (onDismiss != null)
              IconButton(
                tooltip: '关闭提示',
                visualDensity: VisualDensity.compact,
                icon: Icon(
                  Icons.close_rounded,
                  size: 16,
                  color: TelegramColors.textSecondary,
                ),
                onPressed: onDismiss,
              ),
          ],
        ),
      ),
    );
  }
}

class _ChatAccessList extends StatelessWidget {
  const _ChatAccessList({
    required this.eligible,
    required this.chats,
    required this.avatarCorners,
    required this.onToggle,
  });

  final List<EchoConversation> eligible;
  final Set<String> chats;
  final double avatarCorners;
  final ValueChanged<String> onToggle;

  @override
  Widget build(BuildContext context) {
    if (eligible.isEmpty) {
      return TgCard(
        child: Row(
          children: <Widget>[
            Icon(
              Icons.forum_outlined,
              size: 22,
              color: TelegramColors.textMuted,
            ),
            const SizedBox(width: 12),
            Expanded(
              child: Text(
                '暂无可加入白名单的双向加密好友或纯公钥小群。',
                style: TextStyle(
                  fontSize: 13.5,
                  color: TelegramColors.textSecondary,
                ),
              ),
            ),
          ],
        ),
      );
    }
    return TelegramTileGroup(
      dividerIndent: 70,
      children: <Widget>[
        for (final c in eligible)
          TgUserRow(
            compact: true,
            leading: TelegramAvatar(
              name: c.title,
              size: 40,
              corners: avatarCorners,
              isGroup: c.kind == ConversationKind.group,
              imagePath: c.avatarPath,
            ),
            title: c.title,
            subtitle: c.kind == ConversationKind.group
                ? '加密小群 · ${c.members.length} 位成员'
                : '双向加密私聊',
            trailing: Checkbox(
              value: chats.contains(c.id),
              onChanged: (_) => onToggle(c.id),
              activeColor: TelegramColors.accent,
              shape: RoundedRectangleBorder(
                borderRadius: BorderRadius.circular(5),
              ),
            ),
            onTap: () => onToggle(c.id),
          ),
      ],
    );
  }
}

class _ProviderPickerSheet extends StatelessWidget {
  const _ProviderPickerSheet({required this.current});

  final AiProvider current;

  static const List<AiProvider> _cloudProviders = <AiProvider>[
    AiProvider.openai,
    AiProvider.deepseek,
    AiProvider.qwen,
    AiProvider.kimi,
    AiProvider.glm,
    AiProvider.doubao,
    AiProvider.hunyuan,
    AiProvider.minimax,
    AiProvider.gemini,
    AiProvider.grok,
    AiProvider.mistral,
  ];

  static const List<AiProvider> _localProviders = <AiProvider>[
    AiProvider.ollama,
    AiProvider.lmStudio,
    AiProvider.custom,
  ];

  @override
  Widget build(BuildContext context) {
    Widget buildItem(AiProvider p) {
      final selected = p == current;
      final subtitle = p == AiProvider.custom
          ? '填写任意 OpenAI Chat Completions 或 Responses 地址'
          : (p.model.isNotEmpty ? '${p.base} · ${p.model}' : p.base);
      return ListTile(
        dense: true,
        title: Text(
          p.label,
          style: TextStyle(
            fontSize: 15,
            fontWeight: selected ? FontWeight.w600 : FontWeight.w400,
            color:
                selected ? TelegramColors.accent : TelegramColors.textPrimary,
          ),
        ),
        subtitle: Text(
          subtitle,
          maxLines: 1,
          overflow: TextOverflow.ellipsis,
          style: TextStyle(fontSize: 12, color: TelegramColors.textSecondary),
        ),
        trailing: selected
            ? Icon(Icons.check_rounded, color: TelegramColors.accent, size: 20)
            : null,
        onTap: () => Navigator.pop(context, p),
      );
    }

    return ConstrainedBox(
      constraints: BoxConstraints(
        maxHeight: MediaQuery.sizeOf(context).height * 0.72,
      ),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: <Widget>[
          Padding(
            padding: const EdgeInsets.fromLTRB(16, 2, 16, 8),
            child: Row(
              children: <Widget>[
                Expanded(
                  child: Text(
                    '选择模型服务商',
                    style: TextStyle(
                      fontSize: 17,
                      fontWeight: FontWeight.w600,
                      color: TelegramColors.textPrimary,
                    ),
                  ),
                ),
                Text(
                  '切换后需重新填 Key',
                  style: TextStyle(
                    fontSize: 12,
                    color: TelegramColors.textSecondary,
                  ),
                ),
              ],
            ),
          ),
          const Divider(),
          Flexible(
            child: ListView(
              shrinkWrap: true,
              children: <Widget>[
                const TelegramSectionHeader(text: '云端模型服务'),
                for (final p in _cloudProviders) buildItem(p),
                const TelegramSectionHeader(text: '本机与自定义接口'),
                for (final p in _localProviders) buildItem(p),
                const SizedBox(height: 12),
              ],
            ),
          ),
        ],
      ),
    );
  }
}
