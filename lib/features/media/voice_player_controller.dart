/// 全局单实例语音播放控制器（对标 Telegram `MediaController`）：
/// - 同一时间仅允许一条语音播放，点击新语音自动停止旧语音（杜绝多条重叠）
/// - 全局记忆倍速（1x / 1.5x / 2x）与已解码真实时长，切换语音无缝继承
/// - 懒加载底层 `media_kit` `Player`，未点播放时 0 音频引擎内存开销
library;

import 'dart:async';
import 'dart:math' as math;

import 'package:flutter/foundation.dart';
import 'package:media_kit/media_kit.dart';

/// 基于文件路径/大小生成确定性且符合语音包络特征的 0.14..1.0 声波高度。
List<double> generateVoiceWaveform(String seed, {int bars = 32}) {
  var h = 0x811c9dc5;
  for (var i = 0; i < seed.length; i++) {
    h ^= seed.codeUnitAt(i);
    h = (h * 0x01000193) & 0x7fffffff;
  }
  double next() {
    h = (h * 1103515245 + 12345) & 0x7fffffff;
    return h / 0x7fffffff;
  }

  return List<double>.generate(bars, (i) {
    final t = i / (bars - 1);
    final envelope = math.sin(t * math.pi) * 0.55 + 0.45;
    final syllabic = 0.55 + 0.45 * math.sin(i * 0.85 + next() * 1.4).abs();
    final jitter = 0.35 + next() * 0.65;
    return (0.14 + 0.86 * envelope * syllabic * jitter).clamp(0.14, 1.0);
  }, growable: false);
}

/// 根据文件大小估算语音秒数（QQectomy 录音固定 32kbps AAC-LC ≈ 4000 B/s）。
Duration estimateVoiceDuration(int sizeBytes) {
  if (sizeBytes <= 0) return Duration.zero;
  final secs = (sizeBytes / 4000.0).round().clamp(1, 3600);
  return Duration(seconds: secs);
}

String formatVoiceDuration(Duration d) {
  final m = d.inMinutes;
  final s = (d.inSeconds % 60).toString().padLeft(2, '0');
  return '$m:$s';
}

/// 底层音频播放抽象（默认使用 `media_kit` `Player`，测试可注入假实现）。
abstract interface class VoiceAudioBackend {
  Stream<bool> get playingStream;
  Stream<Duration> get positionStream;
  Stream<Duration> get durationStream;
  Stream<bool> get completedStream;

  Future<void> open(String pathOrUrl);
  Future<void> playOrPause();
  Future<void> pause();
  Future<void> seek(Duration position);
  Future<void> setRate(double rate);
  Future<void> dispose();
}

class _MediaKitVoiceBackend implements VoiceAudioBackend {
  _MediaKitVoiceBackend() : _player = Player();

  final Player _player;

  @override
  Stream<bool> get playingStream => _player.stream.playing;

  @override
  Stream<Duration> get positionStream => _player.stream.position;

  @override
  Stream<Duration> get durationStream => _player.stream.duration;

  @override
  Stream<bool> get completedStream => _player.stream.completed;

  @override
  Future<void> open(String pathOrUrl) => _player.open(Media(pathOrUrl));

  @override
  Future<void> playOrPause() => _player.playOrPause();

  @override
  Future<void> pause() => _player.pause();

  @override
  Future<void> seek(Duration position) => _player.seek(position);

  @override
  Future<void> setRate(double rate) => _player.setRate(rate);

  @override
  Future<void> dispose() => _player.dispose();
}

class VoicePlayerController extends ChangeNotifier {
  VoicePlayerController({VoiceAudioBackend Function()? createBackend})
    : _createBackend = createBackend ?? _MediaKitVoiceBackend.new;

  static final VoicePlayerController instance = VoicePlayerController();

  static const List<double> speeds = <double>[1.0, 1.5, 2.0];

  final VoiceAudioBackend Function() _createBackend;
  VoiceAudioBackend? _backend;
  StreamSubscription<bool>? _playingSub;
  StreamSubscription<Duration>? _posSub;
  StreamSubscription<Duration>? _durSub;
  StreamSubscription<bool>? _completedSub;

  String? _activePath;
  bool _playing = false;
  bool _loading = false;
  int _speedIndex = 0;
  int _epoch = 0;
  Duration _position = Duration.zero;
  Duration _duration = Duration.zero;
  final Map<String, Duration> _knownDurations = <String, Duration>{};

