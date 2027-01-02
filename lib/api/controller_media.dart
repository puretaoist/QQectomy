part of 'echo_controller.dart';

mixin _EchoMedia on _EchoState {
  DateTime? _lastAvatarCheck;

  Future<void> repairAvatar() async {
    final now = DateTime.now();
    if (_disposed ||
        appLocked ||
        !initialized ||
        (_lastAvatarCheck != null &&
            now.difference(_lastAvatarCheck!).inSeconds < 15)) {
      return;
    }
    _lastAvatarCheck = now;
    try {
      // Rust 读取资料时会校验内容并隔离损坏文件，再走现有头像补拉队列。
      await _reloadCoreState();
      if (!_disposed) notifyListeners();
    } on Object {
      // 下次资料同步会继续检查。
    }
  }

  Future<bool> fetchMedia(EchoMessage message) async {
    final account = identity?.pubkeyHex;
    if (account == null || appLocked) throw StateError('账号不可用');
    final result = await client.command(Cmd.fetchMedia, {
      'account': account,
      'conversation_id': message.conversationId,
      'message_id': message.id,
    });
    return result is Map && result['cached'] == true;
  }

  static const MethodChannel _fileChannel = MethodChannel(
    'com.qqectomy.app/file_picker',
  );

  Future<EchoMessage> sendMessage({
    required String conversationId,
    required String body,
    String? attachmentPath,
    String? attachmentName,
    RoutePreference? routeOverride,
    bool sendOriginal = false,
    String? replyToId,
  });

  Future<void> _requestMissingAvatars() async {
    // 旧版动态库没有原生调度器，保留兼容路径。
    if (_disposed || _nativeProfileSync) return;
    final account = identity?.pubkeyHex;
    if (account == null) return;
    final pending = <String>{};
    final now = DateTime.now();
    final targets = [
      for (final contact in contacts.followedBy(_groupBots.values))
        if ((contact.trustState == 'mutual' ||
                contact.trustState == 'group_bot') &&
            (contact.avatarPath == null ||
                _profileRefresh.contains(contact.pubkeyHex)))
          (
            peer: contact.pubkeyHex,
            hash: contact.avatarPath == null ? contact.avatarSha256 : null,
            group: null,
          ),
      for (final conv in conversations)
        if (conv.kind == ConversationKind.group &&
            !conv.leftOrRemoved &&
            conv.requestState == 'accepted' &&
            conv.id.startsWith('grp:') &&
            conv.avatarPath == null)
          (
            peer: conv.groupOwner,
            hash: conv.avatarSha256,
            group: conv.id.substring(4)
          ),
    ];
    for (final target in targets) {
      final peer = target.peer;
      final hash = target.hash;
      if (peer == null || peer.isEmpty || peer == account) continue;
      final profile = hash == null || hash.isEmpty;
      if (profile &&
          (target.group != null || !_profileRefresh.contains(peer))) {
        continue;
      }
      final key =
          '$account:$peer:${target.group ?? ''}:${profile ? 'profile' : hash}';
      pending.add(key);
      final direct = p2pStatus.isPeerConnected(peer);
      if (!direct && connectedRelayCount == 0) continue;
      final previous = _avatarAttempts[key];
      if (previous != null && now.isBefore(previous.retryAt)) continue;
      final count = previous?.count ?? 0;
      final relayOnly = connectedRelayCount > 0 && (!direct || count.isOdd);
      final delay = switch (count) {
        0 => 15,
        1 => 45,
        2 => 120,
        _ => 600,
      };
      _avatarAttempts[key] = (
        count: count + 1,
        retryAt: now.add(Duration(seconds: delay)),
      );
      try {
        final result =
            await client.command(Cmd.requestAvatar, <String, dynamic>{
          'peer_pubkey': peer,
          'group_id': target.group,
          'relay_only': relayOnly,
          if (profile || (target.group == null && count == 2))
            'refresh_profile': true,
        });
        if (_disposed || identity?.pubkeyHex != account) return;
        if (profile && result is Map && result['requested'] == true) {
          _profileRefresh.remove(peer);
          _avatarAttempts.remove(key);
        } else if (profile && result is Map && result['retry_after'] != null) {
          final wait = (result['retry_after'] as num?)?.toInt() ?? 60;
          _avatarAttempts[key] = (
            count: count + 1,
            retryAt: DateTime.now().add(Duration(seconds: wait.clamp(5, 3600))),
          );
        }
      } on Object {
        if (_disposed || identity?.pubkeyHex != account) return;
        continue;
      }
      if (_disposed || identity?.pubkeyHex != account) return;
    }
    _avatarAttempts.removeWhere((key, _) => !pending.contains(key));
    _avatarRetry?.cancel();
    if (_avatarAttempts.isNotEmpty && !_disposed) {
      final next = _avatarAttempts.values
          .map((attempt) => attempt.retryAt)
          .reduce((first, second) => first.isBefore(second) ? first : second);
      _avatarRetry =
          Timer(next.difference(DateTime.now()), _requestMissingAvatars);
    }
  }

  Future<void> pickAndSetAvatar() async {
    final path = await _pickAvatarPath();
    if (path == null) return;
    await _runAndReload(Cmd.setAvatar, <String, dynamic>{'file_path': path});
  }

  Future<String?> _pickAvatarPath() async {
    final file = await openFile(
      acceptedTypeGroups: const <XTypeGroup>[
        XTypeGroup(
          label: '头像图片',
          extensions: <String>['png', 'jpg', 'jpeg', 'webp'],
        ),
      ],
    );
    final path = file?.path.trim();
    return (path == null || path.isEmpty) ? null : path;
  }

  Future<void> setAvatarFromBytes(List<int> bytes) =>
      _runAndReload(Cmd.setAvatar, <String, dynamic>{
        'data_b64': base64Encode(bytes),
      });

  Future<void> clearAvatar() => _runAndReload(Cmd.clearAvatar);

  Future<void> pickAndSetGroupAvatar(String conversationId) async {
    final path = await _pickAvatarPath();
    if (path == null) return;
    await _runAndReload(Cmd.setGroupAvatar, <String, dynamic>{
      'conversation_id': conversationId,
      'file_path': path,
    });
  }

  Future<void> setGroupAvatarFromBytes(
    String conversationId,
    List<int> bytes,
  ) => _runAndReload(Cmd.setGroupAvatar, <String, dynamic>{
        'conversation_id': conversationId,
        'data_b64': base64Encode(bytes),
      });

  Future<void> clearGroupAvatar(String conversationId) =>
      _runAndReload(Cmd.clearGroupAvatar, <String, dynamic>{
        'conversation_id': conversationId,
      });

  Future<void> refreshStorageStats() async {
    final raw = await client.command(Cmd.getStorageStats);
    storageStats = EchoStorageStats.fromJson(raw as Map<String, dynamic>);
    notifyListeners();
  }

  Future<void> setMediaQuotaMb(int mb) =>
      _runAndReload(Cmd.setMediaQuotaMb, <String, dynamic>{'quota_mb': mb});

  Future<void> clearMediaCache() => _runAndReload(Cmd.clearMediaCache);

  int _stickerPanels = 0;
  Timer? _stickerRefresh;
  int _stickerRevision = 0;

  void attachStickerPanel() {
    if (++_stickerPanels == 1) unawaited(refreshStickers());
  }

  void detachStickerPanel() {
    if (--_stickerPanels == 0) _stickerRefresh?.cancel();
  }

  void _scheduleStickerRefresh() {
    if (_disposed || _stickerPanels == 0 || _stickerRefresh?.isActive == true) {
      return;
    }
    _stickerRefresh = Timer(const Duration(milliseconds: 350), () {
      if (!_disposed && _stickerPanels > 0) unawaited(refreshStickers());
    });
  }

  Future<List<EchoStickerItem>> refreshStickers({bool notify = true}) async {
    final revision = ++_stickerRevision;
    final generation = _accountGeneration;
    try {
      final raw = await client.command(Cmd.listStickers, <String, dynamic>{
        'limit': 200,
      });
      if (_disposed ||
          _accountGeneration != generation ||
          revision != _stickerRevision) {
        return stickers;
      }
      final list = (raw as List<dynamic>? ?? const <dynamic>[])
          .whereType<Map<String, dynamic>>()
          .map(EchoStickerItem.fromJson)
          .where((s) => s.path != null)
          .toList(growable: false);
      stickers = list;
      if (notify && !_disposed) notifyListeners();
      return list;
    } on Object {
      return stickers;
    }
  }

  Future<EchoStickerItem?> pickAndImportSticker() async {
    final file = await openFile(
      acceptedTypeGroups: const <XTypeGroup>[
        XTypeGroup(
          label: '贴纸 / Lottie 动效',
          extensions: <String>['png', 'jpg', 'jpeg', 'webp', 'gif', 'tgs', 'json'],
        ),
      ],
    );
    if (file == null) return null;
    return importStickerFromPath(file.path);
  }

  Future<EchoStickerItem?> importStickerFromPath(String path) async {
    // 交由 Rust 内核按 EXIF 方向校正、动图直通、透明 PNG / 照片 JPEG Q90→Q85 智能预处理
    final raw = await client.command(Cmd.saveSticker, <String, dynamic>{
      'file_path': path,
    });
    await refreshStickers();
    return raw is Map<String, dynamic> ? EchoStickerItem.fromJson(raw) : null;
  }

  Future<void> deleteSticker(String sha256) async {
    await client.command(Cmd.deleteSticker, <String, dynamic>{
      'sha256': sha256,
    });
    await refreshStickers();
  }

  Future<EchoMessage> sendSticker({
    required String conversationId,
    required EchoStickerItem sticker,
  }) async {
    final path = sticker.path;
    if (path == null || !File(path).existsSync()) {
      throw const EchoCoreException('贴纸文件已不存在，请重新导入');
    }
    final ext = stickerFileExtension(sticker.mime);
    final msg = await sendMessage(
      conversationId: conversationId,
      body: '',
      attachmentPath: path,
      attachmentName: 'sticker_${sticker.sha256}.$ext',
    );
    return msg;
  }

  /// 发送内置 Lottie 动态表情：仅发送轻量资源 ID，零动画文件传输。
  Future<EchoMessage> sendBuiltinLottie({
    required String conversationId,
    required BuiltinLottieEmoji emoji,
  }) =>
      sendMessage(
        conversationId: conversationId,
        body: emoji.wireBody,
      );

  /// 全平台多文件选择器（支持一次选中多张图片或多个文档，Android 兜底单选）。
  Future<List<PickedFileInfo>> pickAttachments() async {
    try {
      final files = await openFiles();
      if (files.isNotEmpty) {
        final out = <PickedFileInfo>[];
        for (final xf in files) {
          final len = await xf.length();
          out.add(PickedFileInfo(path: xf.path, name: xf.name, size: len));
        }
        return out;
      }
      return const <PickedFileInfo>[];
    } on MissingPluginException {
      final single = await pickAttachment();
      return single == null ? const <PickedFileInfo>[] : <PickedFileInfo>[single];
    } on Object {
      return const <PickedFileInfo>[];
    }
  }

  /// 全平台文件选择器（优先 `file_selector`，Android 不可用时兜底原生 MethodChannel）。
  Future<PickedFileInfo?> pickAttachment() async {
    try {
      final xf = await openFile();
      if (xf != null) {
        final len = await xf.length();
        return PickedFileInfo(path: xf.path, name: xf.name, size: len);
      }
      return null;
    } on MissingPluginException {
      // 回落到 Android 原生通道
    } on Object {
      // 若桌面/移动端取消或异常，尝试回落原生通道
    }
    try {
      final res = await _fileChannel.invokeMapMethod<String, dynamic>(
        'pickFile',
      );
      if (res == null) return null;
      return PickedFileInfo(
        path: (res['path'] ?? '').toString(),
        name: (res['name'] ?? 'attachment.bin').toString(),
        size: (res['size'] as num?)?.toInt() ?? 0,
      );
    } on MissingPluginException {
      return null;
    }
  }

  /// 全平台语音录制（`record` 插件，AAC-LC `.m4a` 32kbps，Android/Windows/macOS/iOS 通用）。
  Future<void> startVoiceRecording() async {
    if (isRecordingVoice || _startingVoiceRecording) return;
    _startingVoiceRecording = true;
    final generation = _accountGeneration;
    try {
      final rec = _recorder ??= AudioRecorder();
      if (!await rec.hasPermission()) {
        throw const EchoCoreException('缺少麦克风录音权限');
      }
      if (_disposed || _accountGeneration != generation) return;
      final tmp = await getTemporaryDirectory();
      if (_disposed || _accountGeneration != generation) return;
      final ts = DateTime.now().millisecondsSinceEpoch;
      final path = '${tmp.path}${Platform.pathSeparator}voice_$ts.m4a';
      await rec.start(
        const RecordConfig(
          encoder: AudioEncoder.aacLc,
          bitRate: 32000,
          sampleRate: 16000,
          numChannels: 1,
        ),
        path: path,
      );
      if (_disposed || _accountGeneration != generation) {
        await rec.stop();
        final f = File(path);
        if (await f.exists()) await f.delete();
        return;
      }
      _recordingPath = path;
      isRecordingVoice = true;
      recordingStartedAt = DateTime.now();
      notifyListeners();
    } finally {
      _startingVoiceRecording = false;
    }
  }

  /// 停止录音并返回录音文件信息（可直接作为语音附件发送）。
  Future<PickedFileInfo?> stopVoiceRecording({bool cancel = false}) async {
    if (!isRecordingVoice) return null;
    final path = await _recorder?.stop() ?? _recordingPath;
    _recordingPath = null;
    isRecordingVoice = false;
    recordingStartedAt = null;
    if (!_disposed) notifyListeners();
    if (path == null || path.isEmpty) return null;
    final f = File(path);
    if (cancel) {
      if (await f.exists()) await f.delete();
      return null;
    }
    if (!await f.exists()) return null;
    final size = await f.length();
    final name = path.split(Platform.pathSeparator).last;
    return PickedFileInfo(path: path, name: name, size: size);
  }
}
