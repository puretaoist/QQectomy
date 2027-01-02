import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../api/echo_controller.dart';
import '../../ffi/cmd.dart';
import '../../ffi/echo_core_client.dart';
import '../../ui/prefs/ui_prefs.dart';
import 'voice_mesh.dart';
import 'voice_quality.dart';

final voiceProvider = Provider<VoiceSession?>((ref) {
  final (pk, _) = ref.watch(
    echoControllerProvider.select(
      (c) => (c.appLocked ? null : c.identity?.pubkeyHex, c.accountGeneration),
    ),
  );
  if (pk == null) return null;
  final v = VoiceSession(
    ref.read(echoControllerProvider),
    pk,
    readProfile: () =>
        VoiceQualityProfile.fromId(ref.read(uiPrefsProvider).voiceQualityProfile),
    saveProfile: (p) =>
        ref.read(uiPrefsProvider.notifier).setVoiceQualityProfile(p.id),
  );
  ref.onDispose(v.dispose);
  return v;
});

typedef VoiceMeshFactory = VoiceMesh Function(
  Future<void> Function(String, String, String) send,
  void Function(String, bool) changed,
);

class VoiceSession extends ChangeNotifier {
  VoiceSession(
    this._ctrl,
    this.me, {
    this.createMesh = VoiceMesh.new,
    this._readProfile,
    this._saveProfile,
  }) : profile = _readProfile?.call() ?? VoiceQualityProfile.gaming {
    _sub = _ctrl.voiceSignals.listen(_incoming);
  }
  final EchoController _ctrl;
  final VoiceMeshFactory createMesh;
  final VoiceQualityProfile Function()? _readProfile;
  final void Function(VoiceQualityProfile)? _saveProfile;
  final String me;
  late final StreamSubscription<CoreArgs> _sub;
  String? _id;
  String? _cid;
  String? _caller;
  VoiceMesh? _mesh;
  Timer? _deadline, _check, _pulse;
  final _duration = Stopwatch();
  final _connected = <String>{};
  bool _disposed = false;
  bool _negotiating = false;
  bool muted = false;
  bool deafened = false;
  bool details = false;
  bool ringing = false;
  bool busy = false;
  VoiceQualityProfile profile;
  String? error;

  bool get active => _cid != null;
  bool get group => _cid?.startsWith('grp:') == true;
  bool get connected => _connected.isNotEmpty;
  List<String> get participants => _mesh?.peers.toList() ?? [];
  bool online(String peer) => _connected.contains(peer);
  bool speaking(String peer) => _mesh?.quality(peer)?.speaking ?? false;
  int latency(String peer) => _mesh?.quality(peer)?.rtt ?? 0;
  int jitter(String peer) => _mesh?.quality(peer)?.jitterMs ?? 0;
  int lossPercent(String peer) =>
      ((_mesh?.quality(peer)?.loss ?? 0) * 100).round();
  int bitrateKbps(String peer) =>
      ((_mesh?.quality(peer)?.bitrate ?? profile.targetBitrate) / 1000).round();
  bool redActive(String peer) => _mesh?.quality(peer)?.redActive ?? false;
  String candidateType(String peer) =>
      _mesh?.quality(peer)?.candidateType ?? '';
  VoiceSignalGrade signalGrade(String peer) =>
      _mesh?.quality(peer)?.grade ?? VoiceSignalGrade.good;
  double peerVolume(String peer) => _mesh?.peerVolume(peer) ?? 1.0;

  /// 当前通话整体信号等级（取所有已连成员中最差的一项，便于及时发现弱网）。
  VoiceSignalGrade get overallGrade {
    var worst = VoiceSignalGrade.good;
    for (final peer in _connected) {
      final g = signalGrade(peer);
      if (g.index > worst.index) worst = g;
    }
    return worst;
  }

  /// 当前已连成员中的最高延迟（ms）。
  int get peakLatency {
    var maxRtt = 0;
    for (final peer in _connected) {
      final rtt = latency(peer);
      if (rtt > maxRtt) maxRtt = rtt;
    }
    return maxRtt;
  }

  bool get anyRedActive => _connected.any(redActive);
  bool get forwarding => _mesh?.bridge.forwarding ?? false;
  String? via(String peer) => _mesh?.bridge.hosts[peer];
  String nameOf(String peer) =>
      _ctrl.contactForSenderId(peer)?.name ??
      peer.substring(0, peer.length.clamp(0, 8));
  String get elapsed => formatCallDuration(_duration.elapsed.inSeconds);

  Future<CoreArgs> history(String cid) async {
    if (_disposed || _ctrl.appLocked) throw StateError('账号不可用');
    final raw = await _ctrl.client.command(Cmd.voiceAction, {
      'action': 'history',
      'account': me,
      'conversation_id': cid,
    });
    if (_disposed || _ctrl.appLocked) throw StateError('账号不可用');
    return raw is CoreArgs ? raw : {};
  }

