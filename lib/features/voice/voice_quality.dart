import 'dart:math' as math;

import 'package:flutter_webrtc/flutter_webrtc.dart';

/// 语音通话音质与弱网预设档位。
enum VoiceQualityProfile {
  /// 极速省流：28kbps 单声道，弱网优先，强抗丢包。
  saver(
    id: 'saver',
    label: '省流抗丢包',
    shortLabel: '省流 28k',
    description: '28 kbps · 极低流量，强冗余抗弱网',
    targetBitrate: 28000,
    steps: [28000, 20000, 14000, 10000],
    stereo: false,
    useDtx: true,
    useRed: true,
    preserveMusic: false,
    ptimeMs: 20,
  ),

  /// 游戏高清（默认）：64kbps 全频 48kHz + Opus DTX/FEC + RFC2198 RED + DSCP 高优。
  gaming(
    id: 'gaming',
    label: '游戏高清',
    shortLabel: '高清 64k',
    description: '64 kbps · 48kHz 全频低延迟 + RED 抗丢包',
    targetBitrate: 64000,
    steps: [64000, 44000, 28000, 16000],
    stereo: false,
    useDtx: true,
    useRed: true,
    preserveMusic: false,
    ptimeMs: 20,
  ),

  /// 高保真原声：96kbps 立体声，保留乐器/环境音细节。
  studio(
    id: 'studio',
    label: '高保真',
    shortLabel: '原声 96k',
    description: '96 kbps · 48kHz 立体声原声，关闭强压制',
    targetBitrate: 96000,
    steps: [96000, 64000, 40000, 24000],
    stereo: true,
    useDtx: false,
    useRed: true,
    preserveMusic: true,
    ptimeMs: 20,
  );

  const VoiceQualityProfile({
    required this.id,
    required this.label,
    required this.shortLabel,
    required this.description,
    required this.targetBitrate,
    required this.steps,
    required this.stereo,
    required this.useDtx,
    required this.useRed,
    required this.preserveMusic,
    required this.ptimeMs,
  });

  final String id;
  final String label;
  final String shortLabel;
  final String description;
  final int targetBitrate;
  final List<int> steps;
  final bool stereo;
  final bool useDtx;
  final bool useRed;
  final bool preserveMusic;
  final int ptimeMs;

  static VoiceQualityProfile fromId(String? id) => switch (id) {
    'saver' => VoiceQualityProfile.saver,
    'studio' => VoiceQualityProfile.studio,
    _ => VoiceQualityProfile.gaming,
  };
}

/// 实时链路信号等级（供顶栏与成员列表绿/黄/红指示）。
enum VoiceSignalGrade { good, fair, poor }

/// 单条对端语音链路的双向质量监测与 AIMD 自适应码率控制器。
class VoiceQuality {
  VoiceQuality({this.profile = VoiceQualityProfile.gaming})
    : bitrate = profile.targetBitrate;

  VoiceQualityProfile profile;
  int? _rxReceived, _rxLost;
  int? _txLost, _txSent;
  int _goodStreak = 0;
  int _stepIndex = 0;

  /// 当前自适应发送码率（bps）。
  int bitrate;

  /// 往返时延（ms）。
  int rtt = 0;

  /// 综合丢包率（取下行与对方反馈上行丢包率的较大值，0.0 ~ 1.0）。
  double loss = 0;

  /// 下行接收丢包率（0.0 ~ 1.0）。
  double rxLoss = 0;

  /// 己方上行丢包率（来自 remote-inbound-rtp，0.0 ~ 1.0）。
  double txLoss = 0;

  /// 综合网络抖动（ms）。
  int jitterMs = 0;

  /// 对端是否正在说话。
  bool speaking = false;

  /// 是否处于弱网降码率状态。
  bool weak = false;

  /// 是否实际协商启用了 RFC 2198 audio/red 音频冗余。
  bool redActive = false;

  /// 当前活跃候选路径类型（host / srflx / prflx / relay）。
  String candidateType = '';

  static double _number(Object? value) =>
      double.tryParse(value?.toString() ?? '') ?? 0;

  /// 运行时切换音质预设时立即对齐目标码率阶梯。
  void applyProfile(VoiceQualityProfile next) {
    if (profile == next) return;
    profile = next;
    _stepIndex = _stepIndex.clamp(0, profile.steps.length - 1);
    bitrate = profile.steps[_stepIndex];
    weak = _stepIndex > 0;
  }

