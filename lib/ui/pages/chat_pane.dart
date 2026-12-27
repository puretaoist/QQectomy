/// Telegram 风格聊天面板（窄屏全屏滑入，宽屏/Windows 桌面常驻右栏）。
library;

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../api/echo_controller.dart';
import '../../api/echo_models.dart';
import '../prefs/ui_prefs.dart';
import '../theme/motion.dart';
import '../theme/telegram_theme.dart';
import '../widgets/chat_wallpaper.dart';
import '../widgets/message_bubble.dart';
import '../widgets/telegram_avatar.dart';
import '../widgets/tg_action_bar.dart';

class ChatPane extends ConsumerStatefulWidget {
  const ChatPane({
    super.key,
    required this.conversationId,
    this.onBack,
  });

  final String conversationId;
  final VoidCallback? onBack;

  @override
  ConsumerState<ChatPane> createState() => _ChatPaneState();
}

class _ChatPaneState extends ConsumerState<ChatPane> {
  final TextEditingController _input = TextEditingController();
  final ScrollController _scroll = ScrollController();
  PickedFileInfo? _pendingFile;
  bool _sending = false;
  bool _loadingOlder = false;
  bool _hasText = false;

  @override
  void initState() {
    super.initState();
    _input.addListener(() {
      final nonEmpty = _input.text.trim().isNotEmpty;
      if (nonEmpty != _hasText) setState(() => _hasText = nonEmpty);
    });
    WidgetsBinding.instance.addPostFrameCallback((_) {
      ref.read(echoControllerProvider).openConversation(widget.conversationId);
    });
  }

