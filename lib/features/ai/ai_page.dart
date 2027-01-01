import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../api/echo_models.dart';
import '../../ui/theme/telegram_theme.dart';
import '../../ui/widgets/telegram_list_item.dart';
import '../../ui/widgets/tg_action_bar.dart';
import 'ai_binding.dart';
import 'ai_models.dart';
import 'ai_session.dart';

Future<void> _clearBot(BuildContext context, BotSession bot) async {
  final recovering = !bot.ready;
  final ok = await showDialog<bool>(
    context: context,
    builder: (ctx) => AlertDialog(
      title: Text(recovering ? '重置无法读取的 Bot 配置？' : '清除本机 Bot 配置？'),
      content: const Text('停止自动回复，清除本账号在本机保存的 Bot 密钥、角色和授权列表。聊天消息和账号密钥不受影响。'),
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
    final session = ref.watch(botSessionProvider);
    return Scaffold(
      backgroundColor: TelegramColors.bgApp,
      body: SafeArea(
        child: Column(
          children: [
            TgActionBar(title: '我的 Bot', onBack: () => Navigator.pop(context)),
            Expanded(
              child: session == null
                  ? const Center(child: Text('请先解锁账号'))
                  : ListenableBuilder(
                      listenable: session,
                      builder: (_, _) => session.ready
                          ? _Editor(key: ObjectKey(session), bot: session)
                          : Center(
                              child: session.error == null
                                  ? const CircularProgressIndicator()
                                  : Column(
                                      mainAxisSize: MainAxisSize.min,
                                      children: [
                                        Text(session.error!),
                                        TextButton(
                                          onPressed: session.saving
                                              ? null
                                              : () =>
                                                    _clearBot(context, session),
                                          child: const Text('重置本机 Bot 配置'),
                                        ),
                                      ],
                                    ),
                            ),
                    ),
            ),
          ],
        ),
      ),
    );
  }
}

class _Editor extends StatefulWidget {
  final BotSession bot;
  const _Editor({super.key, required this.bot});

  @override
  State<_Editor> createState() => _EditorState();
}

class _EditorState extends State<_Editor> {
  BotSession get bot => widget.bot;
  late final _name = TextEditingController(text: bot.config.name);
  late final _role = TextEditingController(text: bot.config.role);
  late final _base = TextEditingController(text: bot.config.base);
  late final _model = TextEditingController(text: bot.config.model);
  late final _proxy = TextEditingController(text: bot.config.proxy);
  late final _seconds = TextEditingController(
    text: bot.config.seconds.toString(),
  );
  final _key = TextEditingController();
  late final _chats = {...bot.config.chats};
  late bool _enabled = bot.config.enabled;
  bool _forget = false;
  String? _notice;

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
    seconds: int.tryParse(_seconds.text) ?? 0,
    proxy: _proxy.text.trim(),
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
      setState(() => _notice = null);
      if (test) {
        final result = await bot.test(next);
        if (mounted) setState(() => _notice = '测试成功 · $result');
      } else {
        await bot.save(next);
        if (!mounted) return;
        _key.clear();
        setState(() {
          _forget = false;
          _notice = next.enabled ? '已启用，复制调用说明分享给好友' : '已保存，自动回复已关闭';
        });
      }
    } on AiFailure catch (e) {
      if (mounted) setState(() => _notice = e.message);
    }
  }

  Widget _field(
    TextEditingController field,
    String label, {
    String? hint,
    int lines = 1,
  }) {
    final secret = field == _key;
    return TextField(
      controller: field,
      obscureText: secret,
      enableSuggestions: false,
      autocorrect: false,
      enableIMEPersonalizedLearning: !secret,
      minLines: 1,
      maxLines: lines,
      onChanged: (s) {
        if (field == _base) {
          _key.clear();
          _forget = true;
        }
        if (_notice != null || field == _base) setState(() => _notice = null);
      },
      decoration: InputDecoration(
        labelText: label,
        hintText: hint,
        suffixIcon: secret && _keepKey
            ? IconButton(
                tooltip: '不再使用已存 Key',
                icon: const Icon(Icons.clear),
                onPressed: () => setState(() {
                  _forget = true;
                  _key.clear();
                }),
              )
            : null,
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final saved = bot.config;
    return Center(
      child: ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: 680),
        child: ListView(
          padding: const EdgeInsets.only(top: 8, bottom: 36),
          children: [
            TgCard(
              child: Column(
                children: [
                  ListTile(
                    contentPadding: EdgeInsets.zero,
                    leading: CircleAvatar(
                      backgroundColor: TelegramColors.accent,
                      child: const Icon(
                        Icons.smart_toy_outlined,
                        color: Colors.white,
                      ),
                    ),
                    title: Text(
                      saved.name.isEmpty ? '创建个人 Bot' : '@${saved.name}',
                    ),
                    subtitle: Text(
                      saved.enabled
                          ? '本机运行中 · ${saved.chats.length} 个会话'
                          : '自动回复未启用',
                    ),
                    trailing: bot.running
                        ? IconButton(
                            tooltip: '停止当前生成并清空队列',
                            onPressed: bot.stop,
                            icon: const Icon(Icons.stop_circle_outlined),
                          )
                        : null,
                  ),
                  if (saved.enabled)
                    Row(
                      children: [
                        TextButton.icon(
                          onPressed: () async {
                            final provider = saved.local
                                ? '本机模型'
                                : saved.endpoint.host;
                            await Clipboard.setData(
                              ClipboardData(
                                text:
                                    '我的 Bot 由 $provider 处理点名后的问题，请勿发送隐私信息。调用示例\n@${saved.name} 你好',
                              ),
                            );
                            if (mounted) setState(() => _notice = '调用说明已复制');
                          },
                          icon: const Icon(Icons.copy_rounded),
                          label: const Text('复制调用说明'),
                        ),
                        const Spacer(),
                        TextButton(
                          onPressed: bot.saving ? null : _pause,
                          child: const Text('立即停用'),
                        ),
                      ],
                    ),
                  if (bot.error != null || bot.activity != null)
                    Text(
                      bot.error ?? bot.activity!,
                      style: TextStyle(color: TelegramColors.textSecondary),
                    ),
                ],
              ),
            ),
            const TelegramSectionHeader(text: '身份'),
            TgCard(
              child: Column(
                children: [
                  _field(_name, 'Bot 名字', hint: '例如 小白'),
                  _field(_role, '角色设定（可选）', lines: 4, hint: '例如 你是群里的翻译助手'),
                ],
              ),
            ),
            const TgSectionFooter(
              text: '用 @名字 加空格和问题调用。仅处理新收到的点名文字，不读取历史、附件或其他聊天。每个账号在本机可设一个 Bot，不占群名额。',
            ),
            const TelegramSectionHeader(text: 'OpenAI 兼容模型'),
            TgCard(
              child: Column(
                children: [
                  _field(_base, '接口根地址', hint: 'http://127.0.0.1:11434/v1'),
                  _field(_model, '模型名称'),
                  _field(
                    _key,
                    _keepKey ? 'API Key（已加密保存，留空沿用）' : 'API Key（本机可留空）',
                  ),
                  _field(_proxy, 'HTTP 代理（选填）', hint: '127.0.0.1:8080'),
                  _field(_seconds, '请求超时（秒）'),
                  TextButton.icon(
                    onPressed: bot.running || bot.saving
                        ? null
                        : () => _submit(test: true),
                    icon: const Icon(Icons.network_check),
                    label: const Text('测试连接'),
                  ),
                ],
              ),
            ),
            const TgSectionFooter(
              text: '远程接口仅支持 HTTPS。密钥仅在本机加密保存，不进账号备份。更改地址需重填密钥。',
            ),
            TelegramSectionHeader(text: '允许调用的会话 · ${_chats.length}'),
            _ChatAccess(
              chats: _chats,
              toggle: (id) => setState(() {
                if (!_chats.remove(id)) _chats.add(id);
              }),
            ),
            const TgSectionFooter(
              text: '仅限双向好友和纯公钥群。群内所有现有成员都能点名调用。单人间隔 10 秒，每分钟最多 6 次。请只在一台设备启用，退出应用后无法回复。',
            ),
            SwitchListTile(
              title: const Text('启用自动回复'),
              subtitle: const Text('保存后生效'),
              value: _enabled,
              onChanged: (v) => setState(() => _enabled = v),
            ),
            if (_notice != null) TgSectionFooter(text: _notice!),
            Padding(
              padding: const EdgeInsets.all(16),
              child: FilledButton(
                onPressed: bot.saving ? null : () => _submit(),
                child: Text(bot.saving ? '正在保存…' : '保存 Bot'),
              ),
            ),
            if (saved.name.isNotEmpty)
              TextButton(
                onPressed: bot.saving ? null : () => _clearBot(context, bot),
                child: Text(
                  '清除 Bot 配置',
                  style: TextStyle(color: TelegramColors.danger),
                ),
              ),
          ],
        ),
      ),
    );
  }

  Future<void> _pause() async {
    try {
      await bot.save(
        AiConfig.fromJson({...bot.config.toJson(), 'enabled': false}),
      );
      if (mounted) {
        setState(() {
          _enabled = false;
          _notice = '自动回复已停用';
        });
      }
    } on AiFailure catch (e) {
      if (mounted) setState(() => _notice = e.message);
    }
  }
}

class _ChatAccess extends ConsumerWidget {
  final Set<String> chats;
  final ValueChanged<String> toggle;
  const _ChatAccess({required this.chats, required this.toggle});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final eligible = ref.watch(botChatsProvider);
    return TgCard(
      padding: EdgeInsets.zero,
      child: Column(
        children: [
          if (eligible.isEmpty) const ListTile(title: Text('暂无可用的好友或群聊')),
          for (final c in eligible)
            CheckboxListTile(
              value: chats.contains(c.id),
              title: Text(c.title),
              secondary: Icon(
                c.kind == ConversationKind.group
                    ? Icons.group_outlined
                    : Icons.person_outline,
              ),
              onChanged: (_) => toggle(c.id),
            ),
          for (final id in chats.where(
            (id) => !eligible.any((c) => c.id == id),
          ))
            CheckboxListTile(
              value: true,
              title: const Text('已不可用的会话（取消授权）'),
              onChanged: (_) => toggle(id),
            ),
        ],
      ),
    );
  }
}
