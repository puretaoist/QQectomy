import 'dart:async';

import 'package:flutter_webrtc/flutter_webrtc.dart';

import 'voice_bridge.dart';
import 'voice_quality.dart';

class VoiceSetupFailure implements Exception {
  const VoiceSetupFailure(this.message);
  final String message;
}

/// 可选自定义 TURN 中继配置（用于双对称 NAT 1v1 场景兜底）。
class VoiceTurnServer {
  const VoiceTurnServer({
    required this.url,
    this.username = '',
    this.credential = '',
  });

  final String url;
  final String username;
  final String credential;

  bool get valid {
    final lower = url.trim().toLowerCase();
    return lower.startsWith('turn:') || lower.startsWith('turns:');
  }

  Map<String, dynamic> toIceServer() => <String, dynamic>{
    'urls': url.trim(),
    if (username.trim().isNotEmpty) 'username': username.trim(),
    if (credential.isNotEmpty) 'credential': credential,
  };
}

Map<String, dynamic> voicePeerConfiguration(
  List<String> stun, {
  VoiceTurnServer? turn,
}) => {
  'iceServers': [
    for (final server in stun.toSet()) {'urls': 'stun:$server'},
    if (turn != null && turn.valid) turn.toIceServer(),
  ],
  'sdpSemantics': 'unified-plan',
  // 低延迟 WebRTC 底层参数：单通道复用 + 必选 RTCP Mux + 预热 2 个 ICE 候选池
  'bundlePolicy': 'max-bundle',
  'rtcpMuxPolicy': 'require',
  'iceCandidatePoolSize': 2,
};

