/// 跨平台媒体查看与播放组件（不重复造轮子）：
/// - 图片查看器：`extended_image`（双指缩放、双击缩放、下拉跟手关闭）
/// - 视频 & 语音播放：`media_kit` + `media_kit_video`（全平台 libmpv 硬解，音视频共用同一引擎）
/// - 通用文档：`open_filex` / `url_launcher`
library;

import 'dart:async';
import 'dart:io';

import 'package:extended_image/extended_image.dart';
import 'package:flutter/material.dart';
import 'package:media_kit/media_kit.dart';
import 'package:media_kit_video/media_kit_video.dart';
import 'package:open_filex/open_filex.dart';
import 'package:url_launcher/url_launcher.dart';

enum MediaKind { image, video, audio, file }

MediaKind classifyMediaKind(String? fileName) {
  if (fileName == null || fileName.isEmpty) return MediaKind.file;
  final dot = fileName.lastIndexOf('.');
  if (dot < 0 || dot == fileName.length - 1) return MediaKind.file;
  final ext = fileName.substring(dot + 1).toLowerCase();
  const imgExts = <String>{
    'jpg', 'jpeg', 'png', 'webp', 'gif', 'bmp', 'heic', 'avif',
  };
  const vidExts = <String>{
    'mp4', 'mkv', 'webm', 'mov', 'avi', 'flv', 'm4v', '3gp', 'ts',
  };
  const audExts = <String>{
    'm4a', 'aac', 'opus', 'ogg', 'mp3', 'wav', 'flac', 'amr',
  };
  if (imgExts.contains(ext)) return MediaKind.image;
  if (vidExts.contains(ext)) return MediaKind.video;
  if (audExts.contains(ext)) return MediaKind.audio;
  return MediaKind.file;
}

/// 打开通用附件（移动端走系统应用，桌面端走默认关联程序）。
Future<void> openAttachmentExternal(BuildContext context, String path) async {
  try {
    if (Platform.isAndroid || Platform.isIOS) {
      await OpenFilex.open(path);
    } else {
      final uri = Uri.file(path);
      await launchUrl(uri);
    }
  } on Object catch (e) {
    if (!context.mounted) return;
    ScaffoldMessenger.of(context).showSnackBar(
      SnackBar(content: Text('无法打开附件：$e')),
    );
  }
}

/// 打开外部网页链接。
Future<void> openExternalUrl(BuildContext context, String rawUrl) async {
  final uri = Uri.tryParse(rawUrl);
  if (uri == null) return;
  try {
    await launchUrl(uri, mode: LaunchMode.externalApplication);
  } on Object catch (e) {
    if (!context.mounted) return;
    ScaffoldMessenger.of(context).showSnackBar(
      SnackBar(content: Text('打开链接失败：$e')),
    );
  }
}

/// 全屏图片查看器（`extended_image`：手势缩放 + 双击放大 + 下拉关闭）。
class EchoImageViewerPage extends StatelessWidget {
  final String pathOrUrl;
  final String title;

  const EchoImageViewerPage({
    super.key,
    required this.pathOrUrl,
    this.title = '查看图片',
  });

  bool get _isNetwork =>
      pathOrUrl.startsWith('http://') || pathOrUrl.startsWith('https://');

  @override
  Widget build(BuildContext context) {
    final gestureConfig = GestureConfig(
      minScale: 0.9,
      maxScale: 5.0,
      animationMinScale: 0.7,
      animationMaxScale: 5.5,
      inPageView: false,
    );

    final Widget imageWidget = _isNetwork
        ? ExtendedImage.network(
            pathOrUrl,
            fit: BoxFit.contain,
            mode: ExtendedImageMode.gesture,
            enableSlideOutPage: true,
            initGestureConfigHandler: (_) => gestureConfig,
          )
        : ExtendedImage.file(
            File(pathOrUrl),
            fit: BoxFit.contain,
            mode: ExtendedImageMode.gesture,
            enableSlideOutPage: true,
            initGestureConfigHandler: (_) => gestureConfig,
          );

    return ExtendedImageSlidePage(
      slideAxis: SlideAxis.vertical,
      slideType: SlideType.onlyImage,
      child: Scaffold(
        backgroundColor: Colors.black,
        appBar: AppBar(
          backgroundColor: Colors.black54,
          foregroundColor: Colors.white,
          title: Text(
            title,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: const TextStyle(fontSize: 16),
          ),
        ),
        body: Center(child: imageWidget),
      ),
    );
  }
}

/// 全屏硬解视频播放器（`media_kit` + `media_kit_video`，全平台通吃 MP4/MKV/WEBM/HEVC/AV1）。
class EchoVideoPlayerPage extends StatefulWidget {
  final String pathOrUrl;
  final String title;

  const EchoVideoPlayerPage({
    super.key,
    required this.pathOrUrl,
    this.title = '播放视频',
  });

