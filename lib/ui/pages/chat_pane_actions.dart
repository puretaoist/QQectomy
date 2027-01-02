part of 'chat_pane.dart';

/// 聊天面板的消息收发、文件/贴纸/语音录制、回复/编辑/多选与气泡操作浮层（从 `chat_pane.dart` 拆分）。
extension _ChatPaneActions on _ChatPaneState {
  void _startReply(EchoMessage msg) {
    if (msg.recalled) return;
    _mutate(() {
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
    _mutate(() {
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
    _mutate(() => _editing = null);
    _restoringDraft = true;
    _input.clear();
    _restoringDraft = false;
    _measureComposer();
  }

  void _toggleSelectMessage(EchoMessage msg) {
    _mutate(() {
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
    _mutate(() {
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
      _mutate(() => _sending = true);
      try {
        await ref.read(echoControllerProvider).editMessage(
              messageId: editingMsg.id,
              newBody: text,
            );
        if (!mounted || cid != widget.conversationId) return;
        _restoringDraft = true;
        _input.clear();
        _restoringDraft = false;
        _mutate(() => _editing = null);
      } on Object catch (e) {
        messenger.showSnackBar(SnackBar(content: Text('$e')));
      } finally {
        if (mounted) _mutate(() => _sending = false);
      }
      return;
    }

    // 2. 发送新消息（支持回复引用 + 多文件队列顺序发送）
    final files = List<PickedFileInfo>.from(_pendingFiles);
    if (text.isEmpty && files.isEmpty) return;
    final replyId = _replyTo?.id;
    _mutate(() => _sending = true);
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
        _mutate(() {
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
        _mutate(() {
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
      if (mounted) _mutate(() => _sending = false);
    }
  }

  bool _checkMediaAllowed() {
    final conv = _findConv(_controller);
    final myPk = _controller.identity?.pubkeyHex;
    if (conv != null && !conv.canSendMedia(myPk)) {
      ScaffoldMessenger.of(context).showSnackBar(
        const SnackBar(content: Text('当前群聊已禁止普通成员发送媒体、语音、文件或贴纸')),
      );
      return false;
    }
    return true;
  }

  Future<void> _pickFile() async {
    if (!_checkMediaAllowed()) return;
    final files = await ref.read(echoControllerProvider).pickAttachments();
    if (files.isNotEmpty && mounted) {
      _mutate(() {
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
    _mutate(() {
      _sending = true;
      _showStickers = false;
    });
    try {
      await send(ref.read(echoControllerProvider), widget.conversationId);
      _jumpToLatest();
    } on Object catch (e) {
      messenger.showSnackBar(SnackBar(content: Text('$e')));
    } finally {
      if (mounted) _mutate(() => _sending = false);
    }
  }

  void _toggleStickerPanel() {
    if (!_showStickers && !_checkMediaAllowed()) return;
    FocusScope.of(context).unfocus();
    _mutate(() => _showStickers = !_showStickers);
  }

  Future<void> _toggleVoiceRecord() async {
    final ctrl = ref.read(echoControllerProvider);
    if (!ctrl.isRecordingVoice && !_checkMediaAllowed()) return;
    final messenger = ScaffoldMessenger.of(context);
    try {
      if (!ctrl.isRecordingVoice) {
        await ctrl.startVoiceRecording();
        _voiceTimer?.cancel();
        _mutate(() => _recordingElapsed = '00:00');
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
          _mutate(() => _recordingElapsed = '$mm:$ss');
        });
      } else {
        _voiceTimer?.cancel();
        final voice = await ctrl.stopVoiceRecording();
        if (mounted) {
          _mutate(() {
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
      if (mounted) _mutate(() => _recordingElapsed = '');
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
