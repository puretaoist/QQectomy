/// Telegram 13 风格聊天面板：
/// - 全屏壁纸铺底 + 悬浮三胶囊毛玻璃顶栏（支持原地变形搜索）+ 悬浮毛玻璃胶囊输入栏
/// - 反向 ListView（始终稳停最新消息，上滑自动分页加载更早记录）
/// - 新消息 250ms TG 弹性入场 + 毛玻璃「跳到底部」圆钮 + 单击气泡毛玻璃操作浮层
library;

import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../api/echo_controller.dart';
import '../../api/echo_models.dart';
import '../../api/lottie_catalog.dart';
import '../prefs/ui_prefs.dart';
import '../theme/telegram_theme.dart';
import '../widgets/chat_info_sheets.dart';
import '../widgets/chat_wallpaper.dart';
import '../widgets/glass_surface.dart';
import '../widgets/media_viewers.dart';
import '../widgets/message_action_popup.dart';
import '../widgets/message_bubble.dart';
import '../widgets/sticker_panel.dart';
import '../widgets/tg_animations.dart';
import '../widgets/tg_chat_header.dart';
import '../widgets/tg_chat_input_bar.dart';

class ChatPane extends ConsumerStatefulWidget {
  const ChatPane({
    super.key,
    required this.conversationId,
    this.onBack,
    this.active = true,
  });

  final String conversationId;
  final VoidCallback? onBack;
  final bool active;

  @override
  ConsumerState<ChatPane> createState() => _ChatPaneState();
}

