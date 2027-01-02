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
import '../../api/mentions.dart';
import '../../api/mention_document.dart';
import '../../features/voice/voice_bar.dart';
import '../../features/voice/voice_session.dart';
import '../prefs/ui_prefs.dart';
import '../theme/telegram_theme.dart';
import '../widgets/chat_info_sheets.dart';
import '../widgets/chat_message_list.dart';
import '../widgets/chat_search_bar.dart';
import '../widgets/forward_target_sheet.dart';
import '../widgets/glass_surface.dart';
import '../widgets/media_viewers.dart';
import '../widgets/mention_picker_overlay.dart';
import '../widgets/message_action_popup.dart';
import '../widgets/sticker_panel.dart';
import '../widgets/telegram_list_item.dart';
import '../widgets/tg_animations.dart';
import '../widgets/tg_chat_header.dart';
import '../widgets/tg_chat_input_bar.dart';

part 'chat_pane_actions.dart';
part 'chat_pane_navigation.dart';

class ChatPane extends ConsumerStatefulWidget {
  const ChatPane({
    super.key,
    required this.conversationId,
    this.onBack,
    this.active = true,
    this.initialJumpMessageId,
    this.jumpNonce = 0,
  });

  final String conversationId;
  final VoidCallback? onBack;
  final bool active;
  final String? initialJumpMessageId;
  final int jumpNonce;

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

  List<PickedFileInfo> _pendingFiles = <PickedFileInfo>[];
  bool _sendOriginal = false;
  EchoMessage? _replyTo;
  EchoMessage? _editing;
  bool _selectionMode = false;
  final Set<String> _selectedIds = <String>{};
  String? _mentionQuery;
  int _mentionStart = -1;
  final _mentions = MentionDocument();
  DateTime? _lastTypingSentAt;
  Timer? _voiceTimer;
  String _recordingElapsed = '';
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
  Timer? _searchDebounce;
  int _searchReqId = 0;
  bool _searchLoading = false;
  List<EchoMessage> _searchHits = const <EchoMessage>[];
  int _searchHitIdx = 0;
  bool _searchListMode = false;
  String? _highlightMessageId;
  Timer? _highlightTimer;
  final Map<String, GlobalKey> _msgKeys = <String, GlobalKey>{};
  Timer? _draftTimer;
  late final EchoController _controller;
  late final String _draftAccount;
  bool _restoringDraft = false;
  int _draftGeneration = 0;
  bool _sentInSession = false;

