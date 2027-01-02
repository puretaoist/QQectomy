import 'dart:async';
import 'dart:typed_data';

import 'package:flutter_test/flutter_test.dart';
import 'package:flutter_webrtc/flutter_webrtc.dart';
import 'package:qqectomy/api/echo_controller.dart';
import 'package:qqectomy/features/voice/voice_mesh.dart';
import 'package:qqectomy/features/voice/voice_bridge.dart';
import 'package:qqectomy/features/voice/voice_quality.dart';
import 'package:qqectomy/features/voice/voice_session.dart';
import 'package:qqectomy/ffi/cmd.dart';

import 'chat_fixture.dart';

const _audio = 'v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\n';
const _candidate = 'a=candidate:1 1 udp 1234 192.0.2.1 5000 typ host\r\n';

class _Channel extends Fake implements RTCDataChannel {
  final sent = <RTCDataChannelMessage>[];
  @override
  Function(RTCDataChannelMessage)? onMessage;
  @override
  RTCDataChannelState get state => RTCDataChannelState.RTCDataChannelOpen;
  @override
  int get bufferedAmount => 0;
  @override
  Future<void> send(RTCDataChannelMessage message) async {
    sent.add(message);
  }
}

class _Peer extends Fake implements RTCPeerConnection {
  final channel = _Channel();
  @override
  Future<RTCDataChannel> createDataChannel(
    String label,
    RTCDataChannelInit config,
  ) async => channel;

  @override
  Function(RTCIceGatheringState)? onIceGatheringState;
  @override
  Function(RTCIceCandidate)? onIceCandidate;
  bool autoCompleteIce = true;
  RTCSessionDescription? remote;
  RTCSessionDescription? local;
  Map<String, dynamic>? options;
  String media = _audio;

  @override
  Future<void> setRemoteDescription(RTCSessionDescription description) async {
    remote = description;
  }

  @override
  Future<RTCSessionDescription> createOffer([
    Map<String, dynamic>? constraints,
  ]) async {
    options = constraints;
    return RTCSessionDescription(media, 'offer');
  }

  @override
  Future<RTCSessionDescription> createAnswer([
    Map<String, dynamic>? constraints,
  ]) async {
    options = constraints;
    return RTCSessionDescription(media, 'answer');
  }

  @override
  Future<void> setLocalDescription(RTCSessionDescription description) async {
    local = description;
    if (autoCompleteIce) {
      onIceGatheringState?.call(
        RTCIceGatheringState.RTCIceGatheringStateComplete,
      );
    }
  }

  @override
  Future<RTCSessionDescription> getLocalDescription() async =>
      RTCSessionDescription('${local!.sdp}$_candidate', local!.type);
}

class _Mesh extends VoiceMesh {
  _Mesh(super.send, super.changed);
  final negotiated = <String>[];
  bool closed = false;

  @override
  Future<void> open() async {}

  @override
  Future<void> negotiate(String peer, [String? offer]) async {
    negotiated.add(peer);
  }

  @override
  Future<void> close() async {
    closed = true;
  }
}