  @override
  State<EchoVideoPlayerPage> createState() => _EchoVideoPlayerPageState();
}

class _EchoVideoPlayerPageState extends State<EchoVideoPlayerPage> {
  late final Player _player;
  late final VideoController _controller;

  @override
  void initState() {
    super.initState();
    _player = Player();
    _controller = VideoController(_player);
    _player.open(Media(widget.pathOrUrl));
  }

  @override
  void dispose() {
    _player.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => Scaffold(
    backgroundColor: Colors.black,
    appBar: AppBar(
      backgroundColor: Colors.black54,
      foregroundColor: Colors.white,
      title: Text(
        widget.title,
        maxLines: 1,
        overflow: TextOverflow.ellipsis,
        style: const TextStyle(fontSize: 16),
      ),
    ),
    body: Center(
      child: Video(controller: _controller),
    ),
  );
}

/// 气泡内语音/音频播放器（懒加载 `media_kit` `Player`，未点击播放时 0 音频引擎内存开销）。
class EchoAudioPlayerTile extends StatefulWidget {
  final String pathOrUrl;
  final String fileName;
  final int sizeBytes;
  final Color foreground;

  const EchoAudioPlayerTile({
    super.key,
    required this.pathOrUrl,
    required this.fileName,
    required this.sizeBytes,
    required this.foreground,
  });

  @override
  State<EchoAudioPlayerTile> createState() => _EchoAudioPlayerTileState();
}

class _EchoAudioPlayerTileState extends State<EchoAudioPlayerTile> {
  Player? _player;
  StreamSubscription<bool>? _playingSub;
  StreamSubscription<Duration>? _posSub;
  StreamSubscription<Duration>? _durSub;
  bool _playing = false;
  Duration _position = Duration.zero;
  Duration _duration = Duration.zero;

  Future<void> _toggle() async {
    var p = _player;
    if (p == null) {
      p = Player();
      _player = p;
      _playingSub = p.stream.playing.listen((v) {
        if (mounted) setState(() => _playing = v);
      });
      _posSub = p.stream.position.listen((v) {
        if (mounted) setState(() => _position = v);
      });
      _durSub = p.stream.duration.listen((v) {
        if (mounted) setState(() => _duration = v);
      });
      await p.open(Media(widget.pathOrUrl));
      return;
    }
    await p.playOrPause();
  }

  @override
  void didUpdateWidget(covariant EchoAudioPlayerTile oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.pathOrUrl != widget.pathOrUrl) {
      _playingSub?.cancel();
      _posSub?.cancel();
      _durSub?.cancel();
      _playingSub = null;
      _posSub = null;
      _durSub = null;
      _player?.dispose();
      _player = null;
      _playing = false;
      _position = Duration.zero;
      _duration = Duration.zero;
    }
  }

  @override
  void dispose() {
    _playingSub?.cancel();
    _posSub?.cancel();
    _durSub?.cancel();
    _player?.dispose();
    super.dispose();
  }

  String _fmtDur(Duration d) {
    final m = d.inMinutes.toString().padLeft(2, '0');
    final s = (d.inSeconds % 60).toString().padLeft(2, '0');
    return '$m:$s';
  }

  @override
  Widget build(BuildContext context) {
    final totalMs = _duration.inMilliseconds;
    final progress =
        totalMs > 0 ? (_position.inMilliseconds / totalMs).clamp(0.0, 1.0) : 0.0;
    return Container(
      margin: const EdgeInsets.only(bottom: 6),
      padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 6),
      decoration: BoxDecoration(
        color: Colors.black.withValues(alpha: 0.08),
        borderRadius: BorderRadius.circular(10),
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: <Widget>[
          IconButton(
            visualDensity: VisualDensity.compact,
            padding: EdgeInsets.zero,
            constraints: const BoxConstraints(minWidth: 32, minHeight: 32),
            icon: Icon(
              _playing ? Icons.pause_circle_filled : Icons.play_circle_fill,
              color: const Color(0xFF2AABEE),
              size: 30,
            ),
            onPressed: _toggle,
          ),
          const SizedBox(width: 6),
          SizedBox(
            width: 150,
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              mainAxisSize: MainAxisSize.min,
              children: <Widget>[
                Text(
                  widget.fileName,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(fontSize: 12.5, color: widget.foreground),
                ),
                const SizedBox(height: 4),
                LinearProgressIndicator(value: progress, minHeight: 3),
                const SizedBox(height: 2),
                Text(
                  totalMs > 0
                      ? '${_fmtDur(_position)} / ${_fmtDur(_duration)}'
                      : '${(widget.sizeBytes / 1024).toStringAsFixed(1)} KB',
                  style: TextStyle(
                    fontSize: 10.5,
                    color: widget.foreground.withValues(alpha: 0.7),
                  ),
                ),
              ],
            ),
          ),
        ],
      ),
    );
  }
}
