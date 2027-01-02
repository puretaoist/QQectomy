part of 'chat_pane.dart';

/// 聊天面板的搜索、消息定位高亮、分页滚动可见性以及群聊 `@` 提及逻辑（从 `chat_pane.dart` 拆分）。
extension _ChatPaneNavigation on _ChatPaneState {
  GlobalKey _keyForMessage(String id) {
    if (_msgKeys.length > 320) {
      _msgKeys.clear();
    }
    return _msgKeys.putIfAbsent(id, GlobalKey.new);
  }

  void _onSearchChanged(String raw) {
    _searchDebounce?.cancel();
    final q = raw.trim();
    _mutate(() {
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
      _mutate(() {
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
      _mutate(() {
        _searchLoading = false;
        _searchHits = const <EchoMessage>[];
      });
    }
  }

  void _jumpToHitIndex(int index) {
    if (_searchHits.isEmpty) return;
    final clamped = index.clamp(0, _searchHits.length - 1);
    _mutate(() {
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
    _mutate(() => _highlightMessageId = targetId);
    _highlightTimer = Timer(const Duration(milliseconds: 1800), () {
      if (mounted && _highlightMessageId == targetId) {
        _mutate(() => _highlightMessageId = null);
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
    _mutate(() {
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
      _mutate(() => _atBottom = atBottom);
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
    _mutate(() => _loadingOlder = true);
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
        _mutate(() => _loadingOlder = false);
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
      _mutate(() {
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
    if (conv.canMentionAll(myPk) &&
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
    _mutate(() {
      _mentionQuery = null;
      _mentionStart = -1;
    });
    _inputFocus.requestFocus();
  }
}