  @override
  void didUpdateWidget(covariant ChatPane oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.conversationId != widget.conversationId) {
      _pendingFile = null;
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (!mounted) return;
        ref
            .read(echoControllerProvider)
            .openConversation(widget.conversationId);
      });
    }
  }

  @override
  void dispose() {
    _input.dispose();
    _scroll.dispose();
    super.dispose();
  }

  EchoConversation? _findConv(EchoController ctrl) {
    for (final c in ctrl.conversations) {
      if (c.id == widget.conversationId) return c;
    }
    return null;
  }

  Future<void> _send() async {
    if (_sending) return;
    final text = _input.text.trim();
    final file = _pendingFile;
    if (text.isEmpty && file == null) return;
    final messenger = ScaffoldMessenger.of(context);
    setState(() => _sending = true);
    try {
      await ref.read(echoControllerProvider).sendMessage(
        conversationId: widget.conversationId,
        body: text,
        attachmentPath: file?.path,
        attachmentName: file?.name,
      );
      _input.clear();
      if (mounted) setState(() => _pendingFile = null);
      if (_scroll.hasClients) {
        _scroll.animateTo(
          _scroll.position.maxScrollExtent + 100,
          duration: Motion.normal,
          curve: Motion.enter,
        );
      }
    } on Object catch (e) {
      messenger.showSnackBar(SnackBar(content: Text('$e')));
    } finally {
      if (mounted) setState(() => _sending = false);
    }
  }

  Future<void> _pickFile() async {
    final info = await ref.read(echoControllerProvider).pickAttachment();
    if (info != null && mounted) {
      setState(() => _pendingFile = info);
    }
  }

  Future<void> _toggleVoiceRecord() async {
    final ctrl = ref.read(echoControllerProvider);
    final messenger = ScaffoldMessenger.of(context);
    try {
      if (!ctrl.isRecordingVoice) {
        await ctrl.startVoiceRecording();
      } else {
        final voice = await ctrl.stopVoiceRecording();
        if (voice != null && mounted) {
          setState(() => _pendingFile = voice);
        }
      }
    } on Object catch (e) {
      messenger.showSnackBar(SnackBar(content: Text('$e')));
    }
  }

  @override
  Widget build(BuildContext context) {
    applyThemePalette(ref);
    final prefs = ref.watch(uiPrefsProvider);
    final ctrl = ref.watch(echoControllerProvider);
    final conv = _findConv(ctrl);
    final msgs = ctrl.messagesOf(widget.conversationId);
    final topInset = MediaQuery.viewPaddingOf(context).top;
    final bottomInset = MediaQuery.viewPaddingOf(context).bottom;
    final showSend = _hasText || _pendingFile != null;

    return ColoredBox(
      color: TelegramColors.bgChat,
      child: Column(
        children: <Widget>[
          TgActionBar(
            topInset: topInset,
            onBack: widget.onBack,
            leading: TelegramAvatar(
              name: conv?.title ?? '对话',
              size: 40,
              corners: prefs.avatarCorners,
              isGroup: conv?.kind == ConversationKind.group,
            ),
            title: conv?.title ?? '对话',
            subtitle: conv == null
                ? null
                : '${conv.hasNostr ? "⚡Nostr" : ""}'
                      '${conv.hasNostr && conv.hasEmail ? " · " : ""}'
                      '${conv.hasEmail ? "✉️邮箱" : ""}'
                      '  (${conv.preferredRoute.label})',
            actions: <Widget>[
              if (conv != null)
                PopupMenuButton<RoutePreference>(
                  tooltip: '切换本会话发送通道',
                  icon: Icon(
                    Icons.alt_route,
                    color: TelegramColors.textSecondary,
                  ),
                  initialValue: conv.preferredRoute,
                  onSelected: (r) =>
                      ctrl.setRoutePreference(widget.conversationId, r),
                  itemBuilder: (_) => RoutePreference.values
                      .map(
                        (r) => PopupMenuItem<RoutePreference>(
                          value: r,
                          child: Text(r.label),
                        ),
                      )
                      .toList(),
                ),
            ],
          ),
          Container(height: 1, color: TelegramColors.divider),
          Expanded(
            child: ChatWallpaperBackground(
              wallpaperId: prefs.wallpaperId,
              child: msgs.isEmpty
                  ? Center(
                      child: Container(
                        padding: const EdgeInsets.symmetric(
                          horizontal: 16,
                          vertical: 10,
                        ),
                        decoration: BoxDecoration(
                          color: Colors.black.withValues(alpha: 0.25),
                          borderRadius: BorderRadius.circular(14),
                        ),
                        child: Text(
                          '暂无消息，输入内容开始加密对话',
                          style: TextStyle(
                            color: TelegramColors.textPrimary,
                            fontSize: 14,
                          ),
                        ),
                      ),
                    )
                  : ListView.builder(
                      controller: _scroll,
                      padding: const EdgeInsets.symmetric(vertical: 8),
                      itemCount: msgs.length + 1,
                      itemBuilder: (ctx, i) {
                        if (i == 0) {
                          return Center(
                            child: TextButton(
                              onPressed: _loadingOlder
                                  ? null
                                  : () async {
                                      final messenger = ScaffoldMessenger.of(
                                        context,
                                      );
                                      setState(() => _loadingOlder = true);
                                      final loaded = await ctrl
                                          .loadOlderMessages(
                                            widget.conversationId,
                                          );
                                      if (!mounted) return;
                                      setState(() => _loadingOlder = false);
                                      if (!loaded) {
                                        messenger.showSnackBar(
                                          const SnackBar(
                                            content: Text('已到最早一条本地记录'),
                                          ),
                                        );
                                      }
                                    },
                              child: Text(
                                _loadingOlder ? '加载中…' : '加载更早消息',
                                style: TextStyle(
                                  color: TelegramColors.textSecondary,
                                  fontSize: 13,
                                ),
                              ),
                            ),
                          );
                        }
                        final idx = i - 1;
                        final cur = msgs[idx];
                        final prev = idx > 0 ? msgs[idx - 1] : null;
                        final next = idx + 1 < msgs.length
                            ? msgs[idx + 1]
                            : null;
                        final showDateChip =
                            prev == null ||
                            !_sameDay(prev.createdAt, cur.createdAt);
                        final isFirst =
                            showDateChip ||
                            prev.senderId != cur.senderId ||
                            prev.outgoing != cur.outgoing ||
                            (cur.createdAt - prev.createdAt).abs() > 180;
                        final isLast =
                            next == null ||
                            !_sameDay(cur.createdAt, next.createdAt) ||
                            next.senderId != cur.senderId ||
                            next.outgoing != cur.outgoing ||
                            (next.createdAt - cur.createdAt).abs() > 180;

                        final bubble = MessageBubble(
                          message: cur,
                          showSender: conv?.kind == ConversationKind.group,
                          isFirst: isFirst,
                          isLast: isLast,
                          bubbleRadius: prefs.bubbleRadius,
                          avatarCorners: prefs.avatarCorners,
                          timeWithSeconds: prefs.timeWithSeconds,
                        );

                        if (!showDateChip) return bubble;
                        return Column(
                          mainAxisSize: MainAxisSize.min,
                          children: <Widget>[
                            _DateChip(unixSecs: cur.createdAt),
                            bubble,
                          ],
                        );
                      },
                    ),
            ),
          ),
          if (ctrl.isRecordingVoice)
            Container(
              padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 8),
              color: TelegramColors.danger.withValues(alpha: 0.16),
              child: Row(
                children: <Widget>[
                  Icon(Icons.mic, color: TelegramColors.danger, size: 18),
                  const SizedBox(width: 8),
                  Expanded(
                    child: Text(
                      '正在录制语音（AAC 32kbps）… 点击右侧停止',
                      style: TextStyle(
                        color: TelegramColors.textPrimary,
                        fontSize: 13.5,
                      ),
                    ),
                  ),
                  TextButton(
                    onPressed: () => ctrl.stopVoiceRecording(cancel: true),
                    child: const Text('取消'),
                  ),
                ],
              ),
            ),
          if (_pendingFile != null)
            Container(
              padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 7),
              color: TelegramColors.bgHeader,
              child: Row(
                children: <Widget>[
                  Icon(
                    Icons.mail_outline,
                    size: 18,
                    color: TelegramColors.accent,
                  ),
                  const SizedBox(width: 8),
                  Expanded(
                    child: Text(
                      '待发附件（自动走邮箱兜底）：${_pendingFile!.name}',
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        color: TelegramColors.textPrimary,
                        fontSize: 13.5,
                      ),
                    ),
                  ),
                  IconButton(
                    icon: Icon(
                      Icons.close,
                      size: 18,
                      color: TelegramColors.textSecondary,
                    ),
                    onPressed: () => setState(() => _pendingFile = null),
                  ),
                ],
              ),
            ),
          Container(
            decoration: BoxDecoration(
              color: TelegramColors.bgHeader,
              border: Border(
                top: BorderSide(color: TelegramColors.divider, width: 0.8),
              ),
            ),
            padding: EdgeInsets.fromLTRB(6, 6, 6, 6 + bottomInset),
            child: Row(
              crossAxisAlignment: CrossAxisAlignment.end,
              children: <Widget>[
                IconButton(
                  tooltip: '添加图片/视频/文件（自动走邮箱兜底）',
                  icon: Icon(
                    Icons.attach_file,
                    color: TelegramColors.textSecondary,
                  ),
                  onPressed: _pickFile,
                ),
                Expanded(
                  child: Container(
                    decoration: BoxDecoration(
                      color: TelegramColors.isDark
                          ? Colors.white.withValues(alpha: 0.06)
                          : Colors.black.withValues(alpha: 0.04),
                      borderRadius: BorderRadius.circular(
                        TelegramMetrics.inputRadius,
                      ),
                    ),
                    padding: const EdgeInsets.symmetric(horizontal: 14),
                    child: TextField(
                      controller: _input,
                      minLines: 1,
                      maxLines: 5,
                      cursorColor: TelegramColors.accent,
                      style: TextStyle(
                        color: TelegramColors.textPrimary,
                        fontSize: TelegramMetrics.fontBody,
                      ),
                      textInputAction: TextInputAction.send,
                      onSubmitted: (_) => _send(),
                      decoration: InputDecoration(
                        hintText: '消息',
                        hintStyle: TextStyle(color: TelegramColors.textMuted),
                        border: InputBorder.none,
                        isDense: true,
                        contentPadding: const EdgeInsets.symmetric(
                          vertical: 10,
                        ),
                      ),
                    ),
                  ),
                ),
                const SizedBox(width: 4),
                AnimatedSwitcher(
                  duration: Motion.fast,
                  transitionBuilder: (child, anim) =>
                      ScaleTransition(scale: anim, child: child),
                  child: showSend
                      ? IconButton(
                          key: const ValueKey<String>('btn-send'),
                          tooltip: '发送',
                          onPressed: _sending ? null : _send,
                          icon: _sending
                              ? const SizedBox(
                                  width: 18,
                                  height: 18,
                                  child: CircularProgressIndicator(
                                    strokeWidth: 2,
                                  ),
                                )
                              : Icon(
                                  Icons.send,
                                  color: TelegramColors.accent,
                                ),
                        )
                      : IconButton(
                          key: const ValueKey<String>('btn-mic'),
                          tooltip: ctrl.isRecordingVoice ? '停止录音' : '录制语音',
                          onPressed: _toggleVoiceRecord,
                          icon: Icon(
                            ctrl.isRecordingVoice
                                ? Icons.stop_circle
                                : Icons.mic_none,
                            color: ctrl.isRecordingVoice
                                ? TelegramColors.danger
                                : TelegramColors.textSecondary,
                          ),
                        ),
                ),
              ],
            ),
          ),
        ],
      ),
    );
  }

  static bool _sameDay(int a, int b) {
    final da = DateTime.fromMillisecondsSinceEpoch(a * 1000);
    final db = DateTime.fromMillisecondsSinceEpoch(b * 1000);
    return da.year == db.year && da.month == db.month && da.day == db.day;
  }
}

class _DateChip extends StatelessWidget {
  const _DateChip({required this.unixSecs});
  final int unixSecs;

  @override
  Widget build(BuildContext context) {
    final dt = DateTime.fromMillisecondsSinceEpoch(unixSecs * 1000);
    final now = DateTime.now();
    final String label;
    if (dt.year == now.year && dt.month == now.month && dt.day == now.day) {
      label = '今天';
    } else if (dt.year == now.year) {
      label = '${dt.month}月${dt.day}日';
    } else {
      label = '${dt.year}年${dt.month}月${dt.day}日';
    }
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 8),
      child: Center(
        child: Container(
          padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 3),
          decoration: BoxDecoration(
            color: TelegramColors.isDark
                ? Colors.black.withValues(alpha: 0.34)
                : Colors.black.withValues(alpha: 0.20),
            borderRadius: BorderRadius.circular(TelegramMetrics.dateChipRadius),
          ),
          child: Text(
            label,
            style: const TextStyle(
              color: Colors.white,
              fontSize: TelegramMetrics.fontDateChip,
              fontWeight: FontWeight.w500,
            ),
          ),
        ),
      ),
    );
  }
}