  void update(List<StatsReport> reports) {
    speaking = false;
    final codecMimeById = <String, String>{};
    final candidateTypeById = <String, String>{};
    String? activeLocalCandidateId;
    int rxJitter = 0;
    int txJitter = 0;
    int? remoteRtt;
    bool hasTxSample = false;

    for (final report in reports) {
      final values = report.values;
      if (report.type == 'codec') {
        final mime = values['mimeType']?.toString().toLowerCase() ?? '';
        if (mime.isNotEmpty) codecMimeById[report.id] = mime;
      } else if (report.type == 'local-candidate') {
        final ct = values['candidateType']?.toString() ?? '';
        if (ct.isNotEmpty) candidateTypeById[report.id] = ct;
      }
    }

    for (final report in reports) {
      final values = report.values;
      if (report.type == 'candidate-pair' &&
          (values['state'] == 'succeeded' || values['nominated'] == true) &&
          values['currentRoundTripTime'] != null) {
        rtt = (_number(values['currentRoundTripTime']) * 1000).round();
        final localId = values['localCandidateId']?.toString();
        if (localId != null && localId.isNotEmpty) {
          activeLocalCandidateId = localId;
        }
      } else if (report.type == 'inbound-rtp') {
        speaking = speaking || _number(values['audioLevel']) > 0.022;
        if (values['jitter'] != null) {
          rxJitter = (_number(values['jitter']) * 1000).round();
        }
        final codecId = values['codecId']?.toString();
        if (codecId != null) {
          final mime = codecMimeById[codecId] ?? '';
          if (mime.contains('audio/red')) redActive = true;
        }
        if (values['packetsReceived'] != null) {
          final received = _number(values['packetsReceived']).toInt();
          final lost = _number(values['packetsLost']).toInt();
          final delta = received - (_rxReceived ?? 0);
          final drops = (lost - (_rxLost ?? 0)).clamp(0, 100000);
          _rxReceived = received;
          _rxLost = lost;
          if (delta >= 0 && delta + drops > 0) {
            rxLoss = drops / (delta + drops);
          }
        }
      } else if (report.type == 'outbound-rtp') {
        final codecId = values['codecId']?.toString();
        if (codecId != null) {
          final mime = codecMimeById[codecId] ?? '';
          if (mime.contains('audio/red')) redActive = true;
        }
        if (values['packetsSent'] != null) {
          _txSent = _number(values['packetsSent']).toInt();
        }
      } else if (report.type == 'remote-inbound-rtp') {
        // 对端 RTCP RR 回报的己方上行丢包率、RTT 与抖动（解决只看下行盲区）
        if (values['jitter'] != null) {
          txJitter = (_number(values['jitter']) * 1000).round();
        }
        if (values['roundTripTime'] != null) {
          remoteRtt = (_number(values['roundTripTime']) * 1000).round();
        }
        if (values['fractionLost'] != null) {
          final frac = _number(values['fractionLost']);
          // 兼容 [0.0, 1.0] 与 RFC3550 [0, 255] 两种表示
          txLoss = (frac > 1.0 ? frac / 256.0 : frac).clamp(0.0, 1.0);
          hasTxSample = true;
        } else if (values['packetsLost'] != null && _txSent != null) {
          final lost = _number(values['packetsLost']).toInt();
          final drops = (lost - (_txLost ?? 0)).clamp(0, 100000);
          _txLost = lost;
          if (_txSent! > 0) {
            txLoss = (drops / (_txSent! + drops)).clamp(0.0, 1.0);
            hasTxSample = true;
          }
        }
      }
    }

    if (activeLocalCandidateId != null) {
      candidateType = candidateTypeById[activeLocalCandidateId] ?? candidateType;
    }
    if (rtt == 0 && remoteRtt != null && remoteRtt > 0) {
      rtt = remoteRtt;
    }
    jitterMs = math.max(rxJitter, txJitter);
    loss = hasTxSample ? math.max(rxLoss, txLoss) : rxLoss;

    final steps = profile.steps;
    final severe = loss >= 0.14 || rtt >= 550 || jitterMs >= 85;
    final degraded = loss >= 0.05 || rtt >= 280 || jitterMs >= 45;
    final clean = loss < 0.02 && rtt < 180 && jitterMs < 28;

    if (severe) {
      weak = true;
      _goodStreak = 0;
      _stepIndex = steps.length - 1;
      bitrate = steps[_stepIndex];
    } else if (degraded) {
      weak = true;
      _goodStreak = 0;
      _stepIndex = math.min(_stepIndex + 1, steps.length - 1);
      bitrate = steps[_stepIndex];
    } else if (weak && clean) {
      if (++_goodStreak >= 4) {
        _goodStreak = 0;
        if (_stepIndex > 0) _stepIndex -= 1;
        bitrate = steps[_stepIndex];
        weak = _stepIndex > 0;
      }
    }
  }

