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

  GlobalKey _keyForMessage(String id) {
    if (_msgKeys.length > 320) {
      _msgKeys.clear();
    }
    return _msgKeys.putIfAbsent(id, GlobalKey.new);
  }

  void _onSearchChanged(String raw) {
    _searchDebounce?.cancel();
    final q = raw.trim();
    setState(() {
      _searchQuery = raw;
      if (q.isEmpty) {
        _searchReqId++;
        _searchLoading = false;
        _searchHits = const <EchoMessage>[];
        _searchHitIdx = 0;
        _searchListMode = false;
      } else {
        _searchLoading = true;
      }
    });
    if (q.isEmpty) return;
    final reqId = ++_searchReqId;
    _searchDebounce = Timer(const Duration(milliseconds: 180), () {
      unawaited(_runChatSearch(q, reqId));
    });
  }

  Future<void> _runChatSearch(String q, int reqId) async {
    final cid = widget.conversationId;
    try {
      final hits = await _controller.searchMessages(
        q,
        conversationId: cid,
        limit: 120,
      );
      if (!mounted ||
          widget.conversationId != cid ||
          !_searching ||
          reqId != _searchReqId) {
        return;
      }
      setState(() {
        _searchLoading = false;
        _searchHits = hits;
        _searchHitIdx = 0;
        if (hits.isEmpty) _searchListMode = false;
      });
      if (hits.isNotEmpty && !_searchListMode) {
        unawaited(_jumpToMessage(hits.first.id));
      }
    } on Object {
      if (!mounted || reqId != _searchReqId) return;
      setState(() {
        _searchLoading = false;
        _searchHits = const <EchoMessage>[];
      });
    }
  }

  void _jumpToHitIndex(int index) {
    if (_searchHits.isEmpty) return;
    final clamped = index.clamp(0, _searchHits.length - 1);
    setState(() {
      _searchHitIdx = clamped;
      _searchListMode = false;
    });
    unawaited(_jumpToMessage(_searchHits[clamped].id));
  }

  Future<void> _jumpToMessage(String targetId) async {
    final cid = widget.conversationId;
    final ok = await _controller.loadMessagesAround(cid, targetId);
    if (!mounted || widget.conversationId != cid || !ok) return;
    _highlightTimer?.cancel();
    setState(() => _highlightMessageId = targetId);
    _highlightTimer = Timer(const Duration(milliseconds: 1800), () {
      if (mounted && _highlightMessageId == targetId) {
        setState(() => _highlightMessageId = null);
      }
    });
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted || widget.conversationId != cid) return;
      _scrollToLoadedMessage(targetId, 0);
    });
  }

  void _scrollToLoadedMessage(String targetId, int attempt) {
    if (!mounted || !_scroll.hasClients) return;
    final ctx = _msgKeys[targetId]?.currentContext;
    if (ctx != null) {
      unawaited(
        Scrollable.ensureVisible(
          ctx,
          alignment: 0.45,
          duration: const Duration(milliseconds: 220),
          curve: Curves.easeOutCubic,
        ),
      );
      return;
    }
    if (attempt >= 4) return;
    final msgs = _controller.messagesOf(widget.conversationId);
    final idx = msgs.indexWhere((m) => m.id == targetId);
    if (idx < 0) return;
    final revIdx = msgs.length - 1 - idx;
    final maxExt = _scroll.position.maxScrollExtent;
    final frac = msgs.length <= 1 ? 0.0 : revIdx / (msgs.length - 1);
    final targetOffset = (frac * maxExt).clamp(0.0, maxExt);
    _scroll.jumpTo(targetOffset);
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) _scrollToLoadedMessage(targetId, attempt + 1);
    });
  }

  void _exitSearch() {
    _searchDebounce?.cancel();
    _searchReqId++;
    _searchFocus.unfocus();
    setState(() {
      _searching = false;
      _searchQuery = '';
      _searchLoading = false;
      _searchHits = const <EchoMessage>[];
      _searchHitIdx = 0;
      _searchListMode = false;
      _searchCtl.clear();
    });
    _measureComposer();
    _reportVisibility();
  }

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
    final olderBefore = _controller.messagesOf(cid).map((m) => m.id).toSet();
    try {
      final hasMore = await _controller.loadOlderMessages(cid);
      if (!mounted || widget.conversationId != cid) return;
      final messages = _controller.messagesOf(cid);
      for (final m in messages) {
        if (!olderBefore.contains(m.id)) _seenIds.add(m.id);
      }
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
    if (_historySeeded) return true;
    final nowSec = DateTime.now().millisecondsSinceEpoch ~/ 1000;
    return (nowSec - m.createdAt).abs() <= 8;
  }

  void _updateMentionQuery() {
    final selection = _input.selection;
    final match = _findConv(_controller)?.kind == ConversationKind.group &&
            selection.isCollapsed
        ? mentionQuery(
            _input.text,
            selection.isValid ? selection.baseOffset : _input.text.length,
          )
        : null;
    final start = match?.start ?? -1;
    if (_mentionQuery != match?.query || _mentionStart != start) {
      setState(() {
        _mentionQuery = match?.query;
        _mentionStart = start;
      });
    }
  }

  List<MentionCandidate> _mentionCandidates(
    EchoController ctrl,
    EchoConversation? conv,
  ) {
    final q = _mentionQuery;
    if (q == null || conv == null || conv.kind != ConversationKind.group) {
      return const <MentionCandidate>[];
    }
    final lowerQ = q.toLowerCase();
    final myPk = ctrl.identity?.pubkeyHex ?? '';
    final list = <MentionCandidate>[];
    if (conv.groupOwner == myPk &&
        ('所有人'.contains(lowerQ) || 'all'.contains(lowerQ) || lowerQ.isEmpty)) {
      list.add(
        const MentionCandidate(
          name: '所有人',
          target: 'all',
          insertText: '@所有人 ',
          subtitle: '提醒群内全部成员',
          isAll: true,
        ),
      );
    }
    final targets = mentionTargets({
      for (final member in conv.members)
        if (member != myPk && RegExp(r'^[0-9a-f]{64}$').hasMatch(member))
          member: ctrl.contactForSenderId(member),
    }, q);
    for (final target in targets) {
      final contact = target.contact;
      list.add(
        MentionCandidate(
          name: target.name,
          target: target.key,
          insertText:
              '@${target.address == target.key ? '${target.key.substring(0, 8)}…' : target.address} ',
          subtitle: target.name != target.address
              ? '@${target.address}'
              : contact?.isBot == true
              ? '独立 Bot'
              : '',
          avatarPath: contact?.avatarPath,
          isBot: contact?.isBot == true,
        ),
      );
    }
    return list;
  }

  void _applyMention(MentionCandidate candidate) {
    final text = _input.text;
    final cursor = _input.selection.isValid
        ? _input.selection.baseOffset.clamp(0, text.length)
        : text.length;
    final start = _mentionStart.clamp(0, cursor);
    final next = text.replaceRange(start, cursor, candidate.insertText);
    final nextOffset = start + candidate.insertText.length;
    _mentions.update(next);
    if (candidate.target != null) {
      _mentions.bind(start, nextOffset - 1, candidate.target!);
    }
    _input.value = TextEditingValue(
      text: next,
      selection: TextSelection.collapsed(offset: nextOffset),
    );
    setState(() {
      _mentionQuery = null;
      _mentionStart = -1;
    });
    _inputFocus.requestFocus();
  }

  void _startReply(EchoMessage msg) {
    if (msg.recalled) return;
    setState(() {
      _editing = null;
      _replyTo = msg;
      _selectionMode = false;
      _selectedIds.clear();
    });
    _measureComposer();
    _inputFocus.requestFocus();
  }

  void _startEdit(EchoMessage msg) {
    if (!msg.outgoing || msg.recalled || msg.attachmentName != null) return;
    setState(() {
      _replyTo = null;
      _editing = msg;
      _pendingFiles = <PickedFileInfo>[];
      _selectionMode = false;
      _selectedIds.clear();
    });
    _restoringDraft = true;
    _input.text = _mentions.restore(msg.mentionSource ?? msg.body);
    _input.selection = TextSelection.collapsed(offset: msg.body.length);
    _restoringDraft = false;
    _measureComposer();
    _inputFocus.requestFocus();
  }

  void _cancelEdit() {
    setState(() => _editing = null);
    _restoringDraft = true;
    _input.clear();
    _restoringDraft = false;
    _measureComposer();
  }

  void _toggleSelectMessage(EchoMessage msg) {
    setState(() {
      if (_selectedIds.contains(msg.id)) {
        _selectedIds.remove(msg.id);
        if (_selectedIds.isEmpty) _selectionMode = false;
      } else {
        _selectedIds.add(msg.id);
        _selectionMode = true;
      }
    });
    _measureComposer();
  }

  void _exitSelectionMode() {
    if (!_selectionMode && _selectedIds.isEmpty) return;
    setState(() {
      _selectionMode = false;
      _selectedIds.clear();
    });
    _measureComposer();
  }

  Future<void> _send() async {
    if (_sending) return;
    final text = _mentions.encode().trim();
    final cid = widget.conversationId;
    final generation = _draftGeneration;
    if (_controller.identity?.pubkeyHex != _draftAccount) return;
    final messenger = ScaffoldMessenger.of(context);

    // 1. 编辑已有消息
    final editingMsg = _editing;
    if (editingMsg != null) {
      if (text.isEmpty) return;
      setState(() => _sending = true);
      try {
        await ref.read(echoControllerProvider).editMessage(
              messageId: editingMsg.id,
              newBody: text,
            );
        if (!mounted || cid != widget.conversationId) return;
        _restoringDraft = true;
        _input.clear();
        _restoringDraft = false;
        setState(() => _editing = null);
      } on Object catch (e) {
        messenger.showSnackBar(SnackBar(content: Text('$e')));
      } finally {
        if (mounted) setState(() => _sending = false);
      }
      return;
    }

    // 2. 发送新消息（支持回复引用 + 多文件队列顺序发送）
    final files = List<PickedFileInfo>.from(_pendingFiles);
    if (text.isEmpty && files.isEmpty) return;
    final replyId = _replyTo?.id;
    setState(() => _sending = true);
    try {
      final ctrl = ref.read(echoControllerProvider);
      if (files.isEmpty) {
        await ctrl.sendMessage(
          conversationId: cid,
          body: text,
          replyToId: replyId,
        );
      } else {
        for (int i = 0; i < files.length; i++) {
          final f = files[i];
          await ctrl.sendMessage(
            conversationId: cid,
            body: i == 0 ? text : '',
            attachmentPath: f.path,
            attachmentName: f.name,
            sendOriginal: _sendOriginal,
            replyToId: i == 0 ? replyId : null,
          );
        }
      }
      if (!mounted ||
          cid != widget.conversationId ||
          _controller.identity?.pubkeyHex != _draftAccount) {
        return;
      }
      _sentInSession = true;
      if (generation != _draftGeneration) {
        setState(() {
          _pendingFiles = <PickedFileInfo>[];
          _sendOriginal = false;
          _replyTo = null;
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
          _pendingFiles = <PickedFileInfo>[];
          _sendOriginal = false;
          _replyTo = null;
          _mentionQuery = null;
          _mentionStart = -1;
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
    final files = await ref.read(echoControllerProvider).pickAttachments();
    if (files.isNotEmpty && mounted) {
      setState(() {
        _pendingFiles = <PickedFileInfo>[..._pendingFiles, ...files];
        _sendOriginal = false;
      });
      _measureComposer();
    }
  }

  bool get _pendingIsImage => _pendingFiles.any((f) {
        final name = f.name.toLowerCase();
        return name.endsWith('.jpg') ||
            name.endsWith('.jpeg') ||
            name.endsWith('.png') ||
            name.endsWith('.webp');
      });

  Future<void> _sendStickerItem(EchoStickerItem item) => _sendSticker(
        (ctrl, cid) => ctrl.sendSticker(conversationId: cid, sticker: item),
      );

  Future<void> _sendBuiltinLottie(BuiltinLottieEmoji emoji) => _sendSticker(
        (ctrl, cid) =>
            ctrl.sendBuiltinLottie(conversationId: cid, emoji: emoji),
      );

  Future<void> _sendSticker(
    Future<EchoMessage> Function(EchoController, String) send,
  ) async {
    if (_sending) return;
    final messenger = ScaffoldMessenger.of(context);
    setState(() {
      _sending = true;
      _showStickers = false;
    });
    try {
      await send(ref.read(echoControllerProvider), widget.conversationId);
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
        _voiceTimer?.cancel();
        setState(() => _recordingElapsed = '00:00');
        _voiceTimer = Timer.periodic(const Duration(seconds: 1), (_) {
          if (!mounted || !ctrl.isRecordingVoice) {
            _voiceTimer?.cancel();
            return;
          }
          final started = ctrl.recordingStartedAt;
          final secs = started == null
              ? 0
              : DateTime.now().difference(started).inSeconds;
          final mm = (secs ~/ 60).toString().padLeft(2, '0');
          final ss = (secs % 60).toString().padLeft(2, '0');
          setState(() => _recordingElapsed = '$mm:$ss');
        });
      } else {
        _voiceTimer?.cancel();
        final voice = await ctrl.stopVoiceRecording();
        if (mounted) {
          setState(() {
            _recordingElapsed = '';
            if (voice != null) {
              _pendingFiles = <PickedFileInfo>[..._pendingFiles, voice];
            }
          });
          _measureComposer();
        }
      }
    } on Object catch (e) {
      _voiceTimer?.cancel();
      if (mounted) setState(() => _recordingElapsed = '');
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
    final myPk = ctrl.identity?.pubkeyHex ?? '';
    final canEdit = msg.outgoing &&
        !msg.recalled &&
        msg.attachmentName == null &&
        parseBuiltinLottieBody(msg.body) == null &&
        msg.body.trim().isNotEmpty;
    final mySelectedReactions = <String>{
      for (final entry in msg.reactions.entries)
        if (myPk.isNotEmpty && entry.value.contains(myPk)) entry.key,
    };

    final actions = <TgPopupAction>[
      if (!msg.recalled)
        TgPopupAction(
          icon: Icons.reply_rounded,
          label: '回复',
          onTap: () => _startReply(msg),
        ),
      if (canEdit)
        TgPopupAction(
          icon: Icons.edit_outlined,
          label: '编辑',
          onTap: () => _startEdit(msg),
        ),
      if (!msg.recalled &&
          msg.body.trim().isNotEmpty &&
          parseBuiltinLottieBody(msg.body) == null)
        TgPopupAction(
          icon: Icons.copy_rounded,
          label: '复制文字',
          onTap: () {
            Clipboard.setData(ClipboardData(text: msg.body));
            messenger.showSnackBar(const SnackBar(content: Text('已复制消息文本')));
          },
        ),
      if (!msg.recalled)
        TgPopupAction(
          icon: Icons.forward_rounded,
          label: '转发',
          onTap: () {
            if (!mounted) return;
            showForwardTargetSheet(
              context,
              ctrl: ctrl,
              messageIds: <String>[msg.id],
              avatarCorners: ref.read(uiPrefsProvider).avatarCorners,
            );
          },
        ),
      TgPopupAction(
        icon: Icons.checklist_rounded,
        label: '多选',
        onTap: () => _toggleSelectMessage(msg),
      ),
      if (msg.outgoing &&
          !msg.recalled &&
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
      if (!msg.recalled &&
          msg.attachmentPath != null &&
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
      if (msg.outgoing && !msg.recalled)
        TgPopupAction(
          icon: Icons.undo_rounded,
          label: '撤回消息',
          danger: true,
          onTap: () async {
            try {
              await ctrl.recallMessage(msg.id);
            } on Object catch (e) {
              messenger.showSnackBar(SnackBar(content: Text('撤回失败：$e')));
            }
          },
        ),
      TgPopupAction(
        icon: Icons.delete_outline_rounded,
        label: '本地删除',
        danger: true,
        onTap: () async {
          try {
            await ctrl.deleteMessages(
              conversationId: msg.conversationId,
              messageIds: <String>[msg.id],
            );
          } on Object catch (e) {
            messenger.showSnackBar(SnackBar(content: Text('删除失败：$e')));
          }
        },
      ),
    ];

    showMessageActionPopup(
      context,
      anchor: anchor,
      outgoing: msg.outgoing,
      items: actions,
      selectedReactions: mySelectedReactions,
      onSelectReaction: msg.recalled
          ? null
          : (emoji) async {
              try {
                await ctrl.toggleReaction(message: msg, emoji: emoji);
              } on Object catch (e) {
                messenger.showSnackBar(SnackBar(content: Text('$e')));
              }
            },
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
              onVoice: conv == null || isBotChat || conv.isSavedMessages ||
                      conv.requestState != 'accepted' || conv.leftOrRemoved ||
                      conv.preferredRoute == RoutePreference.forceEmail ||
                      (conv.kind == ConversationKind.direct && conv.peerPubkey == null)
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
                        : conv?.leftOrRemoved == true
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

  Widget _buildSelectionBottomBar(
    BuildContext context,
    EchoController ctrl,
    List<EchoMessage> msgs,
    UiPrefs prefs,
  ) {
    final selectedMsgs = msgs
        .where((m) => _selectedIds.contains(m.id))
        .toList(growable: false);
    final messenger = ScaffoldMessenger.of(context);
    return Padding(
      padding: EdgeInsets.fromLTRB(
        10,
        0,
        10,
        10 + MediaQuery.viewPaddingOf(context).bottom,
      ),
      child: Center(
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 740),
          child: GlassSurface.capsule(
            radius: 22,
            padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 6),
            child: Row(
              children: <Widget>[
                IconButton(
                  tooltip: '退出多选',
                  icon: Icon(
                    Icons.close_rounded,
                    color: TelegramColors.textPrimary,
                  ),
                  onPressed: _exitSelectionMode,
                ),
                Text(
                  '已选 ${_selectedIds.length} 条',
                  style: TextStyle(
                    fontSize: 15,
                    fontWeight: FontWeight.w600,
                    color: TelegramColors.textPrimary,
                  ),
                ),
                const Spacer(),
                IconButton(
                  tooltip: '复制合并文本',
                  icon: Icon(Icons.copy_rounded, color: TelegramColors.accent),
                  onPressed: selectedMsgs.isEmpty
                      ? null
                      : () {
                          final combined = selectedMsgs
                              .where((m) => !m.recalled && m.body.trim().isNotEmpty)
                              .map((m) => '${m.senderName}: ${m.body}')
                              .join('\n');
                          if (combined.isNotEmpty) {
                            Clipboard.setData(ClipboardData(text: combined));
                            messenger.showSnackBar(
                              const SnackBar(content: Text('已复制选中消息')),
                            );
                          }
                          _exitSelectionMode();
                        },
                ),
                IconButton(
                  tooltip: '批量转发',
                  icon: Icon(
                    Icons.forward_rounded,
                    color: TelegramColors.accent,
                  ),
                  onPressed: selectedMsgs.isEmpty
                      ? null
                      : () async {
                          final ids = selectedMsgs
                              .where((m) => !m.recalled)
                              .map((m) => m.id)
                              .toList(growable: false);
                          final ok = await showForwardTargetSheet(
                            context,
                            ctrl: ctrl,
                            messageIds: ids,
                            avatarCorners: prefs.avatarCorners,
                          );
                          if (ok && mounted) _exitSelectionMode();
                        },
                ),
                IconButton(
                  tooltip: '批量本地删除',
                  icon: Icon(
                    Icons.delete_outline_rounded,
                    color: TelegramColors.danger,
                  ),
                  onPressed: selectedMsgs.isEmpty
                      ? null
                      : () async {
                          final ids = selectedMsgs
                              .map((m) => m.id)
                              .toList(growable: false);
                          final ok = await showTgConfirmDialog(
                            context,
                            title: '本地删除 ${ids.length} 条消息？',
                            content: '仅从本机移除，不影响对方设备。',
                            confirmLabel: '删除',
                            danger: true,
                          );
                          if (!ok) return;
                          await ctrl.deleteMessages(
                            conversationId: widget.conversationId,
                            messageIds: ids,
                          );
                          if (mounted) _exitSelectionMode();
                        },
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}
