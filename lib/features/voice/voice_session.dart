import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../api/echo_controller.dart';
import '../../ffi/cmd.dart';
import '../../ffi/echo_core_client.dart';
import 'voice_mesh.dart';

final voiceProvider = Provider<VoiceSession?>((ref) {
  final (pk, _) = ref.watch(
    echoControllerProvider.select(
      (c) => (c.appLocked ? null : c.identity?.pubkeyHex, c.accountGeneration),
    ),
  );
  if (pk == null) return null;
  final v = VoiceSession(ref.read(echoControllerProvider), pk);
  ref.onDispose(v.dispose);
  return v;
});

class VoiceSession extends ChangeNotifier {
  VoiceSession(this._ctrl, this.me) {
    _sub = _ctrl.voiceSignals.listen(_incoming);
  }
  final EchoController _ctrl;
  final String me;
  late final StreamSubscription<CoreArgs> _sub;
  String? _id;
  String? _cid;
  String? _caller;
  VoiceMesh? _mesh;
  Timer? _deadline, _check;
  final _connected = <String>{};
  bool _disposed = false;
  bool muted = false;
  bool ringing = false;
  bool busy = false;
  String? error;
  bool get active => _cid != null;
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

  String get status => ringing
      ? '语音来电 · 接听会向对方暴露 IP'
      : busy
      ? '正在准备麦克风…'
      : _connected.isEmpty
      ? '等待直连…'
      : '语音通话中 · ${_connected.length + 1} 人';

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

  void _timeout(int seconds) {
    _deadline?.cancel();
    _deadline = Timer(Duration(seconds: seconds), () => end('未接听或无法建立直连'));
  }

  Future<void> start(String cid) async {
    if (active || _disposed) return;
    _cid = cid;
    await _connect('invite');
  }

  Future<void> accept() async {
    if (!ringing || busy) return;
    await _connect('join');
  }

  Future<void> _connect(String action) async {
    busy = true;
    error = null;
    notifyListeners();
    late final VoiceMesh mesh;
    mesh = VoiceMesh(
      (action, peer, sdp) async {
        if (_mesh == mesh) await _command(action, peer: peer, sdp: sdp);
      },
      (peer, up) {
        if (_mesh != mesh) return;
        if (up) {
          _connected.add(peer);
          _deadline?.cancel();
        } else if (_connected.remove(peer) && _connected.isEmpty) {
          _timeout(12);
        }
        notifyListeners();
      },
    );
    _mesh = mesh;
    try {
      await mesh.open();
      if (_mesh != mesh) return;
      final result = await _command(action);
      if (_mesh != mesh) return;
      _id = result['id'] as String;
      mesh.stun = (result['stun'] as List).cast<String>();
      ringing = false;
      busy = false;
      _timeout(35);
      _check = Timer.periodic(const Duration(seconds: 12), (_) async {
        try {
          await _command('check');
        } on Object {
          if (_mesh == mesh) end('通话权限已变化或已结束');
        }
      });
      notifyListeners();
    } on Object {
      if (_mesh == mesh) end('无法开始通话，请检查麦克风权限、成员和代理设置');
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
      _timeout(35);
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
        _connected.remove(peer);
        if (_connected.isEmpty && !ringing) _timeout(12);
        notifyListeners();
        await mesh?.remove(peer);
        return;
      }
      if (mesh == null || ringing) return;
      switch (action) {
        case 'join':
        case 'ready':
          if (me.compareTo(peer) < 0) {
            await mesh.negotiate(peer);
          } else if (action == 'join') {
            await _command('ready', peer: peer);
          }
        case 'offer':
          await mesh.negotiate(peer, packet['sdp'] as String);
        case 'answer':
          await mesh.answer(peer, packet['sdp'] as String);
      }
    } on Object {
      if (_mesh == mesh && _cid?.startsWith('dm:') == true) end('语音连接失败');
    }
  }

  void toggleMute() {
    muted = !muted;
    _mesh?.mute(muted);
    notifyListeners();
  }

  void end([String? reason]) {
    if (_id != null) {
      unawaited(_command('leave').then<void>((_) {}, onError: (Object _) {}));
    }
    _deadline?.cancel();
    _check?.cancel();
    final mesh = _mesh;
    _mesh = null;
    if (mesh != null) unawaited(mesh.close().catchError((Object _) {}));
    _cid = _id = _caller = null;
    ringing = busy = muted = false;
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
