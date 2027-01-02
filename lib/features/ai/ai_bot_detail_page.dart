part of 'ai_page.dart';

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
                await manager.setBotAvatar(
                  bot.pubkeyHex,
                  '',
                  filePath: picked.path,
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
