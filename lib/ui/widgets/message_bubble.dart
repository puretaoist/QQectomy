import 'dart:io';

import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';

import '../../api/echo_models.dart';
import 'media_viewers.dart';

class MessageBubble extends StatelessWidget {
  final EchoMessage message;
  final bool showSender;

  const MessageBubble({
    super.key,
    required this.message,
    this.showSender = false,
  });

  static final RegExp _urlRegex = RegExp(r'https?://[^\s<>]+');

  @override
  Widget build(BuildContext context) {
    final isDark = Theme.of(context).brightness == Brightness.dark;
    final outgoing = message.outgoing;
    final bg = outgoing
        ? (isDark ? const Color(0xFF2B5278) : const Color(0xFFEEFFDE))
        : (isDark ? const Color(0xFF182533) : Colors.white);
    final fg = isDark ? const Color(0xFFF5F7FA) : const Color(0xFF1A1D21);
    final metaColor = isDark ? Colors.white60 : Colors.black54;

    return Align(
      alignment: outgoing ? Alignment.centerRight : Alignment.centerLeft,
      child: ConstrainedBox(
        constraints: BoxConstraints(
          maxWidth: MediaQuery.sizeOf(context).width * 0.78,
        ),
        child: Container(
          margin: const EdgeInsets.symmetric(horizontal: 10, vertical: 3),
          padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
          decoration: BoxDecoration(
            color: bg,
            borderRadius: BorderRadius.only(
              topLeft: const Radius.circular(14),
              topRight: const Radius.circular(14),
              bottomLeft: Radius.circular(outgoing ? 14 : 4),
              bottomRight: Radius.circular(outgoing ? 4 : 14),
            ),
          ),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            mainAxisSize: MainAxisSize.min,
            children: <Widget>[
              if (showSender && !outgoing)
                Padding(
                  padding: const EdgeInsets.only(bottom: 3),
                  child: Text(
                    message.senderName,
                    style: const TextStyle(
                      fontSize: 12,
                      fontWeight: FontWeight.w600,
                      color: Color(0xFF2AABEE),
                    ),
                  ),
                ),
              if (message.attachmentName != null) _buildAttachment(context, fg),
              if (message.body.isNotEmpty) _buildBodyText(context, fg),
              const SizedBox(height: 4),
              Row(
                mainAxisSize: MainAxisSize.min,
                children: <Widget>[
                  Icon(
                    message.transport == TransportKind.nostr
                        ? Icons.bolt
                        : Icons.mail_outline,
                    size: 12,
                    color: metaColor,
                  ),
                  const SizedBox(width: 2),
                  Text(
                    message.transport == TransportKind.nostr ? 'Nostr' : '邮箱',
                    style: TextStyle(fontSize: 10.5, color: metaColor),
                  ),
                  const SizedBox(width: 5),
                  Icon(
                    message.encrypted ? Icons.lock : Icons.lock_open,
                    size: 11,
                    color: message.encrypted ? metaColor : Colors.orange,
                  ),
                  const SizedBox(width: 6),
                  Text(
                    _fmtTime(message.createdAt),
                    style: TextStyle(fontSize: 10.5, color: metaColor),
                  ),
                  if (outgoing) ...<Widget>[
                    const SizedBox(width: 4),
                    Icon(
                      switch (message.status) {
                        MessageStatus.sending => Icons.schedule,
                        MessageStatus.sent => Icons.done,
                        MessageStatus.failed => Icons.error_outline,
                      },
                      size: 13,
                      color: message.status == MessageStatus.failed
                          ? Colors.redAccent
                          : metaColor,
                    ),
                  ],
                ],
              ),
              if (message.error != null && message.error!.isNotEmpty)
                Padding(
                  padding: const EdgeInsets.only(top: 3),
                  child: Text(
                    message.error!,
                    style: const TextStyle(
                      fontSize: 11,
                      color: Colors.redAccent,
                    ),
                  ),
                ),
            ],
          ),
        ),
      ),
    );
  }

  Widget _buildAttachment(BuildContext context, Color fg) {
    final name = message.attachmentName!;
    final path = message.attachmentPath;
    final kind = classifyMediaKind(name);
    final hasLocalFile = path != null && path.isNotEmpty && File(path).existsSync();

    if (kind == MediaKind.image && hasLocalFile) {
      return GestureDetector(
        onTap: () {
          Navigator.of(context).push(
            MaterialPageRoute<void>(
              builder: (_) => EchoImageViewerPage(pathOrUrl: path, title: name),
            ),
          );
        },
        child: Padding(
          padding: const EdgeInsets.only(bottom: 6),
          child: ClipRRect(
            borderRadius: BorderRadius.circular(10),
            child: Image.file(
              File(path),
              width: 220,
              height: 180,
              cacheWidth: 512,
              fit: BoxFit.cover,
            ),
          ),
        ),
      );
    }

    if (kind == MediaKind.video && hasLocalFile) {
      return InkWell(
        onTap: () {
          Navigator.of(context).push(
            MaterialPageRoute<void>(
              builder: (_) => EchoVideoPlayerPage(pathOrUrl: path, title: name),
            ),
          );
        },
        borderRadius: BorderRadius.circular(10),
        child: Container(
          width: 220,
          height: 120,
          margin: const EdgeInsets.only(bottom: 6),
          decoration: BoxDecoration(
            color: Colors.black87,
            borderRadius: BorderRadius.circular(10),
          ),
          child: Stack(
            alignment: Alignment.center,
            children: <Widget>[
              const Icon(
                Icons.play_circle_fill,
                color: Colors.white,
                size: 46,
              ),
              Positioned(
                left: 8,
                right: 8,
                bottom: 6,
                child: Text(
                  '$name (${_fmtBytes(message.attachmentSize)})',
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: const TextStyle(color: Colors.white70, fontSize: 11.5),
                ),
              ),
            ],
          ),
        ),
      );
    }

    if (kind == MediaKind.audio && hasLocalFile) {
      return EchoAudioPlayerTile(
        pathOrUrl: path,
        fileName: name,
        sizeBytes: message.attachmentSize,
        foreground: fg,
      );
    }

    return InkWell(
      onTap: hasLocalFile ? () => openAttachmentExternal(context, path) : null,
      borderRadius: BorderRadius.circular(8),
      child: Container(
        margin: const EdgeInsets.only(bottom: 6),
        padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 6),
        decoration: BoxDecoration(
          color: Colors.black.withValues(alpha: 0.08),
          borderRadius: BorderRadius.circular(8),
        ),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            const Icon(Icons.insert_drive_file_outlined, size: 18),
            const SizedBox(width: 6),
            Flexible(
              child: Text(
                '$name (${_fmtBytes(message.attachmentSize)})',
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(fontSize: 13, color: fg),
              ),
            ),
          ],
        ),
      ),
    );
  }

  Widget _buildBodyText(BuildContext context, Color fg) {
    final text = message.body;
    final matches = _urlRegex.allMatches(text).toList();
    if (matches.isEmpty) {
      return SelectableText(
        text,
        style: TextStyle(fontSize: 15, height: 1.35, color: fg),
      );
    }
    final spans = <InlineSpan>[];
    var cursor = 0;
    for (final m in matches) {
      if (m.start > cursor) {
        spans.add(TextSpan(text: text.substring(cursor, m.start)));
      }
      final url = m.group(0)!;
      spans.add(
        TextSpan(
          text: url,
          style: const TextStyle(
            color: Color(0xFF2AABEE),
            decoration: TextDecoration.underline,
          ),
          recognizer: TapGestureRecognizer()
            ..onTap = () => openExternalUrl(context, url),
        ),
      );
      cursor = m.end;
    }
    if (cursor < text.length) {
      spans.add(TextSpan(text: text.substring(cursor)));
    }
    return SelectableText.rich(
      TextSpan(
        style: TextStyle(fontSize: 15, height: 1.35, color: fg),
        children: spans,
      ),
    );
  }

  static String _fmtTime(int unixSecs) {
    if (unixSecs <= 0) return '';
    final dt = DateTime.fromMillisecondsSinceEpoch(unixSecs * 1000);
    final hh = dt.hour.toString().padLeft(2, '0');
    final mm = dt.minute.toString().padLeft(2, '0');
    return '$hh:$mm';
  }

  static String _fmtBytes(int bytes) {
    if (bytes < 1024) return '${bytes}B';
    if (bytes < 1024 * 1024) return '${(bytes / 1024).toStringAsFixed(1)}KB';
    return '${(bytes / (1024 * 1024)).toStringAsFixed(1)}MB';
  }
}
