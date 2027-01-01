import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../api/echo_controller.dart';
import '../../api/echo_models.dart';

class MediaRetry extends ConsumerStatefulWidget {
  const MediaRetry(this.message, {super.key});
  final EchoMessage message;

  @override
  ConsumerState<MediaRetry> createState() => _MediaRetryState();
}

class _MediaRetryState extends ConsumerState<MediaRetry> {
  bool _busy = false;

  Future<void> _fetch() async {
    if (_busy) return;
    setState(() => _busy = true);
    try {
      final cached = await ref
          .read(echoControllerProvider)
          .fetchMedia(widget.message);
      if (mounted && !cached) {
        ScaffoldMessenger.of(context)
            .showSnackBar(const SnackBar(content: Text('已请求重新下载，需发送方上线')));
      }
    } on Object catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(SnackBar(content: Text('$e')));
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    if (widget.message.outgoing) return const Text('本机原件不可用');
    return TextButton.icon(
      onPressed: _busy ? null : _fetch,
      icon: const Icon(Icons.download_outlined),
      label: Text(
        _busy ? '正在请求…' : '重新下载 · ${widget.message.attachmentName}',
        maxLines: 2,
        overflow: TextOverflow.ellipsis,
      ),
    );
  }
}
