import 'package:flutter/material.dart';

import '../../api/echo_models.dart';

class MessageBubble extends StatelessWidget {
  final EchoMessage message;
  final bool showSender;

  const MessageBubble({
    super.key,
    required this.message,
    this.showSender = false,
  });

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
              if (message.attachmentName != null)
                Container(
                  margin: const EdgeInsets.only(bottom: 6),
                  padding: const EdgeInsets.symmetric(
                    horizontal: 8,
                    vertical: 6,
                  ),
                  decoration: BoxDecoration(
                    color: Colors.black.withValues(alpha: 0.08),
                    borderRadius: BorderRadius.circular(8),
                  ),
                  child: Row(
                    mainAxisSize: MainAxisSize.min,
                    children: <Widget>[
                      const Icon(Icons.attach_file, size: 16),
                      const SizedBox(width: 6),
                      Flexible(
                        child: Text(
                          '${message.attachmentName} (${_fmtBytes(message.attachmentSize)})',
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: TextStyle(fontSize: 13, color: fg),
                        ),
                      ),
                    ],
                  ),
                ),
              if (message.body.isNotEmpty)
                SelectableText(
                  message.body,
                  style: TextStyle(fontSize: 15, height: 1.35, color: fg),
                ),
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