  String get title {
    final chat = _ctrl.acceptedConversations
        .where((c) => c.id == _cid)
        .firstOrNull;
    final name = _caller == null
        ? null
        : _ctrl.contactForSenderId(_caller!)?.name;
    return [
      if (name != null && _cid?.startsWith('grp:') == true) name,
      chat?.title ?? '语音通话',
    ].join(' · ');
  }

  String get status {
    if (ringing) return '语音来电 · 接听会向对方暴露 IP';
    if (busy) return '正在准备麦克风…';
    if (_connected.isEmpty) {
      return _negotiating ? '正在建立低延迟语音直连…' : '等待接听…';
    }
    final rtt = peakLatency;
    return [
      elapsed,
      '${_connected.length + 1} 人',
      profile.shortLabel,
      if (rtt > 0) '${rtt}ms',
      if (anyRedActive) 'RED',
      if (_mesh?.weak == true) '弱网自适应',
      if (forwarding) '转发中',
      if (deafened) '已闭耳',
    ].join(' · ');
  }

  /// 切换语音音质档位（通话前持久化；通话中立即生效于当前发送码率上限）。
  Future<void> setProfile(VoiceQualityProfile next) async {
    profile = next;
    _saveProfile?.call(next);
    final mesh = _mesh;
    if (mesh != null) {
      await mesh.setProfile(next);
    }
    if (!_disposed) notifyListeners();
  }

  /// 调节单个队友收听音量（0.0 ~ 2.0）。
  Future<void> setPeerVolume(String peer, double volume) async {
    await _mesh?.setPeerVolume(peer, volume);
    if (!_disposed) notifyListeners();
  }

  /// 一键闭耳（同时静音己方麦克风与所有队友音频）。
  Future<void> toggleDeafen() async {
    deafened = !deafened;
    await _mesh?.setDeafened(deafened);
    if (!_disposed) notifyListeners();
  }

  Future<CoreArgs> _command(String action, {String? peer, String? sdp}) async {
    if (_ctrl.identity?.pubkeyHex != me || _cid == null) {
      throw StateError('账号已切换');
    }
    final raw = await _ctrl.client.command(Cmd.voiceAction, {
      'action': action,
      'account': me,
      'conversation_id': _cid,
      'call_id': ?_id,
      'peer': ?peer,
      'sdp': ?sdp,
    });
    return raw is CoreArgs ? raw : {};
  }

  void _timeout(int seconds, String reason) {
    _deadline?.cancel();
    _deadline = Timer(Duration(seconds: seconds), () => end(reason));
  }

  void _beginNegotiation() {
    if (_negotiating) return;
    _negotiating = true;
    _timeout(35, '语音直连超时，请尝试切换网络');
  }

  String _failure(Object cause, String fallback) {
    if (cause is VoiceSetupFailure) return cause.message;
    if (cause is EchoCoreException) return cause.message;
    return fallback;
  }

  Future<void> start(
    String cid, {
    String? room,
    VoiceQualityProfile? overrideProfile,
  }) async {
    if (active || _disposed) return;
    if (overrideProfile != null) {
      profile = overrideProfile;
      _saveProfile?.call(overrideProfile);
    } else if (_readProfile != null) {
      profile = _readProfile();
    }
    _cid = cid;
    _id = room;
    await _connect(room == null ? 'invite' : 'enter');
  }

  Future<void> accept() async {
    if (!ringing || busy) return;
    if (_readProfile != null) profile = _readProfile();
    await _connect('join');
  }

  Future<void> _connect(String action) async {
    busy = true;
    error = null;
    notifyListeners();
    late final VoiceMesh mesh;
    mesh = createMesh(
      (action, peer, sdp) async {
        if (_mesh == mesh) {
          await _command(action, peer: peer, sdp: sdp.isEmpty ? null : sdp);
        }
      },
      (peer, up) {
        if (_mesh != mesh) return;
        if (up) {
          error = null;
          _connected.add(peer);
          if (!_duration.isRunning) {
            _duration.start();
            unawaited(
              _command('connected').then<void>((_) {}, onError: (Object _) {}),
            );
          }
          _deadline?.cancel();
        } else if (_connected.remove(peer) && _connected.isEmpty) {
          _timeout(32, '语音连接已中断');
        }
        notifyListeners();
      },
    );
    _mesh = mesh;
    mesh.me = me;
    mesh.profile = profile;
    try {
      await mesh.open();
    } on Object {
      if (_mesh == mesh) end('无法打开麦克风，请检查权限和音频设备');
      return;
    }
    if (_mesh != mesh) return;
    try {
      final cid = _cid!;
      final result = await _command(action);
      if (_mesh != mesh) {
        if (action == 'invite' && result['id'] is String) {
          await _leave(cid, result['id'] as String);
        }
        return;
      }
      _id = result['id'] as String;
      mesh.stun = (result['stun'] as List).cast<String>();
      final turnRaw = result['turn'];
      if (turnRaw is Map) {
        final server = VoiceTurnServer(
          url: (turnRaw['url'] ?? '').toString(),
          username: (turnRaw['username'] ?? '').toString(),
          credential: (turnRaw['credential'] ?? '').toString(),
        );
        mesh.turn = server.valid ? server : null;
      } else {
        mesh.turn = null;
      }
      ringing = false;
      busy = false;
      if (action != 'invite') {
        _beginNegotiation();
      } else {
        _timeout(35, '无人接听');
      }
      _pulse = Timer.periodic(const Duration(seconds: 1), (_) {
        if (_mesh != mesh) return;
        mesh.tick();
        notifyListeners();
      });
      _check = Timer.periodic(const Duration(seconds: 12), (_) async {
        try {
          await _command('check');
        } on Object {
          if (_mesh == mesh) end('通话权限已变化或已结束');
        }
      });
      notifyListeners();
    } on Object catch (cause) {
      if (_mesh == mesh) end(_failure(cause, '无法发起或接听语音通话'));
    }
  }

