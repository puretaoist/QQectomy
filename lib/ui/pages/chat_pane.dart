/// Telegram 13 风格聊天面板：
/// - 全屏壁纸铺底 + 悬浮三胶囊毛玻璃顶栏（支持原地变形搜索）+ 悬浮毛玻璃胶囊输入栏
/// - 反向 ListView（始终稳停最新消息，上滑自动分页加载更早记录）
/// - 新消息 250ms TG 弹性入场 + 毛玻璃「跳到底部」圆钮 + 单击气泡毛玻璃操作浮层
library;

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../api/echo_controller.dart';
import '../../api/echo_models.dart';
import '../prefs/ui_prefs.dart';
import '../theme/telegram_theme.dart';
import '../widgets/chat_wallpaper.dart';
import '../widgets/glass_surface.dart';
import '../widgets/message_action_popup.dart';
import '../widgets/message_bubble.dart';
import '../widgets/telegram_avatar.dart';
import '../widgets/tg_animations.dart';
import '../widgets/tg_chat_header.dart';
import '../widgets/tg_chat_input_bar.dart';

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
  final _composerKey = GlobalKey();
  double? _composerHeight;

  void _measureComposer() {
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      final height = _composerKey.currentContext?.size?.height;
      if (height != null && height != _composerHeight) {
        setState(() => _composerHeight = height);
      }
    });
  }
  final TextEditingController _searchCtl = TextEditingController();
  final FocusNode _searchFocus = FocusNode();
  final ScrollController _scroll = ScrollController();

  PickedFileInfo? _pendingFile;
  bool _sending = false;
  bool _loadingOlder = false;
  bool _noMoreOlder = false;
  bool _hasText = false;
  bool _atBottom = true;
  bool _searching = false;
  String _searchQuery = '';

  /// 已展示过的消息 ID，避免翻历史时反复播放入场动画。
  final Set<String> _seenIds = <String>{};

  @override
  void initState() {
    super.initState();
    _measureComposer();
    _input.addListener(() {
      final nonEmpty = _input.text.trim().isNotEmpty;
      if (nonEmpty != _hasText) setState(() => _hasText = nonEmpty);
    });
    _scroll.addListener(_onScroll);
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      ref.read(echoControllerProvider).openConversation(widget.conversationId);
    });
  }

  @override
  void didUpdateWidget(covariant ChatPane oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.conversationId != widget.conversationId) {
      _pendingFile = null;
      _noMoreOlder = false;
      _searching = false;
      _searchQuery = '';
      _searchCtl.clear();
      _seenIds.clear();
      _atBottom = true;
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
    _scroll.removeListener(_onScroll);
    _scroll.dispose();
    _input.dispose();
    _searchCtl.dispose();
    _searchFocus.dispose();
    super.dispose();
  }

  void _onScroll() {
    if (!_scroll.hasClients) return;
    final pos = _scroll.position;
    final atBottom = pos.pixels <= 110;
    if (atBottom != _atBottom) {
      setState(() => _atBottom = atBottom);
    }
    // 反向列表顶端（maxScrollExtent）即更早的历史消息：靠近时自动静默加载
    if (!_loadingOlder &&
        !_noMoreOlder &&
        pos.maxScrollExtent > 0 &&
        pos.pixels >= pos.maxScrollExtent - 160) {
      _loadOlder();
    }
  }

  Future<void> _loadOlder() async {
    if (_loadingOlder || _noMoreOlder) return;
    setState(() => _loadingOlder = true);
    final loaded = await ref
        .read(echoControllerProvider)
        .loadOlderMessages(widget.conversationId);
    if (!mounted) return;
    setState(() {
      _loadingOlder = false;
      if (!loaded) _noMoreOlder = true;
    });
  }

  void _jumpToLatest() {
    if (!_scroll.hasClients) return;
    _scroll.animateTo(
      0,
      duration: const Duration(milliseconds: 280),
      curve: Curves.easeOutCubic,
    );
  }

  EchoConversation? _findConv(EchoController ctrl) {
    for (final c in ctrl.conversations) {
      if (c.id == widget.conversationId) return c;
    }
    return null;
  }

  bool _shouldAnimate(EchoMessage m) {
    if (_seenIds.contains(m.id)) return false;
    _seenIds.add(m.id);
    if (_seenIds.length > 400) _seenIds.remove(_seenIds.first);
    final nowSec = DateTime.now().millisecondsSinceEpoch ~/ 1000;
    return (nowSec - m.createdAt).abs() <= 8;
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
      _jumpToLatest();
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

  void _openBubbleMenu(
    BuildContext bubbleCtx,
    EchoMessage msg,
    EchoController ctrl,
  ) {
    final box = bubbleCtx.findRenderObject() as RenderBox?;
    if (box == null || !box.hasSize) return;
    final topLeft = box.localToGlobal(Offset.zero);
    final anchor = topLeft & box.size;
    final messenger = ScaffoldMessenger.of(context);

    final actions = <TgPopupAction>[
      if (msg.body.trim().isNotEmpty)
        TgPopupAction(
          icon: Icons.copy_rounded,
          label: '复制文字',
          onTap: () {
            Clipboard.setData(ClipboardData(text: msg.body));
            messenger.showSnackBar(const SnackBar(content: Text('已复制消息文本')));
          },
        ),
      if (msg.status == MessageStatus.failed)
        TgPopupAction(
          icon: Icons.refresh_rounded,
          label: '重新发送',
          onTap: () async {
            try {
              await ctrl.sendMessage(
                conversationId: widget.conversationId,
                body: msg.body,
                attachmentPath: msg.attachmentPath,
                attachmentName: msg.attachmentName,
              );
            } on Object catch (e) {
              messenger.showSnackBar(SnackBar(content: Text('$e')));
            }
          },
        ),
      TgPopupAction(
        icon: Icons.shield_outlined,
        label: '加密与通道详情',
        onTap: () => _showMessageInfoSheet(msg),
      ),
    ];

    showMessageActionPopup(
      context,
      anchor: anchor,
      outgoing: msg.outgoing,
      items: actions,
    );
  }

  void _showMessageInfoSheet(EchoMessage m) {
    final dt = DateTime.fromMillisecondsSinceEpoch(m.createdAt * 1000);
    showGlassSheet<void>(
      context: context,
      builder: (_) => Padding(
        padding: const EdgeInsets.fromLTRB(20, 16, 20, 20),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: <Widget>[
            Text(
              '消息安全与路由详情',
              style: TextStyle(
                fontSize: 17,
                fontWeight: FontWeight.w700,
                color: TelegramColors.textPrimary,
              ),
            ),
            const SizedBox(height: 12),
            _infoLine(
              '传输通道',
              switch (m.transport) {
                TransportKind.p2p => '🔗 P2P 直连（零中继）',
                TransportKind.nostr => '⚡ Nostr 中继（主力）',
                TransportKind.email => '✉️ 标准邮箱（兜底）',
              },
            ),
            if (m.fallbackReason != null && m.fallbackReason!.isNotEmpty)
              _infoLine('路由/降级', m.fallbackReason!),
            _infoLine(
              '加密状态',
              m.encrypted ? '🔒 端到端加密（secp256k1 / NIP-44）' : '明文兼容邮件',
            ),
            _infoLine('发送时间', dt.toString().substring(0, 19)),
            _infoLine('消息 ID', m.id),
            if (m.error != null) _infoLine('失败原因', m.error!, danger: true),
          ],
        ),
      ),
    );
  }

  void _showConversationInfoSheet(EchoConversation conv) {
    final messenger = ScaffoldMessenger.of(context);
    final myPk = ref.read(echoControllerProvider).identity?.pubkeyHex ?? '';
    final isOwner = conv.groupOwner != null && conv.groupOwner == myPk;
    showGlassSheet<void>(
      context: context,
      builder: (_) => Padding(
        padding: const EdgeInsets.fromLTRB(20, 18, 20, 22),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: <Widget>[
            Row(
              children: <Widget>[
                TelegramAvatar(
                  name: conv.title,
                  size: 48,
                  isGroup: conv.kind == ConversationKind.group,
                  imagePath: ref
                      .read(echoControllerProvider)
                      .avatarPathForConversation(conv),
                ),
                const SizedBox(width: 14),
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      Text(
                        conv.title,
                        style: TextStyle(
                          fontSize: 18,
                          fontWeight: FontWeight.w700,
                          color: TelegramColors.textPrimary,
                        ),
                      ),
                      const SizedBox(height: 2),
                      Text(
                        '当前通道策略：${conv.preferredRoute.label}',
                        style: TextStyle(
                          fontSize: 13,
                          color: TelegramColors.textSecondary,
                        ),
                      ),
                    ],
                  ),
                ),
              ],
            ),
            const SizedBox(height: 14),
            if (conv.peerPubkey != null && conv.peerPubkey!.isNotEmpty)
              _copyableInfoLine(
                'Nostr 公钥',
                conv.peerPubkey!,
                onCopy: () {
                  Clipboard.setData(ClipboardData(text: conv.peerPubkey!));
                  messenger.showSnackBar(
                    const SnackBar(content: Text('已复制对方公钥')),
                  );
                },
              ),
            if (conv.peerEmail != null && conv.peerEmail!.isNotEmpty)
              _copyableInfoLine(
                '兜底邮箱',
                conv.peerEmail!,
                onCopy: () {
                  Clipboard.setData(ClipboardData(text: conv.peerEmail!));
                  messenger.showSnackBar(
                    const SnackBar(content: Text('已复制对方邮箱')),
                  );
                },
              ),
            if (conv.kind == ConversationKind.group) ...<Widget>[
              _infoLine(
                '加密小群成员',
                '${conv.members.length}/$kGroupMaxMembers 人（含自己） · v${conv.groupVersion}',
              ),
              if (conv.leftOrRemoved)
                _infoLine('群状态', '已退出或被移出（旧记录仅供只读查看）', danger: true),
              const SizedBox(height: 10),
              Wrap(
                spacing: 8,
                runSpacing: 6,
                children: <Widget>[
                  if (isOwner && !conv.leftOrRemoved) ...<Widget>[
                    OutlinedButton.icon(
                      icon: const Icon(Icons.image_outlined, size: 17),
                      label: Text(
                        conv.avatarSha256 == null ? '设置群头像' : '更换群头像',
                      ),
                      onPressed: () async {
                        Navigator.of(context).pop();
                        try {
                          await ref
                              .read(echoControllerProvider)
                              .pickAndSetGroupAvatar(conv.id);
                        } on Object catch (e) {
                          messenger.showSnackBar(
                            SnackBar(content: Text('$e')),
                          );
                        }
                      },
                    ),
                    if (conv.avatarSha256 != null)
                      OutlinedButton.icon(
                        icon: const Icon(Icons.hide_image_outlined, size: 17),
                        label: const Text('移除群头像'),
                        onPressed: () async {
                          Navigator.of(context).pop();
                          try {
                            await ref
                                .read(echoControllerProvider)
                                .clearGroupAvatar(conv.id);
                          } on Object catch (e) {
                            messenger.showSnackBar(
                              SnackBar(content: Text('$e')),
                            );
                          }
                        },
                      ),
                    OutlinedButton.icon(
                      icon: const Icon(Icons.group_outlined, size: 17),
                      label: const Text('管理成员'),
                      onPressed: () async {
                        Navigator.of(context).pop();
                        await _manageGroupMembersDialog(conv);
                      },
                    ),
                    OutlinedButton.icon(
                      icon: const Icon(Icons.edit_outlined, size: 17),
                      label: const Text('修改群名'),
                      onPressed: () async {
                        Navigator.of(context).pop();
                        await _renameGroupDialog(conv);
                      },
                    ),
                    OutlinedButton.icon(
                      icon: Icon(
                        Icons.delete_forever_outlined,
                        size: 17,
                        color: TelegramColors.danger,
                      ),
                      label: Text(
                        '解散群聊',
                        style: TextStyle(color: TelegramColors.danger),
                      ),
                      onPressed: () async {
                        Navigator.of(context).pop();
                        try {
                          await ref
                              .read(echoControllerProvider)
                              .disbandGroup(conv.id);
                          messenger.showSnackBar(
                            const SnackBar(content: Text('已发送签名解散通知')),
                          );
                        } on Object catch (e) {
                          messenger.showSnackBar(SnackBar(content: Text('$e')));
                        }
                      },
                    ),
                  ],
                  if (!conv.leftOrRemoved && !isOwner)
                    OutlinedButton.icon(
                      icon: const Icon(Icons.exit_to_app_rounded, size: 17),
                      label: const Text('退出群聊'),
                      onPressed: () async {
                        Navigator.of(context).pop();
                        try {
                          await ref
                              .read(echoControllerProvider)
                              .leaveGroup(conv.id);
                          messenger.showSnackBar(
                            const SnackBar(content: Text('已退出该群，旧消息仅本机保留')),
                          );
                        } on Object catch (e) {
                          messenger.showSnackBar(SnackBar(content: Text('$e')));
                        }
                      },
                    ),
                ],
              ),
            ],
            if (conv.peerPubkey != null && conv.peerPubkey!.isNotEmpty) ...<Widget>[
              const SizedBox(height: 10),
              Row(
                children: <Widget>[
                  FilledButton.tonalIcon(
                    icon: const Icon(Icons.swap_horiz_rounded, size: 18),
                    label: Text(
                      ref
                              .read(echoControllerProvider)
                              .p2pStatus
                              .isPeerConnected(conv.peerPubkey)
                          ? 'P2P 已直连'
                          : '尝试 P2P 直连',
                    ),
                    onPressed: () async {
                      final ctrl = ref.read(echoControllerProvider);
                      try {
                        await ctrl.connectP2pPeer(conv.peerPubkey!);
                        messenger.showSnackBar(
                          const SnackBar(content: Text('已通过 Nostr 加密信令发起 P2P 打洞…')),
                        );
                      } on Object catch (e) {
                        messenger.showSnackBar(SnackBar(content: Text('$e')));
                      }
                    },
                  ),
                ],
              ),
            ],
          ],
        ),
      ),
    );
  }

  Future<void> _renameGroupDialog(EchoConversation conv) async {
    final ctl = TextEditingController(text: conv.title);
    final ok = await showDialog<bool>(
      context: context,
      builder: (dlgCtx) => AlertDialog(
        title: const Text('修改群名称（仅群主）'),
        content: TextField(
          controller: ctl,
          autofocus: true,
          decoration: const InputDecoration(labelText: '新群名称'),
        ),
        actions: <Widget>[
          TextButton(
            onPressed: () => Navigator.pop(dlgCtx, false),
            child: const Text('取消'),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(dlgCtx, true),
            child: const Text('保存并签名广播'),
          ),
        ],
      ),
    );
    if (ok != true || !mounted) return;
    final messenger = ScaffoldMessenger.of(context);
    try {
      await ref.read(echoControllerProvider).renameGroup(conv.id, ctl.text);
    } on Object catch (e) {
      messenger.showSnackBar(SnackBar(content: Text('$e')));
    }
  }

  Future<void> _manageGroupMembersDialog(EchoConversation conv) async {
    final ctrl = ref.read(echoControllerProvider);
    final myPk = ctrl.identity?.pubkeyHex ?? '';
    final contacts = ctrl.contacts
        .where((c) => !c.isBlocked)
        .toList(growable: false);
    final members = <String>{
      ...conv.members.where((m) => m.isNotEmpty && m != myPk),
    };
    bool isSelected(EchoContact c) =>
        members.contains(c.pubkeyHex) ||
        (c.email != null && members.contains(c.email));

    final result = await showDialog<List<String>>(
      context: context,
      builder: (dlgCtx) => StatefulBuilder(
        builder: (ctx, setState) {
          final unmatched = members
              .where(
                (m) => !contacts.any((c) => c.pubkeyHex == m || c.email == m),
              )
              .toList();
          final total = members.length + 1;
          final overLimit = total > kGroupMaxMembers;
          return AlertDialog(
            title: Text('管理群成员（$total/$kGroupMaxMembers 人，含自己）'),
            content: SizedBox(
              width: 360,
              child: SingleChildScrollView(
                child: Column(
                  mainAxisSize: MainAxisSize.min,
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: <Widget>[
                    if (contacts.isEmpty)
                      const Text('还没有可添加的联系人，请先添加好友。')
                    else
                      for (final c in contacts)
                        CheckboxListTile(
                          dense: true,
                          contentPadding: EdgeInsets.zero,
                          value: isSelected(c),
                          title: Text(
                            c.name,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                          ),
                          subtitle: Text(
                            [
                              c.trustLabel,
                              if (c.hasNostr) '⚡Nostr',
                              if (c.hasEmail) '✉️${c.email}',
                            ].join(' · '),
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: const TextStyle(fontSize: 11.5),
                          ),
                          onChanged: (v) {
                            setState(() {
                              final pk = c.pubkeyHex;
                              final email = c.email;
                              if (v == true) {
                                if (pk != null && pk.isNotEmpty) {
                                  members.add(pk);
                                } else if (email != null && email.isNotEmpty) {
                                  members.add(email);
                                }
                              } else {
                                if (pk != null) members.remove(pk);
                                if (email != null) members.remove(email);
                              }
                            });
                          },
                        ),
                    if (unmatched.isNotEmpty) ...<Widget>[
                      const SizedBox(height: 8),
                      Text(
                        '其他成员',
                        style: TextStyle(
                          fontSize: 12.5,
                          color: TelegramColors.textSecondary,
                        ),
                      ),
                      for (final m in unmatched)
                        ListTile(
                          dense: true,
                          contentPadding: EdgeInsets.zero,
                          title: Text(
                            m.length > 18 ? '${m.substring(0, 16)}…' : m,
                            style: const TextStyle(fontSize: 13),
                          ),
                          trailing: IconButton(
                            tooltip: '移出群聊',
                            icon: Icon(
                              Icons.remove_circle_outline,
                              size: 18,
                              color: TelegramColors.danger,
                            ),
                            onPressed: () =>
                                setState(() => members.remove(m)),
                          ),
                        ),
                    ],
                    if (overLimit)
                      Padding(
                        padding: const EdgeInsets.only(top: 6),
                        child: Text(
                          '超出 $kGroupMaxMembers 人上限（含自己），请减少成员。',
                          style: TextStyle(
                            fontSize: 12,
                            color: TelegramColors.danger,
                          ),
                        ),
                      ),
                  ],
                ),
              ),
            ),
            actions: <Widget>[
              TextButton(
                onPressed: () => Navigator.pop(dlgCtx, null),
                child: const Text('取消'),
              ),
              FilledButton(
                onPressed: total >= 2 && !overLimit
                    ? () => Navigator.pop(dlgCtx, members.toList())
                    : null,
                child: const Text('保存并广播'),
              ),
            ],
          );
        },
      ),
    );
    if (result == null || !mounted) return;
    final messenger = ScaffoldMessenger.of(context);
    try {
      await ctrl.updateGroupMembers(conv.id, result);
    } on Object catch (e) {
      messenger.showSnackBar(SnackBar(content: Text('$e')));
    }
  }

  Widget _infoLine(String k, String v, {bool danger = false}) => Padding(
    padding: const EdgeInsets.symmetric(vertical: 4),
    child: Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: <Widget>[
        SizedBox(
          width: 82,
          child: Text(
            k,
            style: TextStyle(fontSize: 13.5, color: TelegramColors.textSecondary),
          ),
        ),
        Expanded(
          child: Text(
            v,
            style: TextStyle(
              fontSize: 13.5,
              color: danger
                  ? TelegramColors.danger
                  : TelegramColors.textPrimary,
            ),
          ),
        ),
      ],
    ),
  );

  Widget _copyableInfoLine(
    String k,
    String v, {
    required VoidCallback onCopy,
  }) => Padding(
    padding: const EdgeInsets.symmetric(vertical: 4),
    child: Row(
      children: <Widget>[
        SizedBox(
          width: 82,
          child: Text(
            k,
            style: TextStyle(fontSize: 13.5, color: TelegramColors.textSecondary),
          ),
        ),
        Expanded(
          child: Text(
            v,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: TextStyle(fontSize: 13.5, color: TelegramColors.textPrimary),
          ),
        ),
        IconButton(
          visualDensity: VisualDensity.compact,
          icon: Icon(
            Icons.copy_rounded,
            size: 16,
            color: TelegramColors.accent,
          ),
          onPressed: onCopy,
        ),
      ],
    ),
  );

  @override
  Widget build(BuildContext context) {
    applyThemePalette(ref);
    final prefs = ref.watch(uiPrefsProvider);
    final ctrl = ref.watch(echoControllerProvider);
    final conv = _findConv(ctrl);
    final allMsgs = ctrl.messagesOf(widget.conversationId);
    final q = _searchQuery.trim().toLowerCase();
    final msgs = q.isEmpty
        ? allMsgs
        : allMsgs
            .where(
              (m) =>
                  m.body.toLowerCase().contains(q) ||
                  (m.attachmentName?.toLowerCase().contains(q) ?? false),
            )
            .toList(growable: false);

    final topInset = MediaQuery.viewPaddingOf(context).top;
    final listTopPad = topInset + TgChatHeader.totalHeight + 8;
    final listBottomPad = (_composerHeight ?? TgChatInputBar.reserve(context)) + 10;

    final p2pConnected = ctrl.p2pStatus.isPeerConnected(conv?.peerPubkey);
    final activeTransfers = ctrl.activeTransfersOf(widget.conversationId);
    final subtitle = conv == null
        ? ''
        : <String>[
            if (p2pConnected) '🔗P2P',
            if (conv.hasNostr) '⚡Nostr',
            if (conv.hasEmail) '✉️邮箱',
            conv.preferredRoute.label,
          ].join(' · ');

    return ColoredBox(
      color: TelegramColors.bgChat,
      child: Stack(
        children: <Widget>[
          // 1. 全屏铺底聊天壁纸 + 反向消息流（从顶栏和输入栏毛玻璃下方穿过）
          Positioned.fill(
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
                          color: Colors.black.withValues(alpha: 0.28),
                          borderRadius: BorderRadius.circular(16),
                        ),
                        child: Text(
                          q.isNotEmpty ? '没有匹配的聊天记录' : '暂无消息，输入内容开始加密对话',
                          style: const TextStyle(
                            color: Colors.white,
                            fontSize: 14,
                          ),
                        ),
                      ),
                    )
                  : NotificationListener<ScrollNotification>(
                      onNotification: (n) {
                        if (n is ScrollStartNotification &&
                            n.dragDetails != null) {
                          FocusScope.of(context).unfocus();
                        }
                        return false;
                      },
                      child: ListView.builder(
                        key: ValueKey<String>('msglist-${widget.conversationId}'),
                        controller: _scroll,
                        reverse: true,
                        padding: EdgeInsets.only(
                          top: listTopPad,
                          bottom: listBottomPad,
                        ),
                        itemCount: msgs.length + (_loadingOlder ? 1 : 0),
                        itemBuilder: (ctx, revIdx) {
                          if (_loadingOlder && revIdx == msgs.length) {
                            return const Padding(
                              padding: EdgeInsets.symmetric(vertical: 12),
                              child: Center(
                                child: SizedBox(
                                  width: 20,
                                  height: 20,
                                  child: CircularProgressIndicator(
                                    strokeWidth: 2,
                                  ),
                                ),
                              ),
                            );
                          }
                          final idx = msgs.length - 1 - revIdx;
                          final cur = msgs[idx];
                          final prev = idx > 0 ? msgs[idx - 1] : null;
                          final next =
                              idx + 1 < msgs.length ? msgs[idx + 1] : null;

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

                          final animate = _shouldAnimate(cur);

                          Widget bubble = Builder(
                            builder: (bCtx) => PressableScale(
                              scale: 0.985,
                              child: GestureDetector(
                                behavior: HitTestBehavior.translucent,
                                onTap: () => _openBubbleMenu(bCtx, cur, ctrl),
                                child: MessageBubble(
                                  message: cur,
                                  showSender:
                                      conv?.kind == ConversationKind.group,
                                  isFirst: isFirst,
                                  isLast: isLast,
                                  bubbleRadius: prefs.bubbleRadius,
                                  avatarCorners: prefs.avatarCorners,
                                  timeWithSeconds: prefs.timeWithSeconds,
                                  avatarPath: ctrl.avatarPathForSenderId(
                                    cur.senderId,
                                  ),
                                ),
                              ),
                            ),
                          );

                          bubble = BubbleEntrance(
                            key: ValueKey<String>('be-${cur.id}'),
                            animate: animate,
                            alignment: cur.outgoing
                                ? Alignment.bottomRight
                                : Alignment.centerLeft,
                            slideBegin: cur.outgoing
                                ? const Offset(0, 0.16)
                                : const Offset(0, 0.06),
                            scaleBegin: cur.outgoing ? 0.78 : 0.9,
                            child: bubble,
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
          ),

          // 2. 状态栏顶部柔和暗渐变（防止亮壁纸吞掉状态栏图标）
          if (topInset > 0)
            Positioned(
              top: 0,
              left: 0,
              right: 0,
              height: topInset + 32,
              child: IgnorePointer(
                child: DecoratedBox(
                  decoration: BoxDecoration(
                    gradient: LinearGradient(
                      begin: Alignment.topCenter,
                      end: Alignment.bottomCenter,
                      colors: <Color>[
                        Colors.black.withValues(
                          alpha: TelegramColors.isDark ? 0.36 : 0.16,
                        ),
                        Colors.black.withValues(alpha: 0),
                      ],
                    ),
                  ),
                ),
              ),
            ),

          // 3. 悬浮三胶囊毛玻璃顶栏
          Positioned(
            top: topInset,
            left: 0,
            right: 0,
            child: TgChatHeader(
              title: conv?.title ?? '对话',
              subtitle: subtitle,
              isGroup: conv?.kind == ConversationKind.group,
              avatarPath: conv == null
                  ? null
                  : ctrl.avatarPathForConversation(conv),
              avatarCorners: prefs.avatarCorners,
              currentRoute: conv?.preferredRoute ?? RoutePreference.auto,
              onBack: widget.onBack,
              onSelectRoute: conv == null
                  ? null
                  : (r) => ctrl.setRoutePreference(widget.conversationId, r),
              onStartSearch: () {
                setState(() => _searching = true);
                WidgetsBinding.instance.addPostFrameCallback((_) {
                  if (mounted) _searchFocus.requestFocus();
                });
              },
              onExitSearch: () {
                _searchFocus.unfocus();
                _searchCtl.clear();
                setState(() {
                  _searching = false;
                  _searchQuery = '';
                });
              },
              onShowInfo: conv == null
                  ? null
                  : () => _showConversationInfoSheet(conv),
              searching: _searching,
              searchController: _searchCtl,
              searchFocus: _searchFocus,
              onSearchChanged: (v) => setState(() => _searchQuery = v),
              searchMatchLabel: q.isEmpty ? null : '${msgs.length} 条',
            ),
          ),

          // 4. 右下角毛玻璃「跳到底部」圆钮
          Positioned(
            right: 12,
            bottom: listBottomPad + 4,
            child: JumpToLatestButton(
              visible: !_atBottom && msgs.isNotEmpty,
              unread: conv?.unreadCount ?? 0,
              onTap: _jumpToLatest,
            ),
          ),

          // 4.5 活跃 P2P 文件传输进度条（支持一键取消）
          if (activeTransfers.isNotEmpty)
            Positioned(
              left: 12,
              right: 70,
              bottom: listBottomPad + 4,
              child: Column(
                mainAxisSize: MainAxisSize.min,
                children: <Widget>[
                  for (final tr in activeTransfers)
                    Padding(
                      padding: const EdgeInsets.only(bottom: 6),
                      child: GlassSurface.capsule(
                        radius: 16,
                        padding: const EdgeInsets.symmetric(
                          horizontal: 12,
                          vertical: 8,
                        ),
                        child: Row(
                          children: <Widget>[
                            Icon(
                              tr.outgoing
                                  ? Icons.upload_rounded
                                  : Icons.download_rounded,
                              size: 18,
                              color: TelegramColors.accent,
                            ),
                            const SizedBox(width: 8),
                            Expanded(
                              child: Column(
                                crossAxisAlignment: CrossAxisAlignment.start,
                                mainAxisSize: MainAxisSize.min,
                                children: <Widget>[
                                  Text(
                                    'P2P ${tr.outgoing ? "发送" : "接收"} ${tr.fileName} (${(tr.fraction * 100).round()}%)',
                                    maxLines: 1,
                                    overflow: TextOverflow.ellipsis,
                                    style: TextStyle(
                                      fontSize: 12.5,
                                      color: TelegramColors.textPrimary,
                                    ),
                                  ),
                                  const SizedBox(height: 4),
                                  LinearProgressIndicator(
                                    value: tr.fraction,
                                    minHeight: 3,
                                    borderRadius: BorderRadius.circular(2),
                                  ),
                                ],
                              ),
                            ),
                            IconButton(
                              tooltip: '取消 P2P 传输',
                              visualDensity: VisualDensity.compact,
                              icon: Icon(
                                Icons.close_rounded,
                                size: 17,
                                color: TelegramColors.textSecondary,
                              ),
                              onPressed: () =>
                                  ctrl.cancelP2pTransfer(tr.transferId),
                            ),
                          ],
                        ),
                      ),
                    ),
                ],
              ),
            ),

          // 5. 悬浮毛玻璃胶囊输入栏（已退群/被移出时锁定为只读提示条）
          Positioned(
            left: 0,
            right: 0,
            bottom: 0,
            child: NotificationListener<SizeChangedLayoutNotification>(
              onNotification: (_) {
                _measureComposer();
                return false;
              },
              child: SizeChangedLayoutNotifier(
                key: _composerKey,
                child: conv?.leftOrRemoved == true
                    ? Padding(
                        padding: EdgeInsets.fromLTRB(
                          12,
                          0,
                          12,
                          10 + MediaQuery.viewPaddingOf(context).bottom,
                        ),
                        child: GlassSurface.capsule(
                          radius: 22,
                          padding: const EdgeInsets.symmetric(
                            horizontal: 16,
                            vertical: 12,
                          ),
                          child: Center(
                            child: Text(
                              '你已退出或被移出该群，无法继续发送消息（历史记录无法远程抹除）',
                              style: TextStyle(
                                fontSize: 13,
                                color: TelegramColors.textSecondary,
                              ),
                            ),
                          ),
                        ),
                      )
                    : TgChatInputBar(
                        controller: _input,
                        hasText: _hasText,
                        sending: _sending,
                        recording: ctrl.isRecordingVoice,
                        pendingFileName: _pendingFile?.name,
                        onSend: _send,
                        onPickAttachment: _pickFile,
                        onToggleVoice: _toggleVoiceRecord,
                        onCancelVoice: () => ctrl.stopVoiceRecording(cancel: true),
                        onClearPendingFile: () =>
                            setState(() => _pendingFile = null),
                      ),
              ),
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
          padding: const EdgeInsets.symmetric(horizontal: 11, vertical: 3.5),
          decoration: BoxDecoration(
            color: TelegramColors.isDark
                ? Colors.black.withValues(alpha: 0.36)
                : Colors.black.withValues(alpha: 0.22),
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
