import 'dart:async';

import 'package:flutter_webrtc/flutter_webrtc.dart';

import 'voice_bridge.dart';
import 'voice_quality.dart';

class VoiceSetupFailure implements Exception {
  const VoiceSetupFailure(this.message);
  final String message;
}

Map<String, dynamic> voicePeerConfiguration(List<String> stun) => {
  'iceServers': [
    for (final server in stun.toSet()) {'urls': 'stun:$server'},
  ],
  'sdpSemantics': 'unified-plan',
};

Future<String?> negotiateAudio(
  RTCPeerConnection pc,
  String? offer, {
  required bool Function() isCurrent,
  bool bridge = false,
}) async {
  const constraints = <String, dynamic>{
    'mandatory': {'OfferToReceiveAudio': true, 'OfferToReceiveVideo': false},
    'optional': [],
  };
  if (offer != null) {
    await pc.setRemoteDescription(RTCSessionDescription(offer, 'offer'));
    if (!isCurrent()) return null;
  }
  final desc = offer == null
      ? await pc.createOffer(constraints)
      : await pc.createAnswer(constraints);
  if (!isCurrent()) return null;
  final ice = Completer<void>();
  pc.onIceGatheringState = (state) {
    if (state == RTCIceGatheringState.RTCIceGatheringStateComplete &&
        !ice.isCompleted) {
      ice.complete();
    }
  };
  try {
    await pc.setLocalDescription(desc);
    await ice.future.timeout(const Duration(seconds: 5), onTimeout: () {});
    if (!isCurrent()) return null;
    final sdp = (await pc.getLocalDescription())?.sdp;
    if (sdp == null) throw const VoiceSetupFailure('无法生成本机音频描述');
    final media = sdp.split('\n').where((line) => line.startsWith('m='));
    if (media.isEmpty ||
        !media.first.startsWith('m=audio ') ||
        (media.length > 1 &&
            !(bridge &&
                media.length == 2 &&
                media.last.startsWith('m=application ') &&
                media.last.contains('UDP/DTLS/SCTP webrtc-datachannel')))) {
      throw const VoiceSetupFailure('设备未能协商纯音频通话');
    }
    return audioWithFec(sdp);
  } finally {
    pc.onIceGatheringState = null;
  }
}

/// 一路音轨，每人一条直连，ICE 候选收集后与 SDP 一次发送。
class VoiceMesh {
  VoiceMesh(this.send, this.changed);
  final Future<void> Function(String, String, String) send;
  final void Function(String, bool) changed;
  final _links = <String, RTCPeerConnection>{};
  final _opening = <String>{};
  final _left = <String>{};
  final _monitors = <String, VoiceMonitor>{};
  final _up = <String>{};
  final _since = <String, int>{};
  final _attempts = <String, int>{};
  final bridgePeers = <String>{};
  final bridge = VoiceBridge();
  final _epoch = <String, int>{};
  final _elapsed = Stopwatch()..start();
  String me = '';
  VoiceQuality? quality(String peer) => _monitors[peer]?.quality;
  Set<String> get peers => _links.keys.toSet();
  bool get weak => _monitors.values.any((monitor) => monitor.quality.weak);
  MediaStream? _mic;
  List<String> stun = const [];
  bool _closed = false;

  Future<void> open() async {
    final mic = await navigator.mediaDevices.getUserMedia({
      'video': false,
      'audio': {
        'echoCancellation': true,
        'noiseSuppression': true,
        'autoGainControl': true,
      },
    });
    if (_closed || mic.getAudioTracks().isEmpty) {
      await _release(mic);
      throw StateError('麦克风不可用');
    }
    _mic = mic;
  }

  void mute(bool muted) {
    for (final t in _mic?.getAudioTracks() ?? <MediaStreamTrack>[]) {
      t.enabled = !muted;
    }
  }