/// 智能 ICE 收集与纯音频 SDP 协商：
/// - 收到首个公网反射/中继候选（srflx/relay）后仅追加 450ms 收尾窗口，将建连从 5s 级压至 ~1s；
/// - 仅存在 host 候选时等待 1500ms 给 STUN 返回留出时间，最长兜底 3500ms；
/// - 协商前注入游戏级 Opus + RFC 2198 audio/red + ptime 参数。
Future<String?> negotiateAudio(
  RTCPeerConnection pc,
  String? offer, {
  required bool Function() isCurrent,
  bool bridge = false,
  VoiceQualityProfile profile = VoiceQualityProfile.gaming,
  Duration earlySrflxGrace = const Duration(milliseconds: 450),
  Duration earlyHostGrace = const Duration(milliseconds: 1500),
  Duration maxGatherWait = const Duration(milliseconds: 3500),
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
  Timer? graceTimer;
  var hasPublicCandidate = false;
  var hasHostCandidate = false;

  void finishIce() {
    graceTimer?.cancel();
    if (!ice.isCompleted) ice.complete();
  }

  void scheduleGrace(Duration delay) {
    graceTimer?.cancel();
    graceTimer = Timer(delay, finishIce);
  }

  pc.onIceGatheringState = (state) {
    if (state == RTCIceGatheringState.RTCIceGatheringStateComplete) {
      finishIce();
    }
  };
  pc.onIceCandidate = (candidate) {
    final raw = candidate.candidate ?? '';
    if (raw.isEmpty) {
      finishIce();
      return;
    }
    if (raw.contains(' typ srflx') || raw.contains(' typ relay')) {
      if (!hasPublicCandidate) {
        hasPublicCandidate = true;
        scheduleGrace(earlySrflxGrace);
      }
    } else if (raw.contains(' typ host') && !hasPublicCandidate && !hasHostCandidate) {
      hasHostCandidate = true;
      scheduleGrace(earlyHostGrace);
    }
  };

  try {
    await pc.setLocalDescription(desc);
    await ice.future.timeout(maxGatherWait, onTimeout: () {});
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
    return tuneVoiceAudioSdp(sdp, profile: profile);
  } finally {
    graceTimer?.cancel();
    pc.onIceGatheringState = null;
    pc.onIceCandidate = null;
  }
}

/// 一路音轨，每人一条直连，快速收集 ICE 候选后随调优 SDP 一次发送。
class VoiceMesh {
  VoiceMesh(this.send, this.changed);
  final Future<void> Function(String, String, String) send;
  final void Function(String, bool) changed;
  final _links = <String, RTCPeerConnection>{};
  final _opening = <String>{};
  final _left = <String>{};
  final _monitors = <String, VoiceMonitor>{};
  final _remoteTracks = <String, MediaStreamTrack>{};
  final _peerVolumes = <String, double>{};
  final _up = <String>{};
  final _since = <String, int>{};
  final _attempts = <String, int>{};
  final bridgePeers = <String>{};
  final bridge = VoiceBridge();
  final _epoch = <String, int>{};
  final _elapsed = Stopwatch()..start();
  String me = '';
  VoiceQualityProfile profile = VoiceQualityProfile.gaming;
  VoiceTurnServer? turn;
  bool _muted = false;
  bool _deafened = false;

  VoiceQuality? quality(String peer) => _monitors[peer]?.quality;
  Set<String> get peers => _links.keys.toSet();
  bool get weak => _monitors.values.any((monitor) => monitor.quality.weak);
  double peerVolume(String peer) => _peerVolumes[peer] ?? 1.0;

  MediaStream? _mic;
  List<String> stun = const [];
  bool _closed = false;

  Future<void> open() async {
    MediaStream mic;
    try {
      mic = await navigator.mediaDevices.getUserMedia({
        'video': false,
        'audio': <String, dynamic>{
          'echoCancellation': true,
          'noiseSuppression': !profile.preserveMusic,
          'autoGainControl': !profile.preserveMusic,
          'sampleRate': 48000,
          'channelCount': profile.stereo ? 2 : 1,
          if (!profile.preserveMusic) 'googHighpassFilter': true,
          if (!profile.preserveMusic) 'googTypingNoiseDetection': true,
        },
      });
    } on Object {
      // 部分设备不支持扩展音频约束时自动降级到标准约束，避免打不开麦
      mic = await navigator.mediaDevices.getUserMedia({
        'video': false,
        'audio': <String, dynamic>{
          'echoCancellation': true,
          'noiseSuppression': !profile.preserveMusic,
          'autoGainControl': !profile.preserveMusic,
        },
      });
    }
    if (_closed || mic.getAudioTracks().isEmpty) {
      await _release(mic);
      throw StateError('麦克风不可用');
    }
    _mic = mic;
    mute(_muted || _deafened);
  }

  void mute(bool muted) {
    _muted = muted;
    final effectiveMuted = _muted || _deafened;
    for (final t in _mic?.getAudioTracks() ?? <MediaStreamTrack>[]) {
      t.enabled = !effectiveMuted;
    }
  }

  /// 一键闭耳：同时静音己方麦克风并将全部远端音轨音量置零。
  Future<void> setDeafened(bool deafened) async {
    _deafened = deafened;
    mute(_muted);
    for (final entry in _remoteTracks.entries) {
      await _applyTrackVolume(entry.key, entry.value);
    }
  }

  /// 调节单个队友本地收听音量（0.0 = 静音，1.0 = 原始，最高 2.0 = 200% 增益）。
  Future<void> setPeerVolume(String peer, double volume) async {
    final clamped = volume.clamp(0.0, 2.0);
    _peerVolumes[peer] = clamped;
    final track = _remoteTracks[peer];
    if (track != null) {
      await _applyTrackVolume(peer, track);
    }
  }

  /// 通话过程中切换音质档位（立即更新各路发送码率上限）。
  Future<void> setProfile(VoiceQualityProfile next) async {
    profile = next;
    for (final monitor in _monitors.values) {
      await monitor.setProfile(next);
    }
  }

  Future<void> _applyTrackVolume(String peer, MediaStreamTrack track) async {
    final target = _deafened ? 0.0 : (_peerVolumes[peer] ?? 1.0);
    track.enabled = target > 0.001;
    try {
      await Helper.setVolume(target, track);
    } on Object {
      // 某些平台不支持增益调节时保留 track.enabled 静音兜底
    }
  }

  Future<void> negotiate(String peer, [String? offer]) async {
    final mic = _mic;
    if (_closed || mic == null || _left.contains(peer) || !_opening.add(peer)) {
      return;
    }
    final epoch = _epoch[peer];
    final pc = await createPeerConnection(
      voicePeerConfiguration(stun, turn: turn),
    );
    if (_closed || _left.contains(peer) || _epoch[peer] != epoch) {
      await pc.dispose();
      return;
    }
    _links[peer] = pc;
    pc.onTrack = (event) {
      if (_closed || _links[peer] != pc) return;
      if (event.track.kind != 'audio') return;
      _remoteTracks[peer] = event.track;
      unawaited(_applyTrackVolume(peer, event.track));
    };
    pc.onConnectionState = (s) {
      if (_closed || _links[peer] != pc) return;
      if (s == RTCPeerConnectionState.RTCPeerConnectionStateConnected) {
        _up.add(peer);
        _since.remove(peer);
        _attempts.remove(peer);
        final monitor = _monitors[peer];
        if (monitor != null) {
          unawaited(monitor.configureInitial());
        }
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
    final monitor = VoiceMonitor(sender, profile: profile);
    _monitors[peer] = monitor;
    unawaited(monitor.configureInitial());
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
      profile: profile,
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
      // 提前至 3 秒启动成员代转桥接，减少群通话等待空白
      if (elapsed >= 3 && bridgePeers.contains(peer)) {
        unawaited(bridge.bridge(peer, pc, now));
      }
      final timeout =
          (bridgePeers.contains(peer) ? 14 : 8) +
          (me.compareTo(peer) > 0 ? 5 : 0);
      if (elapsed < timeout || (_attempts[peer] ?? 0) >= 3) continue;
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
        (started == null || _elapsed.elapsed.inSeconds - started < 5)) {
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
    _peerVolumes.remove(peer);
    await _drop(peer);
  }

  Future<void> _drop(String peer) async {
    _epoch[peer] = (_epoch[peer] ?? 0) + 1;
    _opening.remove(peer);
    _since.remove(peer);
    _monitors.remove(peer);
    _remoteTracks.remove(peer);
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
