/// 跨平台媒体查看与播放组件（不重复造轮子）：
/// - 图片查看器：`extended_image`（双指缩放、双击缩放、下拉跟手关闭）
/// - 视频 & 语音播放：`media_kit` + `media_kit_video`（全平台 libmpv 硬解，音视频共用同一引擎）
/// - 通用文档：`open_filex` / `url_launcher`
library;

import 'dart:io';

import 'package:extended_image/extended_image.dart';
import 'package:flutter/material.dart';
import 'package:media_kit/media_kit.dart';
import 'package:media_kit_video/media_kit_video.dart';
import 'package:open_filex/open_filex.dart';
import 'package:url_launcher/url_launcher.dart';

import 'voice_message_bubble.dart';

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

/// 气泡内语音/音频播放器（复用 Telegram 风格声波气泡 `VoiceMessageContent`）。
class EchoAudioPlayerTile extends StatelessWidget {
  final String pathOrUrl;
  final String fileName;
  final int sizeBytes;
  final Color foreground;
  final bool outgoing;
  final Widget? trailingMeta;

  const EchoAudioPlayerTile({
    super.key,
    required this.pathOrUrl,
    required this.fileName,
    required this.sizeBytes,
    required this.foreground,
    this.outgoing = false,
    this.trailingMeta,
  });

  @override
  Widget build(BuildContext context) => VoiceMessageContent(
    pathOrUrl: pathOrUrl,
    sizeBytes: sizeBytes,
    foreground: foreground,
    outgoing: outgoing,
    trailingMeta: trailingMeta,
    compact: trailingMeta == null,
  );
}