  /// 实时信号等级：绿（畅通）/ 黄（轻微抖动）/ 红（弱网丢包）。
  VoiceSignalGrade get grade {
    if (loss >= 0.10 || rtt >= 350 || jitterMs >= 65) {
      return VoiceSignalGrade.poor;
    }
    if (weak || loss >= 0.03 || rtt >= 150 || jitterMs >= 30) {
      return VoiceSignalGrade.fair;
    }
    return VoiceSignalGrade.good;
  }

  /// 路由综合成本（供群语音桥接选路，纳入延迟、丢包与抖动惩罚）。
  int get cost =>
      (rtt == 0 ? 250 : rtt) + (loss * 2200).round() + jitterMs * 2;
}

class VoiceMonitor {
  VoiceMonitor(this.sender, {VoiceQualityProfile profile = VoiceQualityProfile.gaming})
    : quality = VoiceQuality(profile: profile);

  final VoiceQuality quality;
  final RTCRtpSender sender;
  int? _appliedBitrate;
  bool _priorityApplied = false;
  bool _sampling = false;

  /// 连接就绪后立即配置高优先级 DSCP 与目标初始码率，无需等待首轮降级。
  Future<void> configureInitial() => _applyEncoding(quality.bitrate);

  /// 运行时切换音质预设并立即下发新码率上限。
  Future<void> setProfile(VoiceQualityProfile next) async {
    quality.applyProfile(next);
    await _applyEncoding(quality.bitrate);
  }

  Future<void> sample(RTCPeerConnection pc) async {
    if (_sampling) return;
    _sampling = true;
    try {
      quality.update(await pc.getStats());
      await _applyEncoding(quality.bitrate);
    } on Object {
      return;
    } finally {
      _sampling = false;
    }
  }

  Future<void> _applyEncoding(int targetBitrate) async {
    if (targetBitrate == _appliedBitrate && _priorityApplied) return;
    final params = sender.parameters;
    final encodings = params.encodings;
    if (encodings == null || encodings.isEmpty) return;
    final first = encodings.first;
    first.maxBitrate = targetBitrate;
    first.priority = RTCPriorityType.high;
    first.networkPriority = RTCPriorityType.high;
    if (await sender.setParameters(params)) {
      _appliedBitrate = targetBitrate;
      _priorityApplied = true;
    }
  }
}

/// 仅确保 Opus 开启带内 FEC（兼容既有调用与单测语义）。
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