  String? get activePath => _activePath;
  bool get isPlaying => _playing;
  double get speed => speeds[_speedIndex];
  String get speedLabel => switch (speed) {
    1.0 => '1x',
    1.5 => '1.5x',
    _ => '2x',
  };

  bool isTrackActive(String pathOrUrl) => _activePath == pathOrUrl;
  bool isTrackPlaying(String pathOrUrl) =>
      _activePath == pathOrUrl && _playing;
  bool isTrackLoading(String pathOrUrl) =>
      _activePath == pathOrUrl && _loading;

  Duration positionFor(String pathOrUrl) =>
      _activePath == pathOrUrl ? _position : Duration.zero;

  Duration durationFor(String pathOrUrl, {int sizeBytes = 0}) {
    if (_activePath == pathOrUrl && _duration > Duration.zero) {
      return _duration;
    }
    final cached = _knownDurations[pathOrUrl];
    if (cached != null && cached > Duration.zero) {
      return cached;
    }
    return estimateVoiceDuration(sizeBytes);
  }

  double progressFor(String pathOrUrl) {
    if (_activePath != pathOrUrl || _duration.inMilliseconds <= 0) {
      return 0.0;
    }
    return (_position.inMilliseconds / _duration.inMilliseconds)
        .clamp(0.0, 1.0);
  }

  VoiceAudioBackend _ensureBackend() {
    final existing = _backend;
    if (existing != null) return existing;
    final created = _createBackend();
    _backend = created;
    _playingSub = created.playingStream.listen((v) {
      if (_playing == v && !(v && _loading)) return;
      _playing = v;
      if (v) _loading = false;
      notifyListeners();
    });
    _posSub = created.positionStream.listen((v) {
      if (_position == v) return;
      _position = v;
      notifyListeners();
    });
    _durSub = created.durationStream.listen((v) {
      if (v <= Duration.zero || _duration == v) return;
      _duration = v;
      final path = _activePath;
      if (path != null) {
        if (_knownDurations.length >= 256) {
          _knownDurations.remove(_knownDurations.keys.first);
        }
        _knownDurations[path] = v;
      }
      notifyListeners();
    });
    _completedSub = created.completedStream.listen((done) {
      if (!done) return;
      _playing = false;
      _position = Duration.zero;
      notifyListeners();
    });
    return created;
  }

  Future<void> togglePlay(String pathOrUrl) async {
    final backend = _ensureBackend();
    if (_activePath == pathOrUrl && !_loading) {
      if (_duration > Duration.zero && _position >= _duration) {
        _position = Duration.zero;
        notifyListeners();
        await backend.seek(Duration.zero);
      }
      await backend.playOrPause();
      return;
    }

    final reqEpoch = ++_epoch;
    if (_playing) {
      unawaited(backend.pause());
    }
    _activePath = pathOrUrl;
    _playing = false;
    _loading = true;
    _position = Duration.zero;
    _duration = _knownDurations[pathOrUrl] ?? Duration.zero;
    notifyListeners();

    try {
      await backend.open(pathOrUrl);
      if (reqEpoch != _epoch) return;
      await backend.setRate(speed);
      if (reqEpoch != _epoch) return;
      _loading = false;
      notifyListeners();
    } on Object {
      if (reqEpoch != _epoch) return;
      _loading = false;
      _playing = false;
      notifyListeners();
    }
  }

  Future<void> seekFraction(String pathOrUrl, double fraction) async {
    if (_activePath != pathOrUrl || _duration <= Duration.zero) return;
    final backend = _backend;
    if (backend == null) return;
    final clamped = fraction.clamp(0.0, 1.0);
    final target = Duration(
      milliseconds: (_duration.inMilliseconds * clamped).round(),
    );
    _position = target;
    notifyListeners();
    await backend.seek(target);
  }

  void cycleSpeed() {
    _speedIndex = (_speedIndex + 1) % speeds.length;
    notifyListeners();
    final backend = _backend;
    if (backend != null) {
      unawaited(backend.setRate(speed));
    }
  }

  Future<void> stop() async {
    ++_epoch;
    _playing = false;
    _loading = false;
    _position = Duration.zero;
    final backend = _backend;
    _activePath = null;
    notifyListeners();
    if (backend != null) {
      await backend.pause();
    }
  }

  @override
  void dispose() {
    _playingSub?.cancel();
    _posSub?.cancel();
    _durSub?.cancel();
    _completedSub?.cancel();
    unawaited(_backend?.dispose());
    _backend = null;
    super.dispose();
  }
}
