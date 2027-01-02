import 'package:flutter_webrtc/flutter_webrtc.dart';

class VoiceQuality {
  int? _received, _lost;
  int _good = 0;
  int bitrate = 32000;
  int rtt = 0;
  double loss = 0;
  bool speaking = false;
  bool weak = false;

  static double _number(Object? value) =>
      double.tryParse(value?.toString() ?? '') ?? 0;

  void update(List<StatsReport> reports) {
    speaking = false;
    for (final report in reports) {
      final values = report.values;
      if (report.type == 'candidate-pair' &&
          values['state'] == 'succeeded' &&
          values['currentRoundTripTime'] != null) {
        rtt = (_number(values['currentRoundTripTime']) * 1000).round();
      }
      if (report.type != 'inbound-rtp') continue;
      speaking = speaking || _number(values['audioLevel']) > 0.025;
      if (values['packetsReceived'] == null) continue;
      final received = _number(values['packetsReceived']).toInt();
      final lost = _number(values['packetsLost']).toInt();
      final delta = received - (_received ?? 0);
      final drops = (lost - (_lost ?? 0)).clamp(0, 100000);
      _received = received;
      _lost = lost;
      if (delta >= 0 && delta + drops > 0) {
        loss = drops / (delta + drops);
      }
    }
    if (loss >= 0.06 || rtt >= 400) {
      weak = true;
      _good = 0;
      bitrate = loss >= 0.15 || rtt >= 800 ? 12000 : 20000;
    } else if (weak && ++_good >= 4) {
      weak = false;
      bitrate = 32000;
    }
  }

  int get cost => (rtt == 0 ? 250 : rtt) + (loss * 2000).round();
}

class VoiceMonitor {
  final quality = VoiceQuality();
  final RTCRtpSender sender;
  int? _applied;
  bool _sampling = false;

  VoiceMonitor(this.sender);

  Future<void> sample(RTCPeerConnection pc) async {
    if (_sampling) return;
    _sampling = true;
    try {
      quality.update(await pc.getStats());
      final rate = quality.bitrate;
      if (rate == _applied) return;
      final params = sender.parameters;
      final encodings = params.encodings;
      if (encodings == null || encodings.isEmpty) return;
      encodings.first.maxBitrate = rate;
      if (await sender.setParameters(params)) _applied = rate;
    } on Object {
      return;
    } finally {
      _sampling = false;
    }
  }
}

String audioWithFec(String sdp) {
  final opus = RegExp(
    r'^a=rtpmap:(\d+) opus/48000',
    multiLine: true,
    caseSensitive: false,
  ).firstMatch(sdp);
  if (opus == null) return sdp;
  final prefix = 'a=fmtp:${opus[1]} ';
  return sdp.replaceAllMapped(
    RegExp('^${RegExp.escape(prefix)}[^\\r\\n]*', multiLine: true),
    (match) {
      final line = match[0]!;
      if (!line.contains('useinbandfec=')) return '$line;useinbandfec=1';
      return line.replaceAll('useinbandfec=0', 'useinbandfec=1');
    },
  );
}