void main() {
  test('成员主机只向在线成员转发一次并绑定实际来源，退出后停止', () async {
    final bridge = VoiceBridge();
    final first = _Peer();
    final second = _Peer();
    final alice = 'aa' * 32;
    final bob = 'bb' * 32;
    await bridge.attach(alice, first);
    await bridge.attach(bob, second);
    bridge.update({alice: 12, bob: 45}, 1);
    final packet = Uint8List(80)
      ..[0] = 1
      ..setRange(1, 65, bob.codeUnits)
      ..[65] = 128;
    void receive() =>
        first.channel.onMessage!(RTCDataChannelMessage.fromBinary(packet));
    receive();
    final sent = second.channel.sent.single.binary;
    expect(sent.first, 2);
    expect(String.fromCharCodes(sent, 1, 65), alice);
    expect(sent.sublist(65), packet.sublist(65));
    packet[0] = 2;
    receive();
    packet[0] = 1;
    bridge.remove(bob);
    receive();
    expect(second.channel.sent, hasLength(1));
    bridge.close();
    expect(first.channel.onMessage, isNull);
  });

  test('丢包触发降码率，稳定后按 AIMD 逐级恢复，并支持上行 remote-inbound-rtp 感知', () {
    final quality = VoiceQuality();
    void sample(
      int received,
      int lost,
      double level, {
      double? txFractionLost,
      double? jitterSec,
    }) {
      quality.update([
        StatsReport('codec-red', 'codec', 0, {'mimeType': 'audio/red'}),
        StatsReport('audio', 'inbound-rtp', 0, {
          'packetsReceived': received,
          'packetsLost': lost,
          'audioLevel': level,
          'codecId': 'codec-red',
          'jitter': ?jitterSec,
        }),
        if (txFractionLost != null)
          StatsReport('remote-in', 'remote-inbound-rtp', 0, {
            'fractionLost': txFractionLost,
            'roundTripTime': 0.045,
          }),
      ]);
    }

    // 严重下行丢包直接压至保底档位（gaming 档 16kbps），同时识别 RED 与发言状态
    sample(80, 20, 0.1);
    expect(quality.speaking, isTrue);
    expect(quality.redActive, isTrue);
    expect(quality.bitrate, 16000);
    expect(quality.weak, isTrue);

    // 稳定 3 次仍维持保底，第 4 次升一级（28kbps）
    for (var index = 1; index <= 3; index++) {
      sample(80 + index * 100, 20, 0);
    }
    expect(quality.bitrate, 16000);
    expect(quality.speaking, isFalse);
    sample(480, 20, 0);
    expect(quality.bitrate, 28000);

    // 再连续稳定 8 次逐级回到 64kbps 满血状态
    for (var index = 5; index <= 12; index++) {
      sample(80 + index * 100, 20, 0);
    }
    expect(quality.bitrate, 64000);
    expect(quality.weak, isFalse);

    // 下行完全零丢包，但对方回报己方上行丢包 18%：依然精准降码率
    sample(1380, 20, 0, txFractionLost: 0.18);
    expect(quality.weak, isTrue);
    expect(quality.bitrate, 16000);
    expect(quality.rtt, 45);
  });

  test('tuneVoiceAudioSdp 提权 RED、注入 48kHz Opus 参数与低延迟帧长，并兼容无 RED 旧端', () {
    const withRed =
        'v=0\r\n'
        'm=audio 9 UDP/TLS/RTP/SAVPF 111 63 0\r\n'
        'a=rtpmap:111 opus/48000/2\r\n'
        'a=fmtp:111 minptime=10;useinbandfec=0\r\n'
        'a=rtpmap:63 red/48000/2\r\n'
        'a=fmtp:63 111/111\r\n';
    final tuned = tuneVoiceAudioSdp(withRed);
    expect(tuned, contains('m=audio 9 UDP/TLS/RTP/SAVPF 63 111 0\r\n'));
    expect(tuned, contains('useinbandfec=1'));
    expect(tuned, contains('usedtx=1'));
    expect(tuned, contains('maxplaybackrate=48000'));
    expect(tuned, contains('maxaveragebitrate=64000'));
    expect(tuned, contains('a=ptime:20\r\na=maxptime:40'));

    final studio = tuneVoiceAudioSdp(
      withRed,
      profile: VoiceQualityProfile.studio,
    );
    expect(studio, contains('maxaveragebitrate=96000'));
    expect(studio, contains('usedtx=0'));
    expect(studio, contains('stereo=1'));
    expect(studio, contains('sprop-stereo=1'));

    const withoutRed =
        'v=0\r\n'
        'm=audio 9 UDP/TLS/RTP/SAVPF 0 111\r\n'
        'a=rtpmap:111 opus/48000/2\r\n';
    final fallback = tuneVoiceAudioSdp(withoutRed);
    expect(fallback, contains('m=audio 9 UDP/TLS/RTP/SAVPF 111 0\r\n'));
    expect(fallback, contains('a=fmtp:111 '));
  });

  test('低延迟 ICE 配置包含候选池与可选 TURN，收到 srflx 后快速完成协商', () async {
    final config = voicePeerConfiguration(
      ['one:3478', 'two:3478', 'one:3478'],
      turn: const VoiceTurnServer(
        url: 'turn:relay.example.com:3478',
        username: 'u',
        credential: 'p',
      ),
    );
    expect(config['bundlePolicy'], 'max-bundle');
    expect(config['rtcpMuxPolicy'], 'require');
    expect(config['iceCandidatePoolSize'], 2);
    expect(config['iceServers'], [
      {'urls': 'stun:one:3478'},
      {'urls': 'stun:two:3478'},
      {
        'urls': 'turn:relay.example.com:3478',
        'username': 'u',
        'credential': 'p',
      },
    ]);

    // 收到 srflx 候选后只需等待极短收尾窗口即可发出 SDP，无需干等 3.5 秒超时
    final peer = _Peer()..autoCompleteIce = false;
    final sw = Stopwatch()..start();
    final pending = negotiateAudio(
      peer,
      null,
      isCurrent: () => true,
      earlySrflxGrace: const Duration(milliseconds: 60),
      maxGatherWait: const Duration(seconds: 3),
    );
    await Future<void>.delayed(const Duration(milliseconds: 10));
    peer.onIceCandidate?.call(
      RTCIceCandidate(
        'candidate:2 1 udp 1694498815 203.0.113.9 54321 typ srflx raddr 192.168.1.2 rport 54321',
        '0',
        0,
      ),
    );
    final sdp = await pending;
    sw.stop();
    expect(sdp, isNotNull);
    expect(sw.elapsedMilliseconds, lessThan(800));
  });

  test('只使用能同时直连双方的成员，优先低延迟并跳过已尝试主机', () {
    const direct = {'slow': 80, 'fast': 30, 'isolated': 10};
    const routes = {
      'slow': {'target': 100},
      'fast': {'target': 40},
      'unknown': {'target': 1},
    };
    expect(chooseVoiceHost('target', direct, routes, {}), 'fast');
    expect(chooseVoiceHost('target', direct, routes, {'fast'}), 'slow');
    expect(chooseVoiceHost('target', direct, routes, {'fast', 'slow'}), isNull);
  });

  test('只修改 Opus 纠错参数并保留其他编码器和换行', () {
    const source =
        'a=rtpmap:111 opus/48000/2\r\na=fmtp:111 minptime=10;useinbandfec=0\r\na=fmtp:112 value=0\r\n';
    final fixed = audioWithFec(source);
    expect(fixed, source.replaceFirst('fec=0', 'fec=1'));
    expect(audioWithFec(fixed), fixed);
    expect(formatCallDuration(65), '01:05');
  });

  test('Windows 每个 STUN 地址使用独立配置', () {
    final config = voicePeerConfiguration(['one:3478', 'two:3478', 'one:3478']);
    expect(config['iceServers'], [
      {'urls': 'stun:one:3478'},
      {'urls': 'stun:two:3478'},
    ]);
  });

  for (final answering in [false, true]) {
    test('${answering ? "应答" : "发起"}仅协商音频，发送带候选的本地 SDP', () async {
      final peer = _Peer();
      final sdp = await negotiateAudio(
        peer,
        answering ? _audio : null,
        isCurrent: () => true,
      );
      expect(peer.options?['mandatory'], {
        'OfferToReceiveAudio': true,
        'OfferToReceiveVideo': false,
      });
      expect(peer.remote?.type, answering ? 'offer' : null);
      expect(peer.local?.type, answering ? 'answer' : 'offer');
      expect(sdp, '$_audio$_candidate');
    });
  }

  test('混入视频的协商结果不能交给信令通道', () async {
    final peer = _Peer()..media += 'm=video 9 UDP/TLS/RTP/SAVPF 96\r\n';
    await expectLater(
      negotiateAudio(peer, null, isCurrent: () => true),
      throwsA(isA<VoiceSetupFailure>()),
    );
  });

  testWidgets('临近超时接听获得完整建连时间，挂断后忽略迟到事件', (tester) async {
    final client = ChatFixture();
    final controller = EchoController(client);
    await controller.bootstrap('/tmp/voice');
    final account = controller.identity!.pubkeyHex;
    final peer = 'aa' * 32;
    final cid = 'dm:$peer';
    late _Mesh mesh;
    final session = VoiceSession(
      controller,
      account,
      createMesh: (send, changed) => mesh = _Mesh(send, changed),
    );
    client.handlers[Cmd.voiceAction] = (_) => {
      'id': 'call',
      'stun': <String>['stun.example.org:3478'],
      'turn': <String, dynamic>{
        'url': 'turn:relay.example.org:3478',
        'username': 'alice',
        'credential': 'secret',
      },
    };
    try {
      await session.start(cid);
      expect(mesh.turn?.url, 'turn:relay.example.org:3478');
      expect(mesh.turn?.username, 'alice');
      expect(mesh.turn?.credential, 'secret');
      await tester.pump(const Duration(seconds: 33));
      client.events.add({
        'type': 'voice_signal',
        'account': account,
        'conversation_id': cid,
        'peer': peer,
        'packet': {'id': 'call', 'action': 'join'},
      });
      await tester.pump(const Duration(milliseconds: 250));
      expect(mesh.negotiated, [peer]);
      await tester.pump(const Duration(seconds: 6));
      expect(session.active, isTrue);
      mesh.changed(peer, true);
      await tester.pump(const Duration(seconds: 36));
      expect(session.active, isTrue);
      session.end();
      mesh.changed(peer, true);
      expect(mesh.closed, isTrue);
      expect(session.active, isFalse);
      expect(session.error, isNull);
    } finally {
      session.dispose();
      controller.dispose();
    }
  });

  testWidgets('接听后对方挂断会关闭媒体，旧通话的信令不影响下次接听', (tester) async {
    final client = ChatFixture();
    final controller = EchoController(client);
    await controller.bootstrap('/tmp/voice');
    final account = controller.identity!.pubkeyHex;
    final peer = '00' * 32;
    final meshes = <_Mesh>[];
    final session = VoiceSession(
      controller,
      account,
      createMesh: (send, changed) {
        meshes.add(_Mesh(send, changed));
        return meshes.last;
      },
    );
    client.handlers[Cmd.voiceAction] = (args) => {
      'id': args['call_id'],
      'stun': <String>[],
    };
    Future<void> signal(String id, String action) async {
      client.events.add({
        'type': 'voice_signal',
        'account': account,
        'conversation_id': 'dm:$peer',
        'peer': peer,
        'packet': {'id': id, 'action': action, 'sdp': _audio},
      });
      await tester.pump(const Duration(milliseconds: 250));
    }

    try {
      await signal('first', 'invite');
      expect(session.ringing, isTrue);
      expect(meshes, isEmpty);
      await session.accept();
      expect(session.ringing, isFalse);
      await signal('first', 'offer');
      expect(meshes.single.negotiated, [peer]);
      await signal('first', 'leave');
      expect(session.active, isFalse);
      expect(meshes.single.closed, isTrue);
      await signal('second', 'invite');
      await session.accept();
      await signal('first', 'leave');
      expect(session.active, isTrue);
      expect(meshes, hasLength(2));
      expect(meshes.last.closed, isFalse);
    } finally {
      session.dispose();
      controller.dispose();
    }
  });

  testWidgets('挂断后才返回的呼叫只清理原通话', (tester) async {
    final client = ChatFixture();
    final controller = EchoController(client);
    await controller.bootstrap('/tmp/voice');
    final session = VoiceSession(
      controller,
      controller.identity!.pubkeyHex,
      createMesh: _Mesh.new,
    );
    final delayed = Completer<Object>();
    client.handlers[Cmd.voiceAction] = (args) =>
        args['action'] == 'invite' ? delayed.future : true;
    try {
      final pending = session.start('dm:peer');
      await tester.pump();
      session.end();
      delayed.complete({'id': 'old', 'stun': <String>[]});
      await tester.pump();
      await pending;
      final last = client.calls.last;
      expect(last.cmd, Cmd.voiceAction);
      expect(last.args['action'], 'leave');
      expect(last.args['call_id'], 'old');
      expect(last.args['conversation_id'], 'dm:peer');
      expect(session.active, isFalse);
    } finally {
      session.dispose();
      controller.dispose();
    }
  });
}