  Future<void> negotiate(String peer, [String? offer]) async {
    final mic = _mic;
    if (_closed || mic == null || _left.contains(peer) || !_opening.add(peer)) {
      return;
    }
    final epoch = _epoch[peer];
    final pc = await createPeerConnection(voicePeerConfiguration(stun));
    if (_closed || _left.contains(peer) || _epoch[peer] != epoch) {
      await pc.dispose();
      return;
    }
    _links[peer] = pc;
    pc.onConnectionState = (s) {
      if (_closed || _links[peer] != pc) return;
      if (s == RTCPeerConnectionState.RTCPeerConnectionStateConnected) {
        _up.add(peer);
        _since.remove(peer);
        _attempts.remove(peer);
        changed(peer, true);
      } else if (s == RTCPeerConnectionState.RTCPeerConnectionStateFailed ||
          s == RTCPeerConnectionState.RTCPeerConnectionStateDisconnected ||
          s == RTCPeerConnectionState.RTCPeerConnectionStateClosed) {
        _up.remove(peer);
        _since.putIfAbsent(peer, () => _elapsed.elapsed.inSeconds);
        changed(peer, false);
      }
    };
    final sender = await pc.addTrack(mic.getAudioTracks().first, mic);
    if (_closed || _links[peer] != pc) return;
    _monitors[peer] = VoiceMonitor(sender);
    var withBridge =
        bridgePeers.contains(peer) &&
        (offer == null || offer.contains('m=application '));
    if (withBridge) {
      try {
        await bridge.attach(peer, pc);
      } on Object {
        withBridge = offer != null;
      }
    }
    if (_closed || _links[peer] != pc) return;
    final local = await negotiateAudio(
      pc,
      offer,
      isCurrent: () => !_closed && _links[peer] == pc,
      bridge: withBridge,
    );
    if (local == null || _closed || _links[peer] != pc) return;
    await send(offer == null ? 'offer' : 'answer', peer, local);
    if (_links[peer] == pc && !_up.contains(peer)) {
      _since[peer] = _elapsed.elapsed.inSeconds;
    }
  }

  void tick() {
    if (_closed) return;
    final now = _elapsed.elapsed.inSeconds;
    final costs = <String, int>{};
    for (final peer in _up) {
      final monitor = _monitors[peer];
      if (monitor == null) continue;
      unawaited(monitor.sample(_links[peer]!));
      costs[peer] = monitor.quality.cost;
    }
    bridge.update(costs, now);
    for (final peer in _since.keys.toList()) {
      final pc = _links[peer];
      if (pc == null) continue;
      final elapsed = now - _since[peer]!;
      if (elapsed >= 5 && bridgePeers.contains(peer)) {
        unawaited(bridge.bridge(peer, pc, now));
      }
      final timeout =
          (bridgePeers.contains(peer) ? 17 : 9) +
          (me.compareTo(peer) > 0 ? 6 : 0);
      if (elapsed < timeout || (_attempts[peer] ?? 0) >= 2) continue;
      _attempts[peer] = (_attempts[peer] ?? 0) + 1;
      _since[peer] = now;
      final future = me.compareTo(peer) < 0
          ? reconnect(peer)
          : send('retry', peer, '');
      unawaited(future.catchError((Object _) {}));
    }
  }

  Future<void> reconnect(String peer, [String? offer]) async {
    if (_closed || _left.contains(peer)) return;
    await _drop(peer);
    await negotiate(peer, offer);
  }

  Future<void> retryRequested(String peer) async {
    if (_up.contains(peer) || me.compareTo(peer) >= 0) return;
    final started = _since[peer];
    if (_opening.contains(peer) &&
        (started == null || _elapsed.elapsed.inSeconds - started < 6)) {
      return;
    }
    await reconnect(peer);
  }

  void rejoin(String peer) {
    _left.remove(peer);
    _attempts.remove(peer);
  }

  Future<void> answer(String peer, String sdp) async {
    await _links[peer]?.setRemoteDescription(
      RTCSessionDescription(sdp, 'answer'),
    );
  }

  Future<void> remove(String peer) async {
    _left.add(peer);
    bridgePeers.remove(peer);
    _attempts.remove(peer);
    await _drop(peer);
  }

  Future<void> _drop(String peer) async {
    _epoch[peer] = (_epoch[peer] ?? 0) + 1;
    _opening.remove(peer);
    _since.remove(peer);
    _monitors.remove(peer);
    bridge.remove(peer);
    if (_up.remove(peer) && !_closed) changed(peer, false);
    final pc = _links.remove(peer);
    if (pc != null) {
      try {
        await pc.close();
      } finally {
        await pc.dispose();
      }
    }
  }

  Future<void> _release(MediaStream mic) async {
    try {
      for (final t in mic.getTracks()) {
        await t.stop();
      }
    } finally {
      await mic.dispose();
    }
  }

  Future<void> close() async {
    _closed = true;
    bridge.close();
    _elapsed.stop();
    final mic = _mic;
    _mic = null;
    await Future.wait([
      if (mic != null) _release(mic),
      for (final peer in _links.keys.toList()) remove(peer),
    ]);
  }
}
