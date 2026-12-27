import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../api/echo_controller.dart';
import '../../api/echo_models.dart';
import '../widgets/message_bubble.dart';

class ChatPage extends ConsumerStatefulWidget {
  final String conversationId;

  const ChatPage({super.key, required this.conversationId});

  @override
  ConsumerState<ChatPage> createState() => _ChatPageState();
}

class _ChatPageState extends ConsumerState<ChatPage> {
  final TextEditingController _input = TextEditingController();
  final ScrollController _scroll = ScrollController();
  PickedFileInfo? _pendingFile;
  bool _sending = false;
  bool _loadingOlder = false;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addPostFrameCallback((_) {
      ref.read(echoControllerProvider).openConversation(widget.conversationId);
    });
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
    setState(() => _sending = true);
    try {
      await ref.read(echoControllerProvider).sendMessage(
        conversationId: widget.conversationId,
        body: text,
        attachmentPath: file?.path,
        attachmentName: file?.name,
      );
      _input.clear();
      setState(() => _pendingFile = null);
      if (_scroll.hasClients) {
        _scroll.animateTo(
          _scroll.position.maxScrollExtent + 80,
          duration: const Duration(milliseconds: 180),
          curve: Curves.easeOut,
        );
      }
    } on Object catch (e) {
      if (!mounted) return;
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(content: Text('$e')),
      );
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
    final ctrl = ref.watch(echoControllerProvider);
    final conv = _findConv(ctrl);
    final msgs = ctrl.messagesOf(widget.conversationId);

    return Scaffold(
      appBar: AppBar(
        title: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: <Widget>[
            Text(conv?.title ?? '对话', style: const TextStyle(fontSize: 17)),
            if (conv != null)
              Text(
                conv.preferredRoute.label,
                style: Theme.of(context).textTheme.bodySmall,
              ),
          ],
        ),
        actions: <Widget>[
          if (conv != null)
            PopupMenuButton<RoutePreference>(
              tooltip: '切换本会话发送通道',
              icon: const Icon(Icons.alt_route),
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
      body: Column(
        children: <Widget>[
          Expanded(
            child: msgs.isEmpty
                ? const Center(child: Text('暂无消息，输入内容开始聊天'))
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
                                    final loaded = await ctrl.loadOlderMessages(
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
                            child: Text(_loadingOlder ? '加载中…' : '加载更早消息'),
                          ),
                        );
                      }
                      return MessageBubble(
                        message: msgs[i - 1],
                        showSender: conv?.kind == ConversationKind.group,
                      );
                    },
                  ),
          ),
          if (ctrl.isRecordingVoice)
            Container(
              padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 6),
              color: Colors.redAccent.withValues(alpha: 0.14),
              child: Row(
                children: <Widget>[
                  const Icon(Icons.mic, color: Colors.redAccent, size: 18),
                  const SizedBox(width: 8),
                  const Expanded(child: Text('正在录音（AAC 32kbps）… 点击右侧停止')),
                  TextButton(
                    onPressed: () => ctrl.stopVoiceRecording(cancel: true),
                    child: const Text('取消'),
                  ),
                ],
              ),
            ),
          if (_pendingFile != null)
            Container(
              padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 6),
              color: Theme.of(context).colorScheme.surfaceContainerHighest,
              child: Row(
                children: <Widget>[
                  const Icon(Icons.mail_outline, size: 18),
                  const SizedBox(width: 8),
                  Expanded(
                    child: Text(
                      '附件（自动走邮箱兜底）：${_pendingFile!.name}',
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                    ),
                  ),
                  IconButton(
                    icon: const Icon(Icons.close, size: 18),
                    onPressed: () => setState(() => _pendingFile = null),
                  ),
                ],
              ),
            ),
          SafeArea(
            top: false,
            child: Padding(
              padding: const EdgeInsets.fromLTRB(8, 6, 8, 8),
              child: Row(
                children: <Widget>[
                  IconButton(
                    tooltip: '添加图片/视频/文件（自动走邮箱兜底）',
                    icon: const Icon(Icons.attach_file),
                    onPressed: _pickFile,
                  ),
                  IconButton(
                    tooltip: ctrl.isRecordingVoice ? '停止录音' : '录制语音消息',
                    icon: Icon(
                      ctrl.isRecordingVoice ? Icons.stop_circle : Icons.mic_none,
                      color: ctrl.isRecordingVoice ? Colors.redAccent : null,
                    ),
                    onPressed: _toggleVoiceRecord,
                  ),
                  Expanded(
                    child: TextField(
                      controller: _input,
                      minLines: 1,
                      maxLines: 5,
                      textInputAction: TextInputAction.send,
                      onSubmitted: (_) => _send(),
                      decoration: const InputDecoration(
                        hintText: '输入消息…',
                        isDense: true,
                        border: OutlineInputBorder(
                          borderRadius: BorderRadius.all(Radius.circular(20)),
                        ),
                        contentPadding: EdgeInsets.symmetric(
                          horizontal: 14,
                          vertical: 10,
                        ),
                      ),
                    ),
                  ),
                  const SizedBox(width: 6),
                  IconButton.filled(
                    onPressed: _sending ? null : _send,
                    icon: _sending
                        ? const SizedBox(
                            width: 16,
                            height: 16,
                            child: CircularProgressIndicator(strokeWidth: 2),
                          )
                        : const Icon(Icons.send),
                  ),
                ],
              ),
            ),
          ),
        ],
      ),
    );
  }
}
