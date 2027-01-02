part of 'ai_page.dart';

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
