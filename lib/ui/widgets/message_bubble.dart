/// Telegram 风格消息气泡：TgBubbleShape 带尾轮廓 + BubbleTextLayout 内联时间
/// + 跨平台 extended_image / media_kit 媒体预览 + Nostr/邮箱双通道与加密锁标。
library;

import 'dart:io';
import 'dart:math' as math;

import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../../api/echo_models.dart';
import '../../api/lottie_catalog.dart';
import '../platform/app_breakpoints.dart';
import '../theme/telegram_theme.dart';
import 'bubble_text_layout.dart';
import 'chat_search_bar.dart';
import 'media_viewers.dart';
import 'telegram_avatar.dart';
import 'telegram_list_item.dart';
import 'tg_bubble_shape.dart';
import 'viewport_lottie.dart';

class MessageBubble extends StatelessWidget {
  final EchoMessage message;
  final bool showSender;
  final bool senderIsBot;
  final bool isFirst;
  final bool isLast;
  final double bubbleRadius;
  final double avatarCorners;
  final bool timeWithSeconds;
  final bool useGradient;
  final String? avatarPath;
  final VoidCallback? onLongPress;
  final String? highlightQuery;
  final bool highlighted;

  const MessageBubble({
    super.key,
    required this.message,
    this.showSender = false,
    this.senderIsBot = false,
    this.isFirst = true,
    this.isLast = true,
    this.bubbleRadius = TelegramMetrics.bubbleRadius,
    this.avatarCorners = 30.0,
    this.timeWithSeconds = false,
    this.useGradient = true,
    this.avatarPath,
    this.onLongPress,
    this.highlightQuery,
    this.highlighted = false,
  });

  static final RegExp _urlRegex = RegExp(r'https?://[^\s<>]+');