class _ChatPaneState extends ConsumerState<ChatPane>
    with WidgetsBindingObserver {
  final TextEditingController _input = TextEditingController();
  final FocusNode _inputFocus = FocusNode();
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
  bool _sendOriginal = false;
  bool _showStickers = false;
  bool _sending = false;
  bool _loadingOlder = false;
  String? _oldestId;
  bool get _noMoreOlder {
    final messages = _controller.messagesOf(widget.conversationId);
    return messages.isEmpty || messages.first.id == _oldestId;
  }

  bool _hasText = false;
  bool _atBottom = true;
  bool _appInForeground = true;
  bool _searching = false;
  String _searchQuery = '';
  Timer? _draftTimer;
  late final EchoController _controller;
  late final String _draftAccount;
  bool _restoringDraft = false;
  int _draftGeneration = 0;
  bool _sentInSession = false;

  /// 已展示过的消息 ID，避免翻历史时反复播放入场动画。
  final Set<String> _seenIds = <String>{};

  @override
  void initState() {
    super.initState();
    _controller = ref.read(echoControllerProvider);
    _draftAccount = _controller.identity?.pubkeyHex ?? '';
    _controller.updateConversationVisibility(
      conversationId: widget.conversationId,
      appInForeground: true,
      atBottom: true,
    );
    WidgetsBinding.instance.addObserver(this);
    _measureComposer();
    _input.addListener(() {
      final nonEmpty = _input.text.trim().isNotEmpty;
      if (nonEmpty != _hasText) {
        setState(() => _hasText = nonEmpty);
      }
      if (!_restoringDraft) _scheduleDraftSave();
    });
    _inputFocus.addListener(() {
      if (_inputFocus.hasFocus && _showStickers && mounted) {
        setState(() => _showStickers = false);
      }
    });
    _scroll.addListener(_onScroll);
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      unawaited(_initConversation(widget.conversationId));
    });
  }

  Future<void> _initConversation(String cid) async {
    final generation = ++_draftGeneration;
    await ref.read(echoControllerProvider).openConversation(cid);
    if (!mounted ||
        widget.conversationId != cid ||
        _controller.identity?.pubkeyHex != _draftAccount) {
      return;
    }
    final draft = await _controller.getDraft(cid);
    if (!mounted ||
        _controller.identity?.pubkeyHex != _draftAccount ||
        widget.conversationId != cid ||
        generation != _draftGeneration ||
        _sentInSession ||
        _input.text.isNotEmpty) {
      return;
    }
    if (draft.isNotEmpty) {
      _restoringDraft = true;
      _input.text = draft;
      _input.selection = TextSelection.collapsed(offset: draft.length);
      _restoringDraft = false;
    }
  }

  void _scheduleDraftSave() {
    _draftGeneration++;
    _draftTimer?.cancel();
    final cid = widget.conversationId;
    final text = _input.text;
    _draftTimer = Timer(const Duration(milliseconds: 400), () {
      if (!mounted || widget.conversationId != cid) return;
      unawaited(
          _controller.setDraft(cid, text, expectedAccount: _draftAccount));
    });
  }

  void _flushDraft([String? cid]) {
    if (_draftTimer?.isActive != true) return;
    _draftTimer?.cancel();
    unawaited(_controller.setDraft(cid ?? widget.conversationId, _input.text,
        expectedAccount: _draftAccount));
  }

  @override
  void didUpdateWidget(covariant ChatPane oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.conversationId != widget.conversationId) {
      _flushDraft(oldWidget.conversationId);
      _restoringDraft = true;
      _input.clear();
      _restoringDraft = false;
      ref.read(echoControllerProvider).updateConversationVisibility(
            conversationId: oldWidget.conversationId,
            attached: false,
            appInForeground: _appInForeground,
            atBottom: false,
          );
      ref.read(echoControllerProvider).updateConversationVisibility(
            conversationId: widget.conversationId,
            appInForeground: _appInForeground,
            atBottom: true,
          );
      if (_controller.isRecordingVoice) {
        unawaited(_controller.stopVoiceRecording(cancel: true));
      }
      _pendingFile = null;
      _showStickers = false;
      _oldestId = null;
      _loadingOlder = false;
      _searching = false;
      _searchQuery = '';
      _searchCtl.clear();
      _seenIds.clear();
      _atBottom = true;
      _sentInSession = false;
      _draftGeneration++;
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (!mounted) return;
        unawaited(_initConversation(widget.conversationId));
      });
    }
  }

  @override
  void dispose() {
    _flushDraft();
    _draftTimer?.cancel();
    _controller.updateConversationVisibility(
      conversationId: widget.conversationId,
      attached: false,
      appInForeground: _appInForeground,
      atBottom: false,
    );
    WidgetsBinding.instance.removeObserver(this);
    _scroll.removeListener(_onScroll);
    _scroll.dispose();
    _input.dispose();
    _inputFocus.dispose();
    _searchCtl.dispose();
    _searchFocus.dispose();
    super.dispose();
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    final foreground = state == AppLifecycleState.resumed;
    if (foreground == _appInForeground) return;
    setState(() => _appInForeground = foreground);
    _reportVisibility();
  }

  Future<void> _catchUpLatestIfNeeded() async {
    final ctrl = ref.read(echoControllerProvider);
    if (ctrl.hasDroppedTail(widget.conversationId)) {
      await ctrl.refreshLatestMessages(widget.conversationId);
    }
  }

  void _reportVisibility([List<EchoMessage>? frame]) {
    if (!mounted) return;
    final ctrl = ref.read(echoControllerProvider);
    final visible = widget.active &&
        _atBottom &&
        !_searching &&
        (ModalRoute.of(context)?.isCurrent ?? true);
    ctrl.updateConversationVisibility(
      conversationId: widget.conversationId,
      appInForeground: _appInForeground,
      atBottom: visible,
      renderedMessageIds:
          visible ? frame?.map((m) => m.id).toList(growable: false) : null,
    );
  }

  void _onScroll() {
    if (!_scroll.hasClients) return;
    final pos = _scroll.position;
    final atBottom = pos.pixels <= 110;
    if (atBottom != _atBottom) {
      setState(() => _atBottom = atBottom);
    }
    if (atBottom) unawaited(_catchUpLatestIfNeeded());
    _reportVisibility();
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
    final cid = widget.conversationId;
    try {
      final hasMore = await _controller.loadOlderMessages(cid);
      if (!mounted || widget.conversationId != cid) return;
      final messages = _controller.messagesOf(cid);
      if (!hasMore && messages.isNotEmpty) _oldestId = messages.first.id;
    } finally {
      if (mounted && widget.conversationId == cid) {
        setState(() => _loadingOlder = false);
      }
    }
  }

  void _jumpToLatest() {
    if (!_scroll.hasClients) return;
    unawaited(_catchUpLatestIfNeeded());
    _scroll.animateTo(
      0,
      duration: const Duration(milliseconds: 280),
      curve: Curves.easeOutCubic,
    );
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) _reportVisibility();
    });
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
    final cid = widget.conversationId;
    final generation = _draftGeneration;
    if (_controller.identity?.pubkeyHex != _draftAccount) return;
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
            sendOriginal: _sendOriginal,
          );
      if (!mounted ||
          cid != widget.conversationId ||
          _controller.identity?.pubkeyHex != _draftAccount) {
        return;
      }
      _sentInSession = true;
      if (generation != _draftGeneration) {
        setState(() {
          _pendingFile = null;
          _sendOriginal = false;
        });
        return;
      }
      _draftGeneration++;
      _draftTimer?.cancel();
      unawaited(_controller.setDraft(cid, '', expectedAccount: _draftAccount));
      _restoringDraft = true;
      _input.clear();
      _restoringDraft = false;
      if (mounted) {
        setState(() {
          _pendingFile = null;
          _sendOriginal = false;
        });
      }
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
      setState(() {
        _pendingFile = info;
        _sendOriginal = false;
      });
    }
  }

  bool get _pendingIsImage {
    final name = _pendingFile?.name.toLowerCase() ?? '';
    return name.endsWith('.jpg') ||
        name.endsWith('.jpeg') ||
        name.endsWith('.png') ||
        name.endsWith('.webp');
  }

  Future<void> _sendStickerItem(EchoStickerItem item) async {
    if (_sending) return;
    final messenger = ScaffoldMessenger.of(context);
    setState(() {
      _sending = true;
      _showStickers = false;
    });
    try {
      await ref.read(echoControllerProvider).sendSticker(
            conversationId: widget.conversationId,
            sticker: item,
          );
      _jumpToLatest();
    } on Object catch (e) {
      messenger.showSnackBar(SnackBar(content: Text('$e')));
    } finally {
      if (mounted) setState(() => _sending = false);
    }
  }

  Future<void> _sendBuiltinLottie(BuiltinLottieEmoji emoji) async {
    if (_sending) return;
    final messenger = ScaffoldMessenger.of(context);
    setState(() {
      _sending = true;
      _showStickers = false;
    });
    try {
      await ref.read(echoControllerProvider).sendBuiltinLottie(
            conversationId: widget.conversationId,
            emoji: emoji,
          );
      _jumpToLatest();
    } on Object catch (e) {
      messenger.showSnackBar(SnackBar(content: Text('$e')));
    } finally {
      if (mounted) setState(() => _sending = false);
    }
  }

  void _toggleStickerPanel() {
    FocusScope.of(context).unfocus();
    setState(() => _showStickers = !_showStickers);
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
      if (msg.outgoing &&
          (msg.status == MessageStatus.failed ||
              msg.status == MessageStatus.unconfirmed))
        TgPopupAction(
          icon: Icons.refresh_rounded,
          label:
              msg.status == MessageStatus.unconfirmed ? '重新发送（可能重复）' : '重新发送',
          onTap: () async {
            try {
              await ctrl.retryMessage(msg.id);
            } on Object catch (e) {
              messenger.showSnackBar(SnackBar(content: Text('$e')));
            }
          },
        ),
      TgPopupAction(
        icon: Icons.shield_outlined,
        label: '投递详情',
        onTap: () {
          if (!mounted) return;
          final latest = ctrl.messagesOf(msg.conversationId).firstWhere(
                (item) => item.id == msg.id,
                orElse: () => msg,
              );
          showMessageInfoSheet(context, latest);
        },
      ),
      if (msg.attachmentPath != null &&
          msg.attachmentPath!.isNotEmpty &&
          classifyMediaKind(msg.attachmentName) == MediaKind.image &&
          !isStickerFileName(msg.attachmentName))
        TgPopupAction(
          icon: Icons.emoji_emotions_outlined,
          label: '存为贴纸',
          onTap: () async {
            try {
              await ctrl.importStickerFromPath(msg.attachmentPath!);
              messenger.showSnackBar(
                const SnackBar(content: Text('已加入我的贴纸')),
              );
            } on Object catch (e) {
              messenger.showSnackBar(SnackBar(content: Text('保存失败：$e')));
            }
          },
        ),
    ];

    showMessageActionPopup(
      context,
      anchor: anchor,
      outgoing: msg.outgoing,
      items: actions,
    );
  }

  @override
  Widget build(BuildContext context) {
    applyThemePalette(ref);
    final prefs = ref.watch(uiPrefsProvider);
    final ctrl = ref.watch(echoControllerProvider);
    final conv = _findConv(ctrl);
    final allMsgs = ctrl.messagesOf(widget.conversationId);
    final frameCid = widget.conversationId;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted && widget.conversationId == frameCid) {
        _reportVisibility(allMsgs);
      }
    });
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
    final listBottomPad =
        (_composerHeight ?? TgChatInputBar.reserve(context)) + 10;

    final p2pConnected = ctrl.p2pStatus.isPeerConnected(conv?.peerPubkey);
    final activeTransfers = ctrl.activeTransfersOf(widget.conversationId);
    final subtitle = p2pConnected ? 'P2P 直连' : '';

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
                        key: ValueKey<String>(
                            'msglist-${widget.conversationId}'),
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

                          final showDateChip = prev == null ||
                              !_sameDay(prev.createdAt, cur.createdAt);
                          final isFirst = showDateChip ||
                              prev.senderId != cur.senderId ||
                              prev.outgoing != cur.outgoing ||
                              (cur.createdAt - prev.createdAt).abs() > 180;
                          final isLast = next == null ||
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
                                  onLongPress: () =>
                                      _openBubbleMenu(bCtx, cur, ctrl),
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
              avatarPath:
                  conv == null ? null : ctrl.avatarPathForConversation(conv),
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
                  : () => showConversationInfoSheet(context, ctrl, conv),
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
                    : Column(
                        mainAxisSize: MainAxisSize.min,
                        children: [
                          TgChatInputBar(
                            controller: _input,
                            focusNode: _inputFocus,
                            includeBottomInset: !_showStickers,
                            onInputTap: () {
                              if (_showStickers) {
                                setState(() => _showStickers = false);
                              }
                            },
                            hasText: _hasText,
                            sending: _sending,
                            recording: ctrl.isRecordingVoice,
                            pendingFileName: _pendingFile?.name,
                            pendingIsImage: _pendingIsImage,
                            sendOriginal: _sendOriginal,
                            onToggleSendOriginal: () =>
                                setState(() => _sendOriginal = !_sendOriginal),
                            onSend: () {
                              if (_showStickers) {
                                setState(() => _showStickers = false);
                              }
                              _send();
                            },
                            onPickAttachment: _pickFile,
                            onToggleStickers: _toggleStickerPanel,
                            onToggleVoice: _toggleVoiceRecord,
                            onCancelVoice: () =>
                                ctrl.stopVoiceRecording(cancel: true),
                            onClearPendingFile: () => setState(() {
                              _pendingFile = null;
                              _sendOriginal = false;
                            }),
                          ),
                          if (_showStickers)
                            Padding(
                              padding: EdgeInsets.fromLTRB(
                                7,
                                0,
                                7,
                                9 + MediaQuery.viewPaddingOf(context).bottom,
                              ),
                              child: StickerPanel(
                                controller: ctrl,
                                onSelected: _sendStickerItem,
                                onSelectedBuiltinLottie: _sendBuiltinLottie,
                              ),
                            ),
                        ],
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
