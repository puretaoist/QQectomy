/// Telegram 风格应用内顶部悬浮新消息横幅（归属 `features/notifications/`，零外部依赖）：
/// - 仅在收到非当前正在查看且未静音的会话消息时滑入
/// - 点击直接跳入目标会话，上滑或 4 秒后自动收起
library;

import 'dart:async';

import 'package:flutter/material.dart';

import '../../api/echo_controller.dart';
import '../../api/echo_models.dart';
import '../../ui/theme/telegram_theme.dart';
import '../../ui/widgets/glass_surface.dart';
import '../../ui/widgets/telegram_avatar.dart';

class InAppNotificationBanner extends StatefulWidget {
  const InAppNotificationBanner({
    super.key,
    required this.ctrl,
    required this.enabled,
    required this.activeConversationId,
    required this.avatarCorners,
    required this.onOpenConversation,
  });

  final EchoController ctrl;
  final bool enabled;
  final String? activeConversationId;
  final double avatarCorners;
  final ValueChanged<String> onOpenConversation;

  @override
  State<InAppNotificationBanner> createState() =>
      _InAppNotificationBannerState();
}

class _InAppNotificationBannerState extends State<InAppNotificationBanner> {
  StreamSubscription<EchoMessage>? _sub;
  EchoMessage? _current;
  Timer? _hideTimer;

  @override
  void initState() {
    super.initState();
    _sub = widget.ctrl.incomingMessages.listen(_onIncoming);
  }

  @override
  void didUpdateWidget(covariant InAppNotificationBanner oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.ctrl != widget.ctrl) {
      _sub?.cancel();
      _sub = widget.ctrl.incomingMessages.listen(_onIncoming);
    }
    if (!widget.enabled && _current != null) {
      _dismiss();
    }
  }

  void _onIncoming(EchoMessage msg) {
    if (!mounted || !widget.enabled || widget.ctrl.appLocked) return;
    if (msg.outgoing || msg.conversationId == widget.activeConversationId) {
      return;
    }
    EchoConversation? conv;
    for (final c in widget.ctrl.conversations) {
      if (c.id == msg.conversationId) {
        conv = c;
        break;
      }
    }
    if (conv != null && (conv.muted || conv.archived)) return;
    _hideTimer?.cancel();
    setState(() => _current = msg);
    _hideTimer = Timer(const Duration(seconds: 4), _dismiss);
  }

  void _dismiss() {
    _hideTimer?.cancel();
    if (mounted && _current != null) {
      setState(() => _current = null);
    }
  }

  @override
  void dispose() {
    _hideTimer?.cancel();
    _sub?.cancel();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final msg = _current;
    final topInset = MediaQuery.viewPaddingOf(context).top;
    EchoConversation? conv;
    if (msg != null) {
      for (final c in widget.ctrl.conversations) {
        if (c.id == msg.conversationId) {
          conv = c;
          break;
        }
      }
    }
    final title = conv?.title ?? msg?.senderName ?? '';
    final preview = msg == null
        ? ''
        : (conv?.kind == ConversationKind.group
            ? '${msg.senderName}: ${stickerPreviewText(msg.body, msg.attachmentName)}'
            : stickerPreviewText(msg.body, msg.attachmentName));

    return Positioned(
      top: topInset + 8,
      left: 12,
      right: 12,
      child: IgnorePointer(
        ignoring: msg == null,
        child: AnimatedSlide(
          duration: const Duration(milliseconds: 240),
          curve: Curves.easeOutCubic,
          offset: msg == null ? const Offset(0, -1.6) : Offset.zero,
          child: AnimatedOpacity(
            duration: const Duration(milliseconds: 200),
            opacity: msg == null ? 0 : 1,
            child: msg == null
                ? const SizedBox.shrink()
                : Center(
                    child: ConstrainedBox(
                      constraints: const BoxConstraints(maxWidth: 460),
                      child: Dismissible(
                        key: ValueKey<String>('banner-${msg.id}'),
                        direction: DismissDirection.up,
                        onDismissed: (_) => _dismiss(),
                        child: GestureDetector(
                          onTap: () {
                            final cid = msg.conversationId;
                            _dismiss();
                            widget.onOpenConversation(cid);
                          },
                          child: GlassSurface.capsule(
                            radius: 18,
                            padding: const EdgeInsets.symmetric(
                              horizontal: 12,
                              vertical: 10,
                            ),
                            child: Row(
                              children: <Widget>[
                                TelegramAvatar(
                                  name: title,
                                  size: 38,
                                  corners: widget.avatarCorners,
                                  isGroup: conv?.kind == ConversationKind.group,
                                  imagePath: conv == null
                                      ? widget.ctrl
                                          .avatarPathForSenderId(msg.senderId)
                                      : widget.ctrl
                                          .avatarPathForConversation(conv),
                                ),
                                const SizedBox(width: 10),
                                Expanded(
                                  child: Column(
                                    crossAxisAlignment:
                                        CrossAxisAlignment.start,
                                    mainAxisSize: MainAxisSize.min,
                                    children: <Widget>[
                                      Text(
                                        title,
                                        maxLines: 1,
                                        overflow: TextOverflow.ellipsis,
                                        style: TextStyle(
                                          fontSize: 14.5,
                                          fontWeight: FontWeight.w600,
                                          color: TelegramColors.textPrimary,
                                        ),
                                      ),
                                      const SizedBox(height: 2),
                                      Text(
                                        preview,
                                        maxLines: 1,
                                        overflow: TextOverflow.ellipsis,
                                        style: TextStyle(
                                          fontSize: 13,
                                          color: TelegramColors.textSecondary,
                                        ),
                                      ),
                                    ],
                                  ),
                                ),
                                IconButton(
                                  visualDensity: VisualDensity.compact,
                                  icon: Icon(
                                    Icons.close_rounded,
                                    size: 18,
                                    color: TelegramColors.textMuted,
                                  ),
                                  onPressed: _dismiss,
                                ),
                              ],
                            ),
                          ),
                        ),
                      ),
                    ),
                  ),
          ),
        ),
      ),
    );
  }
}
