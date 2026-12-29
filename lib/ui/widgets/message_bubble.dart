/// Telegram 风格消息气泡：TgBubbleShape 带尾轮廓 + BubbleTextLayout 内联时间
/// + 跨平台 extended_image / media_kit 媒体预览 + Nostr/邮箱双通道与加密锁标。
library;

import 'dart:io';
import 'dart:math' as math;

import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../../api/echo_models.dart';
import '../platform/app_breakpoints.dart';
import '../theme/telegram_theme.dart';
import 'bubble_text_layout.dart';
import 'media_viewers.dart';
import 'telegram_avatar.dart';
import 'tg_bubble_shape.dart';

class MessageBubble extends StatelessWidget {
  final EchoMessage message;
  final bool showSender;
  final bool isFirst;
  final bool isLast;
  final double bubbleRadius;
  final double avatarCorners;
  final bool timeWithSeconds;
  final String? avatarPath;
  final VoidCallback? onLongPress;

  const MessageBubble({
    super.key,
    required this.message,
    this.showSender = false,
    this.isFirst = true,
    this.isLast = true,
    this.bubbleRadius = TelegramMetrics.bubbleRadius,
    this.avatarCorners = 30.0,
    this.timeWithSeconds = false,
    this.avatarPath,
    this.onLongPress,
  });

  static final RegExp _urlRegex = RegExp(r'https?://[^\s<>]+');

  @override
  Widget build(BuildContext context) {
    final outgoing = message.outgoing;
    final bg = outgoing ? TelegramColors.bubbleOut : TelegramColors.bubbleIn;
    final fg = outgoing
        ? TelegramColors.bubbleOutText
        : TelegramColors.bubbleInText;
    final metaColor = outgoing
        ? TelegramColors.bubbleOutTime
        : TelegramColors.bubbleInTime;

    final maxW = math.min(
      MediaQuery.sizeOf(context).width * 0.78,
      AppBreakpoints.bubbleMaxWidth,
    );

    final timeStr = _fmtTime(message.createdAt, withSeconds: timeWithSeconds);
    final showStatus = outgoing &&
        !message.isTryingP2p &&
        message.status != MessageStatus.failed;
    final metaWidget = Row(
      mainAxisSize: MainAxisSize.min,
      children: <Widget>[
        if (message.status == MessageStatus.failed)
          Icon(Icons.error_outline, size: 11.5, color: TelegramColors.danger,
              semanticLabel: '发送失败')
        else if (message.isTryingP2p)
          const SizedBox.square(
            dimension: 11.5,
            child: CircularProgressIndicator(
              strokeWidth: 1.5,
              color: Colors.grey,
              semanticsLabel: '正在尝试 P2P 直连',
            ),
          )
        else
          Icon(
            switch (message.transport) {
              TransportKind.p2p => Icons.swap_horiz_rounded,
              TransportKind.nostr => Icons.bolt,
              TransportKind.email => Icons.mail_outline,
            },
            size: 11.5,
            color: message.deliveredAfterP2pFailure
                ? Colors.orangeAccent
                : message.transport == TransportKind.p2p
                    ? TelegramColors.online
                    : metaColor,
            semanticLabel: message.deliveryDescription,
          ),
        const SizedBox(width: 2),
        Icon(
          message.encrypted ? Icons.lock : Icons.lock_open,
          size: 10.5,
          color: message.encrypted ? metaColor : Colors.orangeAccent,
        ),
        const SizedBox(width: 4),
        Text(
          timeStr,
          style: TextStyle(fontSize: 11.5, color: metaColor, height: 1.0),
        ),
        if (showStatus) ...<Widget>[
          const SizedBox(width: 3),
          Icon(
            switch (message.status) {
              MessageStatus.sending => Icons.schedule,
              MessageStatus.delivered => Icons.done_all,
              MessageStatus.unconfirmed => Icons.help_outline,
              _ => Icons.done,
            },
            semanticLabel: message.deliveryStatusLabel,
            size: 13,
            color: metaColor,
          ),
        ],
      ],
    );

    final metaWidth =
        (timeWithSeconds ? 76.0 : 58.0) + (showStatus ? 18.0 : 0.0) + 26.0;
    final hasUrls = _urlRegex.hasMatch(message.body);
    final bodyStyle = TextStyle(
      fontSize: TelegramMetrics.fontBody,
      height: 1.32,
      color: fg,
    );

    final bubbleContent = Padding(
      padding: EdgeInsets.only(
        left: outgoing ? 11 : (isLast ? 17 : 15),
        right: outgoing ? (isLast ? 17 : 15) : 11,
        top: 6,
        bottom: 6,
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        mainAxisSize: MainAxisSize.min,
        children: <Widget>[
          if (showSender && !outgoing && isFirst)
            Padding(
              padding: const EdgeInsets.only(bottom: 3),
              child: Text(
                message.senderName,
                style: TextStyle(
                  fontSize: 13,
                  fontWeight: FontWeight.w600,
                  color: TelegramColors.nameColorFor(message.senderId),
                ),
              ),
            ),
          if (message.attachmentName != null) _buildAttachment(context, fg),
          if (message.body.isNotEmpty)
            BubbleTextLayout(
              text: message.body,
              style: bodyStyle,
              metadata: metaWidget,
              metadataWidth: metaWidth,
              textWidget: hasUrls
                  ? _buildRichText(context, bodyStyle)
                  : Text(
                      message.body,
                      style: bodyStyle,
                      textWidthBasis: TextWidthBasis.longestLine,
                    ),
            )
          else
            Align(alignment: Alignment.centerRight, child: metaWidget),
          if (onLongPress == null && message.error != null && message.error!.isNotEmpty)
            Padding(
              padding: const EdgeInsets.only(top: 3),
              child: Text(
                message.error!,
                style: TextStyle(fontSize: 11.5, color: TelegramColors.danger),
              ),
            ),
        ],
      ),
    );

    final bubble = GestureDetector(
      onLongPress: onLongPress ?? (message.body.isEmpty
          ? null
          : () {
              Clipboard.setData(ClipboardData(text: message.body));
              ScaffoldMessenger.of(context).showSnackBar(
                const SnackBar(
                  content: Text('已复制消息文本'),
                  duration: Duration(milliseconds: 900),
                ),
              );
            }),
      child: ConstrainedBox(
        constraints: BoxConstraints(maxWidth: maxW),
        child: Material(
          color: bg,
          shape: TgBubbleShape(
            isOut: outgoing,
            isFirst: isFirst,
            isLast: isLast,
            showTail: true,
            radius: bubbleRadius,
          ),
          clipBehavior: Clip.antiAlias,
          child: bubbleContent,
        ),
      ),
    );

    return Padding(
      padding: EdgeInsets.only(
        left: outgoing ? 44 : 6,
        right: outgoing ? 6 : 44,
        top: isFirst ? 3 : 0.5,
        bottom: isLast ? 3 : 0.5,
      ),
      child: Row(
        mainAxisAlignment:
            outgoing ? MainAxisAlignment.end : MainAxisAlignment.start,
        crossAxisAlignment: CrossAxisAlignment.end,
        children: <Widget>[
          if (showSender && !outgoing)
            SizedBox(
              width: 38,
              child: isLast
                  ? Padding(
                      padding: const EdgeInsets.only(right: 4, bottom: 2),
                      child: TelegramAvatar(
                        name: message.senderName,
                        size: 34,
                        corners: avatarCorners,
                        imagePath: avatarPath,
                      ),
                    )
                  : const SizedBox.shrink(),
            ),
          Flexible(child: bubble),
        ],
      ),
    );
  }