  @override
  Widget build(BuildContext context) {
    final outgoing = message.outgoing;
    final bg = outgoing ? TelegramColors.bubbleOut : TelegramColors.bubbleIn;
    final fg =
        outgoing ? TelegramColors.bubbleOutText : TelegramColors.bubbleInText;
    final metaColor =
        outgoing ? TelegramColors.bubbleOutTime : TelegramColors.bubbleInTime;

    final maxW = math.min(
      MediaQuery.sizeOf(context).width * 0.78,
      AppBreakpoints.bubbleMaxWidth,
    );
    final builtinLottie = parseBuiltinLottieBody(message.body);
    final sticker = isStickerFileName(message.attachmentName);
    final stickerPath = message.attachmentPath;
    final hasFileSticker = sticker &&
        stickerPath != null &&
        stickerPath.isNotEmpty &&
        File(stickerPath).existsSync();
    final timeStr = _fmtTime(message.createdAt, withSeconds: timeWithSeconds);
    final showStatus = outgoing &&
        !message.isTryingP2p &&
        message.status != MessageStatus.failed;

    Widget buildMetaRow(
      Color color, {
      required double lockSize,
      required double timeGap,
      required double timeSize,
      required double statusSize,
      double? timeHeight,
    }) =>
        Row(
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            if (message.status == MessageStatus.failed)
              Icon(
                Icons.error_outline,
                size: 11.5,
                color: TelegramColors.danger,
                semanticLabel: '发送失败',
              )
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
                        : color,
                semanticLabel: message.deliveryDescription,
              ),
            const SizedBox(width: 2),
            Icon(
              message.encrypted ? Icons.lock : Icons.lock_open,
              size: lockSize,
              color: message.encrypted ? color : Colors.orangeAccent,
            ),
            SizedBox(width: timeGap),
            Text(
              timeStr,
              style: TextStyle(fontSize: timeSize, color: color, height: timeHeight),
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
                size: statusSize,
                color: color,
              ),
            ],
          ],
        );

    if (builtinLottie != null || hasFileSticker) {
      final isCustomLottie = hasFileSticker &&
          (isLottieFileName(message.attachmentName) ||
              isLottieFileName(stickerPath));
      final stickerMeta = buildMetaRow(
        TelegramColors.textSecondary,
        lockSize: 10,
        timeGap: 3,
        timeSize: 11,
        statusSize: 12,
      );
      final Widget stickerVisual = builtinLottie != null
          ? ViewportLottie.asset(
              builtinLottie.assetPath,
              size: 164,
            )
          : isCustomLottie
              ? ViewportLottie.file(
                  stickerPath,
                  size: 180,
                )
              : Image.file(
                  File(stickerPath!),
                  width: 180,
                  height: 180,
                  cacheWidth: (180 * MediaQuery.devicePixelRatioOf(context))
                      .round()
                      .clamp(360, 768),
                  fit: BoxFit.contain,
                );
      return Padding(
        padding: EdgeInsets.only(
          left: outgoing ? 44 : 10,
          right: outgoing ? 10 : 44,
          top: isFirst ? 3 : 0.5,
          bottom: isLast ? 3 : 0.5,
        ),
        child: Row(
          mainAxisAlignment:
              outgoing ? MainAxisAlignment.end : MainAxisAlignment.start,
          crossAxisAlignment: CrossAxisAlignment.end,
          children: [
            if (showSender && !outgoing)
              Padding(
                padding: const EdgeInsets.only(right: 6),
                child: isLast
                    ? TelegramAvatar(
                        name: message.senderName,
                        size: 34,
                        corners: avatarCorners,
                        imagePath: avatarPath,
                      )
                    : const SizedBox(width: 34),
              ),
            GestureDetector(
              onLongPress: onLongPress,
              onTap: builtinLottie != null || isCustomLottie
                  ? null
                  : () {
                      Navigator.of(context).push(
                        MaterialPageRoute<void>(
                          builder: (_) => EchoImageViewerPage(
                            pathOrUrl: stickerPath!,
                            title: '贴纸',
                          ),
                        ),
                      );
                    },
              child: Column(
                crossAxisAlignment: outgoing
                    ? CrossAxisAlignment.end
                    : CrossAxisAlignment.start,
                children: [
                  stickerVisual,
                  if (builtinLottie == null && message.body.trim().isNotEmpty)
                    Padding(
                      padding: const EdgeInsets.only(top: 4),
                      child: ConstrainedBox(
                        constraints: BoxConstraints(maxWidth: maxW),
                        child: Text(
                          message.body.trim(),
                          style: TextStyle(
                            fontSize: 13,
                            color: TelegramColors.textPrimary,
                          ),
                        ),
                      ),
                    ),
                  Padding(
                    padding: const EdgeInsets.only(top: 2),
                    child: stickerMeta,
                  ),
                ],
              ),
            ),
          ],
        ),
      );
    }

    final metaWidget = buildMetaRow(
      metaColor,
      lockSize: 10.5,
      timeGap: 4,
      timeSize: 11.5,
      statusSize: 13,
      timeHeight: 1.0,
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
              child: Row(
                mainAxisSize: MainAxisSize.min,
                children: <Widget>[
                  Flexible(
                    child: Text(
                      message.senderName,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        fontSize: 13,
                        fontWeight: FontWeight.w600,
                        color: TelegramColors.nameColorFor(message.senderId),
                      ),
                    ),
                  ),
                  if (senderIsBot) ...<Widget>[
                    const SizedBox(width: 5),
                    const TgBotBadge(compact: true),
                  ],
                ],
              ),
            ),
          if (message.attachmentName != null) _buildAttachment(context, fg),
          if (message.body.isNotEmpty)
            BubbleTextLayout(
              text: message.body,
              style: bodyStyle,
              metadata: metaWidget,
              metadataWidth: metaWidth,
              textWidget: (highlightQuery != null &&
                      highlightQuery!.trim().isNotEmpty)
                  ? Text.rich(
                      TextSpan(
                        children: buildHighlightSpans(
                          text: message.body,
                          query: highlightQuery!,
                          baseStyle: bodyStyle,
                          highlightBg: TelegramColors.isDark
                              ? const Color(0x88FFD54F)
                              : const Color(0x99FFEB3B),
                          highlightFg: fg,
                        ),
                      ),
                      textWidthBasis: TextWidthBasis.longestLine,
                    )
                  : hasUrls
                      ? _buildRichText(context, bodyStyle)
                      : Text(
                          message.body,
                          style: bodyStyle,
                          textWidthBasis: TextWidthBasis.longestLine,
                        ),
            )
          else
            Align(alignment: Alignment.centerRight, child: metaWidget),
          if (onLongPress == null &&
              message.error != null &&
              message.error!.isNotEmpty)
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

    final showGradient = outgoing &&
        useGradient &&
        TelegramColors.bubbleOut != TelegramColors.bubbleOutEnd;
    final bubble = GestureDetector(
      onLongPress: onLongPress ??
          (message.body.isEmpty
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
          color: showGradient ? Colors.transparent : bg,
          shape: TgBubbleShape(
            isOut: outgoing,
            isFirst: isFirst,
            isLast: isLast,
            showTail: true,
            radius: bubbleRadius,
          ),
          clipBehavior: Clip.antiAlias,
          child: showGradient
              ? DecoratedBox(
                  decoration: BoxDecoration(
                    gradient: LinearGradient(
                      begin: Alignment.topLeft,
                      end: Alignment.bottomRight,
                      colors: <Color>[
                        TelegramColors.bubbleOut,
                        TelegramColors.bubbleOutEnd,
                      ],
                    ),
                  ),
                  child: bubbleContent,
                )
              : bubbleContent,
        ),
      ),
    );

    return AnimatedContainer(
      duration: const Duration(milliseconds: 280),
      curve: Curves.easeOutCubic,
      decoration: BoxDecoration(
        color: highlighted
            ? TelegramColors.accent
                .withValues(alpha: TelegramColors.isDark ? 0.24 : 0.16)
            : Colors.transparent,
        borderRadius: BorderRadius.circular(14),
      ),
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
        key: ValueKey<String>(path),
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
    return _LinkifiedText(
      text: message.body,
      style: style,
      linkColor: message.outgoing
          ? TelegramColors.bubbleLinkOut
          : TelegramColors.bubbleLinkIn,
    );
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

class _LinkifiedText extends StatefulWidget {
  const _LinkifiedText({
    required this.text,
    required this.style,
    required this.linkColor,
  });

  final String text;
  final TextStyle style;
  final Color linkColor;

  @override
  State<_LinkifiedText> createState() => _LinkifiedTextState();
}

class _LinkifiedTextState extends State<_LinkifiedText> {
  final List<TapGestureRecognizer> _recognizers = <TapGestureRecognizer>[];

  void _clearRecognizers() {
    for (final r in _recognizers) {
      r.dispose();
    }
    _recognizers.clear();
  }

  @override
  void dispose() {
    _clearRecognizers();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    _clearRecognizers();
    final text = widget.text;
    final matches = MessageBubble._urlRegex.allMatches(text).toList();
    final spans = <InlineSpan>[];
    var cursor = 0;
    for (final m in matches) {
      if (m.start > cursor) {
        spans.add(TextSpan(text: text.substring(cursor, m.start)));
      }
      final url = m.group(0)!;
      final rec = TapGestureRecognizer()
        ..onTap = () => openExternalUrl(context, url);
      _recognizers.add(rec);
      spans.add(
        TextSpan(
          text: url,
          style: TextStyle(
            color: widget.linkColor,
            decoration: TextDecoration.underline,
          ),
          recognizer: rec,
        ),
      );
      cursor = m.end;
    }
    if (cursor < text.length) {
      spans.add(TextSpan(text: text.substring(cursor)));
    }
    return Text.rich(TextSpan(style: widget.style, children: spans));
  }
}