/// 游戏级语音 SDP 调优：
/// 1. 优先协商 RFC 2198 `audio/red`（双包冗余抗高丢包，旧端不支持时自动回落 Opus）；
/// 2. 配置 Opus 48kHz 全频段、目标码率、带内 FEC、静音抑制 DTX、VBR 与立体声参数；
/// 3. 注入 `a=ptime` / `a=maxptime` 锁定低延迟打包帧长。
String tuneVoiceAudioSdp(
  String sdp, {
  VoiceQualityProfile profile = VoiceQualityProfile.gaming,
}) {
  final opusMatch = RegExp(
    r'^a=rtpmap:(\d+) opus/48000(?:/\d+)?\r?$',
    multiLine: true,
    caseSensitive: false,
  ).firstMatch(sdp);
  if (opusMatch == null) return sdp;
  final opusPt = opusMatch[1]!;
  final eol = sdp.contains('\r\n') ? '\r\n' : '\n';

  // 查找与当前 Opus 绑定的 RFC 2198 audio/red payload type
  String? redPt;
  if (profile.useRed) {
    final redMatches = RegExp(
      r'^a=rtpmap:(\d+) red/48000(?:/\d+)?\r?$',
      multiLine: true,
      caseSensitive: false,
    ).allMatches(sdp);
    for (final m in redMatches) {
      final pt = m[1]!;
      final fmtp = RegExp(
        '^a=fmtp:${RegExp.escape(pt)} ([^\\r\\n]*)',
        multiLine: true,
      ).firstMatch(sdp);
      // 仅当 RED fmtp 显式指向 opusPt 或未指定 fmtp 时提权，避免错配其他编码器
      if (fmtp == null ||
          fmtp[1]!.split('/').any((part) => part.trim() == opusPt)) {
        redPt = pt;
        break;
      }
    }
  }

  var result = sdp;

  // 1. 调整 m=audio 编码优先级：RED（若可用）→ Opus → 其余编码
  result = result.replaceFirstMapped(
    RegExp(r'^(m=audio \d+ \S+ )([^\r\n]+)', multiLine: true),
    (match) {
      final header = match[1]!;
      final codecs = match[2]!.trim().split(RegExp(r'\s+'));
      final preferred = <String>[
        if (redPt != null && codecs.contains(redPt)) redPt,
        if (codecs.contains(opusPt)) opusPt,
      ];
      final rest = codecs.where((c) => !preferred.contains(c));
      return '$header${[...preferred, ...rest].join(' ')}';
    },
  );

  // 2. 更新或补写 Opus a=fmtp 行
  final desired = <String, String>{
    'minptime': '10',
    'useinbandfec': '1',
    'usedtx': profile.useDtx ? '1' : '0',
    'maxplaybackrate': '48000',
    'sprop-maxcapturerate': '48000',
    'maxaveragebitrate': '${profile.targetBitrate}',
    'cbr': '0',
    if (profile.stereo) 'stereo': '1',
    if (profile.stereo) 'sprop-stereo': '1',
  };

  final fmtpPattern = RegExp(
    '^a=fmtp:${RegExp.escape(opusPt)} ([^\\r\\n]*)',
    multiLine: true,
  );
  if (fmtpPattern.hasMatch(result)) {
    result = result.replaceFirstMapped(fmtpPattern, (match) {
      final merged = _mergeFmtpParams(match[1]!, desired);
      return 'a=fmtp:$opusPt $merged';
    });
  } else {
    final merged = desired.entries.map((e) => '${e.key}=${e.value}').join(';');
    final rtpmapPattern = RegExp(
      '^a=rtpmap:${RegExp.escape(opusPt)} [^\\r\\n]*',
      multiLine: true,
    );
    result = result.replaceFirstMapped(
      rtpmapPattern,
      (match) => '${match[0]}$eol' 'a=fmtp:$opusPt $merged',
    );
  }

  // 3. 锁定低延迟音频帧长（仅在音频段内缺少时注入）
  final audioSectionEnd = result.indexOf('${eol}m=application ');
  final audioSlice =
      audioSectionEnd > 0 ? result.substring(0, audioSectionEnd) : result;
  if (!RegExp(r'^a=ptime:', multiLine: true).hasMatch(audioSlice)) {
    final anchor = RegExp(
      '^a=fmtp:${RegExp.escape(opusPt)} [^\\r\\n]*',
      multiLine: true,
    );
    result = result.replaceFirstMapped(
      anchor,
      (match) =>
          '${match[0]}${eol}a=ptime:${profile.ptimeMs}${eol}a=maxptime:40',
    );
  }

  return result;
}

String _mergeFmtpParams(String raw, Map<String, String> overrides) {
  final orderedKeys = <String>[];
  final params = <String, String>{};
  for (final token in raw.split(';')) {
    final trimmed = token.trim();
    if (trimmed.isEmpty) continue;
    final eq = trimmed.indexOf('=');
    if (eq <= 0) {
      if (!params.containsKey(trimmed)) orderedKeys.add(trimmed);
      params[trimmed] = '';
    } else {
      final k = trimmed.substring(0, eq).trim();
      final v = trimmed.substring(eq + 1).trim();
      if (!params.containsKey(k)) orderedKeys.add(k);
      params[k] = v;
    }
  }
  for (final entry in overrides.entries) {
    if (!params.containsKey(entry.key)) orderedKeys.add(entry.key);
    params[entry.key] = entry.value;
  }
  return orderedKeys
      .map((k) => params[k]!.isEmpty ? k : '$k=${params[k]}')
      .join(';');
}
