/// Telegram 风格消息气泡：TgBubbleShape 带尾轮廓 + BubbleTextLayout 内联时间
/// + 跨平台 extended_image / media_kit 媒体预览 + Nostr/邮箱双通道与加密锁标。
library;

import 'dart:io';
import 'dart:math' as math;

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../../api/echo_models.dart';
import '../../api/lottie_catalog.dart';
import '../platform/app_breakpoints.dart';
import '../theme/telegram_theme.dart';
import 'bubble_text_layout.dart';
import 'chat_search_bar.dart';
import 'media_viewers.dart';
import 'media_retry.dart';
import 'reaction_bar.dart';
import 'rich_message_text.dart';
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
  final String myPubkey;
  final ValueChanged<String>? onTapReply;
  final ValueChanged<String>? onToggleReaction;
  final bool selectionMode;
  final bool selected;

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
    this.myPubkey = '',
    this.onTapReply,
    this.onToggleReaction,
    this.selectionMode = false,
    this.selected = false,
  });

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
            if (message.isEdited) ...<Widget>[
              Text(
                '已编辑',
                style: TextStyle(
                  fontSize: timeSize - 0.5,
                  color: color.withValues(alpha: 0.9),
                  height: timeHeight,
                ),
              ),
              const SizedBox(width: 4),
            ],
            Text(
              timeStr,
              style: TextStyle(fontSize: timeSize, color: color, height: timeHeight),
            ),
            if (showStatus) ...<Widget>[
              const SizedBox(width: 3),
              Icon(
                switch (message.status) {
                  MessageStatus.sending => Icons.schedule,
                  MessageStatus.delivered || MessageStatus.read => Icons.done_all,
                  MessageStatus.unconfirmed => Icons.help_outline,
                  _ => Icons.done,
                },
                semanticLabel: message.deliveryStatusLabel,
                size: statusSize,
                color: message.status == MessageStatus.read
                    ? (TelegramColors.isDark
                        ? const Color(0xFF64D2FF)
                        : const Color(0xFF007AFF))
                    : color,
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
                  errorBuilder: (_, _, _) => MediaRetry(message),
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

    final isStandaloneAudio = !message.recalled &&
        message.body.isEmpty &&
        message.attachmentName != null &&
        classifyMediaKind(message.attachmentName) == MediaKind.audio &&
        message.attachmentPath != null &&
        message.attachmentPath!.isNotEmpty &&
        File(message.attachmentPath!).existsSync();

    final metaWidget = buildMetaRow(
      metaColor,
      lockSize: 10.5,
      timeGap: 4,
      timeSize: 11.5,
      statusSize: 13,
      timeHeight: 1.0,
    );

    final metaWidth = (timeWithSeconds ? 76.0 : 58.0) +
        (showStatus ? 18.0 : 0.0) +
        (message.isEdited ? 38.0 : 0.0) +
        26.0;
    final hasRich = !message.recalled && hasRichFormatting(message.body);
    final hasCodeFence = !message.recalled && message.body.contains('```');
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
          if (message.recalled)
            Row(
              mainAxisSize: MainAxisSize.min,
              children: <Widget>[
                Icon(
                  Icons.block_rounded,
                  size: 14,
                  color: fg.withValues(alpha: 0.65),
                ),
                const SizedBox(width: 5),
                Text(
                  '此消息已撤回',
                  style: TextStyle(
                    fontSize: 14,
                    fontStyle: FontStyle.italic,
                    color: fg.withValues(alpha: 0.7),
                  ),
                ),
                const SizedBox(width: 8),
                metaWidget,
              ],
            )
          else ...<Widget>[
            if (message.hasReply) _buildReplyQuote(fg),
            if (isStandaloneAudio)
              EchoAudioPlayerTile(
                key: ValueKey<String>(message.attachmentPath!),
                pathOrUrl: message.attachmentPath!,
                fileName: message.attachmentName!,
                sizeBytes: message.attachmentSize,
                foreground: fg,
                outgoing: outgoing,
                trailingMeta: metaWidget,
              )
            else ...<Widget>[
              if (message.attachmentName != null) _buildAttachment(context, fg),
              if (message.body.isNotEmpty)
                hasCodeFence &&
                        (highlightQuery == null || highlightQuery!.trim().isEmpty)
                    ? Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        mainAxisSize: MainAxisSize.min,
                        children: <Widget>[
                          _buildRichText(context, bodyStyle),
                          const SizedBox(height: 4),
                          Align(alignment: Alignment.centerRight, child: metaWidget),
                        ],
                      )
                    : BubbleTextLayout(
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
                            : hasRich
                                ? _buildRichText(context, bodyStyle)
                                : Text(
                                    message.body,
                                    style: bodyStyle,
                                    textWidthBasis: TextWidthBasis.longestLine,
                                  ),
                      )
              else
                Align(alignment: Alignment.centerRight, child: metaWidget),
            ],
          ],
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
        color: selected
            ? TelegramColors.accent
                .withValues(alpha: TelegramColors.isDark ? 0.22 : 0.14)
            : highlighted
                ? TelegramColors.accent
                    .withValues(alpha: TelegramColors.isDark ? 0.24 : 0.16)
                : Colors.transparent,
        borderRadius: BorderRadius.circular(14),
      ),
      padding: EdgeInsets.only(
        left: selectionMode ? 8 : (outgoing ? 44 : 6),
        right: outgoing ? 6 : 44,
        top: isFirst ? 3 : 0.5,
        bottom: isLast ? 3 : 0.5,
      ),
      child: Row(
        mainAxisAlignment:
            outgoing ? MainAxisAlignment.end : MainAxisAlignment.start,
        crossAxisAlignment: CrossAxisAlignment.end,
        children: <Widget>[
          if (selectionMode)
            Padding(
              padding: const EdgeInsets.only(right: 8, bottom: 8),
              child: Icon(
                selected
                    ? Icons.check_circle_rounded
                    : Icons.radio_button_unchecked_rounded,
                size: 22,
                color: selected
                    ? TelegramColors.accent
                    : TelegramColors.textMuted,
              ),
            ),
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
          Flexible(
            child: Column(
              crossAxisAlignment: outgoing
                  ? CrossAxisAlignment.end
                  : CrossAxisAlignment.start,
              mainAxisSize: MainAxisSize.min,
              children: <Widget>[
                bubble,
                if (message.hasReactions && onToggleReaction != null)
                  MessageReactionChips(
                    reactions: message.reactions,
                    myPubkey: myPubkey,
                    outgoing: outgoing,
                    onToggle: onToggleReaction!,
                  ),
              ],
            ),
          ),
        ],
      ),
    );
  }

  Widget _buildReplyQuote(Color fg) {
    final sender = (message.replyToSender ?? '').trim();
    final snippet = (message.replyToSnippet ?? '').trim();
    final accent = message.outgoing
        ? (TelegramColors.isDark ? Colors.white : TelegramColors.accent)
        : TelegramColors.accent;
    return GestureDetector(
      onTap: message.replyToId == null || onTapReply == null
          ? null
          : () => onTapReply!(message.replyToId!),
      child: Container(
        margin: const EdgeInsets.only(bottom: 6),
        padding: const EdgeInsets.fromLTRB(8, 4, 8, 4),
        decoration: BoxDecoration(
          color: accent.withValues(alpha: TelegramColors.isDark ? 0.16 : 0.10),
          borderRadius: BorderRadius.circular(7),
          border: Border(left: BorderSide(color: accent, width: 2.5)),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            Text(
              sender.isEmpty ? '回复消息' : sender,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(
                fontSize: 12,
                fontWeight: FontWeight.w600,
                color: accent,
              ),
            ),
            if (snippet.isNotEmpty)
              Text(
                snippet,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(
                  fontSize: 12,
                  color: fg.withValues(alpha: 0.78),
                ),
              ),
          ],
        ),
      ),
    );
  }

  Widget _buildAttachment(BuildContext context, Color fg) {
    final name = message.attachmentName!;
    final path = message.attachmentPath;
    final kind = classifyMediaKind(name);
    final hasLocalFile =
        path != null && path.isNotEmpty && File(path).existsSync();

    if (!hasLocalFile) return MediaRetry(message);

    if (kind == MediaKind.image) {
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
              errorBuilder: (_, _, _) => MediaRetry(message),
            ),
          ),
        ),
      );
    }

    if (kind == MediaKind.video) {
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
                  '$name (${formatByteSize(message.attachmentSize)})',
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

    if (kind == MediaKind.audio) {
      return EchoAudioPlayerTile(
        key: ValueKey<String>(path),
        pathOrUrl: path,
        fileName: name,
        sizeBytes: message.attachmentSize,
        foreground: fg,
        outgoing: message.outgoing,
      );
    }

    return InkWell(
      onTap: () => openAttachmentExternal(context, path),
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
                '$name (${formatByteSize(message.attachmentSize)})',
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

  Widget _buildRichText(BuildContext context, TextStyle style) =>
      RichMessageText(
        text: message.body,
        style: style,
        outgoing: message.outgoing,
        linkColor: message.outgoing
            ? TelegramColors.bubbleLinkOut
            : TelegramColors.bubbleLinkIn,
      );

  static String _fmtTime(int unixSecs, {bool withSeconds = false}) {
    if (unixSecs <= 0) return '';
    final dt = DateTime.fromMillisecondsSinceEpoch(unixSecs * 1000);
    final hh = dt.hour.toString().padLeft(2, '0');
    final mm = dt.minute.toString().padLeft(2, '0');
    if (!withSeconds) return '$hh:$mm';
    final ss = dt.second.toString().padLeft(2, '0');
    return '$hh:$mm:$ss';
  }
}