  Future<void> _incoming(CoreArgs event) async {
    if (_disposed || event['account'] != me) return;
    final packet = event['packet'] as CoreArgs;
    final action = packet['action'] as String;
    final peer = event['peer'] as String;
    if (action == 'invite' && !active) {
      _cid = event['conversation_id'] as String;
      _id = packet['id'] as String;
      _caller = peer;
      ringing = true;
      error = null;
      _timeout(35, '来电已超时');
      notifyListeners();
      return;
    }
    if (_id != packet['id'] || _cid != event['conversation_id']) return;
    final mesh = _mesh;
    try {
      if (action == 'leave') {
        if (_cid!.startsWith('dm:') || ringing && peer == _caller) {
          end();
          return;
        }
        if (_connected.remove(peer) && _connected.isEmpty) {
          _timeout(12, '其他成员已离开');
        }
        notifyListeners();
        await mesh?.remove(peer);
        return;
      }
      if (mesh == null || ringing) return;
      if (group && (packet['serial'] as int? ?? 0) > 0) {
        mesh.bridgePeers.add(peer);
      }
      if (!_negotiating) {
        _beginNegotiation();
        notifyListeners();
      }
      switch (action) {
        case 'join':
        case 'ready':
          if (action == 'join') mesh.rejoin(peer);
          if (me.compareTo(peer) < 0) {
            await mesh.negotiate(peer);
          } else if (action == 'join') {
            await _command('ready', peer: peer);
          }
        case 'offer':
          final offer = packet['sdp'] as String;
          if (mesh.peers.contains(peer)) {
            await mesh.reconnect(peer, offer);
          } else {
            await mesh.negotiate(peer, offer);
          }
        case 'answer':
          await mesh.answer(peer, packet['sdp'] as String);
        case 'retry':
          await mesh.retryRequested(peer);
      }
    } on Object catch (cause) {
      if (_mesh != mesh || mesh == null) return;
      final message = _failure(cause, '音频协商失败，请确认双方均已更新');
      if (_cid?.startsWith('dm:') == true) {
        end(message);
      } else {
        await mesh.remove(peer).catchError((Object _) {});
        if (_mesh == mesh && _connected.isEmpty) {
          error = message;
          notifyListeners();
        }
      }
    }
  }

  void toggleMute() {
    muted = !muted;
    if (!muted && deafened) {
      // 主动取消闭麦时自动退出闭耳
      deafened = false;
      unawaited(_mesh?.setDeafened(false));
    }
    _mesh?.mute(muted);
    notifyListeners();
  }

  void toggleDetails() {
    details = !details;
    notifyListeners();
  }

  Future<void> _leave(String cid, String id) async {
    if (_ctrl.identity?.pubkeyHex != me) return;
    try {
      await _ctrl.client.command(Cmd.voiceAction, {
        'action': 'leave',
        'account': me,
        'conversation_id': cid,
        'call_id': id,
      });
    } on Object {
      return;
    }
  }

  void end([String? reason]) {
    if (_id != null) unawaited(_leave(_cid!, _id!));
    _deadline?.cancel();
    _check?.cancel();
    _pulse?.cancel();
    _duration.stop();
    _duration.reset();
    final mesh = _mesh;
    _mesh = null;
    if (mesh != null) unawaited(mesh.close().catchError((Object _) {}));
    _cid = _id = _caller = null;
    ringing = busy = muted = deafened = details = _negotiating = false;
    error = reason;
    _connected.clear();
    if (!_disposed) notifyListeners();
  }

  @override
  void dispose() {
    _disposed = true;
    unawaited(_sub.cancel());
    end();
    super.dispose();
  }
}

String formatCallDuration(int seconds) =>
    '${(seconds ~/ 60).toString().padLeft(2, "0")}:${(seconds % 60).toString().padLeft(2, "0")}';
