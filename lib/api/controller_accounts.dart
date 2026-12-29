part of 'echo_controller.dart';

mixin _EchoAccounts on _EchoMedia {
  Future<void> _reloadAccount() async {
    final generation = ++_accountGeneration;
    _resumeTask = null;
    _conversationSyncPending = false;
    _recentMessageIds.clear();
    _markedThrough.clear();
    _renderedIds.clear();
    _tailDropped.clear();
    _visibleConversationId = null;
    _profileRefresh.clear();
    _avatarRetry?.cancel();
    _avatarAttempts.clear();
    _messages.clear();
    _transfers.clear();
    if (isRecordingVoice) {
      unawaited(stopVoiceRecording(cancel: true));
    }
    await _reloadCoreState();
    if (!_disposed && generation == _accountGeneration) {
      notifyListeners();
    }
  }

  Future<void> importNsec(String nsec) async {
    await importAccount(nsec: nsec);
  }

  /// 显式二次确认导出私钥（普通 `get_identity` 永不返回 `nsec`）。
  Future<String> exportNsec({required bool confirm, String? pin}) async {
    final raw = (await client.command(Cmd.exportNsec, <String, dynamic>{
      'confirm': confirm,
      if (pin != null) 'pin': pin,
    })) as Map<String, dynamic>;
    return (raw['nsec'] ?? '').toString();
  }

  Future<void> createAccount({
    required String displayName,
    String localNote = '',
  }) async {
    await client.command(Cmd.createAccount, <String, dynamic>{
      'display_name': displayName,
      'local_note': localNote,
    });
    await _reloadAccount();
  }

  Future<void> importAccount({
    required String nsec,
    String? displayName,
    String? localNote,
    bool switchImmediately = true,
  }) async {
    await client.command(Cmd.importAccount, <String, dynamic>{
      'nsec': nsec.trim(),
      if (displayName != null && displayName.trim().isNotEmpty)
        'display_name': displayName.trim(),
      if (localNote != null && localNote.trim().isNotEmpty)
        'local_note': localNote.trim(),
      'switch_immediately': switchImmediately,
    });
    if (switchImmediately) {
      await _reloadAccount();
    } else {
      await _reloadCoreState();
      if (!_disposed) notifyListeners();
    }
  }

  Future<void> switchAccount(String pubkeyHex) async {
    await client.command(Cmd.switchAccount, <String, dynamic>{
      'pubkey_hex': pubkeyHex,
    });
    await _reloadAccount();
  }

  Future<void> updateAccountNote(String pubkeyHex, String localNote) async {
    await client.command(Cmd.updateAccountNote, <String, dynamic>{
      'pubkey_hex': pubkeyHex,
      'local_note': localNote,
    });
    await _reloadCoreState();
    notifyListeners();
  }

  Future<void> deleteAccount({
    required String pubkeyHex,
    required String confirmNpubPrefix,
  }) async {
    final deletingActive = identity?.pubkeyHex == pubkeyHex;
    await client.command(Cmd.deleteAccount, <String, dynamic>{
      'pubkey_hex': pubkeyHex,
      'confirm_npub_prefix': confirmNpubPrefix,
    });
    if (deletingActive) {
      await _reloadAccount();
    } else {
      await _reloadCoreState();
      if (!_disposed) notifyListeners();
    }
  }

  Future<void> setAppLockPin(String pin) async {
    await client.command(Cmd.setAppLockPin, <String, dynamic>{'pin': pin});
    appLockEnabled = true;
    appLocked = false;
    await _reloadCoreState();
    notifyListeners();
  }

  Future<void> clearAppLockPin(String currentPin) async {
    await client.command(Cmd.clearAppLockPin, <String, dynamic>{
      'current_pin': currentPin,
    });
    appLockEnabled = false;
    appLocked = false;
    await _reloadCoreState();
    notifyListeners();
  }

  Future<bool> unlockAppWithPin(String pin) async {
    final raw = (await client.command(Cmd.verifyAppLockPin, <String, dynamic>{
      'pin': pin,
    })) as Map<String, dynamic>;
    final ok = (raw['verified'] as bool?) ?? false;
    if (ok) {
      appLocked = false;
      notifyListeners();
    }
    return ok;
  }

  Future<EchoBackupPreview> exportAccountBackup({
    required String passphrase,
    bool includeMedia = true,
    String? outPath,
  }) async {
    final raw =
        (await client.command(Cmd.exportAccountBackup, <String, dynamic>{
      'passphrase': passphrase,
      'include_media': includeMedia,
      if (outPath != null && outPath.trim().isNotEmpty)
        'out_path': outPath.trim(),
    })) as Map<String, dynamic>;
    return EchoBackupPreview.fromJson(raw);
  }

  Future<EchoBackupPreview> previewAccountBackup(String filePath) async {
    final raw =
        (await client.command(Cmd.previewAccountBackup, <String, dynamic>{
      'file_path': filePath,
    })) as Map<String, dynamic>;
    return EchoBackupPreview.fromJson(raw);
  }

  Future<void> importAccountBackup({
    required String filePath,
    required String passphrase,
    bool overwriteExisting = false,
    bool switchImmediately = true,
  }) async {
    await client.command(Cmd.importAccountBackup, <String, dynamic>{
      'file_path': filePath,
      'passphrase': passphrase,
      'overwrite_existing': overwriteExisting,
      'switch_immediately': switchImmediately,
    });
    if (switchImmediately || overwriteExisting) {
      await _reloadAccount();
    } else {
      await _reloadCoreState();
      if (!_disposed) notifyListeners();
    }
  }

  Future<String?> pickBackupFilePath() async {
    final info = await pickAttachment();
    return info?.path;
  }
}
