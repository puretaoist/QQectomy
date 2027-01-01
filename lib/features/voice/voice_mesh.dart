import 'dart:async';

import 'package:flutter_webrtc/flutter_webrtc.dart';

/// 一路音轨，每人一条直连，ICE 候选收集后与 SDP 一次发送。
class VoiceMesh {
  VoiceMesh(this.send, this.changed);
  final Future<void> Function(String, String, String) send;
  final void Function(String, bool) changed;
  final _links = <String, RTCPeerConnection>{};
  final _opening = <String>{};
  final _left = <String>{};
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
    final pc = await createPeerConnection({
      'iceServers': [
        {'urls': stun.map((s) => 'stun:$s').toList()},
      ],
      'sdpSemantics': 'unified-plan',
    });
    if (_closed || _left.contains(peer)) {
      await pc.dispose();
      return;
    }
    _links[peer] = pc;
    final ice = Completer<void>();
    pc.onIceGatheringState = (s) {
      if (!ice.isCompleted &&
          s == RTCIceGatheringState.RTCIceGatheringStateComplete) {
        ice.complete();
      }
    };
    pc.onConnectionState = (s) {
      if (_closed || _links[peer] != pc) return;
      if (s == RTCPeerConnectionState.RTCPeerConnectionStateConnected) {
        changed(peer, true);
      } else if (s == RTCPeerConnectionState.RTCPeerConnectionStateFailed ||
          s == RTCPeerConnectionState.RTCPeerConnectionStateDisconnected ||
          s == RTCPeerConnectionState.RTCPeerConnectionStateClosed) {
        changed(peer, false);
      }
    };
    await pc.addTrack(mic.getAudioTracks().first, mic);
    if (offer != null) {
      await pc.setRemoteDescription(RTCSessionDescription(offer, 'offer'));
    }
    final desc = offer == null
        ? await pc.createOffer()
        : await pc.createAnswer();
    await pc.setLocalDescription(desc);
    await ice.future.timeout(const Duration(seconds: 5), onTimeout: () {});
    if (_closed || _links[peer] != pc) return;
    final local = await pc.getLocalDescription();
    if (_closed || _links[peer] != pc) return;
    if (local?.sdp == null) throw StateError('无法生成音频描述');
    await send(offer == null ? 'offer' : 'answer', peer, local!.sdp!);
  }

  Future<void> answer(String peer, String sdp) async {
    await _links[peer]?.setRemoteDescription(
      RTCSessionDescription(sdp, 'answer'),
    );
  }

  Future<void> remove(String peer) async {
    _left.add(peer);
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
    final mic = _mic;
    _mic = null;
    await Future.wait([
      if (mic != null) _release(mic),
      for (final peer in _links.keys.toList()) remove(peer),
    ]);
  }
}