  /// 已展示过的消息 ID，避免翻历史时反复播放入场动画；`_historySeeded` 标记首屏历史已完成静默入表。
  final Set<String> _seenIds = <String>{};
  bool _historySeeded = false;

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
      _mentions.update(_input.text);
      final nonEmpty = _input.text.trim().isNotEmpty;
      if (nonEmpty != _hasText) {
        setState(() => _hasText = nonEmpty);
      }
      if (!_restoringDraft) {
        if (_editing == null) _scheduleDraftSave();
        _updateMentionQuery();
        if (nonEmpty && _editing == null) {
          final now = DateTime.now();
          if (_lastTypingSentAt == null ||
              now.difference(_lastTypingSentAt!) >=
                  const Duration(seconds: 4)) {
            _lastTypingSentAt = now;
            unawaited(_controller.sendTyping(widget.conversationId));
          }
        }
      }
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
    for (final m in _controller.messagesOf(cid)) {
      _seenIds.add(m.id);
    }
    _historySeeded = true;
    if (widget.initialJumpMessageId != null) {
      unawaited(_jumpToMessage(widget.initialJumpMessageId!));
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
      _input.text = cid.startsWith('grp:') ? _mentions.restore(draft) : draft;
      _input.selection = TextSelection.collapsed(offset: _input.text.length);
      _restoringDraft = false;
    }
  }

  void _scheduleDraftSave() {
    _draftGeneration++;
    _draftTimer?.cancel();
    final cid = widget.conversationId;
    final text = _mentions.encode();
    _draftTimer = Timer(const Duration(milliseconds: 400), () {
      if (!mounted || widget.conversationId != cid) return;
      unawaited(
          _controller.setDraft(cid, text, expectedAccount: _draftAccount));
    });
  }

  void _flushDraft([String? cid]) {
    if (_draftTimer?.isActive != true) return;
    _draftTimer?.cancel();
    unawaited(_controller.setDraft(cid ?? widget.conversationId, _mentions.encode(),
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
      _voiceTimer?.cancel();
      _recordingElapsed = '';
      _pendingFiles = <PickedFileInfo>[];
      _replyTo = null;
      _editing = null;
      _selectionMode = false;
      _selectedIds.clear();
      _mentionQuery = null;
      _mentionStart = -1;
      _lastTypingSentAt = null;
      _showStickers = false;
      _oldestId = null;
      _loadingOlder = false;
      _searchDebounce?.cancel();
      _searchReqId++;
      _searching = false;
      _searchQuery = '';
      _searchLoading = false;
      _searchHits = const <EchoMessage>[];
      _searchHitIdx = 0;
      _searchListMode = false;
      _highlightTimer?.cancel();
      _highlightMessageId = null;
      _msgKeys.clear();
      _searchCtl.clear();
      _seenIds.clear();
      _historySeeded = false;
      _atBottom = true;
      _sentInSession = false;
      _draftGeneration++;
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (!mounted) return;
        unawaited(_initConversation(widget.conversationId));
      });
    } else if (widget.initialJumpMessageId != null &&
        widget.jumpNonce != oldWidget.jumpNonce) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (!mounted) return;
        unawaited(_jumpToMessage(widget.initialJumpMessageId!));
      });
    }
  }

  void _mutate(VoidCallback fn) => setState(fn);

  @override
  void dispose() {
    _flushDraft();
    _draftTimer?.cancel();
    _voiceTimer?.cancel();
    _searchDebounce?.cancel();
    _highlightTimer?.cancel();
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
    final msgs = allMsgs;
    final activeHighlightQuery =
        _searching && _searchQuery.trim().isNotEmpty ? _searchQuery.trim() : null;
    final showSearchList =
        _searching && _searchListMode && _searchHits.isNotEmpty;

    final topInset = MediaQuery.viewPaddingOf(context).top;
    final listTopPad = topInset + TgChatHeader.totalHeight + 8;
    final listBottomPad =
        (_composerHeight ?? TgChatInputBar.reserve(context)) + 10;

    final p2pPeer = ctrl.p2pStatus.peerStatus(conv?.peerPubkey);
    final p2pConnected = p2pPeer != null && p2pPeer.connected;
    final activeTransfers = ctrl.activeTransfersOf(widget.conversationId);
    final isBotChat = conv != null && ctrl.isBotConversation(conv);
    final typingLabel = ctrl.typingLabelFor(widget.conversationId);
    final subtitle = typingLabel != null && typingLabel.isNotEmpty
        ? typingLabel
        : p2pConnected
            ? (p2pPeer.rttMs != null
                ? 'P2P 直连 · ${p2pPeer.rttMs}ms'
                : 'P2P 直连')
            : (isBotChat ? '机器人' : '');
    final mentionCandidates = _mentionCandidates(ctrl, conv);
    final myPubkey = ctrl.identity?.pubkeyHex ?? '';
    final sendRestriction = conv?.sendRestrictionReason(myPubkey);
    final slowModeSecs = conv?.slowModeSecsFor(myPubkey) ?? 0;
    final canStartVoice = conv != null &&
        !isBotChat &&
        !conv.isSavedMessages &&
        conv.requestState == 'accepted' &&
        !conv.leftOrRemoved &&
        conv.preferredRoute != RoutePreference.forceEmail &&
        (conv.kind != ConversationKind.direct || conv.peerPubkey != null) &&
        conv.canStartVoice(myPubkey);

    return CallbackShortcuts(
      bindings: <ShortcutActivator, VoidCallback>{
        const SingleActivator(LogicalKeyboardKey.escape): () {
          if (_selectionMode) {
            _exitSelectionMode();
          } else if (_editing != null) {
            _cancelEdit();
          } else if (_replyTo != null) {
            setState(() => _replyTo = null);
          } else if (_searching) {
            _exitSearch();
          }
        },
      },
      child: ColoredBox(
        color: TelegramColors.bgChat,
        child: Stack(
          children: <Widget>[
            // 1. 全屏铺底聊天壁纸 + 反向消息流（搜索态保留完整上下文，或切入 Telegram 列表视图）
            Positioned.fill(
              child: showSearchList
                  ? TgChatSearchResultList(
                      hits: _searchHits,
                      query: _searchQuery,
                      topPadding: listTopPad,
                      bottomPadding: listBottomPad,
                      avatarCorners: prefs.avatarCorners,
                      avatarPathForSender: ctrl.avatarPathForSenderId,
                      onSelectHit: _jumpToHitIndex,
                    )
                  : ChatMessageList(
                      conversationId: widget.conversationId,
                      messages: msgs,
                      isGroup: conv?.kind == ConversationKind.group,
                      prefs: prefs,
                      scrollController: _scroll,
                      topPadding: listTopPad,
                      bottomPadding: listBottomPad,
                      loadingOlder: _loadingOlder,
                      highlightQuery: activeHighlightQuery,
                      highlightMessageId: _highlightMessageId,
                      keyForMessage: _keyForMessage,
                      shouldAnimate: _shouldAnimate,
                      avatarPathForSender: ctrl.avatarPathForSenderId,
                      isBotSender: ctrl.isBotSender,
                      myPubkey: myPubkey,
                      onSwipeReply: _startReply,
                      onTapReply: (targetId) => unawaited(_jumpToMessage(targetId)),
                      onToggleReaction: (m, emoji) {
                        unawaited(
                          ctrl.toggleReaction(message: m, emoji: emoji),
                        );
                      },
                      selectionMode: _selectionMode,
                      selectedIds: _selectedIds,
                      onToggleSelect: _toggleSelectMessage,
                      onOpenBubbleMenu: (bCtx, cur) =>
                          _openBubbleMenu(bCtx, cur, ctrl),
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
              isBot: isBotChat,
              avatarPath:
                  conv == null ? null : ctrl.avatarPathForConversation(conv),
              avatarCorners: prefs.avatarCorners,
              currentRoute: conv?.preferredRoute ?? RoutePreference.auto,
              onVoice: !canStartVoice
                  ? null
                  : () {
                      final session = ref.read(voiceProvider);
                      if (session != null) dialVoice(context, session, conv.id);
                    },
              onBack: widget.onBack,
              onSelectRoute: conv == null
                  ? null
                  : (r) => ctrl.setRoutePreference(widget.conversationId, r),
              onStartSearch: () {
                setState(() {
                  _searching = true;
                  _showStickers = false;
                });
                _measureComposer();
                WidgetsBinding.instance.addPostFrameCallback((_) {
                  if (mounted) _searchFocus.requestFocus();
                });
              },
              onExitSearch: _exitSearch,
              onShowInfo: conv == null
                  ? null
                  : () => showConversationInfoSheet(context, ctrl, conv),
              searching: _searching,
              searchController: _searchCtl,
              searchFocus: _searchFocus,
              onSearchChanged: _onSearchChanged,
              onSearchSubmitted: (_) {
                if (_searchHits.isNotEmpty) {
                  _jumpToHitIndex((_searchHitIdx + 1) % _searchHits.length);
                }
              },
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
              child: ActiveTransfersOverlay(
                transfers: activeTransfers,
                onCancel: ctrl.cancelP2pTransfer,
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
                child: _selectionMode
                    ? _buildSelectionBottomBar(context, ctrl, msgs, prefs)
                    : _searching
                        ? TgChatSearchBottomBar(
                            query: _searchQuery,
                            loading: _searchLoading,
                            totalHits: _searchHits.length,
                            currentIndex: _searchHitIdx,
                            listMode: _searchListMode,
                            onPrevOlder: _searchHits.isNotEmpty &&
                                    _searchHitIdx + 1 < _searchHits.length
                                ? () => _jumpToHitIndex(_searchHitIdx + 1)
                                : null,
                            onNextNewer: _searchHits.isNotEmpty &&
                                    _searchHitIdx > 0
                                ? () => _jumpToHitIndex(_searchHitIdx - 1)
                                : null,
                            onToggleListMode: () => setState(
                              () => _searchListMode = !_searchListMode,
                            ),
                          )
                        : (conv?.leftOrRemoved == true ||
                                sendRestriction != null)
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
                                  child: Row(
                                    mainAxisAlignment: MainAxisAlignment.center,
                                    children: <Widget>[
                                      Icon(
                                        conv?.leftOrRemoved == true
                                            ? Icons.block_rounded
                                            : Icons.volume_off_rounded,
                                        size: 16,
                                        color: TelegramColors.textSecondary,
                                      ),
                                      const SizedBox(width: 8),
                                      Flexible(
                                        child: Text(
                                          conv?.leftOrRemoved == true
                                              ? '你已退出或被移出该群，无法继续发送消息（历史记录无法远程抹除）'
                                              : sendRestriction!,
                                          textAlign: TextAlign.center,
                                          style: TextStyle(
                                            fontSize: 13,
                                            color: TelegramColors.textSecondary,
                                          ),
                                        ),
                                      ),
                                    ],
                                  ),
                                ),
                              )
                            : Column(
                                mainAxisSize: MainAxisSize.min,
                                children: [
                                  if (slowModeSecs > 0)
                                    Padding(
                                      padding: const EdgeInsets.only(bottom: 4),
                                      child: GlassSurface.capsule(
                                        radius: 14,
                                        padding: const EdgeInsets.symmetric(
                                          horizontal: 10,
                                          vertical: 3,
                                        ),
                                        child: Text(
                                          '慢速模式已开启 · 每 $slowModeSecs 秒可发一条消息',
                                          style: TextStyle(
                                            fontSize: 11.5,
                                            color: TelegramColors.textSecondary,
                                          ),
                                        ),
                                      ),
                                    ),
                                  if (mentionCandidates.isNotEmpty)
                                    MentionPickerOverlay(
                                      candidates: mentionCandidates,
                                      avatarCorners: prefs.avatarCorners,
                                      onSelect: _applyMention,
                                    ),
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
                                    recordingElapsed: _recordingElapsed,
                                    pendingFiles: _pendingFiles,
                                    pendingIsImage: _pendingIsImage,
                                    sendOriginal: _sendOriginal,
                                    onToggleSendOriginal: () => setState(
                                      () => _sendOriginal = !_sendOriginal,
                                    ),
                                    replyToMessage: _replyTo,
                                    onCancelReply: () {
                                      setState(() => _replyTo = null);
                                      _measureComposer();
                                    },
                                    editingMessage: _editing,
                                    onCancelEdit: _cancelEdit,
                                    ctrlEnterToSend: prefs.ctrlEnterToSend,
                                    onSend: () {
                                      if (_showStickers) {
                                        setState(() => _showStickers = false);
                                      }
                                      _send();
                                    },
                                    onPickAttachment: _pickFile,
                                    onToggleStickers: _toggleStickerPanel,
                                    onToggleVoice: _toggleVoiceRecord,
                                    onCancelVoice: () {
                                      _voiceTimer?.cancel();
                                      setState(() => _recordingElapsed = '');
                                      unawaited(
                                        ctrl.stopVoiceRecording(cancel: true),
                                      );
                                    },
                                    onRemovePendingFile: (idx) {
                                      setState(() {
                                        if (idx >= 0 &&
                                            idx < _pendingFiles.length) {
                                          _pendingFiles = List<PickedFileInfo>.from(
                                            _pendingFiles,
                                          )..removeAt(idx);
                                        }
                                      });
                                      _measureComposer();
                                    },
                                    onClearPendingFile: () {
                                      setState(() {
                                        _pendingFiles = <PickedFileInfo>[];
                                        _sendOriginal = false;
                                      });
                                      _measureComposer();
                                    },
                                  ),
                                  if (_showStickers)
                                    Padding(
                                      padding: EdgeInsets.fromLTRB(
                                        7,
                                        0,
                                        7,
                                        9 +
                                            MediaQuery.viewPaddingOf(context)
                                                .bottom,
                                      ),
                                      child: StickerPanel(
                                        controller: ctrl,
                                        onSelected: _sendStickerItem,
                                        onSelectedBuiltinLottie:
                                            _sendBuiltinLottie,
                                      ),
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
