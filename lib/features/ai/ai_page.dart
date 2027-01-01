/// Telegram 风格个人 AI Bot 配置页（对齐 Telegram 设置页分组卡片、底部模型选择器与会话授权列表）。
library;

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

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

Future<void> _clearBot(BuildContext context, BotSession bot) async {
  final recovering = !bot.ready;
  final ok = await showDialog<bool>(
    context: context,
    builder: (ctx) => AlertDialog(
      title: Text(recovering ? '重置无法读取的 Bot 配置？' : '清除本机 Bot 配置？'),
      content: const Text(
        '停止自动回复，清除本账号在本机保存的 Bot 密钥、角色和授权列表。聊天消息和账号密钥不受影响。',
      ),
      actions: tgDialogActions(ctx, '清除', danger: true),
    ),
  );
  if (!context.mounted || ok != true) return;
  try {
    await bot.clear();
    if (!recovering && context.mounted) Navigator.pop(context);
  } on AiFailure catch (e) {
    if (context.mounted) {
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text(e.message)));
    }
  }
}

class BotPage extends ConsumerWidget {
  const BotPage({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    applyThemePalette(ref);
    final session = ref.watch(botSessionProvider);
    final topInset = MediaQuery.viewPaddingOf(context).top;

    if (session == null) {
      return _BotStateScaffold(
        topInset: topInset,
        child: _CenteredMessage(
          icon: Icons.lock_outline_rounded,
          title: '请先解锁账号',
          subtitle: '解锁当前账号后即可配置本机 AI Bot。',
        ),
      );
    }

    return ListenableBuilder(
      listenable: session,
      builder: (_, _) {
        if (session.ready) {
          return _BotEditor(key: ObjectKey(session), bot: session);
        }
        if (session.error == null) {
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
            title: '无法读取 Bot 配置',
            subtitle: session.error!,
            action: FilledButton.tonalIcon(
              onPressed: session.saving
                  ? null
                  : () => _clearBot(context, session),
              icon: const Icon(Icons.restart_alt_rounded, size: 18),
              label: const Text('重置本机 Bot 配置'),
            ),
          ),
        );
      },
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
            Container(height: 0.7, color: TelegramColors.divider),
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

class _BotEditor extends ConsumerStatefulWidget {
  const _BotEditor({super.key, required this.bot});
  final BotSession bot;

  @override
  ConsumerState<_BotEditor> createState() => _BotEditorState();
}

enum _NoticeTone { info, success, error }

class _BotEditorState extends ConsumerState<_BotEditor> {
  BotSession get bot => widget.bot;
  late final _name = TextEditingController(text: bot.config.name);
  late final _role = TextEditingController(text: bot.config.role);
  late final _base = TextEditingController(text: bot.config.base);
  late final _model = TextEditingController(
    text: bot.config.model.isEmpty ? _provider.model : bot.config.model,
  );
  late final _proxy = TextEditingController(text: bot.config.proxy);
  late final _seconds = TextEditingController(
    text: bot.config.seconds.toString(),
  );
  final _key = TextEditingController();
  late final _chats = <String>{...bot.config.chats};
  late bool _enabled = bot.config.enabled;
  late bool _showAdvanced =
      bot.config.proxy.isNotEmpty || bot.config.seconds != 90;
  bool _forget = false;
  bool _obscureKey = true;
  String? _notice;
  _NoticeTone _noticeTone = _NoticeTone.info;

  AiProvider get _provider => AiProvider.match(_base.text);
  bool get _localPreset =>
      _provider == AiProvider.ollama || _provider == AiProvider.lmStudio;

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

  @override
  void dispose() {
    for (final field in [_name, _role, _base, _model, _key, _proxy, _seconds]) {
      field.dispose();
    }
    super.dispose();
  }

  bool get _keepKey =>
      !_forget &&
      bot.config.key.isNotEmpty &&
      _base.text.trim() == bot.config.base;

  AiConfig _read() => AiConfig(
        name: _name.text.trim(),
        role: _role.text.trim(),
        model: _model.text.trim(),
        base: _base.text.trim(),
        key: _keepKey && _key.text.isEmpty ? bot.config.key : _key.text.trim(),
        seconds: int.tryParse(_seconds.text.trim()) ?? 0,
        proxy: _localPreset ? '' : _proxy.text.trim(),
        enabled: _enabled,
        chats: Set.unmodifiable(_chats),
      );

  Future<void> _submit({bool test = false}) async {
    final next = _read();
    try {
      next.validate();
      final target = next.local ? '本机模型' : next.endpoint.host;
      if (test || next.enabled) {
        final ok = await showDialog<bool>(
          context: context,
          builder: (ctx) => AlertDialog(
            title: Text(test ? '测试 $target' : '允许 Bot 自动回复？'),
            content: Text(
              test
                  ? '将角色设定和“你好，请简短回应。”发送至 $target，可能消耗模型额度。'
                  : '已选 ${next.chats.length} 个会话。其他人发送“@${next.name} 问题”时，'
                      '本机会把问题和角色设定发给 $target，消耗你的额度，并以你的身份自动回复原会话。'
                      '群内所有人均可看到回答。请先告知参与者，提交给模型的内容超出聊天端到端加密范围。',
            ),
            actions: tgDialogActions(ctx, test ? '发送测试' : '保存并启用'),
          ),
        );
        if (!mounted || ok != true) return;
      }
      _setNotice(null);
      if (test) {
        final result = await bot.test(next);
        if (mounted) _setNotice('测试成功：$result', _NoticeTone.success);
      } else {
        await bot.save(next);
        if (!mounted) return;
        _key.clear();
        setState(() {
          _forget = false;
          _notice = next.enabled ? '已保存并启用，可复制调用说明分享给好友' : '已保存，自动回复已关闭';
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

  Future<void> _pause() async {
    try {
      await bot.save(
        AiConfig.fromJson(<String, dynamic>{
          ...bot.config.toJson(),
          'enabled': false,
        }),
      );
      if (!mounted) return;
      setState(() {
        _enabled = false;
        _notice = '自动回复已停用';
        _noticeTone = _NoticeTone.info;
      });
      ScaffoldMessenger.of(context)
          .showSnackBar(const SnackBar(content: Text('自动回复已停用')));
    } on AiFailure catch (e) {
      if (mounted) _setNotice(e.message, _NoticeTone.error);
    }
  }

  Future<void> _copyUsage() async {
    final saved = bot.config;
    if (!saved.enabled) return;
    final provider = saved.local ? '本机模型' : saved.endpoint.host;
    await Clipboard.setData(
      ClipboardData(
        text:
            '我的 Bot 由 $provider 处理点名后的问题，请勿发送隐私信息。调用示例：\n@${saved.name} 你好',
      ),
    );
    if (!mounted) return;
    _setNotice('调用说明已复制到剪贴板', _NoticeTone.success);
    ScaffoldMessenger.of(context)
        .showSnackBar(const SnackBar(content: Text('已复制 Bot 调用说明')));
  }

  Future<void> _pickProvider() async {
    if (bot.running || bot.saving) return;
    final picked = await showGlassSheet<AiProvider>(
      context: context,
      isScrollControlled: true,
      builder: (sheetCtx) => _ProviderPickerSheet(current: _provider),
    );
    if (picked != null && mounted) _selectProvider(picked);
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
    final saved = bot.config;
    final topInset = MediaQuery.viewPaddingOf(context).top;
    final bottomInset = MediaQuery.viewPaddingOf(context).bottom;
    final displayName = _name.text.trim().isNotEmpty
        ? _name.text.trim()
        : saved.name;
    final advancedSummary = <String>[
      '${_seconds.text.trim().isEmpty ? "90" : _seconds.text.trim()}s',
      if (!_localPreset)
        (_proxy.text.trim().isEmpty ? '直连' : _proxy.text.trim()),
    ].join(' · ');

    final bannerText = _notice ?? bot.error ?? bot.activity;
    final bannerTone = _notice != null
        ? _noticeTone
        : bot.error != null
            ? _NoticeTone.error
            : _NoticeTone.info;

    return Scaffold(
      backgroundColor: TelegramColors.bgApp,
      body: Column(
        children: <Widget>[
          TgActionBar(
            topInset: topInset,
            title: '我的 Bot',
            subtitle: saved.enabled
                ? '@${saved.name} · 本机运行中'
                : '本机客户端 AI 自动回复',
            onBack: () => Navigator.of(context).pop(),
            actions: <Widget>[
              if (bot.running)
                TgActionBar.iconButton(
                  icon: Icons.stop_circle_outlined,
                  tooltip: '停止当前生成并清空队列',
                  onPressed: bot.stop,
                ),
              if (bot.saving)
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
          Container(height: 0.7, color: TelegramColors.divider),
          Expanded(
            child: Center(
              child: ConstrainedBox(
                constraints: const BoxConstraints(maxWidth: 680),
                child: ListView(
                  padding: EdgeInsets.only(top: 16, bottom: 28 + bottomInset),
                  children: <Widget>[
                    // 1. Telegram 风格居中 Bot 头部名片与快捷操作
                    _BotHeroHeader(
                      displayName: displayName,
                      enabled: saved.enabled,
                      running: bot.running,
                      saving: bot.saving,
                      chatCount: saved.chats.length,
                      providerLabel: _provider.label,
                      avatarCorners: prefs.avatarCorners,
                      onTest: () => _submit(test: true),
                      onCopyUsage: saved.enabled ? _copyUsage : null,
                      onPause: saved.enabled ? _pause : null,
                      onStop: bot.running ? bot.stop : null,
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

                    // 2. 自动回复总开关
                    TelegramTileGroup(
                      children: <Widget>[
                        TgSettingRow(
                          icon: Icons.bolt_rounded,
                          iconGradient: _enabled
                              ? TgIconGradients.green
                              : TgIconGradients.gray,
                          title: '启用自动回复',
                          subtitle: _enabled
                              ? '保存后响应已选会话中的点名消息'
                              : '关闭时仅保存配置，不响应点名',
                          trailing: Switch(
                            value: _enabled,
                            onChanged: bot.saving
                                ? null
                                : (v) => setState(() => _enabled = v),
                          ),
                          onTap: bot.saving
                              ? null
                              : () => setState(() => _enabled = !_enabled),
                        ),
                      ],
                    ),

                    // 3. 身份与角色设定
                    const TelegramSectionHeader(text: '身份与角色'),
                    TgCard(
                      child: Column(
                        children: <Widget>[
                          _field(
                            _name,
                            'Bot 名字',
                            prefixText: '@',
                            hint: '例如 小白',
                          ),
                          const SizedBox(height: 12),
                          _field(
                            _role,
                            '角色设定（可选）',
                            minLines: 2,
                            maxLines: 4,
                            hint: '例如 你是群里的翻译与摘要助手，回答简洁明了',
                          ),
                        ],
                      ),
                    ),
                    const TgSectionFooter(
                      text:
                          '好友发送「@名字 问题」触发。仅发送点名后的单条文字，不读取历史、附件或其他聊天；不占用群人数名额。',
                    ),

                    // 4. 模型服务（Telegram 分组选择行 + 凭据表单 + 折叠高级网络）
                    const TelegramSectionHeader(text: '模型服务'),
                    TelegramTileGroup(
                      children: <Widget>[
                        TgSettingRow(
                          icon: Icons.hub_outlined,
                          iconGradient: TgIconGradients.blue,
                          title: '模型服务商',
                          subtitle: _localPreset ? '本机接口，无需 API Key' : null,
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
                          onTap: () =>
                              setState(() => _showAdvanced = !_showAdvanced),
                        ),
                        if (_showAdvanced)
                          Padding(
                            padding: const EdgeInsets.fromLTRB(16, 10, 16, 14),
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
                    const TgSectionFooter(
                      text:
                          '预设模型可按需修改。自定义地址默认走 Chat Completions，使用 Responses 请填以 /responses 结尾的完整地址。远程仅支持 HTTPS，密钥仅在本机加密存储，不进 .qqebackup 备份。',
                    ),

                    // 5. 允许调用的会话（真实头像 + 分组勾选 + 全选/清空）
                    Padding(
                      padding: const EdgeInsets.fromLTRB(20, 10, 12, 2),
                      child: Row(
                        children: <Widget>[
                          Expanded(
                            child: Text(
                              '允许调用的会话 · ${_chats.length}',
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
                                final allSelected = eligible.every(
                                  (c) => _chats.contains(c.id),
                                );
                                if (allSelected) {
                                  for (final c in eligible) {
                                    _chats.remove(c.id);
                                  }
                                } else {
                                  for (final c in eligible) {
                                    _chats.add(c.id);
                                  }
                                }
                              }),
                              style: TextButton.styleFrom(
                                visualDensity: VisualDensity.compact,
                                padding: const EdgeInsets.symmetric(
                                  horizontal: 10,
                                ),
                              ),
                              child: Text(
                                eligible.every((c) => _chats.contains(c.id))
                                    ? '取消全选'
                                    : '全选',
                                style: const TextStyle(fontSize: 13),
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
                    const TgSectionFooter(
                      text:
                          '仅限双向加密好友与纯公钥小群。单人间隔 10 秒、每分钟最多 6 次；请仅在一台设备启用，退出应用后无法回复。',
                    ),

                    // 6. 底部主操作按钮 + 危险操作分组
                    Padding(
                      padding: const EdgeInsets.fromLTRB(12, 16, 12, 8),
                      child: SizedBox(
                        height: 48,
                        child: FilledButton.icon(
                          onPressed: bot.saving ? null : () => _submit(),
                          style: FilledButton.styleFrom(
                            shape: RoundedRectangleBorder(
                              borderRadius: BorderRadius.circular(14),
                            ),
                          ),
                          icon: bot.saving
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
                            bot.saving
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
                    if (saved.name.isNotEmpty) ...<Widget>[
                      const SizedBox(height: 8),
                      TelegramTileGroup(
                        children: <Widget>[
                          TgSettingRow(
                            icon: Icons.delete_outline_rounded,
                            danger: true,
                            title: '清除本机 Bot 配置',
                            subtitle: '移除已保存的 API Key、角色与授权列表',
                            onTap: bot.saving
                                ? null
                                : () => _clearBot(context, bot),
                          ),
                        ],
                      ),
                    ],
                  ],
                ),
              ),
            ),
          ),
        ],
      ),
    );
  }
}

class _BotHeroHeader extends StatelessWidget {
  const _BotHeroHeader({
    required this.displayName,
    required this.enabled,
    required this.running,
    required this.saving,
    required this.chatCount,
    required this.providerLabel,
    required this.avatarCorners,
    required this.onTest,
    this.onCopyUsage,
    this.onPause,
    this.onStop,
  });

  final String displayName;
  final bool enabled;
  final bool running;
  final bool saving;
  final int chatCount;
  final String providerLabel;
  final double avatarCorners;
  final VoidCallback onTest;
  final VoidCallback? onCopyUsage;
  final VoidCallback? onPause;
  final VoidCallback? onStop;

  @override
  Widget build(BuildContext context) {
    final radius = (avatarCorners * 72 / 56.0).clamp(16.0, 36.0);
    final statusColor = running
        ? TelegramColors.accent
        : enabled
            ? TelegramColors.online
            : TelegramColors.textSecondary;
    final statusText = running
        ? '正在生成回复…'
        : enabled
            ? '本机运行中 · $chatCount 个会话 · $providerLabel'
            : '自动回复未启用 · $providerLabel';

    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 16),
      child: Column(
        children: <Widget>[
          Stack(
            clipBehavior: Clip.none,
            children: <Widget>[
              Container(
                width: 72,
                height: 72,
                decoration: BoxDecoration(
                  borderRadius: BorderRadius.circular(radius),
                  gradient: LinearGradient(
                    begin: Alignment.topLeft,
                    end: Alignment.bottomRight,
                    colors: enabled
                        ? TgIconGradients.purple
                        : TgIconGradients.blue,
                  ),
                  boxShadow: <BoxShadow>[
                    BoxShadow(
                      color: (enabled
                              ? const Color(0xFF9F55DF)
                              : TelegramColors.accent)
                          .withValues(alpha: TelegramColors.isDark ? 0.28 : 0.22),
                      blurRadius: 16,
                      offset: const Offset(0, 6),
                    ),
                  ],
                ),
                child: const Icon(
                  Icons.smart_toy_rounded,
                  size: 36,
                  color: Colors.white,
                ),
              ),
              if (enabled || running)
                Positioned(
                  right: -2,
                  bottom: -2,
                  child: Container(
                    width: 22,
                    height: 22,
                    decoration: BoxDecoration(
                      color: running
                          ? TelegramColors.accent
                          : TelegramColors.online,
                      shape: BoxShape.circle,
                      border: Border.all(color: TelegramColors.bgApp, width: 2.5),
                    ),
                    child: running
                        ? const Padding(
                            padding: EdgeInsets.all(4),
                            child: CircularProgressIndicator(
                              strokeWidth: 2,
                              color: Colors.white,
                            ),
                          )
                        : const Icon(
                            Icons.check_rounded,
                            size: 12,
                            color: Colors.white,
                          ),
                  ),
                ),
            ],
          ),
          const SizedBox(height: 12),
          Text(
            displayName.isEmpty ? '创建个人 Bot' : '@$displayName',
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: TextStyle(
              fontSize: 21,
              fontWeight: FontWeight.w600,
              color: TelegramColors.textPrimary,
            ),
          ),
          const SizedBox(height: 6),
          Container(
            padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 3.5),
            decoration: BoxDecoration(
              color: statusColor.withValues(
                alpha: TelegramColors.isDark ? 0.16 : 0.10,
              ),
              borderRadius: BorderRadius.circular(999),
            ),
            child: Text(
              statusText,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(
                fontSize: 12.5,
                fontWeight: FontWeight.w500,
                color: statusColor,
              ),
            ),
          ),
          const SizedBox(height: 14),
          Wrap(
            alignment: WrapAlignment.center,
            spacing: 8,
            runSpacing: 8,
            children: <Widget>[
              TgButton(
                label: '测试连接',
                icon: Icons.network_check_rounded,
                dense: true,
                onPressed: running || saving ? null : onTest,
              ),
              if (onCopyUsage != null)
                TgButton(
                  label: '复制调用说明',
                  icon: Icons.copy_rounded,
                  dense: true,
                  onPressed: onCopyUsage,
                ),
              if (onStop != null)
                TgButton(
                  label: '停止生成',
                  icon: Icons.stop_circle_outlined,
                  dense: true,
                  onPressed: onStop,
                )
              else if (onPause != null)
                TgButton(
                  label: '立即停用',
                  icon: Icons.pause_circle_outline_rounded,
                  dense: true,
                  onPressed: saving ? null : onPause,
                ),
            ],
          ),
        ],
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
    final (color, icon) = switch (tone) {
      _NoticeTone.success => (
          TelegramColors.online,
          Icons.check_circle_outline_rounded,
        ),
      _NoticeTone.error => (
          TelegramColors.danger,
          Icons.error_outline_rounded,
        ),
      _NoticeTone.info => (
          TelegramColors.accent,
          Icons.info_outline_rounded,
        ),
    };
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 12),
      child: Container(
        padding: const EdgeInsets.fromLTRB(12, 10, 8, 10),
        decoration: BoxDecoration(
          color: color.withValues(alpha: TelegramColors.isDark ? 0.16 : 0.10),
          borderRadius: BorderRadius.circular(12),
          border: Border.all(
            color: color.withValues(alpha: 0.25),
            width: 0.8,
          ),
        ),
        child: Row(
          children: <Widget>[
            Icon(icon, size: 18, color: color),
            const SizedBox(width: 10),
            Expanded(
              child: Text(
                text,
                style: TextStyle(
                  fontSize: 13,
                  height: 1.4,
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
                  size: 17,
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
    final staleIds = chats
        .where((id) => !eligible.any((c) => c.id == id))
        .toList(growable: false);

    if (eligible.isEmpty && staleIds.isEmpty) {
      return TelegramTileGroup(
        divided: false,
        children: <Widget>[
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 18, vertical: 18),
            child: Row(
              children: <Widget>[
                Icon(
                  Icons.chat_bubble_outline_rounded,
                  size: 22,
                  color: TelegramColors.textMuted,
                ),
                const SizedBox(width: 12),
                Expanded(
                  child: Text(
                    '暂无可授权的双向好友或纯公钥群',
                    style: TextStyle(
                      fontSize: 14.5,
                      color: TelegramColors.textSecondary,
                    ),
                  ),
                ),
              ],
            ),
          ),
        ],
      );
    }

    return TelegramTileGroup(
      dividerIndent: 68,
      children: <Widget>[
        for (final c in eligible)
          InkWell(
            onTap: () => onToggle(c.id),
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 8),
              child: Row(
                children: <Widget>[
                  TelegramAvatar(
                    name: c.title,
                    size: 40,
                    corners: avatarCorners,
                    isGroup: c.kind == ConversationKind.group,
                    imagePath: c.avatarPath,
                  ),
                  const SizedBox(width: 12),
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      mainAxisSize: MainAxisSize.min,
                      children: <Widget>[
                        Text(
                          c.title,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: TextStyle(
                            fontSize: 15.5,
                            fontWeight: FontWeight.w500,
                            color: TelegramColors.textPrimary,
                          ),
                        ),
                        const SizedBox(height: 2),
                        Text(
                          c.kind == ConversationKind.group
                              ? '纯公钥加密群 · ${c.members.length} 人'
                              : '双向加密好友',
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: TextStyle(
                            fontSize: 12.5,
                            color: TelegramColors.textSecondary,
                          ),
                        ),
                      ],
                    ),
                  ),
                  Checkbox(
                    value: chats.contains(c.id),
                    onChanged: (_) => onToggle(c.id),
                  ),
                ],
              ),
            ),
          ),
        for (final id in staleIds)
          InkWell(
            onTap: () => onToggle(id),
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 10),
              child: Row(
                children: <Widget>[
                  CircleAvatar(
                    radius: 20,
                    backgroundColor: TelegramColors.danger.withValues(
                      alpha: 0.14,
                    ),
                    child: Icon(
                      Icons.link_off_rounded,
                      size: 19,
                      color: TelegramColors.danger,
                    ),
                  ),
                  const SizedBox(width: 12),
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      mainAxisSize: MainAxisSize.min,
                      children: <Widget>[
                        Text(
                          '已不可用的会话',
                          style: TextStyle(
                            fontSize: 15,
                            color: TelegramColors.textPrimary,
                          ),
                        ),
                        const SizedBox(height: 2),
                        Text(
                          '点击取消授权',
                          style: TextStyle(
                            fontSize: 12.5,
                            color: TelegramColors.danger,
                          ),
                        ),
                      ],
                    ),
                  ),
                  Checkbox(
                    value: true,
                    onChanged: (_) => onToggle(id),
                  ),
                ],
              ),
            ),
          ),
      ],
    );
  }
}

class _ProviderPickerSheet extends StatelessWidget {
  const _ProviderPickerSheet({required this.current});

  final AiProvider current;

  static const _groups = <({String title, List<AiProvider> items})>[
    (
      title: '国内模型',
      items: <AiProvider>[
        AiProvider.deepseek,
        AiProvider.qwen,
        AiProvider.kimi,
        AiProvider.glm,
        AiProvider.doubao,
        AiProvider.hunyuan,
        AiProvider.minimax,
      ],
    ),
    (
      title: '海外模型',
      items: <AiProvider>[
        AiProvider.openai,
        AiProvider.gemini,
        AiProvider.grok,
        AiProvider.mistral,
      ],
    ),
    (
      title: '本机免费（无需 Key）',
      items: <AiProvider>[
        AiProvider.ollama,
        AiProvider.lmStudio,
      ],
    ),
    (
      title: '自定义',
      items: <AiProvider>[AiProvider.custom],
    ),
  ];

  static String _subtitleFor(AiProvider p) {
    if (p == AiProvider.custom) return '手动填写 OpenAI 兼容或 /responses 地址';
    final uri = Uri.tryParse(p.base);
    final host = uri?.host ?? p.base;
    return p.model.isEmpty ? host : '$host · ${p.model}';
  }

  @override
  Widget build(BuildContext context) => ConstrainedBox(
        constraints: BoxConstraints(
          maxHeight: MediaQuery.sizeOf(context).height * 0.72,
        ),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: <Widget>[
            Padding(
              padding: const EdgeInsets.fromLTRB(20, 0, 20, 8),
              child: Text(
                '选择模型服务商',
                style: TextStyle(
                  fontSize: 17,
                  fontWeight: FontWeight.w600,
                  color: TelegramColors.textPrimary,
                ),
              ),
            ),
            Container(height: 0.7, color: TelegramColors.divider),
            Flexible(
              child: ListView(
                shrinkWrap: true,
                padding: const EdgeInsets.only(bottom: 16),
                children: <Widget>[
                  for (final group in _groups) ...<Widget>[
                    TelegramSectionHeader(text: group.title),
                    for (final p in group.items)
                      ListTile(
                        dense: true,
                        contentPadding: const EdgeInsets.symmetric(
                          horizontal: 20,
                        ),
                        title: Text(
                          p.label,
                          style: TextStyle(
                            fontSize: 15,
                            fontWeight: p == current
                                ? FontWeight.w600
                                : FontWeight.w400,
                            color: p == current
                                ? TelegramColors.accent
                                : TelegramColors.textPrimary,
                          ),
                        ),
                        subtitle: Text(
                          _subtitleFor(p),
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: TextStyle(
                            fontSize: 12.5,
                            color: TelegramColors.textSecondary,
                          ),
                        ),
                        trailing: p == current
                            ? Icon(
                                Icons.check_rounded,
                                size: 20,
                                color: TelegramColors.accent,
                              )
                            : null,
                        onTap: () => Navigator.of(context).pop(p),
                      ),
                  ],
                ],
              ),
            ),
          ],
        ),
      );
}