  Widget _buildAttachment(BuildContext context, Color fg) {
    final name = message.attachmentName!;
    final path = message.attachmentPath;
    final kind = classifyMediaKind(name);
    final hasLocalFile =
        path != null && path.isNotEmpty && File(path).existsSync();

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
            borderRadius: BorderRadius.circular(11),
            child: Image.file(
              File(path),
              width: 230,
              height: 185,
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
        borderRadius: BorderRadius.circular(11),
        child: Container(
          width: 230,
          height: 128,
          margin: const EdgeInsets.only(bottom: 6),
          decoration: BoxDecoration(
            color: Colors.black87,
            borderRadius: BorderRadius.circular(11),
          ),
          child: Stack(
            alignment: Alignment.center,
            children: <Widget>[
              const Icon(Icons.play_circle_fill, color: Colors.white, size: 46),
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
          color: Colors.black.withValues(alpha: 0.10),
          borderRadius: BorderRadius.circular(8),
        ),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            Icon(
              Icons.insert_drive_file_outlined,
              size: 18,
              color: TelegramColors.accent,
            ),
            const SizedBox(width: 6),
            Flexible(
              child: Text(
                '$name (${_fmtBytes(message.attachmentSize)})',
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(fontSize: 13.5, color: fg),
              ),
            ),
          ],
        ),
      ),
    );
  }

  Widget _buildRichText(BuildContext context, TextStyle style) {
    final text = message.body;
    final matches = _urlRegex.allMatches(text).toList();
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
          style: TextStyle(
            color: message.outgoing
                ? TelegramColors.bubbleLinkOut
                : TelegramColors.bubbleLinkIn,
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
    return Text.rich(TextSpan(style: style, children: spans));
  }

  static String _fmtTime(int unixSecs, {bool withSeconds = false}) {
    if (unixSecs <= 0) return '';
    final dt = DateTime.fromMillisecondsSinceEpoch(unixSecs * 1000);
    final hh = dt.hour.toString().padLeft(2, '0');
    final mm = dt.minute.toString().padLeft(2, '0');
    if (!withSeconds) return '$hh:$mm';
    final ss = dt.second.toString().padLeft(2, '0');
    return '$hh:$mm:$ss';
  }

  static String _fmtBytes(int bytes) {
    if (bytes < 1024) return '${bytes}B';
    if (bytes < 1024 * 1024) return '${(bytes / 1024).toStringAsFixed(1)}KB';
    return '${(bytes / (1024 * 1024)).toStringAsFixed(1)}MB';
  }
}
